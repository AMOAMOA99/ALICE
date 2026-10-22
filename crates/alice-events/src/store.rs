//! Персистентное хранилище событий Sentinel (Этап 7, §5.4).
//!
//! Аппенд-only история на SQLite с двумя механизмами ограничения объёма:
//! - квота (`max_events`) — при превышении удаляются самые старые записи;
//! - retention (`max_age`) — при вставке удаляются записи старше порога.
//!
//! Это «локальное хранение событий» из ТЗ: ограниченное, атомарное и с
//! понятными лимитами. Дубликата нет: хранилище единственное для Sentinel.

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::Event;

/// Ошибки хранилища событий.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Ошибка SQLite.
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
}

/// Статистика хранилища.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StoreStats {
    /// Всего записано событий.
    pub total: u64,
    /// Сколько отброшено из-за квоты/retention.
    pub pruned: u64,
}

/// Запись события для хранения.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEvent {
    /// Монотонный id.
    pub id: u64,
    /// Тип (snake_case).
    pub kind: String,
    /// Unix-мс.
    pub timestamp_ms: u64,
    /// Источник.
    pub source: String,
    /// Идентификатор задачи.
    pub task_id: Option<String>,
    /// JSON-payload.
    pub payload: Option<String>,
}

impl StoredEvent {
    /// Из события ядра.
    pub fn from_event(event: &Event) -> Self {
        Self {
            id: event.id,
            kind: event.kind.as_str().to_string(),
            timestamp_ms: event.timestamp_ms,
            source: event.source.clone(),
            task_id: event.task_id.clone(),
            payload: event.payload.clone(),
        }
    }

    /// К виду ядра (kind теряет типизацию — это «как хранилось»).
    pub fn kind_str(&self) -> &str {
        &self.kind
    }
}

/// Хранилище событий с квотой и retention.
pub struct EventStore {
    conn: Mutex<Connection>,
    max_events: u64,
    max_age_ms: Option<u64>,
    total: u64,
    pruned: u64,
}

