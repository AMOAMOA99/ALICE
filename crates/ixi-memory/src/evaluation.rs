//! Хранилище оценок правил (Фаза 4).
//!
//! SQL остаётся в `ixi-memory`: база — его дело. Домен оценки — в
//! `ixi-learning`, и хранилище считает метрики его правилами.

use rusqlite::OptionalExtension;

use crate::db::{now_millis, DbError, MemoryDb};
use ixi_learning::evaluation::{ControlCase, Evaluation, RollbackOutcome, VersionComparison};

fn rule_pattern(db: &MemoryDb, name: &str, version: i64) -> Result<(String, String), DbError> {
    let conn = db.lock();
    conn.query_row(
        "SELECT pattern, replacement FROM adaptive_rules WHERE name = ?1 AND version = ?2",
        rusqlite::params![name, version],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()?
    .ok_or_else(|| DbError::Logic(format!("версия {version} правила '{name}' не найдена")))
}

impl MemoryDb {
    /// Оценить конкретную версию правила на контрольных примерах.
    /// Результат сохраняется в базе.
    ///
    /// # Errors
    /// Отсутствующая версия или ошибка SQLite.
    pub fn evaluate_rule_version(
        &self,
        name: &str,
        version: i64,
        cases: &[ControlCase],
    ) -> Result<Evaluation, DbError> {
        let (pattern, replacement) = rule_pattern(self, name, version)?;
        // Считает домен: метрика — это правило оценки, а не форма запроса.
        let evaluation = Evaluation::measure(name, version, &pattern, &replacement, cases);
        {
            let conn = self.lock();
            conn.execute(
                "INSERT INTO rule_evaluations (rule_name, version, total, correct, accuracy, false_positives, needless_clarifications, created_at_ms)\n\
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    evaluation.rule_name,
                    evaluation.version,
                    evaluation.total,
                    evaluation.correct,
                    evaluation.accuracy,
                    evaluation.false_positives,
                    evaluation.needless_clarifications,
                    now_millis()
                ],
            )?;
        }
        Ok(evaluation)
    }

    /// Сравнить новую и предыдущую версии правила на одних примерах.
    ///
    /// Новая версия считается хуже, если её точность ниже, либо точность
    /// равна, но суммарная цена ошибок выше.
    ///
    /// # Errors
    /// Отсутствующие версии или ошибка SQLite.
    pub fn compare_rule_versions(
        &self,
        name: &str,
        new_version: i64,
        previous_version: i64,
        cases: &[ControlCase],
    ) -> Result<VersionComparison, DbError> {
        let new = self.evaluate_rule_version(name, new_version, cases)?;
        let previous = self.evaluate_rule_version(name, previous_version, cases)?;
        // «Хуже» решает домен: равная точность при большем числе ложных
        // срабатываний — ухудшение, которого по одной точности не видно.
        Ok(VersionComparison::compare(new, Some(previous)))
    }

    /// Оценить активную версию правила и при ухудшении качества вернуть
    /// предыдущую версию (Шаг 8.6).
    ///
    /// # Errors
    /// Нет активной версии или ошибка SQLite.
    pub fn evaluate_and_maybe_rollback(
        &self,
        name: &str,
        cases: &[ControlCase],
    ) -> Result<RollbackOutcome, DbError> {
        let active = self
            .active_rule(name)?
            .ok_or_else(|| DbError::Logic(format!("правило '{name}' не активно")))?;
        let previous = self
            .rule_versions(name)?
            .into_iter()
            .rfind(|r| r.version < active.version);

        let Some(previous) = previous else {
            // Сравнивать не с чем — оцениваем как есть.
            let evaluation = self.evaluate_rule_version(name, active.version, cases)?;
            return Ok(RollbackOutcome {
                rolled_back: false,
                active_version: active.version,
                comparison: VersionComparison {
                    rule_name: name.to_string(),
                    new_version: active.version,
                    previous_version: None,
                    new: evaluation,
                    previous: None,
                    worse: false,
                },
            });
        };

        let comparison =
            self.compare_rule_versions(name, active.version, previous.version, cases)?;
        if comparison.worse {
            self.undo_rule(name, active.version)?;
            let after = self
                .active_rule(name)?
                .map(|r| r.version)
                .unwrap_or(previous.version);
            return Ok(RollbackOutcome {
                rolled_back: true,
                active_version: after,
                comparison,
            });
        }
        Ok(RollbackOutcome {
            rolled_back: false,
            active_version: active.version,
            comparison,
        })
    }

    /// Сохранённые оценки версий правила (новые первыми).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn evaluations(&self, name: &str) -> Result<Vec<Evaluation>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT rule_name, version, total, correct, accuracy, false_positives, needless_clarifications\n\
             FROM rule_evaluations WHERE rule_name = ?1 ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([name], |row| {
            Ok(Evaluation {
                rule_name: row.get(0)?,
                version: row.get(1)?,
                total: row.get(2)?,
                correct: row.get(3)?,
                accuracy: row.get(4)?,
                false_positives: row.get(5)?,
                needless_clarifications: row.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use ixi_learning::evaluation::CLARIFY_MARKER;

    fn cases() -> Vec<ControlCase> {
        vec![
            ControlCase::new("открой браузер", "открой firefox"),
            ControlCase::new("закрой окно", "закрой окно"),
            ControlCase::new("браузер быстро", "firefox быстро"),
        ]
    }

    #[test]
    fn evaluation_measures_accuracy_and_errors() {
        let db = MemoryDb::open_in_memory().unwrap();
        let (rule, _) = db.propose_rule("r", "s", "браузер", "firefox").unwrap();
        let ev = db
            .evaluate_rule_version("r", rule.version, &cases())
            .unwrap();
        assert_eq!(ev.total, 3);
        assert_eq!(ev.correct, 3);
        assert_eq!(ev.false_positives, 0);
        assert!((ev.accuracy - 1.0).abs() < f64::EPSILON);

        // Ложное срабатывание: правило меняет то, что менять не следовало.
        let (bad, _) = db.propose_rule("bad", "s", "окно", "дверь").unwrap();
        let ev_bad = db
            .evaluate_rule_version(
                "bad",
                bad.version,
                &[ControlCase::new("закрой окно", "закрой окно")],
            )
            .unwrap();
        assert_eq!(ev_bad.false_positives, 1);
        assert_eq!(ev_bad.correct, 0);
    }

    #[test]
    fn worse_version_is_rolled_back() {
        let db = MemoryDb::open_in_memory().unwrap();
        let (v1, _) = db.propose_rule("r", "s", "браузер", "firefox").unwrap();
        db.activate_rule("r", v1.version).unwrap();
        // Версия 2 ошибочна — ухудшение.
        let (v2, _) = db.propose_rule("r", "s", "браузер", "chrome").unwrap();
        db.activate_rule("r", v2.version).unwrap();

        let outcome = db.evaluate_and_maybe_rollback("r", &cases()).unwrap();
        assert!(outcome.rolled_back);
        assert_eq!(outcome.active_version, 1);
        assert_eq!(db.active_rule("r").unwrap().unwrap().version, 1);
        assert_eq!(
            db.apply_rules("s", "открой браузер").unwrap(),
            "открой firefox"
        );
        // Оценки сохранены.
        assert!(db.evaluations("r").unwrap().len() >= 2);
    }

    #[test]
    fn improvement_is_kept() {
        let db = MemoryDb::open_in_memory().unwrap();
        // Версия 1 ничего полезного не делает, версия 2 — правильная.
        let (v1, _) = db.propose_rule("r", "s", "нет-такого", "x").unwrap();
        db.activate_rule("r", v1.version).unwrap();
        let (v2, _) = db.propose_rule("r", "s", "браузер", "firefox").unwrap();
        db.activate_rule("r", v2.version).unwrap();

        let outcome = db.evaluate_and_maybe_rollback("r", &cases()).unwrap();
        assert!(!outcome.rolled_back);
        assert_eq!(outcome.active_version, 2);
        assert!(!outcome.comparison.worse);
    }

    #[test]
    fn needless_clarification_counted() {
        let db = MemoryDb::open_in_memory().unwrap();
        let (rule, _) = db
            .propose_rule("ask", "s", "погода", CLARIFY_MARKER)
            .unwrap();
        let ev = db
            .evaluate_rule_version(
                "ask",
                rule.version,
                &[ControlCase::new("погода", "погода ясная")],
            )
            .unwrap();
        assert_eq!(ev.needless_clarifications, 1);
    }
}
