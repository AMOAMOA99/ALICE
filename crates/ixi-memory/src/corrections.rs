//! Обучение на исправлениях (Шаг 8.4 спеки).
//!
//! Цикл из семи шагов:
//! 1. зафиксировать исправление пользователя;
//! 2. определить область действия;
//! 3. проверить конфликты с действующими правилами;
//! 4. предложить правило (без активации);
//! 5. активировать после разрешения конфликтов;
//! 6. проверить поведение на примерах;
//! 7. при необходимости отменить.
//!
//! Правила версионируются: старые версии не удаляются, что позволяет
//! откатиться и сравнить качество (Шаг 8.6).

use rusqlite::{OptionalExtension, Row};

use crate::db::{now_millis, DbError, Domain, MemoryDb};

/// Маркер «требуется уточнение» — из домена оценки правил.
///
/// Один на оба крейта: две копии строки разошлись бы молча, и оценка
/// перестала бы узнавать уточнение.
pub use ixi_learning::evaluation::CLARIFY_MARKER;

/// Состояние исправления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CorrectionStatus {
    /// Зафиксировано, правило ещё не предложено.
    Proposed,
    /// Правило активно.
    Active,
    /// Отклонено пользователем.
    Rejected,
    /// Отменено (действие правила отозвано).
    Undone,
}

impl CorrectionStatus {
    /// Строковое представление для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Proposed => "proposed",
            Self::Active => "active",
            Self::Rejected => "rejected",
            Self::Undone => "undone",
        }
    }

    /// Разбор строкового представления.
    pub fn parse(s: &str) -> Result<Self, DbError> {
        match s.trim().to_ascii_lowercase().as_str() {
            "proposed" => Ok(Self::Proposed),
            "active" => Ok(Self::Active),
            "rejected" => Ok(Self::Rejected),
            "undone" => Ok(Self::Undone),
            other => Err(DbError::Logic(format!(
                "неизвестное состояние исправления '{other}'"
            ))),
        }
    }
}

/// Зафиксированное исправление пользователя.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Correction {
    /// Идентификатор.
    pub id: i64,
    /// Задача, в которой возникло исправление.
    pub task_id: Option<String>,
    /// Что было сделано/сказано.
    pub original: String,
    /// Как надо было.
    pub corrected: String,
    /// Область действия правила (например `tools.start_app`).
    pub scope: String,
    /// Состояние.
    pub status: String,
    /// Время (мс Unix).
    pub created_at_ms: i64,
}

/// Версия адаптивного правила.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AdaptiveRule {
    /// Идентификатор.
    pub id: i64,
    /// Имя правила (стабильное между версиями).
    pub name: String,
    /// Номер версии (1, 2, ...).
    pub version: i64,
    /// Область действия.
    pub scope: String,
    /// Образец (что заменяем).
    pub pattern: String,
    /// Замена (на что заменяем).
    pub replacement: String,
    /// Активна ли версия.
    pub active: bool,
    /// Время создания версии (мс Unix).
    pub created_at_ms: i64,
}

/// Конфликт предлагаемого правила с действующим.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleConflict {
    /// Имя конфликтующего действующего правила.
    pub rule_name: String,
    /// Версия конфликтующего правила.
    pub version: i64,
    /// Область.
    pub scope: String,
    /// Образец.
    pub pattern: String,
    /// Замена действующего правила (отличается от новой).
    pub replacement: String,
}

/// Результат проверки поведения правила на примерах.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleTestOutcome {
    /// Имя правила.
    pub name: String,
    /// Проверенная версия.
    pub version: i64,
    /// Число примеров.
    pub cases: usize,
    /// Сколько примеров затронуто правилом.
    pub matched: usize,
    /// Выходные значения по каждому примеру.
    pub outputs: Vec<String>,
}

fn correction_from_row(row: &Row<'_>) -> rusqlite::Result<Correction> {
    Ok(Correction {
        id: row.get("id")?,
        task_id: row.get("task_id")?,
        original: row.get("original")?,
        corrected: row.get("corrected")?,
        scope: row.get("scope")?,
        status: row.get("status")?,
        created_at_ms: row.get("created_at_ms")?,
    })
}

