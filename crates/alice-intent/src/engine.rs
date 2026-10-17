//! Движок предсказания намерений (Шаг 9.1).
//!
//! Движок получает частичную транскрипцию, контекст диалога, историю
//! разрешённых команд, активную задачу, доступные инструменты и
//! пользовательские сокращения; возвращает предполагаемое намерение,
//! альтернативы, уверенность, недостающие сведения и допустимые
//! предварительные действия.
//!
//! Движок только готовит, но НИКОГДА не исполняет действия: он не имеет
//! доступа к инструментам, а план подготовки ограничен белым списком
//! безопасных шагов (Шаг 9.2).

use alice_tasks::RiskLevel;

use crate::catalog::IntentCatalog;
use crate::confidence::{CalibrationSample, Calibrator, Confidence, Thresholds};
use crate::intent::{Candidate, IntentSpec, MissingInfo, Prediction};
use crate::normalize::{contains_keyword, words_with_abbreviations};
use crate::preparation::PreparationPlan;

/// Максимальное число альтернатив в предсказании.
pub const MAX_ALTERNATIVES: usize = 3;

/// Вход движка намерений.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntentInput {
    /// Частичная транскрипция (фраза ещё не закончена).
    pub partial: String,
    /// Контекст диалога (недавние реплики).
    pub context: Vec<String>,
    /// История разрешённых пользователем команд.
    pub allowed_history: Vec<String>,
    /// Активная задача (идентификатор/описание).
    pub active_task: Option<String>,
    /// Доступные инструменты (пусто — неизвестно, без штрафа).
    pub available_tools: Vec<String>,
    /// Пользовательские сокращения: сокращение → полная форма.
    pub abbreviations: Vec<(String, String)>,
}

impl IntentInput {
    /// Создать вход с частичной транскрипцией.
    pub fn new(partial: impl Into<String>) -> Self {
        Self {
            partial: partial.into(),
            ..Self::default()
        }
    }

    /// Добавить контекст диалога.
    pub fn with_context(mut self, context: Vec<String>) -> Self {
        self.context = context;
        self
    }

    /// Добавить историю разрешённых команд.
    pub fn with_allowed_history(mut self, history: Vec<String>) -> Self {
        self.allowed_history = history;
        self
    }

    /// Задать активную задачу.
    pub fn with_active_task(mut self, task: impl Into<String>) -> Self {
        self.active_task = Some(task.into());
        self
    }

    /// Задать доступные инструменты.
    pub fn with_available_tools(mut self, tools: Vec<String>) -> Self {
        self.available_tools = tools;
        self
    }

    /// Задать сокращения.
    pub fn with_abbreviations(mut self, abbreviations: Vec<(String, String)>) -> Self {
        self.abbreviations = abbreviations;
        self
    }

    /// Нормализованные слова входа с раскрытыми сокращениями.
    pub fn tokens(&self) -> Vec<String> {
        words_with_abbreviations(&self.partial, &self.abbreviations)
    }
}

/// Движок предсказания намерений.
#[derive(Debug, Clone)]
pub struct IntentEngine {
    catalog: IntentCatalog,
    thresholds: Thresholds,
    calibrator: Option<Calibrator>,
}

impl Default for IntentEngine {
    fn default() -> Self {
        Self::builtin()
    }
}

impl IntentEngine {
    /// Создать движок с каталогом намерений.
    pub fn new(catalog: IntentCatalog) -> Self {
        Self {
            catalog,
            thresholds: Thresholds::default(),
            calibrator: None,
        }
    }

    /// Движок со встроенным каталогом.
    pub fn builtin() -> Self {
        Self::new(IntentCatalog::builtin())
    }

    /// Каталог намерений.
    pub fn catalog(&self) -> &IntentCatalog {
        &self.catalog
    }

    /// Пороги уверенности.
    pub fn thresholds(&self) -> &Thresholds {
        &self.thresholds
    }

    /// Заменить пороги уверенности.
    pub fn set_thresholds(&mut self, thresholds: Thresholds) {
        self.thresholds = thresholds;
    }

    /// Есть ли действительная калибровка.
    pub fn is_calibrated(&self) -> bool {
        self.calibrator
            .as_ref()
            .map(Calibrator::is_valid)
            .unwrap_or(false)
    }

    /// Установить калибровку по контрольным примерам (Шаг 9.3).
    pub fn calibrate(&mut self, samples: &[CalibrationSample], bins: usize) {
        self.calibrator = Some(Calibrator::fit(samples, bins));
    }

