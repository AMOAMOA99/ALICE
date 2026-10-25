//! Learning Core: качество опыта, эксперименты и навыки (Этап 9).
//!
//! Фундамент обучения — детерминированные правила, а не «магия»:
//! - запись имеет достоверность ([`Trust`]); предположение и вывод не
//!   становятся фактом и не попадают в обучение автоматически;
//! - эксперимент принимается только при подтверждённом выигрыше
//!   ([`Experiment::evaluate`]);
//! - навык публикуется только после тестов ([`Skill::can_publish`]).
//!
//! Модуль не запускает обучение и не меняет веса: он фиксирует правила,
//! по которым это станет возможным.

use crate::corrections::CorrectionStatus;
use crate::db::{now_millis, DbError, MemoryDb};
use crate::evaluation::{ControlCase, RollbackOutcome};
use rusqlite::OptionalExtension;

/// Достоверность записи.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// Подтверждённый факт (пользователь или проверка).
    Fact,
    /// Предположение модели.
    Hypothesis,
    /// Вывод, сделанный системой.
    Inference,
}

impl Trust {
    /// Можно ли использовать запись как обучающий пример.
    pub fn usable_for_training(self) -> bool {
        matches!(self, Self::Fact)
    }

    /// Строковое представление для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fact => "fact",
            Self::Hypothesis => "hypothesis",
            Self::Inference => "inference",
        }
    }

    /// Разбор строки (неизвестное значение — гипотеза).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fact" => Some(Self::Fact),
            "hypothesis" => Some(Self::Hypothesis),
            "inference" => Some(Self::Inference),
            _ => None,
        }
    }
}

/// Запись опыта с контролем качества.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QualityRecord {
    /// Уникальный идентификатор.
    pub id: String,
    /// Источник.
    pub source: String,
    /// Достоверность.
    pub trust: Trust,
    /// Содержит чувствительные данные.
    pub sensitive: bool,
}

impl QualityRecord {
    /// Новая запись.
    pub fn new(id: impl Into<String>, source: impl Into<String>, trust: Trust) -> Self {
        Self {
            id: id.into(),
            source: source.into(),
            trust,
            sensitive: false,
        }
    }

    /// Проверка: пустые поля запрещены.
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("запись без id".to_string());
        }
        if self.source.trim().is_empty() {
            return Err("запись без источника".to_string());
        }
        Ok(())
    }

    /// Пригодна ли запись для обучения.
    ///
    /// Требует валидности, факта и отсутствия чувствительных данных.
    /// Предположение не становится фактом «по умолчанию».
    pub fn training_ready(&self) -> bool {
        self.validate().is_ok() && self.trust.usable_for_training() && !self.sensitive
    }
}

/// Решение по эксперименту.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExperimentDecision {
    /// Ещё не оценён.
    Pending,
    /// Выигрыш подтверждён.
    Accepted,
    /// Выигрыша нет или он меньше порога.
    Rejected,
}

/// Эксперимент с гипотезой и базовым измерением.
#[derive(Debug, Clone, PartialEq)]
pub struct Experiment {
    /// Идентификатор.
    pub id: String,
    /// Проверяемая гипотеза.
    pub hypothesis: String,
    /// Метрика.
    pub metric: String,
    /// Базовое значение.
    pub baseline: f64,
    /// Значение кандидата.
    pub candidate: f64,
    /// Больше — лучше?
    pub higher_is_better: bool,
    /// Минимальный выигрыш.
    pub min_gain: f64,
    /// Решение.
    pub decision: ExperimentDecision,
}

impl Experiment {
    /// Новый эксперимент (ещё не оценён).
    pub fn new(
        id: impl Into<String>,
        hypothesis: impl Into<String>,
        metric: impl Into<String>,
        baseline: f64,
        candidate: f64,
        higher_is_better: bool,
        min_gain: f64,
    ) -> Self {
        Self {
            id: id.into(),
            hypothesis: hypothesis.into(),
            metric: metric.into(),
            baseline,
            candidate,
            higher_is_better,
            min_gain: min_gain.max(0.0),
            decision: ExperimentDecision::Pending,
        }
    }

    /// Выигрыш кандидата относительно базы (в единицах метрики).
    pub fn gain(&self) -> f64 {
        if self.higher_is_better {
            self.candidate - self.baseline
        } else {
            self.baseline - self.candidate
        }
    }

    /// Оценить и зафиксировать решение.
    ///
    /// Принимается только подтверждённый выигрыш не меньше `min_gain`.
    /// Неоднозначный результат остаётся `Rejected`, а не «наполовину принят».
    pub fn evaluate(&mut self) -> ExperimentDecision {
        if !self.gain().is_finite() {
            self.decision = ExperimentDecision::Rejected;
            return self.decision;
        }
        self.decision = if self.gain() >= self.min_gain {
            ExperimentDecision::Accepted
        } else {
            ExperimentDecision::Rejected
        };
        self.decision
    }

    /// Можно ли применять изменение.
    pub fn can_promote(&self) -> bool {
        self.decision == ExperimentDecision::Accepted
    }
}

/// Статус навыка.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillStatus {
    /// Черновик.
    Draft,
    /// Прошёл изолированные тесты.
    Tested,
    /// Одобрен к использованию.
    Approved,
    /// Отключён.
    Disabled,
}