impl EventStore {
    /// Открыть (или создать) хранилище.
    pub fn open(
        path: impl AsRef<Path>,
        max_events: u64,
        max_age_ms: Option<u64>,
    ) -> Result<Self, StoreError> {
        if let Some(parent) = path.as_ref().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS sentinel_events (
                id INTEGER PRIMARY KEY,
                kind TEXT NOT NULL,
                timestamp_ms INTEGER NOT NULL,
                source TEXT NOT NULL,
                task_id TEXT,
                payload TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_sentinel_ts ON sentinel_events(timestamp_ms);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
            max_events: max_events.max(1),
            max_age_ms,
            total: 0,
            pruned: 0,
        })
    }

    /// В памяти (для тестов).
    pub fn open_in_memory(max_events: u64, max_age_ms: Option<u64>) -> Result<Self, StoreError> {
        Self::open(":memory:", max_events, max_age_ms)
    }

    /// Вставить событие, затем применить квоту и retention.
    pub fn push(&mut self, event: &Event) -> Result<(), StoreError> {
        let stored = StoredEvent::from_event(event);
        let mut conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO sentinel_events (id, kind, timestamp_ms, source, task_id, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                stored.id as i64,
                stored.kind,
                stored.timestamp_ms as i64,
                stored.source,
                stored.task_id,
                stored.payload,
            ],
        )?;

        // Retention: удалить старше порога.
        if let Some(max_age_ms) = self.max_age_ms {
            let cutoff = now_millis().saturating_sub(max_age_ms) as i64;
            let removed = tx.execute(
                "DELETE FROM sentinel_events WHERE timestamp_ms < ?1",
                [cutoff],
            )?;
            self.pruned += removed as u64;
        }

        // Квота: оставить только самые свежие `max_events`.
        let count: i64 =
            tx.query_row("SELECT COUNT(*) FROM sentinel_events", [], |row| row.get(0))?;
        if (count as u64) > self.max_events {
            let excess = count as u64 - self.max_events;
            tx.execute(
                "DELETE FROM sentinel_events WHERE id IN (
                    SELECT id FROM sentinel_events ORDER BY timestamp_ms ASC, id ASC LIMIT ?1
                 )",
                [excess as i64],
            )?;
            self.pruned += excess;
        }

        tx.commit()?;
        self.total += 1;
        Ok(())
    }

    /// Последние `limit` событий, свежие первыми.
    pub fn recent(&self, limit: usize) -> Result<Vec<StoredEvent>, StoreError> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, kind, timestamp_ms, source, task_id, payload
             FROM sentinel_events ORDER BY timestamp_ms DESC, id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([limit as i64], |row| {
            Ok(StoredEvent {
                id: row.get::<_, i64>(0)? as u64,
                kind: row.get(1)?,
                timestamp_ms: row.get::<_, i64>(2)? as u64,
                source: row.get(3)?,
                task_id: row.get(4)?,
                payload: row.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// События с заданным типом за окно [from_ms, to_ms).
    pub fn by_kind(
        &self,
        kind: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = conn.prepare(
            "SELECT id, kind, timestamp_ms, source, task_id, payload
             FROM sentinel_events
             WHERE kind = ?1 AND timestamp_ms >= ?2 AND timestamp_ms < ?3
             ORDER BY timestamp_ms ASC, id ASC",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![kind, from_ms as i64, to_ms as i64],
            |row| {
                Ok(StoredEvent {
                    id: row.get::<_, i64>(0)? as u64,
                    kind: row.get(1)?,
                    timestamp_ms: row.get::<_, i64>(2)? as u64,
                    source: row.get(3)?,
                    task_id: row.get(4)?,
                    payload: row.get(5)?,
                })
            },
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Число хранимых событий.
    pub fn count(&self) -> Result<u64, StoreError> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        let count: i64 =
            conn.query_row("SELECT COUNT(*) FROM sentinel_events", [], |row| row.get(0))?;
        Ok(count as u64)
    }

    /// Статистика.
    pub fn stats(&self) -> StoreStats {
        StoreStats {
            total: self.total,
            pruned: self.pruned,
        }
    }

    /// Полная очистка.
    pub fn clear(&mut self) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap_or_else(|p| p.into_inner());
        conn.execute("DELETE FROM sentinel_events", [])?;
        Ok(())
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use crate::EventKind;

    fn event(id: u64, ms: u64, kind: EventKind, source: &str) -> Event {
        Event {
            id,
            kind,
            timestamp_ms: ms,
            source: source.to_string(),
            schema_version: crate::EVENT_SCHEMA_VERSION,
            task_id: None,
            payload: None,
        }
    }

    #[test]
    fn store_persists_and_returns_recent() {
        let mut store = EventStore::open_in_memory(100, None).expect("store");
        store
            .push(&event(1, 1000, EventKind::ModuleFailed, "llm"))
            .unwrap();
        store
            .push(&event(2, 2000, EventKind::ModuleFailed, "vision"))
            .unwrap();
        let recent = store.recent(10).expect("recent");
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].source, "vision"); // свежие первыми
        assert_eq!(recent[1].source, "llm");
    }

    #[test]
    fn quota_prunes_oldest() {
        let mut store = EventStore::open_in_memory(3, None).expect("store");
        for id in 1..=5u64 {
            store
                .push(&event(id, id * 1000, EventKind::ModuleReady, "m"))
                .unwrap();
        }
        assert_eq!(store.count().unwrap(), 3);
        let recent = store.recent(10).unwrap();
        let ids: Vec<u64> = recent.iter().map(|e| e.id).collect();
        assert_eq!(ids, vec![5, 4, 3]);
        assert!(store.stats().pruned >= 2);
    }

    #[test]
    fn by_kind_filters_window() {
        let mut store = EventStore::open_in_memory(100, None).expect("store");
        store
            .push(&event(1, 1000, EventKind::TaskFailed, "tasks"))
            .unwrap();
        store
            .push(&event(2, 2000, EventKind::TaskFailed, "tasks"))
            .unwrap();
        store
            .push(&event(3, 5000, EventKind::ModuleReady, "llm"))
            .unwrap();
        let failed = store.by_kind("task_failed", 0, 3000).unwrap();
        assert_eq!(failed.len(), 2);
        let all = store.by_kind("task_failed", 0, 10_000).unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn clear_empties_store() {
        let mut store = EventStore::open_in_memory(100, None).expect("store");
        store
            .push(&event(1, 1000, EventKind::ModuleReady, "m"))
            .unwrap();
        store.clear().unwrap();
        assert_eq!(store.count().unwrap(), 0);
    }

    /// Нагрузочный прогон квоты (Этап 12): 20 000 вставок при квоте 1 000.
    /// `cargo test -p alice-events load_quota -- --ignored --nocapture`.
    #[test]
    #[ignore = "нагрузочный прогон"]
    fn load_quota_keeps_store_bounded() {
        use std::time::Instant;

        const TOTAL: u64 = 20_000;
        const QUOTA: u64 = 1_000;
        let mut store = EventStore::open_in_memory(QUOTA, None).expect("store");
        let started = Instant::now();
        for id in 1..=TOTAL {
            store
                .push(&event(id, id * 1000, EventKind::ModuleReady, "load"))
                .unwrap();
        }
        let elapsed = started.elapsed();
        assert_eq!(store.count().unwrap(), QUOTA);
        assert_eq!(store.stats().pruned, TOTAL - QUOTA);
        assert_eq!(store.recent(1).unwrap()[0].id, TOTAL);
        println!(
            "=== event store load: {TOTAL} вставок за {:?} ({:.0} соб/с), осталось {QUOTA} ===",
            elapsed,
            TOTAL as f64 / elapsed.as_secs_f64()
        );
    }
}
