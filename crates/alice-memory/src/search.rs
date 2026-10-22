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

    /// Сравнение FTS5 с полным LIKE-сканом на одной базе (Этап 11).
    /// Ручной замер, поэтому тест игнорируется по умолчанию:
    /// `cargo test -p alice-memory search_benchmark -- --ignored --nocapture`.
    #[test]
    #[ignore = "ручной замер производительности"]
    fn search_benchmark_fts_vs_scan() {
        use std::time::Instant;

        const ENTRIES: usize = 5000;
        const ITERATIONS: usize = 100;
        let db = MemoryDb::open_in_memory().unwrap();
        let words = ["заметка", "встреча", "проект", "отчёт", "письмо"];
        for index in 0..ENTRIES {
            let word = words[index % words.len()];
            let value = if index + 1 == ENTRIES {
                format!("уникум номер {index}")
            } else {
                format!("{word} номер {index}")
            };
            db.remember(
                CATEGORY_PREFERENCES,
                &format!("key{index}"),
                &value,
                "bench",
            )
            .unwrap();
        }

        // Редкое слово в самой последней записи: LIKE-скан обязан прочитать
        // всю таблицу, иначе замер сравнивает разные объёмы работы.
        let query = "уникум";
        let fts_ids: Vec<i64> = db
            .search(query, 10)
            .unwrap()
            .into_iter()
            .map(|entry| entry.id)
            .collect();
        assert!(!fts_ids.is_empty());

        let scan_ids = || -> Vec<i64> {
            db.with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT id FROM memory_entries
                     WHERE disabled = 0
                       AND (key LIKE '%' || ?1 || '%' OR value LIKE '%' || ?1 || '%')
                     LIMIT 10",
                )?;
                let rows = stmt.query_map([query], |row| row.get::<_, i64>(0))?;
                let mut ids = Vec::new();
                for row in rows {
                    ids.push(row?);
                }
                Ok(ids)
            })
            .unwrap()
        };

        let mut fts_times = Vec::with_capacity(ITERATIONS);
        let mut scan_times = Vec::with_capacity(ITERATIONS);
        for _ in 0..ITERATIONS {
            let started = Instant::now();
            let ids = db.search(query, 10).unwrap();
            fts_times.push(started.elapsed());
            assert!(!ids.is_empty());

            let started = Instant::now();
            let ids = scan_ids();
            scan_times.push(started.elapsed());
            assert!(!ids.is_empty());
        }

        let report = |mut times: Vec<std::time::Duration>| {
            times.sort();
            let median = times[times.len() / 2].as_secs_f64() * 1000.0;
            let p95 = times[times.len() * 95 / 100].as_secs_f64() * 1000.0;
            (median, p95)
        };
        let (fts_median, fts_p95) = report(fts_times);
        let (scan_median, scan_p95) = report(scan_times);
        let mut fts_sorted = fts_ids.clone();
        let mut scan_sorted = scan_ids();
        fts_sorted.sort_unstable();
        scan_sorted.sort_unstable();
        // Качество не должно меняться: оба пути обязаны вернуть те же записи.
        assert_eq!(fts_sorted, scan_sorted, "FTS и LIKE вернули разные записи");

        println!("=== search benchmark: {ENTRIES} записей, {ITERATIONS} итераций ===");
        println!("FTS5: медиана {fts_median:.3} мс, p95 {fts_p95:.3} мс");
        println!("LIKE-скан: медиана {scan_median:.3} мс, p95 {scan_p95:.3} мс");
        println!(
            "ускорение по медиане: {:.1}x; результаты совпадают: {}",
            scan_median / fts_median,
            fts_sorted == scan_sorted
        );
    }
}