/// Повторно используемый навык.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// Идентификатор.
    pub id: String,
    /// Назначение.
    pub purpose: String,
    /// Шаги.
    pub steps: Vec<String>,
    /// Требуемые разрешения.
    pub permissions: Vec<String>,
    /// Как проверяется результат.
    pub verification: String,
    /// Версия.
    pub version: u32,
    /// Статус.
    pub status: SkillStatus,
}

impl Skill {
    /// Новый черновик навыка.
    pub fn draft(id: impl Into<String>, purpose: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            purpose: purpose.into(),
            steps: Vec::new(),
            permissions: Vec::new(),
            verification: String::new(),
            version: 1,
            status: SkillStatus::Draft,
        }
    }

    /// Готов ли навык к публикации.
    ///
    /// Требует: шаги, проверку результата и объявленные разрешения.
    /// `Draft` и `Disabled` публиковать нельзя.
    pub fn can_publish(&self) -> bool {
        matches!(self.status, SkillStatus::Tested | SkillStatus::Approved)
            && !self.id.trim().is_empty()
            && !self.purpose.trim().is_empty()
            && !self.steps.is_empty()
            && !self.verification.trim().is_empty()
            && !self.permissions.is_empty()
    }

    /// Перевести в `Tested` (после изолированного прогона).
    pub fn mark_tested(mut self) -> Self {
        if self.status == SkillStatus::Draft {
            self.status = SkillStatus::Tested;
        }
        self
    }

    /// Одобрить: только из `Tested`.
    pub fn approve(mut self) -> Result<Self, String> {
        if self.status != SkillStatus::Tested {
            return Err("навык можно одобрить только после тестов".to_string());
        }
        if !self.can_publish() {
            return Err("навык неполон: нужны шаги, проверка и разрешения".to_string());
        }
        self.status = SkillStatus::Approved;
        Ok(self)
    }

    /// Отключить.
    pub fn disable(mut self) -> Self {
        self.status = SkillStatus::Disabled;
        self
    }
}

impl SkillStatus {
    /// Строка для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Tested => "tested",
            Self::Approved => "approved",
            Self::Disabled => "disabled",
        }
    }

    /// Разбор сохранённого значения.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "draft" => Some(Self::Draft),
            "tested" => Some(Self::Tested),
            "approved" => Some(Self::Approved),
            "disabled" => Some(Self::Disabled),
            _ => None,
        }
    }
}

impl ExperimentDecision {
    /// Строка для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
        }
    }

    /// Разбор сохранённого значения.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "accepted" => Some(Self::Accepted),
            "rejected" => Some(Self::Rejected),
            _ => None,
        }
    }
}

fn json_list(value: &[String]) -> Result<String, DbError> {
    serde_json::to_string(value).map_err(|error| DbError::Logic(error.to_string()))
}

fn parse_list(value: &str) -> Result<Vec<String>, DbError> {
    serde_json::from_str(value).map_err(|error| DbError::Logic(error.to_string()))
}

