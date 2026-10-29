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

/// Наименьшее число повторов, при котором последовательность считается
/// устойчивой привычкой.
///
/// Три, а не два: два повтора даёт и случайность — один и тот же набор
/// инструментов встречается у разных задач. Навык же обещает повторяемость, и
/// обещать её по двум наблюдениям значило бы выдавать совпадение за умение.
pub const MIN_SEQUENCE_REPEATS: i64 = 3;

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

/// Похож ли шаг на имя инструмента.
///
/// Идентификатор инструмента — одно слово с точкой (`ui.click`), без
/// пробелов. Проверка нужна не из вредности: в базе могли остаться ключи
/// опыта, записанные прежним правилом, и `ui.click по (12, 34)` — это фраза.
fn is_tool_step(step: &str) -> bool {
    !step.is_empty()
        && !step.chars().any(char::is_whitespace)
        && step.contains('.')
        && !step.starts_with('.')
        && !step.ends_with('.')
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

    /// Черновик навыка из повторённой последовательности инструментов.
    ///
    /// Возвращает `None`, если повторов меньше [`MIN_SEQUENCE_REPEATS`] или
    /// после схлопывания повторов осталось меньше двух шагов: один инструмент
    /// — это действие, а не навык, и «навык из одного шага» дублировал бы
    /// реестр инструментов.
    ///
    /// Навык выходит **черновиком**: наблюдение говорит, что делали, но не
    /// говорит, что это правильно. Публикация остаётся за человеком
    /// ([`Skill::mark_tested`], [`Skill::approve`]).
    ///
    /// Разрешения — это шаги, записанные как `tool:<имя>`: реестра разрешений
    /// в продукте нет, и выдуманное имя («input.control») не с чем было бы
    /// сверить. А «навыку нужен этот инструмент» — проверяемое утверждение:
    /// оно совпадает с шагами по построению.
    pub fn from_sequence(steps: &[String], repeats: i64) -> Option<Self> {
        if repeats < MIN_SEQUENCE_REPEATS {
            return None;
        }
        let mut cleaned: Vec<String> = Vec::new();
        for step in steps {
            let step = step.trim();
            if step.is_empty() || cleaned.last().map(String::as_str) == Some(step) {
                continue;
            }
            // Шаг — имя инструмента, а не фраза. Без этой проверки старый
            // ключ опыта (`ui.click по (12, 34)`) превратился бы в навык с
            // координатами клика в шагах: такой навык нельзя ни повторить,
            // ни проверить, но выглядел бы он как настоящий.
            if !is_tool_step(step) {
                return None;
            }
            cleaned.push(step.to_string());
        }
        if cleaned.len() < 2 {
            return None;
        }
        let last = cleaned.last()?.clone();
        let mut skill = Self::draft(
            format!("seq:{}", cleaned.join(">")),
            format!("повторять: {}", cleaned.join(" → ")),
        );
        skill.permissions = cleaned.iter().map(|step| format!("tool:{step}")).collect();
        // Проверка описывает то, чем проверялись наблюдённые прогоны, а не
        // будущее: последний шаг завершился успехом. Обещать «и в следующий
        // раз получится» по наблюдению нельзя.
        skill.verification = format!("последний шаг «{last}» вернул успех");
        skill.steps = cleaned;
        Some(skill)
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

    /// Два повтора — ещё не привычка: навык выводится с третьего.
    #[test]
    fn a_sequence_becomes_a_skill_only_after_it_repeats() {
        let steps = vec!["ui.find".to_string(), "ui.click".to_string()];
        assert!(Skill::from_sequence(&steps, 2).is_none());

        let skill = Skill::from_sequence(&steps, MIN_SEQUENCE_REPEATS).unwrap();
        assert_eq!(skill.steps, steps, "порядок шагов — часть навыка");
        assert_eq!(skill.status, SkillStatus::Draft);
        assert!(!skill.can_publish(), "наблюдение не делает навык готовым");
        assert_eq!(
            skill.permissions,
            vec!["tool:ui.find".to_string(), "tool:ui.click".to_string()]
        );
        // Идентификатор — тот же для той же последовательности: иначе один
        // навык заводился бы заново при каждом обслуживании.
        assert_eq!(skill.id, "seq:ui.find>ui.click");
    }

    /// Один инструмент — действие, а не навык.
    #[test]
    fn a_single_step_is_not_a_skill() {
        let one = vec!["ui.click".to_string()];
        assert!(Skill::from_sequence(&one, 100).is_none());
        // И последовательность, схлопнувшаяся в один шаг, тоже.
        let repeated = vec!["ui.click".to_string(), "ui.click".to_string()];
        assert!(Skill::from_sequence(&repeated, 100).is_none());
    }

    /// Разный порядок — разные навыки.
    #[test]
    fn the_order_of_steps_makes_a_different_skill() {
        let forward = vec!["ui.find".to_string(), "ui.click".to_string()];
        let backward = vec!["ui.click".to_string(), "ui.find".to_string()];
        let a = Skill::from_sequence(&forward, 3).unwrap();
        let b = Skill::from_sequence(&backward, 3).unwrap();
        assert_ne!(a.id, b.id);
        assert_ne!(a.steps, b.steps);
    }

    /// Фраза в шагах — не навык.
    ///
    /// Ключи опыта, записанные прежним правилом, содержат координаты
    /// (`ui.click по (12, 34)`). Такой навык нельзя ни повторить, ни
    /// проверить — и он не должен выглядеть настоящим.
    #[test]
    fn a_phrase_is_not_a_skill_step() {
        let dirty = vec!["ui.click по (12, 34)".to_string(), "ui.find".to_string()];
        assert!(Skill::from_sequence(&dirty, 10).is_none());
        // Отбрасывать плохой шаг и оставлять остальные нельзя: усечённая
        // последовательность — это уже другая последовательность.
        let mixed = vec![
            "ui.find".to_string(),
            "заголовок окна изменился".to_string(),
        ];
        assert!(Skill::from_sequence(&mixed, 10).is_none());
    }
}
