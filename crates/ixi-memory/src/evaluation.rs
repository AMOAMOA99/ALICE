//! Оценка улучшений правил (Шаг 8.6 спеки).
//!
//! Для каждой новой версии адаптивного правила прогоняются контрольные
//! примеры: измеряется точность, число ложных срабатываний и ненужных
//! уточнений, результат сравнивается с предыдущей версией. Если качество
//! ухудшилось, предыдущая версия возвращается автоматически.

use rusqlite::OptionalExtension;

use crate::corrections::CLARIFY_MARKER;
use crate::db::{now_millis, DbError, MemoryDb};

/// Контрольный пример: вход и ожидаемый результат.
///
/// Ожидание [`CLARIFY_MARKER`] означает, что правильным поведением
/// считается уточняющий вопрос.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlCase {
    /// Входная строка.
    pub input: String,
    /// Ожидаемый результат.
    pub expected: String,
}

impl ControlCase {
    /// Создать контрольный пример.
    pub fn new(input: impl Into<String>, expected: impl Into<String>) -> Self {
        Self {
            input: input.into(),
            expected: expected.into(),
        }
    }
}

/// Метрики версии правила на контрольных примерах.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Evaluation {
    /// Имя правила.
    pub rule_name: String,
    /// Версия.
    pub version: i64,
    /// Всего примеров.
    pub total: i64,
    /// Совпало с ожиданием.
    pub correct: i64,
    /// Ложные срабатывания (правило изменило то, что менять не следовало).
    pub false_positives: i64,
    /// Ненужные уточнения (уточнение там, где ожидался конкретный ответ).
    pub needless_clarifications: i64,
    /// Точность (0.0..1.0).
    pub accuracy: f64,
}

impl Evaluation {
    /// Суммарная «цена» ошибок (меньше — лучше).
    pub fn error_cost(&self) -> i64 {
        self.false_positives + self.needless_clarifications
    }
}

/// Сравнение двух версий правила.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionComparison {
    /// Имя правила.
    pub rule_name: String,
    /// Новая версия.
    pub new_version: i64,
    /// Предыдущая версия (если есть).
    pub previous_version: Option<i64>,
    /// Метрики новой версии.
    pub new: Evaluation,
    /// Метрики предыдущей версии.
    pub previous: Option<Evaluation>,
    /// Ухудшилось ли качество относительно предыдущей версии.
    pub worse: bool,
}

/// Итог оценки активной версии с возможным откатом.
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackOutcome {
    /// Был ли выполнен откат.
    pub rolled_back: bool,
    /// Активная версия после оценки.
    pub active_version: i64,
    /// Сравнение версий.
    pub comparison: VersionComparison,
}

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

fn apply(pattern: &str, replacement: &str, input: &str) -> String {
    if pattern.is_empty() {
        input.to_string()
    } else {
        input.replace(pattern, replacement)
    }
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
        let mut correct = 0i64;
        let mut false_positives = 0i64;
        let mut needless_clarifications = 0i64;
        for case in cases {
            let actual = apply(&pattern, &replacement, &case.input);
            if actual == case.expected {
                correct += 1;
            }
            // Ложное срабатывание: правило изменило вход, хотя менять не следовало.
            if actual != case.input && case.expected == case.input {
                false_positives += 1;
            }
            // Ненужное уточнение: правило/система попросила уточнить,
            // а ожидался конкретный результат.
            if actual == CLARIFY_MARKER && case.expected != CLARIFY_MARKER {
                needless_clarifications += 1;
            }
        }
        let total = cases.len() as i64;
        let accuracy = if total == 0 {
            0.0
        } else {
            correct as f64 / total as f64
        };
        let evaluation = Evaluation {
            rule_name: name.to_string(),
            version,
            total,
            correct,
            false_positives,
            needless_clarifications,
            accuracy,
        };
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
        let worse = new.accuracy < previous.accuracy
            || (new.accuracy == previous.accuracy && new.error_cost() > previous.error_cost());
        Ok(VersionComparison {
            rule_name: name.to_string(),
            new_version,
            previous_version: Some(previous_version),
            new,
            previous: Some(previous),
            worse,
        })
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