impl MemoryDb {
    /// Сохранить навык (вставка или обновление по id).
    ///
    /// # Errors
    /// Ошибка SQLite или сериализации шагов/разрешений.
    pub fn save_skill(&self, skill: &Skill) -> Result<(), DbError> {
        let steps = json_list(&skill.steps)?;
        let permissions = json_list(&skill.permissions)?;
        let now = now_millis();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO learning_skill_history
                 (skill_id, purpose, steps, permissions, verification, version, status, saved_at_ms)
                 SELECT id, purpose, steps, permissions, verification, version, status, ?2
                 FROM learning_skills WHERE id = ?1",
                rusqlite::params![skill.id, now],
            )?;
            conn.execute(
                "INSERT INTO learning_skills
                 (id, purpose, steps, permissions, verification, version, status, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                   purpose = excluded.purpose,
                   steps = excluded.steps,
                   permissions = excluded.permissions,
                   verification = excluded.verification,
                   version = excluded.version,
                   status = excluded.status,
                   updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    skill.id,
                    skill.purpose,
                    steps,
                    permissions,
                    skill.verification,
                    skill.version,
                    skill.status.as_str(),
                    now,
                ],
            )?;
            Ok(())
        })
    }

    /// Навыки, свежие сверху.
    ///
    /// # Errors
    /// Ошибка SQLite или повреждённые JSON-поля.
    pub fn list_skills(&self) -> Result<Vec<Skill>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, purpose, steps, permissions, verification, version, status
                 FROM learning_skills ORDER BY updated_at_ms DESC, id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, u32>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })?;
            let mut skills = Vec::new();
            for row in rows {
                let (id, purpose, steps, permissions, verification, version, status) = row?;
                let status = SkillStatus::parse(&status).ok_or_else(|| {
                    DbError::Logic(format!("неизвестный статус навыка: {status}"))
                })?;
                skills.push(Skill {
                    id,
                    purpose,
                    steps: parse_list(&steps)?,
                    permissions: parse_list(&permissions)?,
                    verification,
                    version,
                    status,
                });
            }
            Ok(skills)
        })
    }

    /// Навык по идентификатору.
    ///
    /// # Errors
    /// Ошибка SQLite или навык не найден.
    pub fn skill(&self, id: &str) -> Result<Skill, DbError> {
        self.list_skills()?
            .into_iter()
            .find(|skill| skill.id == id)
            .ok_or_else(|| DbError::Logic(format!("навык не найден: {id}")))
    }

    /// Сколько сохранённых версий есть у навыка.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn skill_history_count(&self, id: &str) -> Result<u32, DbError> {
        self.with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM learning_skill_history WHERE skill_id = ?1",
                [id],
                |row| row.get(0),
            )?;
            Ok(u32::try_from(count).unwrap_or(u32::MAX))
        })
    }

    /// Откатить навык к предыдущей сохранённой версии.
    ///
    /// Текущее состояние уходит в историю, поэтому откат обратим.
    ///
    /// # Errors
    /// Ошибка SQLite или истории нет.
    pub fn rollback_skill(&self, id: &str) -> Result<Skill, DbError> {
        let restored = self.with_conn(|conn| {
            let row = conn
                .query_row(
                    "SELECT purpose, steps, permissions, verification, version, status
                     FROM learning_skill_history WHERE skill_id = ?1
                     ORDER BY history_id DESC LIMIT 1",
                    [id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, u32>(4)?,
                            row.get::<_, String>(5)?,
                        ))
                    },
                )
                .optional()?;
            let (purpose, steps, permissions, verification, version, status) =
                row.ok_or_else(|| DbError::Logic(format!("нет сохранённых версий навыка: {id}")))?;
            let status = SkillStatus::parse(&status)
                .ok_or_else(|| DbError::Logic(format!("неизвестный статус навыка: {status}")))?;
            conn.execute(
                "DELETE FROM learning_skill_history
                 WHERE history_id = (
                     SELECT history_id FROM learning_skill_history
                     WHERE skill_id = ?1 ORDER BY history_id DESC LIMIT 1
                 )",
                [id],
            )?;
            Ok(Skill {
                id: id.to_string(),
                purpose,
                steps: parse_list(&steps)?,
                permissions: parse_list(&permissions)?,
                verification,
                version,
                status,
            })
        })?;
        self.save_skill(&restored)?;
        Ok(restored)
    }

    /// Оценить активную версию правила на реальных исправлениях пользователя
    /// и записать эксперимент. При ухудшении правило откатывается, а
    /// эксперимент получает решение `Rejected`.
    ///
    /// # Errors
    /// Нет активной версии, нет исправлений в области правила или ошибка SQLite.
    pub fn evaluate_rule_from_corrections(
        &self,
        name: &str,
    ) -> Result<(RollbackOutcome, Experiment), DbError> {
        let active = self
            .active_rule(name)?
            .ok_or_else(|| DbError::Logic(format!("правило '{name}' не активно")))?;
        let cases: Vec<ControlCase> = self
            .corrections(Some(&active.scope))?
            .into_iter()
            .filter(|correction| {
                matches!(
                    CorrectionStatus::parse(&correction.status),
                    Ok(CorrectionStatus::Proposed | CorrectionStatus::Active)
                )
            })
            .map(|correction| ControlCase::new(correction.original, correction.corrected))
            .collect();
        if cases.is_empty() {
            return Err(DbError::Logic(format!(
                "нет исправлений для оценки правила '{name}'"
            )));
        }
        let outcome = self.evaluate_and_maybe_rollback(name, &cases)?;
        let baseline = outcome
            .comparison
            .previous
            .as_ref()
            .map_or(0.0, |evaluation| evaluation.accuracy);
        let candidate = outcome.comparison.new.accuracy;
        let mut experiment = Experiment::new(
            format!("eval-{name}-{}", now_millis()),
            format!(
                "версия {} правила «{name}» не хуже предыдущей",
                outcome.comparison.new_version
            ),
            "accuracy",
            baseline,
            candidate,
            true,
            0.0,
        );
        experiment.decision = if outcome.comparison.worse {
            ExperimentDecision::Rejected
        } else {
            ExperimentDecision::Accepted
        };
        self.save_experiment(&experiment)?;
        Ok((outcome, experiment))
    }

    /// Сохранить эксперимент (вставка или обновление по id).
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn save_experiment(&self, experiment: &Experiment) -> Result<(), DbError> {
        let now = now_millis();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO learning_experiments
                 (id, hypothesis, metric, baseline, candidate, higher_is_better,
                  min_gain, decision, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   hypothesis = excluded.hypothesis,
                   metric = excluded.metric,
                   baseline = excluded.baseline,
                   candidate = excluded.candidate,
                   higher_is_better = excluded.higher_is_better,
                   min_gain = excluded.min_gain,
                   decision = excluded.decision",
                rusqlite::params![
                    experiment.id,
                    experiment.hypothesis,
                    experiment.metric,
                    experiment.baseline,
                    experiment.candidate,
                    i64::from(experiment.higher_is_better),
                    experiment.min_gain,
                    experiment.decision.as_str(),
                    now,
                ],
            )?;
            Ok(())
        })
    }

    /// Эксперименты, свежие сверху.
    ///
    /// # Errors
    /// Ошибка SQLite или неизвестное решение.
    pub fn list_experiments(&self) -> Result<Vec<Experiment>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, hypothesis, metric, baseline, candidate, higher_is_better,
                        min_gain, decision
                 FROM learning_experiments ORDER BY created_at_ms DESC, id",
            )?;
            let rows = stmt.query_map([], |row| {
                let decision: String = row.get(7)?;
                let decision = ExperimentDecision::parse(&decision).ok_or_else(|| {
                    rusqlite::Error::FromSqlConversionFailure(
                        7,
                        rusqlite::types::Type::Text,
                        Box::new(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("неизвестное решение: {decision}"),
                        )),
                    )
                })?;
                Ok(Experiment {
                    id: row.get(0)?,
                    hypothesis: row.get(1)?,
                    metric: row.get(2)?,
                    baseline: row.get(3)?,
                    candidate: row.get(4)?,
                    higher_is_better: row.get::<_, i64>(5)? != 0,
                    min_gain: row.get(6)?,
                    decision,
                })
            })?;
            let mut experiments = Vec::new();
            for row in rows {
                experiments.push(row?);
            }
            Ok(experiments)
        })
    }
}

