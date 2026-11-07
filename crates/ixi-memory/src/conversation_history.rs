//! Локальная полнотекстовая история диалогов и команд.

// User-facing documentation lives in the IPC registry; this module documents
// storage behavior and invariants inline where they matter.
#![allow(missing_docs)]

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::db::{now_millis, DbError, MemoryDb};

/// Найденная реплика локальной истории.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationHit {
    /// Идентификатор записи истории.
    pub id: i64,
    /// Тип реплики: `user` или `assistant`.
    pub kind: String,
    /// Текст реплики.
    pub content: String,
    /// Источник: `chat` или `voice`.
    pub source: String,
    /// Время записи, Unix ms.
    pub at_ms: i64,
    /// Цепочка журнала, к которой относится реплика.
    pub correlation_id: String,
    /// Оценка релевантности FTS (меньше — лучше).
    pub rank: f64,
}

fn fts_query(query: &str) -> Option<String> {
    let words = query
        .split_whitespace()
        .filter(|word| !word.is_empty())
        .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
        .collect::<Vec<_>>();
    (!words.is_empty()).then(|| words.join(" "))
}

impl MemoryDb {
    /// Сохранить срок хранения истории и удалить просроченные реплики.
    pub fn set_conversation_history_retention(&self, days: u32) -> Result<usize, DbError> {
        if !(1..=3650).contains(&days) {
            return Err(DbError::Logic(
                "срок истории должен быть от 1 до 3650 дней".into(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT INTO conversation_history_retention(singleton, retention_days)
                 VALUES (1, ?1)
                 ON CONFLICT(singleton) DO UPDATE SET retention_days = excluded.retention_days",
                [days],
            )?;
            let removed = tx.execute(
                "DELETE FROM conversation_history WHERE at_ms < ?1",
                [now_millis().saturating_sub(i64::from(days) * 86_400_000)],
            )?;
            tx.commit()?;
            Ok(removed)
        })
    }

    /// Применить сохранённый retention к истории; до настройки значение — год.
    pub fn apply_conversation_history_retention(&self) -> Result<usize, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO conversation_history_retention(singleton, retention_days)
                 VALUES (1, 365)",
                [],
            )?;
            let days: u32 = conn.query_row(
                "SELECT retention_days FROM conversation_history_retention WHERE singleton = 1",
                [],
                |row| row.get(0),
            )?;
            let cutoff = now_millis().saturating_sub(i64::from(days) * 86_400_000);
            conn.execute(
                "DELETE FROM conversation_history WHERE at_ms < ?1",
                [cutoff],
            )
            .map_err(DbError::from)
        })
    }

    /// Настроенный срок хранения в днях (по умолчанию 365).
    pub fn conversation_history_retention_days(&self) -> Result<u32, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO conversation_history_retention(singleton, retention_days)
                 VALUES (1, 365)",
                [],
            )?;
            conn.query_row(
                "SELECT retention_days FROM conversation_history_retention WHERE singleton = 1",
                [],
                |row| row.get(0),
            )
            .map_err(DbError::from)
        })
    }

    /// Текущее состояние индекса; по умолчанию запись включена: хранится
    /// локально в шифрованной базе, секреты отфильтрованы, выключается
    /// из интерфейса. Раньше был opt-in — модель выглядела амнезиаком
    /// (2026-11-02: «она не помнит своё прошлое сообщение»).
    pub fn conversation_history_enabled(&self) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO conversation_history_settings(singleton, enabled) VALUES (1, 1)",
                [],
            )?;
            conn.query_row(
                "SELECT enabled FROM conversation_history_settings WHERE singleton = 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|enabled| enabled != 0)
            .map_err(DbError::from)
        })
    }

    /// Число сохранённых реплик, используется для прозрачного статуса UI.
    pub fn conversation_history_count(&self) -> Result<usize, DbError> {
        self.with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM conversation_history", [], |row| {
                row.get::<_, i64>(0)
            })
            .map(|count| usize::try_from(count.max(0)).unwrap_or(0))
            .map_err(DbError::from)
        })
    }

    /// Явно включить/выключить сбор истории.
    pub fn set_conversation_history_enabled(&self, enabled: bool) -> Result<(), DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO conversation_history_settings(singleton, enabled) VALUES (1, 1)",
                [],
            )?;
            tx.execute(
                "UPDATE conversation_history_settings SET enabled = ?1 WHERE singleton = 1",
                [if enabled { 1_i64 } else { 0_i64 }],
            )?;
            if !enabled {
                tx.execute("DELETE FROM conversation_history", [])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Добавить реплику/команду, не сохраняя пустой или слишком большой текст.
    pub fn record_conversation(
        &self,
        kind: &str,
        content: &str,
        source: &str,
        correlation_id: &str,
    ) -> Result<i64, DbError> {
        let content = content.trim();
        if content.is_empty() {
            return Err(DbError::Logic(
                "история не принимает пустой текст".to_string(),
            ));
        }
        if content.chars().count() > 16_384 {
            return Err(DbError::Logic(
                "запись истории длиннее 16384 символов".to_string(),
            ));
        }
        let kind = kind.trim();
        let source = source.trim();
        if kind.is_empty() || source.is_empty() {
            return Err(DbError::Logic("история требует тип и источник".to_string()));
        }
        if !["user", "assistant"].contains(&kind) || !["chat", "voice"].contains(&source) {
            return Err(DbError::Logic(
                "в локальной истории разрешены только user/assistant из chat/voice".to_string(),
            ));
        }
        if correlation_id.len() > 128 || correlation_id.chars().any(char::is_control) {
            return Err(DbError::Logic(
                "correlation id истории некорректен".to_string(),
            ));
        }
        let lower = content.to_lowercase();
        if [
            "password=",
            "passwd=",
            "secret=",
            "api_key=",
            "token=",
            "bearer ",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
        {
            return Ok(0);
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO conversation_history_settings(singleton, enabled) VALUES (1, 1)",
                [],
            )?;
            let enabled: i64 = tx.query_row(
                "SELECT enabled FROM conversation_history_settings WHERE singleton = 1",
                [],
                |row| row.get(0),
            )?;
            if enabled == 0 {
                return Ok(0);
            }
            tx.execute(
                "INSERT OR IGNORE INTO conversation_history_retention(singleton, retention_days)
                 VALUES (1, 365)",
                [],
            )?;
            let retention_days: u32 = tx.query_row(
                "SELECT retention_days FROM conversation_history_retention WHERE singleton = 1",
                [],
                |row| row.get(0),
            )?;
            let at_ms = now_millis();
            let cutoff = at_ms.saturating_sub(i64::from(retention_days) * 86_400_000);
            tx.execute("DELETE FROM conversation_history WHERE at_ms < ?1", [cutoff])?;
            tx.execute(
                "INSERT INTO conversation_history(kind, content, source, at_ms, correlation_id)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![kind, content, source, at_ms, correlation_id],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(id)
        })
    }

    /// Сохранить реплику пользователя и ответ ассистента одной атомарной парой.
    pub fn record_conversation_turn(
        &self,
        user_text: &str,
        assistant_text: &str,
        source: &str,
        correlation_id: &str,
    ) -> Result<(i64, i64), DbError> {
        let user_text = user_text.trim();
        let assistant_text = assistant_text.trim();
        if user_text.is_empty()
            || assistant_text.is_empty()
            || user_text.chars().count() > 16_384
            || assistant_text.chars().count() > 16_384
        {
            return Err(DbError::Logic(
                "обе реплики turn должны содержать 1–16384 символа".into(),
            ));
        }
        if !["chat", "voice"].contains(&source)
            || correlation_id.len() > 128
            || correlation_id.chars().any(char::is_control)
        {
            return Err(DbError::Logic(
                "source или correlation id истории некорректен".into(),
            ));
        }
        if [user_text, assistant_text].iter().any(|content| {
            let lower = content.to_lowercase();
            [
                "password=",
                "passwd=",
                "secret=",
                "api_key=",
                "token=",
                "bearer ",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
        }) {
            return Ok((0, 0));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "INSERT OR IGNORE INTO conversation_history_settings(singleton, enabled) VALUES (1, 1)",
                [],
            )?;
            let enabled: i64 = tx.query_row(
                "SELECT enabled FROM conversation_history_settings WHERE singleton = 1",
                [],
                |row| row.get(0),
            )?;
            if enabled == 0 {
                return Ok((0, 0));
            }
            tx.execute(
                "INSERT OR IGNORE INTO conversation_history_retention(singleton, retention_days)
                 VALUES (1, 365)",
                [],
            )?;
            let days: u32 = tx.query_row(
                "SELECT retention_days FROM conversation_history_retention WHERE singleton = 1",
                [],
                |row| row.get(0),
            )?;
            let now = now_millis();
            tx.execute("DELETE FROM conversation_history WHERE at_ms < ?1", [now.saturating_sub(i64::from(days) * 86_400_000)])?;
            tx.execute(
                "INSERT INTO conversation_history(kind, content, source, at_ms, correlation_id)
                 VALUES ('user', ?1, ?2, ?3, ?4), ('assistant', ?5, ?2, ?3, ?4)",
                params![user_text, source, now, correlation_id, assistant_text],
            )?;
            let assistant_id = tx.last_insert_rowid();
            let user_id = assistant_id - 1;
            tx.commit()?;
            Ok((user_id, assistant_id))
        })
    }

    /// Поиск FTS5 с фильтром диапазона времени; секреты и внешние источники
    /// индексировать автоматически не следует — вызывающий выбирает записи.
    pub fn search_conversation(
        &self,
        query: &str,
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        limit: usize,
    ) -> Result<Vec<ConversationHit>, DbError> {
        let Some(query) = fts_query(query) else {
            return Ok(Vec::new());
        };
        if since_ms
            .zip(until_ms)
            .is_some_and(|(since, until)| since > until)
            || since_ms.is_some_and(|since| since > now_millis())
            || until_ms.is_some_and(|until| until > now_millis())
        {
            return Err(DbError::Logic("начало периода позже конца".to_string()));
        }
        let limit = limit.clamp(1, 200) as i64;
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT h.id, h.kind, h.content, h.source, h.at_ms, h.correlation_id,
                        bm25(conversation_history_fts)
                 FROM conversation_history_fts f
                 JOIN conversation_history h ON h.id = f.rowid
                 WHERE conversation_history_fts MATCH ?1
                   AND (?2 IS NULL OR h.at_ms >= ?2)
                   AND (?3 IS NULL OR h.at_ms <= ?3)
                 ORDER BY bm25(conversation_history_fts), h.at_ms DESC
                 LIMIT ?4",
            )?;
            let rows = stmt.query_map(params![query, since_ms, until_ms, limit], |row| {
                Ok(ConversationHit {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    content: row.get(2)?,
                    source: row.get(3)?,
                    at_ms: row.get(4)?,
                    correlation_id: row.get(5)?,
                    rank: row.get(6)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Последние ходы диалога, от старых к новым: пары (пользователь, ассистент).
    ///
    /// Незавершённая пара (пользователь без ответа) отбрасывается: в контекст
    /// модели должны попадать только целые обмены. Пустой результат — значит
    /// истории нет или сбор выключен.
    pub fn recent_conversation_turns(
        &self,
        limit: usize,
    ) -> Result<Vec<(String, String)>, DbError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        // Пара — это пользователь и ассистент с одним correlation_id,
        // записанные атомарно подряд (id ассистента = id пользователя + 1).
        // Соединение в SQL отрезает обрывки без ответа, сколько бы их ни было,
        // а простой срез «последних N строк» ломался бы на хвостовом обрывке.
        let mut rows: Vec<(String, String)> = self.with_conn(|conn| {
            let mut statement = conn.prepare_cached(
                "SELECT u.content, a.content
                 FROM conversation_history u
                 JOIN conversation_history a
                   ON a.kind = 'assistant' AND a.id = u.id + 1
                  AND a.correlation_id = u.correlation_id
                 WHERE u.kind = 'user'
                 ORDER BY u.id DESC
                 LIMIT ?1",
            )?;
            let mapped = statement
                .query_map([limit], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(mapped)
        })?;
        rows.reverse();
        Ok(rows)
    }

    /// Удалить запись истории по id (для пользовательской очистки).
    pub fn forget_conversation(&self, id: i64) -> Result<bool, DbError> {
        if id <= 0 {
            return Err(DbError::Logic(
                "id истории должен быть положительным".to_string(),
            ));
        }
        self.with_conn(|conn| {
            conn.execute("DELETE FROM conversation_history WHERE id = ?1", [id])
                .map(|count| count > 0)
                .map_err(DbError::from)
        })
    }

    /// Очистить весь индексируемый диалоговый журнал (пользовательская команда).
    pub fn clear_conversation_history(&self) -> Result<usize, DbError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM conversation_history", [])
                .map_err(DbError::from)
        })
    }

    /// Удалить реплики старше указанного времени (retention).
    pub fn prune_conversation_history(&self, before_ms: i64) -> Result<usize, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM conversation_history WHERE at_ms < ?1",
                [before_ms],
            )
            .map_err(DbError::from)
        })
    }

    /// Проверить, включён ли opt-in сбор в той же транзакции, что и вставка.
    pub fn record_conversation_if_enabled(
        &self,
        kind: &str,
        content: &str,
        source: &str,
        correlation_id: &str,
    ) -> Result<i64, DbError> {
        self.record_conversation(kind, content, source, correlation_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_on_by_default_and_fts_search_respects_time_range() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db.conversation_history_enabled().unwrap());
        let id = db
            .record_conversation("user", "попросил найти отчёт", "chat", "c1")
            .unwrap();
        assert!(id > 0);
        let hits = db.search_conversation("отчёт", None, None, 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, id);
        assert!(db
            .search_conversation("отчёт", Some(i64::MAX), None, 10)
            .is_err());
        assert!(db
            .search_conversation("отчёт", Some(0), Some(i64::MAX), 10)
            .is_err());
    }

    #[test]
    fn turning_history_off_clears_index_and_forget_is_supported() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_conversation_history_enabled(true).unwrap();
        let id = db
            .record_conversation("assistant", "готовый ответ", "chat", "c2")
            .unwrap();
        assert!(db.forget_conversation(id).unwrap());
        let other = db
            .record_conversation("user", "ещё одно сообщение", "chat", "c3")
            .unwrap();
        assert!(db.forget_conversation(other).unwrap());
        db.record_conversation("user", "история очищается", "chat", "c4")
            .unwrap();
        db.set_conversation_history_enabled(false).unwrap();
        assert!(db
            .search_conversation("история", None, None, 10)
            .unwrap()
            .is_empty());
        assert!(!db.conversation_history_enabled().unwrap());
    }

    #[test]
    fn retention_is_persisted_and_invalid_days_are_rejected() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_conversation_history_enabled(true).unwrap();
        db.record_conversation("user", "сохранить историю", "chat", "retention")
            .unwrap();
        assert!(db.set_conversation_history_retention(0).is_err());
        assert!(db.set_conversation_history_retention(3651).is_err());
        assert_eq!(db.set_conversation_history_retention(30).unwrap(), 0);
        assert_eq!(db.apply_conversation_history_retention().unwrap(), 0);
    }

    #[test]
    fn stored_retention_is_applied_during_opt_in_insert() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_conversation_history_retention(30).unwrap();
        db.set_conversation_history_enabled(true).unwrap();
        let id = db
            .record_conversation("user", "новая реплика", "chat", "retention-insert")
            .unwrap();
        assert!(id > 0);
        assert_eq!(db.conversation_history_count().unwrap(), 1);
    }

    #[test]
    fn turn_is_atomic_and_does_not_store_half_turn_when_secret_is_detected() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_conversation_history_enabled(true).unwrap();
        assert_eq!(
            db.record_conversation_turn("вопрос", "ответ", "chat", "turn-1")
                .unwrap(),
            (1, 2)
        );
        assert_eq!(
            db.record_conversation_turn("api_key=hidden", "ответ", "chat", "turn-2")
                .unwrap(),
            (0, 0)
        );
        assert_eq!(db.conversation_history_count().unwrap(), 2);
        let hits = db.search_conversation("вопрос", None, None, 10).unwrap();
        assert_eq!(hits[0].correlation_id, "turn-1");
    }

    #[test]
    fn recent_turns_returns_whole_pairs_in_chronological_order() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_conversation_history_enabled(true).unwrap();
        db.record_conversation_turn("первый вопрос", "первый ответ", "chat", "r1")
            .unwrap();
        db.record_conversation_turn("второй вопрос", "второй ответ", "chat", "r2")
            .unwrap();
        // Обрывок без ответа не должен попадать в контекст модели.
        db.record_conversation("user", "висячая реплика без ответа", "chat", "r3")
            .unwrap();
        let turns = db.recent_conversation_turns(10).unwrap();
        assert_eq!(
            turns,
            vec![
                ("первый вопрос".into(), "первый ответ".into()),
                ("второй вопрос".into(), "второй ответ".into()),
            ]
        );
        assert_eq!(db.recent_conversation_turns(1).unwrap().len(), 1);
        assert!(db.recent_conversation_turns(0).unwrap().is_empty());
    }
}
