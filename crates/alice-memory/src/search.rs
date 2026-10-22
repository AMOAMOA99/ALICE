//! Полнотекстовый поиск по памяти (FTS5, Этап 9).
//!
//! Индекс `memory_fts` синхронизируется триггерами со схемой v3, поэтому
//! поиск видит текущие значения без ручной переиндексации. Пустой запрос
//! возвращает пустой список, а не всю базу.

use crate::db::{DbError, MemoryDb};
use crate::long_term::MemoryEntry;

/// Собрать безопасный FTS5-запрос: каждое слово — префикс в кавычках.
fn fts_query(query: &str) -> Option<String> {
    let terms: Vec<String> = query
        .split_whitespace()
        .filter(|term| !term.is_empty())
        .map(|term| format!("\"{}\"*", term.replace('"', "\"\"")))
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

impl MemoryDb {
    /// Найти активные записи по словам запроса (FTS5, ранг bm25).
    ///
    /// # Errors
    /// Ошибка SQLite или некорректный запрос.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<MemoryEntry>, DbError> {
        let Some(match_query) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let limit = limit.clamp(1, 100) as i64;
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT e.id, e.domain, e.key, e.value, e.source,
                        e.created_at_ms, e.updated_at_ms, e.disabled
                 FROM memory_fts
                 JOIN memory_entries e ON e.id = memory_fts.rowid
                 WHERE memory_fts MATCH ?1 AND e.disabled = 0
                 ORDER BY bm25(memory_fts)
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![match_query, limit], |row| {
                Ok(MemoryEntry {
                    id: row.get(0)?,
                    category: row.get(1)?,
                    key: row.get(2)?,
                    value: row.get(3)?,
                    source: row.get(4)?,
                    created_at_ms: row.get(5)?,
                    updated_at_ms: row.get(6)?,
                    disabled: row.get(7)?,
                })
            })?;
            let mut entries = Vec::new();
            for row in rows {
                entries.push(row?);
            }
            Ok(entries)
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::long_term::CATEGORY_PREFERENCES;

    #[test]
    fn search_follows_inserts_updates_and_deletes() {
        let db = MemoryDb::open_in_memory().unwrap();
        let id = db
            .remember(CATEGORY_PREFERENCES, "theme", "dark mode", "user")
            .unwrap();
        assert_eq!(db.search("dark", 10).unwrap().len(), 1);
        assert!(db.search("light", 10).unwrap().is_empty());

        db.update_entry(id, "light mode", "user").unwrap();
        assert!(db.search("dark", 10).unwrap().is_empty());
        assert_eq!(db.search("light", 10).unwrap().len(), 1);

        db.forget_entry(id).unwrap();
        assert!(db.search("light", 10).unwrap().is_empty());
        assert!(db.search("   ", 10).unwrap().is_empty());
    }
}