/// Кандидат в обучающую выборку (без значения, чтобы не тиражировать данные).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingCandidate {
    /// Идентификатор записи памяти.
    pub id: i64,
    /// Категория.
    pub category: String,
    /// Ключ.
    pub key: String,
    /// Источник.
    pub source: String,
    /// Достоверность.
    pub trust: Trust,
    /// Похоже на чувствительные данные.
    pub sensitive: bool,
}

impl TrainingCandidate {
    /// Готов ли кандидат к обучению и почему нет.
    pub fn verdict(&self) -> Result<(), &'static str> {
        if self.sensitive {
            return Err("чувствительные данные");
        }
        if !self.trust.usable_for_training() {
            return Err("источник не подтверждён пользователем");
        }
        Ok(())
    }

    /// Готов ли кандидат к обучению.
    pub fn ready(&self) -> bool {
        self.verdict().is_ok()
    }
}

/// Признаки чувствительных данных в ключе/значении.
fn looks_sensitive(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "password",
        "passwd",
        "пароль",
        "token",
        "токен",
        "secret",
        "секрет",
        "api_key",
        "apikey",
        "private key",
        "cookie",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

impl MemoryDb {
    /// Кандидаты в обучающую выборку из активных записей памяти.
    ///
    /// Значения не возвращаются: решение о пригодности принимается по
    /// источнику и признакам чувствительности, а не по содержимому.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn training_candidates(&self) -> Result<Vec<TrainingCandidate>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, domain, key, value, source
                 FROM memory_entries WHERE disabled = 0 ORDER BY domain, key",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;
            let mut candidates = Vec::new();
            for row in rows {
                let (id, category, key, value, source) = row?;
                let trust = if source.starts_with("user") {
                    Trust::Fact
                } else {
                    Trust::Hypothesis
                };
                candidates.push(TrainingCandidate {
                    id,
                    category,
                    key: key.clone(),
                    sensitive: looks_sensitive(&key) || looks_sensitive(&value),
                    source,
                    trust,
                });
            }
            Ok(candidates)
        })
    }
}

/// Источник данных автономного обучения (Этап 19).
///
/// Реестр хранит происхождение, лицензию, уровень доверия, контрольную сумму
/// и статус обработки. Это только каталог: сам сбор и индексация выполняется
/// планировщиком простоя, а не этим вызовом.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningSource {
    /// Идентификатор в реестре.
    pub id: i64,
    /// URI источника (путь, URL, репозиторий, API).
    pub uri: String,
    /// Категория: local_file, web, code_repo, api, dataset, …
    pub kind: String,
    /// Человекочитаемое название.
    pub title: String,
    /// Лицензионные ограничения (если известны).
    pub license: String,
    /// Уровень доверия содержимому.
    pub trust: Trust,
    /// Контрольная сумма проиндексированного содержимого.
    pub checksum: String,
    /// Статус обработки: registered → indexing → indexed | error.
    pub status: String,
    /// Когда добавлен.
    pub added_at_ms: i64,
    /// Когда последний раз индексирован.
    pub last_indexed_at_ms: Option<i64>,
    /// Сколько фрагментов индекса сохранено.
    pub chunks: i64,
}

/// Фрагмент индекса источника (локальный текст, без векторов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningChunk {
    /// Идентификатор фрагмента.
    pub id: i64,
    /// Источник.
    pub source_id: i64,
    /// Порядковый номер внутри источника.
    pub ordinal: i64,
    /// Текст фрагмента.
    pub text: String,
    /// Контрольная сумма фрагмента.
    pub checksum: String,
    /// Когда создан.
    pub created_at_ms: i64,
}

/// Результат ручной индексации: источник, число фрагментов и символов.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIndexReport {
    /// Обновлённый источник.
    pub source: LearningSource,
    /// Число фрагментов.
    pub chunks: usize,
    /// Суммарное число символов.
    pub characters: usize,
}

const SOURCE_COLUMNS: &str = "s.id, s.uri, s.kind, s.title, s.license, s.trust, \
     s.checksum, s.status, s.added_at_ms, s.last_indexed_at_ms, \
     (SELECT COUNT(*) FROM learning_chunks c WHERE c.source_id = s.id)";

fn source_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearningSource> {
    let trust: String = row.get(5)?;
    Ok(LearningSource {
        id: row.get(0)?,
        uri: row.get(1)?,
        kind: row.get(2)?,
        title: row.get(3)?,
        license: row.get(4)?,
        trust: Trust::parse(&trust).unwrap_or(Trust::Hypothesis),
        checksum: row.get(6)?,
        status: row.get(7)?,
        added_at_ms: row.get(8)?,
        last_indexed_at_ms: row.get(9)?,
        chunks: row.get(10)?,
    })
}