    /// Предсказать намерение по входу.
    pub fn predict(&self, input: &IntentInput) -> Prediction {
        let tokens = input.tokens();
        let context_tokens: Vec<Vec<String>> = input
            .context
            .iter()
            .map(|c| words_with_abbreviations(c, &input.abbreviations))
            .collect();
        let history_tokens: Vec<Vec<String>> = input
            .allowed_history
            .iter()
            .map(|h| words_with_abbreviations(h, &input.abbreviations))
            .collect();

        let mut candidates: Vec<(Candidate, Vec<MissingInfo>, bool)> = Vec::new();
        for spec in self.catalog.specs() {
            let scored = self.score_intent(
                spec,
                &tokens,
                &context_tokens,
                &history_tokens,
                &input.available_tools,
            );
            if scored.score <= 0.0 {
                continue;
            }
            candidates.push((
                Candidate {
                    name: spec.name.clone(),
                    task_type: spec.task_type,
                    tool: spec.tool.clone(),
                    risk: spec.risk,
                    score: scored.score,
                    slots_filled: scored.missing.is_empty(),
                },
                scored.missing,
                scored.tool_available,
            ));
        }

        // Детерминированный порядок: оценка ↓, затем риск ↑ (безопаснее
        // первым), затем имя ↑.
        candidates.sort_by(|a, b| {
            b.0.score
                .partial_cmp(&a.0.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.risk.cmp(&b.0.risk))
                .then_with(|| a.0.name.cmp(&b.0.name))
        });

        let Some((top, missing, tool_available)) = candidates.first().cloned() else {
            return Prediction::none(Confidence::raw(0.0));
        };

        let confidence = match &self.calibrator {
            Some(calibrator) => calibrator.confidence_for(top.score),
            None => Confidence::raw(top.score),
        };

        let spec = self.catalog.find(&top.name);
        let threshold = self.thresholds.for_task(top.risk, top.task_type);
        let below = confidence.value() < threshold;
        let ambiguous = candidates
            .get(1)
            .map(|(second, _, _)| (top.score - second.score) < self.thresholds.ambiguity_margin)
            .unwrap_or(false);
        let requires_clarification = below || ambiguous || !missing.is_empty();

        let alternatives: Vec<Candidate> = candidates
            .iter()
            .skip(1)
            .take(MAX_ALTERNATIVES)
            .map(|(c, _, _)| c.clone())
            .collect();

        let prep_actions = spec
            .map(|s| {
                PreparationPlan::for_intent(s, tool_available)
                    .actions()
                    .to_vec()
            })
            .unwrap_or_default();

        Prediction {
            intent: Some(top),
            alternatives,
            confidence,
            missing,
            prep_actions,
            requires_clarification,
        }
    }

    /// План подготовки для наиболее вероятного намерения.
    ///
    /// Возвращает только безопасные действия; при отсутствии кандидата —
    /// пустой план.
    pub fn prepare(&self, input: &IntentInput) -> PreparationPlan {
        let prediction = self.predict(input);
        let mut plan = PreparationPlan::default();
        for action in prediction.prep_actions {
            plan.push(action);
        }
        debug_assert!(plan.ensure_safe().is_ok());
        plan
    }

    fn score_intent(
        &self,
        spec: &IntentSpec,
        tokens: &[String],
        context: &[Vec<String>],
        history: &[Vec<String>],
        available_tools: &[String],
    ) -> Scored {
        // Вес слов-признаков — сильное свидетельство принадлежности фразы
        // намерению; заполненный слот — слабое (половина).
        let matched_keywords = spec
            .keywords
            .iter()
            .filter(|keyword| contains_keyword(tokens, keyword))
            .count() as f64;

        let mut filled_slots = 0usize;
        let mut missing = Vec::new();
        for slot in &spec.required {
            let filled = slot
                .synonyms
                .iter()
                .any(|syn| contains_keyword(tokens, syn));
            if filled {
                filled_slots += 1;
            } else {
                missing.push(MissingInfo {
                    slot: slot.name.clone(),
                    question: slot.question.clone(),
                });
            }
        }

        let evidence = matched_keywords + 0.5 * filled_slots as f64;
        if evidence <= 0.0 {
            return Scored {
                score: 0.0,
                missing,
                tool_available: false,
            };
        }

        // Базовая оценка нормируется по «1.5 единицам свидетельства»
        // и оставляет запас для контекста/истории/доступности.
        let mut score = (evidence / 1.5).min(1.0) * 0.85;

        if context
            .iter()
            .any(|line| spec.keywords.iter().any(|k| contains_keyword(line, k)))
        {
            score += 0.10;
        }
        if history
            .iter()
            .any(|line| spec.keywords.iter().any(|k| contains_keyword(line, k)))
        {
            score += 0.10;
        }

        let tool_available = match &spec.tool {
            Some(tool) if !available_tools.is_empty() => {
                let available = available_tools.iter().any(|a| a == tool);
                if available {
                    score += 0.05;
                } else {
                    score -= 0.20;
                }
                available
            }
            // Инструмент отсутствует, либо доступность ещё неизвестна —
            // штрафа нет.
            _ => true,
        };

        Scored {
            score: score.clamp(0.0, 1.0),
            missing,
            tool_available,
        }
    }
}

