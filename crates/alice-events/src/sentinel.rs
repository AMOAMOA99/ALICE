//! Движок Sentinel (Этап 7): связывает историю, корреляцию и целостность.
//!
//! [`SentinelEngine`] — единая точка входа: `ingest` сохраняет событие в
//! персистентную историю (`EventStore`) и прогоняет через коррелятор
//! (`Correlator`), возвращая обнаруженные «сценарии». Отдельно доступны
//! проверка целостности (`IntegrityMonitor`) и запросы к истории.
//!
//! Это интеграционный слой поверх уже реализованных модулей, а не новый
//! дублирующий механизм.

use std::time::Duration;

use crate::correlation::{Correlator, Finding};
use crate::integrity::{IntegrityFinding, IntegrityManifest, IntegrityMonitor};
use crate::store::{EventStore, StoreError, StoredEvent};

/// Конфигурация движка.
#[derive(Debug, Clone)]
pub struct SentinelConfig {
    /// Окно корреляции.
    pub correlation_window: Duration,
    /// Максимум событий, удерживаемых коррелятором в памяти.
    pub correlation_max_events: usize,
    /// Квота истории (максимум строк в SQLite).
    pub history_max_events: u64,
    /// Retention истории (None — без срока).
    pub history_max_age_ms: Option<u64>,
}

impl Default for SentinelConfig {
    fn default() -> Self {
        Self {
            correlation_window: Duration::from_secs(120),
            correlation_max_events: 512,
            history_max_events: 10_000,
            history_max_age_ms: Some(7 * 24 * 60 * 60 * 1000),
        }
    }
}

/// Движок Sentinel.
pub struct SentinelEngine {
    store: EventStore,
    correlator: Correlator,
    integrity: IntegrityMonitor,
}

impl SentinelEngine {
    /// Создать движок.
    pub fn open(
        db_path: impl AsRef<std::path::Path>,
        config: &SentinelConfig,
        integrity: IntegrityManifest,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            store: EventStore::open(
                db_path,
                config.history_max_events,
                config.history_max_age_ms,
            )?,
            correlator: Correlator::new(config.correlation_window, config.correlation_max_events),
            integrity: IntegrityMonitor::new(integrity),
        })
    }

    /// В памяти (для тестов).
    pub fn open_in_memory(
        config: &SentinelConfig,
        integrity: IntegrityManifest,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            store: EventStore::open_in_memory(
                config.history_max_events,
                config.history_max_age_ms,
            )?,
            correlator: Correlator::new(config.correlation_window, config.correlation_max_events),
            integrity: IntegrityMonitor::new(integrity),
        })
    }

    /// Сохранить событие и вернуть обнаруженные сценарии.
    pub fn ingest(&mut self, event: &crate::Event) -> Result<Vec<Finding>, StoreError> {
        self.store.push(event)?;
        self.correlator.push(event.clone());
        Ok(self.correlator.findings())
    }

    /// Нарушенные записи целостности.
    pub fn integrity_violations(&self) -> Vec<IntegrityFinding> {
        self.integrity.violations()
    }

    /// Полное состояние целостности (включая совпавшие файлы).
    pub fn integrity_status(&self) -> Vec<IntegrityFinding> {
        self.integrity.check()
    }

    /// Сколько файлов под наблюдением.
    pub fn integrity_files(&self) -> usize {
        self.integrity.len()
    }

    /// Последние события истории.
    pub fn history_recent(&self, limit: usize) -> Result<Vec<StoredEvent>, StoreError> {
        self.store.recent(limit)
    }

    /// События заданного типа за окно.
    pub fn history_by_kind(
        &self,
        kind: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<StoredEvent>, StoreError> {
        self.store.by_kind(kind, from_ms, to_ms)
    }

    /// Полная очистка истории.
    pub fn clear_history(&mut self) -> Result<(), StoreError> {
        self.store.clear()
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use crate::EventKind;

    fn event(id: u64, ms: u64, kind: EventKind, source: &str) -> crate::Event {
        crate::Event {
            id,
            kind,
            timestamp_ms: ms,
            source: source.to_string(),
            schema_version: crate::EVENT_SCHEMA_VERSION,
            task_id: None,
            payload: None,
        }
    }

    /// Стартовая точка «сейчас» для реалистичных таймстемпов.
    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(1_700_000_000_000)
    }

    #[test]
    fn ingest_persists_and_correlates() {
        let config = SentinelConfig::default();
        let mut engine = SentinelEngine::open_in_memory(&config, IntegrityManifest::new()).unwrap();
        let start = now();
        engine
            .ingest(&event(1, start, EventKind::ResourcePressureDetected, "llm"))
            .unwrap();
        let findings = engine
            .ingest(&event(2, start + 4000, EventKind::ModuleFailed, "llm"))
            .unwrap();
        assert!(findings.iter().any(|finding| finding.title.contains("llm")));
        assert_eq!(engine.history_recent(10).unwrap().len(), 2);
    }

    #[test]
    fn integrity_is_checked_through_engine() {
        let dir = std::env::temp_dir().join("alice-sentinel-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("sentinel.conf");
        std::fs::write(&path, b"x").expect("write");

        fn hash_of(bytes: &[u8]) -> String {
            // FNV-1a, как в integrity.rs.
            let mut hash = 0xcbf2_9ce4_8422_2325_u64;
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
            format!("{:016x}", hash)
        }

        let mut manifest = IntegrityManifest::new();
        manifest.add(&path, hash_of(b"x"));
        let config = SentinelConfig::default();
        let engine = SentinelEngine::open_in_memory(&config, manifest).unwrap();
        assert!(engine.integrity_violations().is_empty());
        std::fs::write(&path, b"y").expect("write");
        assert_eq!(engine.integrity_violations().len(), 1);
        let _ = std::fs::remove_file(&path);
    }
}
