//! Хранилище опыта (Фаза 4).
//!
//! SQL остаётся в `ixi-memory`: база — его дело. Домен опыта — в
//! `ixi-learning`, и хранилище только считает повторы.

use crate::db::MemoryDb;
use ixi_learning::experience::{ExperienceRecord, ExperienceStats, KindCount};

fn record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExperienceRecord> {
    Ok(ExperienceRecord {
        id: row.get(0)?,
        kind: row.get(1)?,
        key: row.get(2)?,
        summary: row.get(3)?,
        count: row.get(4)?,
        first_seen_ms: row.get(5)?,
        last_seen_ms: row.get(6)?,
    })
}

impl MemoryDb {
    /// Зафиксировать наблюдение опыта.
    ///
    /// Если паттерн `(kind, key)` уже встречался — увеличивается счётчик и
    /// обновляется `last_seen_ms`, иначе создаётся новая запись. `key` должен
    /// быть нормализованным отпечатком паттерна, `summary` — понятным текстом.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn record_experience(
        &self,
        kind: &str,
        key: &str,
        summary: &str,
    ) -> Result<ExperienceRecord, crate::db::DbError> {
        let kind = kind.trim();
        let key = key.trim();
        let summary = summary.trim();
        if kind.is_empty() || key.is_empty() {
            return Err(crate::db::DbError::Logic(
                "опыт требует непустые kind и key".to_string(),
            ));
        }
        let now = crate::db::now_millis();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO learning_experience
                    (kind, key, summary, count, first_seen_ms, last_seen_ms)
                 VALUES (?1, ?2, ?3, 1, ?4, ?4)
                 ON CONFLICT(kind, key) DO UPDATE SET
                    count = count + 1,
                    last_seen_ms = excluded.last_seen_ms,
                    summary = excluded.summary",
                rusqlite::params![kind, key, summary, now],
            )?;
            conn.query_row(
                "SELECT id, kind, key, summary, count, first_seen_ms, last_seen_ms
                 FROM learning_experience WHERE kind = ?1 AND key = ?2",
                rusqlite::params![kind, key],
                record_from_row,
            )
            .map_err(crate::db::DbError::from)
        })
    }

    /// Самые частые паттерны опыта.
    ///
    /// Возвращает `limit` записей (по умолчанию 50), отсортированных по убыванию
    /// счётчика повторений.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn experience_summary(
        &self,
        limit: usize,
    ) -> Result<Vec<ExperienceRecord>, crate::db::DbError> {
        let limit = limit.clamp(1, 200);
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, kind, key, summary, count, first_seen_ms, last_seen_ms
                 FROM learning_experience
                 ORDER BY count DESC, last_seen_ms DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit as i64], record_from_row)?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(crate::db::DbError::from)
        })
    }

    /// Сводка по опыту: итого и разбивка по классам.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn experience_stats(&self) -> Result<ExperienceStats, crate::db::DbError> {
        self.with_conn(|conn| {
            let total_patterns: i64 =
                conn.query_row("SELECT COUNT(*) FROM learning_experience", [], |row| {
                    row.get(0)
                })?;
            let total_observations: i64 = conn.query_row(
                "SELECT COALESCE(SUM(count), 0) FROM learning_experience",
                [],
                |row| row.get(0),
            )?;
            let mut stmt = conn.prepare(
                "SELECT kind, COUNT(*) AS patterns, COALESCE(SUM(count), 0) AS observations
                 FROM learning_experience
                 GROUP BY kind ORDER BY observations DESC",
            )?;
            let by_kind: Vec<KindCount> = stmt
                .query_map([], |row| {
                    Ok(KindCount {
                        kind: row.get(0)?,
                        patterns: row.get(1)?,
                        observations: row.get(2)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(ExperienceStats {
                total_observations,
                total_patterns,
                by_kind,
            })
        })
    }

    /// Перенести повторяющиеся задачи из истории в опыт.
    ///
    /// Читает последние `limit` записей `task_history` и записывает те, чьи
    /// `summary` встречаются больше одного раза, как паттерны опыта
    /// (kind = `task`). Это «планировщик простоя»: когда система простаивает,
    /// она оглядывается на то, что делала часто, и накапливает это в опыте.
    /// Возвращает число записанных (обновлённых) паттернов.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn learn_from_task_history(&self, limit: usize) -> Result<usize, crate::db::DbError> {
        let tasks = self.task_history(limit.clamp(1, 500))?;
        let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        for task in &tasks {
            let summary = task.summary.trim();
            if !summary.is_empty() {
                *counts.entry(summary.to_string()).or_insert(0) += 1;
            }
        }
        let mut written = 0;
        for (summary, count) in counts {
            if count >= 2 {
                self.record_experience("task", &summary, &summary)?;
                written += 1;
            }
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use crate::db::MemoryDb;

    #[test]
    fn repeated_patterns_are_deduplicated_and_counted() {
        let db = MemoryDb::open_in_memory().unwrap();
        let first = db
            .record_experience("task", "open-browser-search", "открыть браузер и искать")
            .unwrap();
        assert_eq!(first.count, 1);
        assert_eq!(first.first_seen_ms, first.last_seen_ms);

        let second = db
            .record_experience("task", "open-browser-search", "открыть браузер и искать")
            .unwrap();
        assert_eq!(second.count, 2);
        assert_eq!(second.id, first.id, "дедупликация по (kind, key)");

        let other = db
            .record_experience("error", "timeout", "тайм-аут сети")
            .unwrap();
        assert_eq!(other.count, 1);

        let summary = db.experience_summary(50).unwrap();
        assert_eq!(summary.len(), 2);
        assert_eq!(summary[0].key, "open-browser-search");
        assert_eq!(summary[0].count, 2);

        let stats = db.experience_stats().unwrap();
        assert_eq!(stats.total_patterns, 2);
        assert_eq!(stats.total_observations, 3);
        assert_eq!(stats.by_kind.len(), 2);
    }

    #[test]
    fn repeated_tasks_are_learnt_from_history() {
        let db = MemoryDb::open_in_memory().unwrap();
        // История задач: одна повторена дважды, другая — один раз.
        db.record_task("t1", "user", "открыть почту", "completed")
            .unwrap();
        db.record_task("t2", "user", "открыть почту", "completed")
            .unwrap();
        db.record_task("t3", "user", "почистить диск", "completed")
            .unwrap();

        let written = db.learn_from_task_history(100).unwrap();
        assert_eq!(written, 1, "записана только повторяющаяся задача");

        let summary = db.experience_summary(50).unwrap();
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0].kind, "task");
        assert!(summary[0].summary.contains("почту"));
        assert!(summary[0].count >= 1);
    }

    #[test]
    fn no_repeats_means_nothing_learnt() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_task("t1", "user", "один раз", "completed")
            .unwrap();
        db.record_task("t2", "user", "другой раз", "completed")
            .unwrap();
        assert_eq!(db.learn_from_task_history(100).unwrap(), 0);
        assert_eq!(db.experience_stats().unwrap().total_patterns, 0);
    }

    #[test]
    fn empty_kind_or_key_is_rejected() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db.record_experience("", "key", "описание").is_err());
        assert!(db.record_experience("task", "", "описание").is_err());
    }

    #[test]
    fn summary_is_limited() {
        let db = MemoryDb::open_in_memory().unwrap();
        for i in 0..5 {
            db.record_experience("task", &format!("k{i}"), "описание")
                .unwrap();
        }
        assert_eq!(db.experience_summary(2).unwrap().len(), 2);
        assert_eq!(db.experience_summary(100).unwrap().len(), 5);
    }
}