fn chunk_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearningChunk> {
    Ok(LearningChunk {
        id: row.get(0)?,
        source_id: row.get(1)?,
        ordinal: row.get(2)?,
        text: row.get(3)?,
        checksum: row.get(4)?,
        created_at_ms: row.get(5)?,
    })
}

impl MemoryDb {
    /// Все источники реестра (новейшие первые).
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn list_sources(&self) -> Result<Vec<LearningSource>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SOURCE_COLUMNS}
                 FROM learning_sources s ORDER BY s.added_at_ms DESC, s.id"
            ))?;
            let rows = stmt.query_map([], source_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Один источник по идентификатору.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn source(&self, id: i64) -> Result<Option<LearningSource>, DbError> {
        self.with_conn(|conn| {
            conn.query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM learning_sources s WHERE s.id = ?1"),
                [id],
                source_from_row,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Добавить источник в реестр (дубликат URI отклоняется).
    ///
    /// # Errors
    /// Ошибка SQLite или пустой URI.
    pub fn add_source(
        &self,
        uri: &str,
        kind: &str,
        title: &str,
        license: &str,
        trust: Trust,
    ) -> Result<LearningSource, DbError> {
        if uri.trim().is_empty() {
            return Err(DbError::Logic("источник без URI".to_string()));
        }
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO learning_sources
                   (uri, kind, title, license, trust, status, added_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'registered', ?6)",
                rusqlite::params![
                    uri.trim(),
                    kind.trim(),
                    title.trim(),
                    license.trim(),
                    trust.as_str(),
                    now_millis()
                ],
            )?;
            let id = conn.last_insert_rowid();
            conn.query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM learning_sources s WHERE s.id = ?1"),
                [id],
                source_from_row,
            )
            .map_err(DbError::from)
        })
    }

    /// Удалить источник вместе с его индексом.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn remove_source(&self, id: i64) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("DELETE FROM learning_chunks WHERE source_id = ?1", [id])?;
            let changed = tx.execute("DELETE FROM learning_sources WHERE id = ?1", [id])?;
            tx.commit()?;
            Ok(changed > 0)
        })
    }

    /// Обновить статус обработки источника.
    ///
    /// `registered` — сброс: фрагменты индекса удаляются, контрольная сумма
    /// очищается. `indexed` без фрагментов отклоняется: статус не должен
    /// опережать реальную индексацию.
    ///
    /// # Errors
    /// Ошибка SQLite, неизвестный статус или `indexed` без индекса.
    pub fn set_source_status(
        &self,
        id: i64,
        status: &str,
    ) -> Result<Option<LearningSource>, DbError> {
        if !matches!(status, "registered" | "indexing" | "indexed" | "error") {
            return Err(DbError::Logic(format!("неизвестный статус: {status}")));
        }
        self.with_conn(|conn| {
            let exists: bool = conn
                .query_row("SELECT 1 FROM learning_sources WHERE id = ?1", [id], |_| {
                    Ok(true)
                })
                .optional()?
                .unwrap_or(false);
            if !exists {
                return Ok(None);
            }
            let tx = conn.unchecked_transaction()?;
            if status == "registered" {
                tx.execute("DELETE FROM learning_chunks WHERE source_id = ?1", [id])?;
                tx.execute(
                    "UPDATE learning_sources
                        SET status = 'registered', checksum = '', last_indexed_at_ms = NULL
                      WHERE id = ?1",
                    [id],
                )?;
            } else if status == "indexed" {
                let chunks: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM learning_chunks WHERE source_id = ?1",
                    [id],
                    |row| row.get(0),
                )?;
                if chunks == 0 {
                    return Err(DbError::Logic(
                        "нечего помечать готовым: сначала проиндексируйте источник".to_string(),
                    ));
                }
                tx.execute(
                    "UPDATE learning_sources
                        SET status = 'indexed', last_indexed_at_ms = ?1
                      WHERE id = ?2",
                    rusqlite::params![now_millis(), id],
                )?;
            } else {
                tx.execute(
                    "UPDATE learning_sources SET status = ?1 WHERE id = ?2",
                    rusqlite::params![status, id],
                )?;
            }
            tx.commit()?;
            conn.query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM learning_sources s WHERE s.id = ?1"),
                [id],
                source_from_row,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Фрагменты индекса источника по порядку.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn source_chunks(&self, source_id: i64) -> Result<Vec<LearningChunk>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, source_id, ordinal, text, checksum, created_at_ms
                 FROM learning_chunks WHERE source_id = ?1 ORDER BY ordinal",
            )?;
            let rows = stmt.query_map([source_id], chunk_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Поиск по проиндексированным фрагментам источников.
    ///
    /// Ищет подстроку в тексте фрагментов без учёта регистра. Фильтрация
    /// делается в Rust, а не в SQLite: `lower()` в SQLite не приводит
    /// кириллицу, поэтому регистронезависимый поиск Unicode надёжнее на
    /// стороне приложения. Это простой полнотекстовый поиск по уже
    /// проиндексированному знанию: фрагменты — это куски текста источников,
    /// а не пользовательские заметки (для них есть `search`/`memory_similar`).
    /// Пустой запрос возвращает пустой список, лимит ограничен 50 элементами.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn search_chunks(&self, query: &str, limit: usize) -> Result<Vec<LearningChunk>, DbError> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let all = self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, source_id, ordinal, text, checksum, created_at_ms
                 FROM learning_chunks ORDER BY ordinal",
            )?;
            let rows = stmt.query_map((), chunk_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })?;
        let limit = limit.clamp(1, 50);
        Ok(all
            .into_iter()
            .filter(|chunk| chunk.text.to_lowercase().contains(&needle))
            .take(limit)
            .collect())
    }

    /// Проиндексировать локальный текстовый файл.
    ///
    /// Читает только локальный файл, только UTF-8, без сети и без исполнения
    /// содержимого. Старый индекс источника заменяется атомарно. Размер
    /// ограничен `max_bytes` (1 КиБ … 8 МиБ).
    ///
    /// # Errors
    /// Источник не найден или не локальный файл; файл недоступен, двоичный,
    /// больше лимита или без текста; ошибка SQLite.
    pub fn index_source(&self, id: i64, max_bytes: usize) -> Result<SourceIndexReport, DbError> {
        let source = self
            .source(id)?
            .ok_or_else(|| DbError::Logic(format!("источник id={id} не найден")))?;
        if source.kind != "local_file" {
            return Err(DbError::Logic(format!(
                "индексация типа «{}» не поддерживается: только local_file",
                source.kind
            )));
        }
        let limit = max_bytes.clamp(1024, 8 * 1024 * 1024);
        let path = std::path::Path::new(&source.uri);
        let meta = std::fs::metadata(path)
            .map_err(|error| DbError::Logic(format!("файл недоступен: {error}")))?;
        if !meta.is_file() {
            return Err(DbError::Logic("источник не является файлом".to_string()));
        }
        if meta.len() > limit as u64 {
            return Err(DbError::Logic(format!("файл больше лимита {limit} байт")));
        }
        let bytes = std::fs::read(path)
            .map_err(|error| DbError::Logic(format!("чтение файла не удалось: {error}")))?;
        if bytes.contains(&0) {
            return Err(DbError::Logic(
                "двоичный файл: индексируются только тексты UTF-8".to_string(),
            ));
        }
        let text = String::from_utf8(bytes)
            .map_err(|error| DbError::Logic(format!("файл не UTF-8: {error}")))?;
        let chunks = chunk_text(&text, 1200);
        if chunks.is_empty() {
            return Err(DbError::Logic("в файле нет текста для индекса".to_string()));
        }
        let checksum = checksum_hex(text.as_bytes());
        let characters: usize = chunks.iter().map(|chunk| chunk.chars().count()).sum();

        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("DELETE FROM learning_chunks WHERE source_id = ?1", [id])?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO learning_chunks
                       (source_id, ordinal, text, checksum, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for (ordinal, chunk) in chunks.iter().enumerate() {
                    stmt.execute(rusqlite::params![
                        id,
                        ordinal as i64,
                        chunk,
                        checksum_hex(chunk.as_bytes()),
                        now_millis()
                    ])?;
                }
            }
            tx.execute(
                "UPDATE learning_sources
                    SET status = 'indexed', checksum = ?1, last_indexed_at_ms = ?2
                  WHERE id = ?3",
                rusqlite::params![checksum, now_millis(), id],
            )?;
            tx.commit()?;
            Ok(())
        })?;

        let updated = self
            .source(id)?
            .ok_or_else(|| DbError::Logic(format!("источник id={id} исчез при индексации")))?;
        Ok(SourceIndexReport {
            source: updated,
            chunks: chunks.len(),
            characters,
        })
    }
}