struct Scored {
    score: f64,
    missing: Vec<MissingInfo>,
    tool_available: bool,
}

/// Уровень риска, при котором исполнение требует подтверждения.
pub const CONFIRM_RISK: RiskLevel = RiskLevel::High;

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::preparation::PrepKind;

    #[test]
    fn predicts_simple_intent_from_partial_phrase() {
        let engine = IntentEngine::builtin();
        let prediction = engine.predict(&IntentInput::new("открой брау"));
        let intent = prediction.intent.unwrap();
        assert_eq!(intent.name, "app.open");
        assert!(prediction.confidence.raw > 0.0);
        assert!(!prediction.confidence.is_calibrated());
        // Предварительные действия только безопасные.
        assert!(prediction.prep_actions.iter().all(|a| a.kind.is_allowed()));
        assert!(prediction
            .prep_actions
            .iter()
            .any(|a| a.kind == PrepKind::DeterminePossibleApps));
    }

    #[test]
    fn returns_alternatives_and_confidence() {
        let engine = IntentEngine::builtin();
        let prediction = engine.predict(&IntentInput::new("найди файл отчёт"));
        assert_eq!(prediction.intent.unwrap().name, "file.find");
        assert!(prediction.alternatives.len() <= MAX_ALTERNATIVES);
        assert!(prediction.confidence.value() > 0.0);
    }

    #[test]
    fn missing_info_asks_clarification() {
        let engine = IntentEngine::builtin();
        // Без слота path уточнение не заполнено.
        let prediction = engine.predict(&IntentInput::new("прочитай документ"));
        assert!(prediction.requires_clarification);
        assert!(!prediction.is_actionable());
        assert!(prediction.clarification_question().is_some());
    }

    #[test]
    fn no_input_gives_no_intent() {
        let engine = IntentEngine::builtin();
        let prediction = engine.predict(&IntentInput::new(""));
        assert!(prediction.intent.is_none());
        assert!(prediction.requires_clarification);
        assert!(prediction.prep_actions.is_empty());
    }

    #[test]
    fn abbreviations_are_expanded_before_matching() {
        let engine = IntentEngine::builtin();
        let abbr = vec![("гром".to_string(), "громкость звук".to_string())];
        let prediction = engine.predict(&IntentInput::new("сделай гром").with_abbreviations(abbr));
        assert_eq!(prediction.intent.unwrap().name, "volume.set");
    }

    #[test]
    fn high_risk_requires_higher_confidence_and_confirmation() {
        let engine = IntentEngine::builtin();
        let prediction = engine.predict(&IntentInput::new("удали файл"));
        let intent = prediction.intent.as_ref().unwrap();
        assert_eq!(intent.name, "file.delete");
        assert_eq!(intent.risk, RiskLevel::High);
        // Порог высокого риска выше, чем для справочной задачи.
        assert!(
            engine
                .thresholds()
                .for_task(RiskLevel::High, intent.task_type)
                > engine
                    .thresholds()
                    .for_task(RiskLevel::Low, crate::intent::TaskType::Question)
        );
    }

    #[test]
    fn prepare_returns_only_safe_actions_for_dangerous_intent() {
        let engine = IntentEngine::builtin();
        let plan = engine.prepare(&IntentInput::new("удали файл"));
        assert!(plan.ensure_safe().is_ok());
        assert!(plan.actions().iter().all(|a| a.kind.is_allowed()));
        assert!(plan.actions().iter().all(|a| !a.kind.is_irreversible()));
    }

    #[test]
    fn unavailable_tool_lowers_score() {
        let engine = IntentEngine::builtin();
        let with_tool = engine.predict(
            &IntentInput::new("открой браузер").with_available_tools(vec!["app.open".to_string()]),
        );
        let without = engine.predict(
            &IntentInput::new("открой браузер").with_available_tools(vec!["time.get".to_string()]),
        );
        let a = with_tool.intent.unwrap().score;
        let b = without.intent.unwrap().score;
        assert!(a > b, "доступный инструмент повышает оценку");
    }

    #[test]
    fn history_and_context_boost_score() {
        let engine = IntentEngine::builtin();
        let base = engine
            .predict(&IntentInput::new("открой"))
            .intent
            .unwrap()
            .score;
        let boosted = engine
            .predict(
                &IntentInput::new("открой")
                    .with_context(vec!["раньше открывал браузер".to_string()])
                    .with_allowed_history(vec!["открой браузер".to_string()]),
            )
            .intent
            .unwrap()
            .score;
        assert!(boosted > base, "контекст и история повышают оценку");
    }
}