fn rule_from_row(row: &Row<'_>) -> rusqlite::Result<AdaptiveRule> {
    Ok(AdaptiveRule {
        id: row.get("id")?,
        name: row.get("name")?,
        version: row.get("version")?,
        scope: row.get("scope")?,
        pattern: row.get("pattern")?,
        replacement: row.get("replacement")?,
        active: row.get::<_, i64>("active")? != 0,
        created_at_ms: row.get("created_at_ms")?,
    })
}

impl MemoryDb {
    /// Имена всех версионированных правил.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn rule_names(&self) -> Result<Vec<String>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare("SELECT DISTINCT name FROM adaptive_rules ORDER BY name")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        Ok(names)
    }

    /// Шаг 8.4.1: зафиксировать исправление с областью действия.
    ///
    /// # Errors
    /// Ошибки SQLite или отключённая категория правил.
    pub fn record_correction(
        &self,
        task_id: Option<&str>,
        original: &str,
        corrected: &str,
        scope: &str,
    ) -> Result<Correction, DbError> {
        self.ensure_domain_enabled(Domain::Rules)?;
        if scope.trim().is_empty() {
            return Err(DbError::Logic(
                "область исправления не может быть пустой".into(),
            ));
        }
        let now = now_millis();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO corrections (task_id, original, corrected, scope, status, created_at_ms)\n\
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                task_id,
                original,
                corrected,
                scope.trim(),
                CorrectionStatus::Proposed.as_str(),
                now
            ],
        )?;
        let id = conn.last_insert_rowid();
        conn.query_row(
            "SELECT * FROM corrections WHERE id = ?1",
            [id],
            correction_from_row,
        )
        .map_err(DbError::from)
    }

    /// Список исправлений (все или по области), новые — первыми.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn corrections(&self, scope: Option<&str>) -> Result<Vec<Correction>, DbError> {
        let conn = self.lock();
        let mut out = Vec::new();
        match scope {
            Some(s) => {
                let mut stmt = conn.prepare(
                    "SELECT * FROM corrections WHERE scope = ?1 ORDER BY created_at_ms DESC, id DESC",
                )?;
                let rows = stmt.query_map([s], correction_from_row)?;
                for r in rows {
                    out.push(r?);
                }
            }
            None => {
                let mut stmt =
                    conn.prepare("SELECT * FROM corrections ORDER BY created_at_ms DESC, id DESC")?;
                let rows = stmt.query_map([], correction_from_row)?;
                for r in rows {
                    out.push(r?);
                }
            }
        }
        Ok(out)
    }

    /// Изменить состояние исправления.
    ///
    /// # Errors
    /// Неизвестное состояние или ошибка SQLite.
    pub fn set_correction_status(
        &self,
        id: i64,
        status: CorrectionStatus,
    ) -> Result<bool, DbError> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE corrections SET status = ?1 WHERE id = ?2",
            rusqlite::params![status.as_str(), id],
        )?;
        Ok(n > 0)
    }

    /// Шаг 8.4.3: конфликты предлагаемого правила с действующими.
    ///
    /// Конфликтом считается действующее правило той же области с тем же
    /// образцом, но другой заменой.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn detect_rule_conflicts(
        &self,
        scope: &str,
        pattern: &str,
        replacement: &str,
    ) -> Result<Vec<RuleConflict>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT name, version, scope, pattern, replacement FROM adaptive_rules\n\
             WHERE active = 1 AND scope = ?1 AND pattern = ?2 AND replacement <> ?3\n\
             ORDER BY name",
        )?;
        let rows = stmt.query_map(rusqlite::params![scope, pattern, replacement], |row| {
            Ok(RuleConflict {
                rule_name: row.get(0)?,
                version: row.get(1)?,
                scope: row.get(2)?,
                pattern: row.get(3)?,
                replacement: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Шаг 8.4.4: предложить новую версию правила (не активируя её).
    ///
    /// Возвращает предложенную версию и список конфликтов, которые нужно
    /// разрешить до активации.
    ///
    /// # Errors
    /// Пустой образец/область или ошибка SQLite.
    pub fn propose_rule(
        &self,
        name: &str,
        scope: &str,
        pattern: &str,
        replacement: &str,
    ) -> Result<(AdaptiveRule, Vec<RuleConflict>), DbError> {
        self.ensure_domain_enabled(Domain::Rules)?;
        if name.trim().is_empty() {
            return Err(DbError::Logic("имя правила не может быть пустым".into()));
        }
        if pattern.is_empty() {
            return Err(DbError::Logic(
                "образец правила не может быть пустым".into(),
            ));
        }
        if scope.trim().is_empty() {
            return Err(DbError::Logic(
                "область правила не может быть пустой".into(),
            ));
        }
        let conflicts = self.detect_rule_conflicts(scope, pattern, replacement)?;
        let now = now_millis();
        let conn = self.lock();
        let next: i64 = conn.query_row(
            "SELECT COALESCE(MAX(version), 0) + 1 FROM adaptive_rules WHERE name = ?1",
            [name],
            |row| row.get(0),
        )?;
        conn.execute(
            "INSERT INTO adaptive_rules (name, version, scope, pattern, replacement, active, created_at_ms)\n\
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
            rusqlite::params![name, next, scope.trim(), pattern, replacement, now],
        )?;
        let id = conn.last_insert_rowid();
        let rule = conn.query_row(
            "SELECT * FROM adaptive_rules WHERE id = ?1",
            [id],
            rule_from_row,
        )?;
        Ok((rule, conflicts))
    }

    /// Все версии правила (по возрастанию).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn rule_versions(&self, name: &str) -> Result<Vec<AdaptiveRule>, DbError> {
        let conn = self.lock();
        let mut stmt =
            conn.prepare("SELECT * FROM adaptive_rules WHERE name = ?1 ORDER BY version")?;
        let rows = stmt.query_map([name], rule_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Действующая (активная) версия правила.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn active_rule(&self, name: &str) -> Result<Option<AdaptiveRule>, DbError> {
        let conn = self.lock();
        conn.query_row(
            "SELECT * FROM adaptive_rules WHERE name = ?1 AND active = 1 ORDER BY version DESC LIMIT 1",
            [name],
            rule_from_row,
        )
        .optional()
        .map_err(DbError::from)
    }

    /// Все активные правила области (детерминированный порядок применения:
    /// длинный образец раньше, затем имя).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn active_rules(&self, scope: &str) -> Result<Vec<AdaptiveRule>, DbError> {
        let conn = self.lock();
        let mut stmt = conn.prepare(
            "SELECT * FROM adaptive_rules WHERE active = 1 AND scope = ?1\n\
             ORDER BY LENGTH(pattern) DESC, name, version",
        )?;
        let rows = stmt.query_map([scope], rule_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Шаг 8.4.5: активировать версию правила после разрешения конфликтов.
    ///
    /// Предыдущая активная версия того же правила деактивируется
    /// (её можно вернуть через [`MemoryDb::undo_rule`]). Если остаются
    /// конфликты с другими действующими правилами — ошибка.
    ///
    /// # Errors
    /// Конфликты, отсутствующая версия или ошибка SQLite.
    pub fn activate_rule(&self, name: &str, version: i64) -> Result<AdaptiveRule, DbError> {
        let conn = self.lock();
        let target: Option<AdaptiveRule> = conn
            .query_row(
                "SELECT * FROM adaptive_rules WHERE name = ?1 AND version = ?2",
                rusqlite::params![name, version],
                rule_from_row,
            )
            .optional()?;
        let target = target.ok_or_else(|| {
            DbError::Logic(format!("версия {version} правила '{name}' не найдена"))
        })?;

        // Конфликты с другими правилами (кроме версий того же имени).
        let mut stmt = conn.prepare(
            "SELECT name, version, scope, pattern, replacement FROM adaptive_rules\n\
             WHERE active = 1 AND scope = ?1 AND pattern = ?2 AND replacement <> ?3 AND name <> ?4",
        )?;
        let conflicts: Vec<RuleConflict> = stmt
            .query_map(
                rusqlite::params![target.scope, target.pattern, target.replacement, name],
                |row| {
                    Ok(RuleConflict {
                        rule_name: row.get(0)?,
                        version: row.get(1)?,
                        scope: row.get(2)?,
                        pattern: row.get(3)?,
                        replacement: row.get(4)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !conflicts.is_empty() {
            let list = conflicts
                .iter()
                .map(|c| format!("{}#{} -> '{}'", c.rule_name, c.version, c.replacement))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(DbError::Logic(format!(
                "нельзя активировать правило '{name}': конфликты не разрешены ({list})"
            )));
        }

        conn.execute(
            "UPDATE adaptive_rules SET active = 0 WHERE name = ?1 AND active = 1",
            [name],
        )?;
        conn.execute(
            "UPDATE adaptive_rules SET active = 1 WHERE name = ?1 AND version = ?2",
            rusqlite::params![name, version],
        )?;
        Ok(AdaptiveRule {
            active: true,
            ..target
        })
    }

    /// Деактивировать все версии правила (правило перестаёт применяться).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn deactivate_rule(&self, name: &str) -> Result<bool, DbError> {
        let conn = self.lock();
        let n = conn.execute(
            "UPDATE adaptive_rules SET active = 0 WHERE name = ?1 AND active = 1",
            [name],
        )?;
        Ok(n > 0)
    }

    /// Шаг 8.4.7: отменить версию правила и вернуть предыдущую активную.
    ///
    /// # Errors
    /// Отсутствующая версия или ошибка SQLite.
    pub fn undo_rule(&self, name: &str, version: i64) -> Result<Option<AdaptiveRule>, DbError> {
        let conn = self.lock();
        let exists: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM adaptive_rules WHERE name = ?1 AND version = ?2",
                rusqlite::params![name, version],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(DbError::Logic(format!(
                "версия {version} правила '{name}' не найдена"
            )));
        }
        conn.execute(
            "UPDATE adaptive_rules SET active = 0 WHERE name = ?1 AND version = ?2",
            rusqlite::params![name, version],
        )?;
        // Пытаемся вернуть предшествующую версию.
        let previous: Option<AdaptiveRule> = conn
            .query_row(
                "SELECT * FROM adaptive_rules WHERE name = ?1 AND version < ?2 ORDER BY version DESC LIMIT 1",
                rusqlite::params![name, version],
                rule_from_row,
            )
            .optional()?;
        if let Some(prev) = &previous {
            conn.execute(
                "UPDATE adaptive_rules SET active = 1 WHERE id = ?1",
                [prev.id],
            )?;
        }
        drop(conn);
        match &previous {
            Some(prev) => Ok(self.active_rule(name)?.map(|_| AdaptiveRule {
                active: true,
                ..prev.clone()
            })),
            None => Ok(None),
        }
    }

    /// Применить действующие правила области к одной строке.
    /// Порядок применения детерминирован (см. [`MemoryDb::active_rules`]).
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn apply_rules(&self, scope: &str, input: &str) -> Result<String, DbError> {
        let rules = self.active_rules(scope)?;
        let mut out = input.to_string();
        for rule in rules {
            if !rule.pattern.is_empty() {
                out = out.replace(&rule.pattern, &rule.replacement);
            }
        }
        Ok(out)
    }

    /// Шаг 8.4.6: проверить поведение действующей версии правила.
    ///
    /// # Errors
    /// Нет активной версии или ошибка SQLite.
    pub fn test_rule(&self, name: &str, cases: &[&str]) -> Result<RuleTestOutcome, DbError> {
        let rule = self
            .active_rule(name)?
            .ok_or_else(|| DbError::Logic(format!("правило '{name}' не активно")))?;
        let mut outputs = Vec::with_capacity(cases.len());
        let mut matched = 0usize;
        for case in cases {
            let out = case.replace(&rule.pattern, &rule.replacement);
            if &out != case {
                matched += 1;
            }
            outputs.push(out);
        }
        Ok(RuleTestOutcome {
            name: rule.name,
            version: rule.version,
            cases: cases.len(),
            matched,
            outputs,
        })
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    fn db_with_conflict() -> MemoryDb {
        let db = MemoryDb::open_in_memory().unwrap();
        let (rule, conflicts) = db
            .propose_rule("браузер", "tools.start_app", "браузер", "firefox")
            .unwrap();
        assert!(conflicts.is_empty());
        db.activate_rule("браузер", rule.version).unwrap();
        db
    }

    #[test]
    fn correction_lifecycle() {
        let db = MemoryDb::open_in_memory().unwrap();
        let c = db
            .record_correction(
                Some("task-1"),
                "открой хром",
                "открой firefox",
                "tools.start_app",
            )
            .unwrap();
        assert_eq!(c.status, "proposed");
        assert_eq!(c.scope, "tools.start_app");
        assert!(db.record_correction(None, "x", "y", "  ").is_err());

        let list = db.corrections(Some("tools.start_app")).unwrap();
        assert_eq!(list.len(), 1);
        assert!(db
            .set_correction_status(c.id, CorrectionStatus::Active)
            .unwrap());
        assert_eq!(db.corrections(None).unwrap()[0].status, "active");
    }

    #[test]
    fn conflict_detected_and_activation_blocked() {
        let db = db_with_conflict();
        // Новое правило с тем же образцом, но другой заменой конфликтует.
        let (rule2, conflicts) = db
            .propose_rule("браузер2", "tools.start_app", "браузер", "chrome")
            .unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].rule_name, "браузер");
        // Активация заблокирована до разрешения конфликта.
        assert!(db.activate_rule("браузер2", rule2.version).is_err());
        // Разрешение: деактивируем конфликтующее правило.
        assert!(db.deactivate_rule("браузер").unwrap());
        db.activate_rule("браузер2", rule2.version).unwrap();
        assert_eq!(
            db.apply_rules("tools.start_app", "браузер").unwrap(),
            "chrome"
        );
    }

    #[test]
    fn versioning_activation_and_undo() {
        let db = MemoryDb::open_in_memory().unwrap();
        let (v1, _) = db.propose_rule("r", "scope", "a", "b").unwrap();
        db.activate_rule("r", v1.version).unwrap();
        assert_eq!(db.apply_rules("scope", "aaa").unwrap(), "bbb");

        // Та же замена — конфликта нет, новая версия заменяет старую.
        let (v2, conflicts) = db.propose_rule("r", "scope", "a", "c").unwrap();
        assert_eq!(conflicts.len(), 1, "та же область и образец, иная замена");
        db.deactivate_rule("r").unwrap();
        db.activate_rule("r", v2.version).unwrap();
        assert_eq!(db.active_rule("r").unwrap().unwrap().version, 2);
        assert_eq!(db.apply_rules("scope", "aaa").unwrap(), "ccc");

        // Отмена возвращает предыдущую версию.
        db.undo_rule("r", v2.version).unwrap();
        assert_eq!(db.active_rule("r").unwrap().unwrap().version, 1);
        assert_eq!(db.apply_rules("scope", "aaa").unwrap(), "bbb");
        assert_eq!(db.rule_versions("r").unwrap().len(), 2);
    }

    #[test]
    fn behavior_test_reports_matches() {
        let db = MemoryDb::open_in_memory().unwrap();
        let (rule, _) = db.propose_rule("r", "scope", "абв", "где").unwrap();
        db.activate_rule("r", rule.version).unwrap();
        let outcome = db.test_rule("r", &["абв", "xабвx", "нет"]).unwrap();
        assert_eq!(outcome.cases, 3);
        assert_eq!(outcome.matched, 2);
        assert_eq!(outcome.outputs, vec!["где", "xгдеx", "нет"]);
        assert!(db.test_rule("missing", &["a"]).is_err());
    }
}