/// Контрольная сумма FNV-1a 64-бит (hex). Не криптоподпись.
fn checksum_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Разбить текст на фрагменты не длиннее `max_chars`, по строкам и абзацам.
fn chunk_text(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(80);
    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !current.trim().is_empty() {
                chunks.push(current.trim().to_string());
                current.clear();
            }
            continue;
        }
        if current.chars().count() + line.chars().count() + 1 > max_chars {
            if !current.trim().is_empty() {
                chunks.push(current.trim().to_string());
                current.clear();
            }
            if line.chars().count() > max_chars {
                let mut buffer = String::new();
                for character in line.chars() {
                    buffer.push(character);
                    if buffer.chars().count() >= max_chars {
                        chunks.push(buffer.trim().to_string());
                        buffer.clear();
                    }
                }
                current = buffer;
                continue;
            }
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }
    if !current.trim().is_empty() {
        chunks.push(current.trim().to_string());
    }
    chunks.retain(|chunk| !chunk.is_empty());
    chunks
}

/// Готовая строка датасета (только по явному действию пользователя).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrainingSample {
    /// Идентификатор записи.
    pub id: i64,
    /// Категория.
    pub category: String,
    /// Ключ.
    pub key: String,
    /// Значение.
    pub value: String,
    /// Источник.
    pub source: String,
}

