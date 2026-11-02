//! Opt-in хранилище истории буфера обмена.

// Public methods here are the storage layer for the command/UI contract; those
// contracts carry the user-facing descriptions, while this module stays focused
// on persistence behavior.
#![allow(missing_docs)]

use rusqlite::params;
use serde::{Deserialize, Serialize};

use crate::db::{now_millis, DbError, MemoryDb};

/// Один сохранённый фрагмент буфера обмена.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardItem {
    /// Идентификатор записи.
    pub id: i64,
    /// Текст фрагмента.
    pub content: String,
    /// Закреплён ли фрагмент (не удаляется по retention).
    pub pinned: bool,
    /// Когда фрагмент захвачен, Unix ms.
    pub captured_ms: i64,
    /// Приложение-источник.
    pub source_app: String,
}

/// Пользовательские настройки истории буфера.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardSettings {
    /// Включён ли явный opt-in захват.
    pub enabled: bool,
    /// Сколько дней хранить незакреплённые фрагменты.
    pub retention_days: u32,
    /// Максимум незакреплённых фрагментов.
    pub max_items: u32,
}

impl MemoryDb {
    /// Текущие настройки истории; по умолчанию захват выключен.
    pub fn clipboard_settings(&self) -> Result<ClipboardSettings, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO clipboard_history_settings(singleton) VALUES (1)",
                [],
            )?;
            conn.query_row(
                "SELECT enabled, retention_days, max_items FROM clipboard_history_settings WHERE singleton = 1",
                [],
                |row| {
                    Ok(ClipboardSettings {
                        enabled: row.get::<_, i64>(0)? != 0,
                        retention_days: row.get::<_, u32>(1)?,
                        max_items: row.get::<_, u32>(2)?,
                    })
                },
            )
            .map_err(DbError::from)
        })
    }

    /// Включить или выключить opt-in захват; выключение очищает незакреплённое.
    pub fn set_clipboard_enabled(&self, enabled: bool) -> Result<(), DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO clipboard_history_settings(singleton) VALUES (1)",
                [],
            )?;
            conn.execute(
                "UPDATE clipboard_history_settings SET enabled = ?1 WHERE singleton = 1",
                [if enabled { 1_i64 } else { 0_i64 }],
            )?;
            if !enabled {
                conn.execute(
                    "UPDATE clipboard_auto_capture_settings SET enabled = 0 WHERE singleton = 1",
                    [],
                )?;
                conn.execute("DELETE FROM clipboard_history WHERE pinned = 0", [])?;
            }
            Ok(())
        })
    }

    /// Задать retention и лимит, сразу подрезав лишние незакреплённые записи.
    pub fn set_clipboard_limits(&self, retention_days: u32, max_items: u32) -> Result<(), DbError> {
        let retention_days = retention_days.clamp(1, 90);
        let max_items = max_items.clamp(10, 5000);
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO clipboard_history_settings(singleton) VALUES (1)",
                [],
            )?;
            conn.execute(
                "UPDATE clipboard_history_settings
                 SET retention_days = ?1, max_items = ?2 WHERE singleton = 1",
                params![retention_days, max_items],
            )?;
            let cutoff = now_millis() - i64::from(retention_days) * 86_400_000;
            conn.execute(
                "DELETE FROM clipboard_history WHERE pinned = 0 AND captured_ms < ?1",
                [cutoff],
            )?;
            conn.execute(
                "DELETE FROM clipboard_history WHERE pinned = 0 AND id NOT IN (
                   SELECT id FROM clipboard_history ORDER BY captured_ms DESC LIMIT ?1
                 )",
                [i64::from(max_items)],
            )?;
            Ok(())
        })
    }

    /// Добавить или убрать приложение из списка исключений.
    pub fn set_clipboard_exclusion(&self, executable: &str, excluded: bool) -> Result<(), DbError> {
        let executable = executable.trim().to_lowercase();
        if executable.is_empty() || executable.chars().count() > 260 {
            return Err(DbError::Logic(
                "имя приложения для исключения некорректно".to_string(),
            ));
        }
        self.with_conn(|conn| {
            if excluded {
                conn.execute(
                    "INSERT OR IGNORE INTO clipboard_exclusions(executable, added_ms) VALUES (?1, ?2)",
                    params![executable, now_millis()],
                )?;
                conn.execute(
                    "DELETE FROM clipboard_history WHERE lower(source_app) = ?1",
                    [&executable],
                )?;
            } else {
                conn.execute("DELETE FROM clipboard_exclusions WHERE executable = ?1", [&executable])?;
            }
            Ok(())
        })
    }

    /// Список исключённых приложений.
    pub fn clipboard_exclusions(&self) -> Result<Vec<String>, DbError> {
        self.with_conn(|conn| {
            let mut stmt =
                conn.prepare("SELECT executable FROM clipboard_exclusions ORDER BY executable")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Сохранить только текст, если opt-in включён. Секретные строки, поля
    /// с учётными данными и очень длинные фрагменты намеренно отсекаются.
    pub fn capture_clipboard(
        &self,
        content: &str,
        source_app: &str,
    ) -> Result<Option<i64>, DbError> {
        let content = content.trim();
        if source_app.trim().is_empty()
            || source_app.contains(['\\', '/', ':'])
            || source_app.chars().count() > 260
        {
            return Ok(None);
        }
        if content.is_empty() || content.chars().count() > 8192 {
            return Ok(None);
        }
        if content.lines().any(|line| {
            let lower = line.to_lowercase();
            [
                "password=",
                "passwd=",
                "secret=",
                "api_key=",
                "token=",
                "bearer ",
                "-----begin ",
            ]
            .iter()
            .any(|needle| lower.contains(needle))
        }) {
            return Ok(None);
        }
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO clipboard_history_settings(singleton) VALUES (1)",
                [],
            )?;
            let (enabled, retention, max_items): (i64, u32, u32) = conn.query_row(
                "SELECT enabled, retention_days, max_items FROM clipboard_history_settings WHERE singleton = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            if enabled == 0 {
                return Ok(None);
            }
            let source_app = source_app.trim().to_lowercase();
            let excluded: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM clipboard_exclusions WHERE executable = ?1)",
                [&source_app],
                |row| row.get(0),
            )?;
            if excluded {
                return Ok(None);
            }
            let now = now_millis();
            let mut hasher = sha2::Sha256::new();
            use sha2::Digest as _;
            hasher.update(content.as_bytes());
            let content_hash = format!("{:x}", hasher.finalize());
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO clipboard_history(content, content_hash, captured_ms, source_app)
                 VALUES (?1, ?2, ?3, ?4)",
                params![content, content_hash, now, source_app],
            )?;
            if inserted == 0 {
                return Ok(None);
            }
            let id = conn.last_insert_rowid();
            conn.execute(
                "DELETE FROM clipboard_history
                 WHERE pinned = 0 AND captured_ms < ?1",
                [now - i64::from(retention) * 86_400_000],
            )?;
            conn.execute(
                "DELETE FROM clipboard_history
                 WHERE pinned = 0 AND id NOT IN (
                   SELECT id FROM clipboard_history ORDER BY captured_ms DESC LIMIT ?1
                 )",
                [i64::from(max_items)],
            )?;
            Ok(Some(id))
        })
    }

    /// Полнотекстовый поиск по истории буфера.
    pub fn search_clipboard(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipboardItem>, DbError> {
        let terms = query
            .split_whitespace()
            .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
            .collect::<Vec<_>>();
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let query = terms.join(" ");
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT c.id, c.content, c.pinned, c.captured_ms, c.source_app
                 FROM clipboard_history_fts f
                 JOIN clipboard_history c ON c.id = f.rowid
                 WHERE clipboard_history_fts MATCH ?1
                 ORDER BY c.pinned DESC, bm25(clipboard_history_fts), c.captured_ms DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![query, limit.clamp(1, 200) as i64], |row| {
                Ok(ClipboardItem {
                    id: row.get(0)?,
                    content: row.get(1)?,
                    pinned: row.get::<_, i64>(2)? != 0,
                    captured_ms: row.get(3)?,
                    source_app: row.get(4)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Закрепить или открепить фрагмент.
    pub fn set_clipboard_pinned(&self, id: i64, pinned: bool) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE clipboard_history SET pinned = ?1 WHERE id = ?2",
                params![if pinned { 1_i64 } else { 0_i64 }, id],
            )
            .map(|changed| changed > 0)
            .map_err(DbError::from)
        })
    }

    /// Удалить один фрагмент.
    pub fn forget_clipboard_item(&self, id: i64) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM clipboard_history WHERE id = ?1", [id])
                .map(|changed| changed > 0)
                .map_err(DbError::from)
        })
    }

    /// Полностью очистить историю буфера.
    pub fn clear_clipboard_history(&self) -> Result<usize, DbError> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM clipboard_history", [])
                .map_err(DbError::from)
        })
    }

    /// Включить фоновый захват и задать интервал опроса.
    pub fn set_clipboard_auto_capture(&self, enabled: bool, poll_ms: u32) -> Result<u32, DbError> {
        let poll_ms = poll_ms.clamp(500, 10_000);
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO clipboard_auto_capture_settings(singleton, enabled, poll_ms) VALUES (1, 0, 1500)",
                [],
            )?;
            conn.execute(
                "UPDATE clipboard_auto_capture_settings SET enabled = ?1, poll_ms = ?2 WHERE singleton = 1",
                params![if enabled { 1_i64 } else { 0_i64 }, poll_ms],
            )?;
            Ok(poll_ms)
        })
    }

    /// Состояние фонового захвата: включён ли и с каким интервалом.
    pub fn clipboard_auto_capture(&self) -> Result<(bool, u32), DbError> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO clipboard_auto_capture_settings(singleton, enabled, poll_ms) VALUES (1, 0, 1500)",
                [],
            )?;
            conn.query_row(
                "SELECT enabled, poll_ms FROM clipboard_auto_capture_settings WHERE singleton = 1",
                [],
                |row| Ok((row.get::<_, i64>(0)? != 0, row.get(1)?)),
            ).map_err(DbError::from)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_is_opt_in_deduplicated_and_searchable() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db
            .capture_clipboard("hello world", "editor")
            .unwrap()
            .is_none());
        db.set_clipboard_enabled(true).unwrap();
        let id = db
            .capture_clipboard("hello world", "editor")
            .unwrap()
            .unwrap();
        assert!(db
            .capture_clipboard("hello world", "editor")
            .unwrap()
            .is_none());
        assert_eq!(db.search_clipboard("hello", 10).unwrap()[0].id, id);
    }

    #[test]
    fn secret_looking_text_is_never_saved_and_disable_clears_unpinned() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.set_clipboard_enabled(true).unwrap();
        assert!(db
            .capture_clipboard("api_key=abcdef", "editor")
            .unwrap()
            .is_none());
        let id = db
            .capture_clipboard("public snippet", "editor")
            .unwrap()
            .unwrap();
        assert!(db.set_clipboard_pinned(id, true).unwrap());
        db.set_clipboard_enabled(false).unwrap();
        assert_eq!(db.search_clipboard("public", 10).unwrap().len(), 1);
        assert_eq!(db.clear_clipboard_history().unwrap(), 1);
    }
}
