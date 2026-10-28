//! Навыки, эксперименты и качество опыта.
//!
//! Фундамент обучения — детерминированные правила, а не «магия»:
//! - запись имеет достоверность ([`Trust`]); предположение и вывод не
//!   становятся фактом и не попадают в обучение автоматически;
//! - эксперимент принимается только при подтверждённом выигрыше
//!   ([`Experiment::evaluate`]);
//! - навык публикуется только после тестов ([`Skill::can_publish`]).
//!
//! Здесь только правила: как навык становится пригодным и когда эксперимент
//! засчитан. Хранение — в `ixi-memory`.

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
///
/// Список короткий и намеренно грубый: он отсекает явное, а не угадывает.
/// Ошибка в эту сторону стоит дешевле, чем секрет в обучающей выборке.
pub fn looks_sensitive(text: &str) -> bool {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_publishes_only_after_tests() {
        // Черновик не публикуется: навык без проверки — это обещание, а не
        // умение, и разрешать его к использованию нельзя.
        let mut skill = Skill::draft("open-app", "открыть приложение");
        skill.steps.push("app.open".to_string());
        skill.permissions.push("app.launch".to_string());
        skill.verification = "окно появилось".to_string();
        assert!(!skill.can_publish());
        assert!(skill.clone().approve().is_err());

        let tested = skill.mark_tested();
        assert!(tested.can_publish());
        assert!(tested.approve().is_ok());
    }

    #[test]
    fn an_experiment_needs_a_confirmed_gain() {
        // Улучшение на 10 % при пороге 5 % — выигрыш; на 2 % — шум, и
        // принимать его за прогресс значило бы верить в случайность.
        let mut experiment = Experiment::new("e1", "быстрее", "ms", 100.0, 90.0, false, 5.0);
        assert_eq!(experiment.evaluate(), ExperimentDecision::Accepted);
        assert!(experiment.can_promote());

        let mut weak = Experiment::new("e2", "быстрее", "ms", 100.0, 98.0, false, 5.0);
        assert_eq!(weak.evaluate(), ExperimentDecision::Rejected);
        assert!(!weak.can_promote());
    }

    #[test]
    fn a_record_needs_trust_and_no_secrets_to_be_training_ready() {
        // Два условия сразу: достоверность и отсутствие чувствительных
        // данных. Достаточно одного нарушения, чтобы запись не пошла в
        // обучение.
        let mut record = QualityRecord::new("1", "user", Trust::Hypothesis);
        assert!(!record.training_ready());
        record.trust = Trust::Fact;
        record.sensitive = true;
        assert!(!record.training_ready());
        record.sensitive = false;
        assert!(record.training_ready());
    }

    #[test]
    fn a_hypothesis_is_not_training_material() {
        // Только факт годится в обучение: иначе догадка модели вернулась бы
        // к ней же как подтверждение.
        assert!(Trust::Fact.usable_for_training());
        assert!(!Trust::Hypothesis.usable_for_training());
        assert!(!Trust::Inference.usable_for_training());
    }
}