impl MemoryDb {
    /// Датасет из готовых кандидатов, не больше `limit` строк.
    ///
    /// Отбор тот же, что у [`MemoryDb::training_candidates`]: факт от
    /// пользователя без признаков чувствительных данных. Значения попадают
    /// только в явно запрошенный экспорт, а не в списки.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn training_dataset(&self, limit: usize) -> Result<Vec<TrainingSample>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, domain, key, value, source
                 FROM memory_entries WHERE disabled = 0 ORDER BY domain, key",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(TrainingSample {
                    id: row.get(0)?,
                    category: row.get(1)?,
                    key: row.get(2)?,
                    value: row.get(3)?,
                    source: row.get(4)?,
                })
            })?;
            let mut samples = Vec::new();
            for row in rows {
                let sample = row?;
                if samples.len() >= limit {
                    break;
                }
                if !sample.source.starts_with("user")
                    || looks_sensitive(&sample.key)
                    || looks_sensitive(&sample.value)
                {
                    continue;
                }
                samples.push(sample);
            }
            Ok(samples)
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn hypothesis_and_sensitive_data_are_not_training_ready() {
        let mut record = QualityRecord::new("1", "user", Trust::Hypothesis);
        assert!(!record.training_ready());
        record.trust = Trust::Fact;
        record.sensitive = true;
        assert!(!record.training_ready());
        record.sensitive = false;
        assert!(record.training_ready());
    }

    #[test]
    fn source_registry_roundtrips_and_rejects_empty_uri() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db.list_sources().unwrap().is_empty());

        let source = db
            .add_source(
                "C:/docs/guide.md",
                "local_file",
                "Руководство",
                "CC BY",
                Trust::Fact,
            )
            .unwrap();
        assert_eq!(source.uri, "C:/docs/guide.md");
        assert_eq!(source.status, "registered");
        assert_eq!(source.trust, Trust::Fact);
        assert_eq!(source.chunks, 0);

        // Дубликат URI отклоняется, как и пустой URI.
        assert!(db
            .add_source("C:/docs/guide.md", "local_file", "", "", Trust::Fact)
            .is_err());
        assert!(db
            .add_source("  ", "local_file", "", "", Trust::Fact)
            .is_err());

        // Статус «indexed» без фрагментов отклоняется: статус не врёт.
        assert!(db.set_source_status(source.id, "indexed").is_err());
        assert!(db.set_source_status(source.id, "unknown").is_err());
        let errored = db.set_source_status(source.id, "error").unwrap().unwrap();
        assert_eq!(errored.status, "error");

        // Удаление.
        assert_eq!(db.list_sources().unwrap().len(), 1);
        assert!(db.remove_source(source.id).unwrap());
        assert!(db.list_sources().unwrap().is_empty());
    }

    #[test]
    fn local_file_is_indexed_and_reset_forgets_chunks() {
        let db = MemoryDb::open_in_memory().unwrap();
        let path = std::env::temp_dir().join(format!(
            "alice-source-{}-{}.md",
            std::process::id(),
            now_millis()
        ));
        std::fs::write(&path, "Первый абзац о памяти.\n\nВторой абзац о голосе.\n").unwrap();

        let uri = path.to_string_lossy().to_string();
        let source = db
            .add_source(&uri, "local_file", "Заметки", "", Trust::Fact)
            .unwrap();
        let report = db.index_source(source.id, 64 * 1024).unwrap();
        assert_eq!(report.source.status, "indexed");
        assert!(report.source.last_indexed_at_ms.is_some());
        assert_eq!(report.source.checksum.len(), 16);
        assert_eq!(report.chunks, 2);
        assert_eq!(report.source.chunks, 2);
        assert!(report.characters > 0);

        let chunks = db.source_chunks(source.id).unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].ordinal, 0);
        assert!(chunks[0].text.contains("памяти"));

        // Повторная индексация заменяет фрагменты, а не дублирует их.
        let again = db.index_source(source.id, 64 * 1024).unwrap();
        assert_eq!(again.chunks, 2);
        assert_eq!(db.source_chunks(source.id).unwrap().len(), 2);

        // Сброс удаляет индекс и контрольную сумму.
        let reset = db
            .set_source_status(source.id, "registered")
            .unwrap()
            .unwrap();
        assert_eq!(reset.status, "registered");
        assert!(reset.checksum.is_empty());
        assert_eq!(db.source_chunks(source.id).unwrap().len(), 0);

        // Бинарный файл отклоняется, как и несуществующий путь.
        std::fs::write(&path, [0u8, 159, 146, 150]).unwrap();
        assert!(db.index_source(source.id, 64 * 1024).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(db.index_source(source.id, 64 * 1024).is_err());

        assert!(db.remove_source(source.id).unwrap());
    }

    /// Регрессия: поиск по индексу источников находит проиндексированный
    /// текст без учёта регистра, а пустой/пустопорожний запрос отсекается.
    #[test]
    fn search_chunks_finds_indexed_text_ignoring_case() {
        let db = MemoryDb::open_in_memory().unwrap();
        let path = std::env::temp_dir().join(format!(
            "alice-search-{}-{}.md",
            std::process::id(),
            now_millis()
        ));
        std::fs::write(&path, "Руководство по Word.\n\nПро VPN и подключения.\n").unwrap();
        let uri = path.to_string_lossy().to_string();
        let source = db
            .add_source(&uri, "local_file", "Документы", "", Trust::Fact)
            .unwrap();
        db.index_source(source.id, 64 * 1024).unwrap();

        let found = db.search_chunks("word", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].text.contains("Word"));

        // Регистр не важен.
        let found = db.search_chunks("ПОДКЛЮЧЕНИЯ", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].text.contains("подключения"));

        // Пустой запрос не возвращает всё подряд.
        assert!(db.search_chunks("", 10).unwrap().is_empty());
        assert!(db.search_chunks("   ", 10).unwrap().is_empty());

        // Несуществующая подстрока — пустой результат.
        assert!(db.search_chunks("такого-нет", 10).unwrap().is_empty());

        // Лимит обрезает; повторная индексация не дублирует фрагменты.
        assert!(db.search_chunks("про", 1).unwrap().len() <= 1);
        db.index_source(source.id, 64 * 1024).unwrap();
        assert!(db.search_chunks("про", 10).unwrap().len() <= 2);

        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn chunk_text_splits_long_lines_without_breaking_utf8() {
        let text = "а".repeat(250);
        let chunks = chunk_text(&text, 100);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 100));
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn skill_publishes_only_after_tests_and_experiment_needs_gain() {
        let mut skill = Skill::draft("open-app", "открыть приложение");
        skill.steps.push("app.open".to_string());
        skill.permissions.push("app.launch".to_string());
        skill.verification = "окно появилось".to_string();
        assert!(!skill.can_publish());
        assert!(skill.clone().approve().is_err());
        let tested = skill.mark_tested();
        assert!(tested.can_publish());
        assert!(tested.approve().is_ok());

        let mut experiment = Experiment::new("e1", "быстрее", "ms", 100.0, 90.0, false, 5.0);
        assert_eq!(experiment.evaluate(), ExperimentDecision::Accepted);
        assert!(experiment.can_promote());

        let mut weak = Experiment::new("e2", "быстрее", "ms", 100.0, 98.0, false, 5.0);
        assert_eq!(weak.evaluate(), ExperimentDecision::Rejected);
        assert!(!weak.can_promote());
    }

    #[test]
    fn skills_and_experiments_roundtrip_through_sqlite() {
        let db = MemoryDb::open_in_memory().unwrap();
        let mut skill = Skill::draft("open-app", "открыть приложение").mark_tested();
        skill.steps.push("app.open".to_string());
        skill.permissions.push("app.launch".to_string());
        skill.verification = "окно появилось".to_string();
        db.save_skill(&skill).unwrap();

        let stored = db.list_skills().unwrap();
        assert_eq!(stored, vec![skill.clone()]);
        assert_eq!(db.skill("open-app").unwrap(), skill);
        assert_eq!(db.skill_history_count("open-app").unwrap(), 0);

        let mut changed = skill.clone();
        changed.purpose = "открыть приложение и показать окно".to_string();
        changed.version = 2;
        db.save_skill(&changed).unwrap();
        assert_eq!(db.skill_history_count("open-app").unwrap(), 1);
        assert_eq!(db.rollback_skill("open-app").unwrap(), skill);
        assert_eq!(db.skill("open-app").unwrap(), skill);

        let mut experiment = Experiment::new("e1", "быстрее", "ms", 100.0, 80.0, false, 5.0);
        experiment.evaluate();
        db.save_experiment(&experiment).unwrap();
        let stored = db.list_experiments().unwrap();
        assert_eq!(stored, vec![experiment]);
    }

    #[test]
    fn candidates_require_user_source_and_no_secrets() {
        use crate::long_term::{CATEGORY_APPS, CATEGORY_PREFERENCES};

        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "theme", "dark", "user")
            .unwrap();
        db.remember(CATEGORY_APPS, "browser", "firefox", "assistant:trace")
            .unwrap();
        db.remember(CATEGORY_PREFERENCES, "api_key", "secret-value", "user")
            .unwrap();

        let candidates = db.training_candidates().unwrap();
        assert_eq!(candidates.iter().filter(|c| c.ready()).count(), 1);
        let secret = candidates.iter().find(|c| c.key == "api_key").unwrap();
        assert_eq!(secret.verdict(), Err("чувствительные данные"));
        let hypothesis = candidates.iter().find(|c| c.key == "browser").unwrap();
        assert_eq!(
            hypothesis.verdict(),
            Err("источник не подтверждён пользователем")
        );

        let dataset = db.training_dataset(10).unwrap();
        assert_eq!(dataset.len(), 1);
        assert_eq!(dataset[0].key, "theme");
        assert_eq!(dataset[0].value, "dark");
        assert!(db.training_dataset(0).unwrap().is_empty());
    }

    #[test]
    fn rule_evaluation_uses_corrections_and_records_experiment() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_correction(None, "открыть браузер", "открыть firefox", "tools")
            .unwrap();
        let (v1, _) = db.propose_rule("r", "tools", "браузер", "firefox").unwrap();
        db.activate_rule("r", v1.version).unwrap();
        let (v2, _) = db.propose_rule("r", "tools", "браузер", "chrome").unwrap();
        db.activate_rule("r", v2.version).unwrap();

        let (outcome, experiment) = db.evaluate_rule_from_corrections("r").unwrap();
        assert!(outcome.rolled_back);
        assert_eq!(experiment.decision, ExperimentDecision::Rejected);
        assert_eq!(db.active_rule("r").unwrap().unwrap().version, v1.version);
        assert_eq!(db.list_experiments().unwrap().len(), 1);
        assert_eq!(db.rule_names().unwrap(), vec!["r".to_string()]);
    }
}
