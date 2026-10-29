//! Хранилище отзывов (фаза 6).
//!
//! SQL остаётся здесь; что значит «так» и «не так» — в
//! `ixi_learning::feedback`. Хранилище только пишет и читает.

use crate::db::{now_millis, DbError, MemoryDb};
use ixi_learning::feedback::{Feedback, Verdict};

fn feedback_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Feedback> {
    let written: String = row.get(1)?;
    // Неизвестная оценка — ошибка, а не «по умолчанию неверно»: значение
    // пришло из базы, и если оно не разбирается, значит база писалась не этой
    // сборкой. Молчаливая подстановка выдала бы чужое решение за оценку
    // человека.
    let verdict = Verdict::parse(&written).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            1,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("неизвестная оценка: {written}"),
            )),
        )
    })?;
    Ok(Feedback {
        chain_id: row.get(0)?,
        verdict,
        comment: row.get(2)?,
        at_ms: row.get(3)?,
    })
}

impl MemoryDb {
    /// Записать отзыв на цепочку.
    ///
    /// Одна оценка на цепочку: человек может передумать, и тогда текущей
    /// становится новая. Поэтому `INSERT ... ON CONFLICT` по `chain_id`, а не
    /// новая строка — иначе «сколько раз хвалили» считалось бы по числу
    /// нажатий, а не по числу оценённых ответов.
    ///
    /// # Errors
    /// Пустая цепочка или ошибка SQLite.
    pub fn record_feedback(
        &self,
        chain_id: &str,
        verdict: Verdict,
        comment: &str,
    ) -> Result<Feedback, DbError> {
        let chain_id = chain_id.trim();
        if chain_id.is_empty() {
            return Err(DbError::Logic(
                "отзыв требует цепочку: без неё непонятно, что оценили".to_string(),
            ));
        }
        let at_ms = now_millis();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO feedback (chain_id, verdict, comment, at_ms)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(chain_id) DO UPDATE SET
                    verdict = excluded.verdict,
                    comment = excluded.comment,
                    at_ms = excluded.at_ms",
                rusqlite::params![chain_id, verdict.as_str(), comment.trim(), at_ms],
            )?;
            Ok(Feedback {
                chain_id: chain_id.to_string(),
                verdict,
                comment: comment.trim().to_string(),
                at_ms,
            })
        })
    }

    /// Отзыв по цепочке, если он есть.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn feedback_for(&self, chain_id: &str) -> Result<Option<Feedback>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT chain_id, verdict, comment, at_ms FROM feedback WHERE chain_id = ?1",
            )?;
            let mut rows = stmt.query([chain_id])?;
            match rows.next()? {
                Some(row) => Ok(Some(feedback_from_row(row)?)),
                None => Ok(None),
            }
        })
    }

    /// Последние отзывы, свежие сверху.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn feedback_recent(&self, limit: usize) -> Result<Vec<Feedback>, DbError> {
        let limit = limit.clamp(1, 200);
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT chain_id, verdict, comment, at_ms FROM feedback
                 ORDER BY at_ms DESC, chain_id LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit as i64], feedback_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Сколько оценок каждого вида.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn feedback_counts(&self) -> Result<(i64, i64), DbError> {
        self.with_conn(|conn| {
            let up: i64 = conn.query_row(
                "SELECT COUNT(*) FROM feedback WHERE verdict = 'up'",
                [],
                |row| row.get(0),
            )?;
            let down: i64 = conn.query_row(
                "SELECT COUNT(*) FROM feedback WHERE verdict = 'down'",
                [],
                |row| row.get(0),
            )?;
            Ok((up, down))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Передумать можно: текущая оценка — последняя.
    ///
    /// Иначе «сколько раз хвалили» считалось бы по нажатиям, а не по
    /// оценённым ответам, и один и тот же ответ мог бы одновременно быть
    /// верным и неверным.
    #[test]
    fn a_second_verdict_replaces_the_first() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_feedback("c-1", Verdict::Down, "не то окно")
            .unwrap();
        let again = db.record_feedback("c-1", Verdict::Up, "").unwrap();
        assert_eq!(again.verdict, Verdict::Up);
        assert_eq!(again.comment, "");

        assert_eq!(
            db.feedback_for("c-1").unwrap().unwrap().verdict,
            Verdict::Up
        );
        assert_eq!(
            db.feedback_recent(10).unwrap().len(),
            1,
            "одна цепочка — одна оценка"
        );
        assert_eq!(db.feedback_counts().unwrap(), (1, 0));
    }

    /// Отзыв без цепочки — не отзыв.
    #[test]
    fn feedback_needs_a_chain() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db.record_feedback("", Verdict::Up, "").is_err());
        assert!(db.record_feedback("   ", Verdict::Up, "").is_err());
        assert!(db.feedback_for("нет такой").unwrap().is_none());
    }

    /// Оценки разных цепочек не смешиваются.
    #[test]
    fn verdicts_are_counted_per_chain() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_feedback("c-1", Verdict::Up, "").unwrap();
        db.record_feedback("c-2", Verdict::Down, "мимо").unwrap();
        assert_eq!(db.feedback_counts().unwrap(), (1, 1));
        assert_eq!(db.feedback_recent(1).unwrap().len(), 1);
    }
}
