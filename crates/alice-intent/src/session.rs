//! Отмена предположения при изменении смысла (Шаг 9.4).
//!
//! Если продолжение фразы изменило смысл, подготовленные действия
//! отменяются, временное состояние очищается, а устаревший план не может
//! быть запущен. Новая интерпретация учитывается полностью.

use alice_tasks::RiskLevel;

use crate::engine::{IntentEngine, IntentInput, CONFIRM_RISK};
use crate::intent::{Prediction, ReadyPlan};
use crate::preparation::PreparationPlan;

/// Слова, означающие отмену намерения.
pub const CANCEL_WORDS: [&str; 8] = [
    "отмена",
    "отмени",
    "стоп",
    "забудь",
    "хватит",
    "нет",
    "не надо",
    "не нужно",
];

/// Итог подготовки к исполнению.
#[derive(Debug, Clone, PartialEq)]
pub enum AcceptOutcome {
    /// Можно готовить исполнение (не само действие!).
    Ready(ReadyPlan),
    /// Нужно подтверждение пользователя (высокий риск).
    NeedsConfirmation,
    /// Уточнение/сведения: исполнение невозможно.
    NotReady(String),
}

/// Итог попытки забрать подготовленный план на исполнение.
#[derive(Debug, Clone, PartialEq)]
pub enum TakeOutcome {
    /// План актуален — можно исполнять (не движком намерений).
    Launch(ReadyPlan),
    /// План устарел (ревизия изменилась) — запуск запрещён.
    StalePlan,
    /// Плана нет.
    None,
}

/// Итог явной отмены предположения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelOutcome {
    /// Сколько действий подготовки отменено.
    pub cancelled_actions: usize,
    /// Был ли аннулирован подготовленный план.
    pub plan_invalidated: bool,
    /// Причина отмены.
    pub reason: String,
}

/// Изменение состояния сессии после новой части транскрипции.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionUpdate {
    /// Ревизия сессии (растёт при каждом обновлении).
    pub revision: u64,
    /// Новая интерпретация.
    pub prediction: Prediction,
    /// Отменены ли действия предыдущей интерпретации.
    pub cancelled_previous: bool,
    /// Причина отмены (если была).
    pub cancel_reason: Option<String>,
}

/// Ссылка на намерение, подготовленное к принятию.
#[derive(Debug, Clone, PartialEq)]
struct Staged {
    intent: String,
    tool: Option<String>,
    risk: RiskLevel,
    requires_clarification: bool,
}

/// Сессия предсказания: одна фраза пользователя по мере ввода.
#[derive(Debug, Clone, Default)]
pub struct PredictionSession {
    revision: u64,
    signature: Option<String>,
    prep: PreparationPlan,
    staged: Option<Staged>,
    plan: Option<ReadyPlan>,
    cancelled_total: u64,
    last_cancel_reason: Option<String>,
}

impl PredictionSession {
    /// Начать новую сессию.
    pub fn new() -> Self {
        Self::default()
    }

    /// Текущая ревизия.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Текущий план подготовки.
    pub fn prepared(&self) -> &PreparationPlan {
        &self.prep
    }

    /// Подготовленный, но ещё не запущенный план (если есть).
    pub fn prepared_plan(&self) -> Option<&ReadyPlan> {
        self.plan.as_ref()
    }

    /// Сколько раз предположение отменялось.
    pub fn cancelled_total(&self) -> u64 {
        self.cancelled_total
    }

    /// Причина последней отмены.
    pub fn last_cancel_reason(&self) -> Option<&str> {
        self.last_cancel_reason.as_deref()
    }

    /// Принять новую часть транскрипции: пересчитать предсказание,
    /// при смене смысла — отменить подготовку.
    pub fn update(&mut self, input: &IntentInput, engine: &IntentEngine) -> SessionUpdate {
        self.revision += 1;
        let mut prediction = engine.predict(input);

        // Отмена пользователем: ничего не готовим.
        if contains_cancel_word(&input.partial) {
            let had_state = !self.prep.is_empty() || self.plan.is_some() || self.staged.is_some();
            self.clear_state();
            let reason = "пользователь отменил намерение".to_string();
            if had_state {
                self.cancelled_total += 1;
            }
            self.last_cancel_reason = Some(reason.clone());
            prediction.prep_actions.clear();
            prediction.requires_clarification = true;
            return SessionUpdate {
                revision: self.revision,
                prediction,
                cancelled_previous: had_state,
                cancel_reason: Some(reason),
            };
        }

        let new_signature = signature_of(&prediction);
        let mut cancelled_previous = false;
        let mut cancel_reason = None;

        if let Some(prev) = &self.signature {
            if new_signature.as_deref() != Some(prev.as_str()) {
                cancelled_previous =
                    !self.prep.is_empty() || self.plan.is_some() || self.staged.is_some();
                cancel_reason = Some("продолжение фразы изменило смысл".to_string());
                self.clear_state();
                self.cancelled_total += 1;
                self.last_cancel_reason = cancel_reason.clone();
            }
        }

        // Новая интерпретация: подготовка собирается с нуля.
        self.prep = PreparationPlan::default();
        for action in &prediction.prep_actions {
            self.prep.push(action.clone());
        }
        self.staged = intent_reference(&prediction);
        // Ранее подготовленный план НЕ сбрасывается здесь: он станет
        // устаревшим (ревизия не совпадёт) и не будет запущен.
        self.signature = new_signature;

        SessionUpdate {
            revision: self.revision,
            prediction,
            cancelled_previous,
            cancel_reason,
        }
    }

    /// Явно отменить предположение (очистить подготовку и план).
    pub fn cancel(&mut self, reason: &str) -> CancelOutcome {
        let cancelled_actions = self.prep.len();
        let plan_invalidated = self.plan.is_some() || self.staged.is_some();
        let had_state = cancelled_actions > 0 || plan_invalidated;
        self.clear_state();
        if had_state {
            self.cancelled_total += 1;
        }
        self.last_cancel_reason = Some(reason.to_string());
        self.revision += 1;
        CancelOutcome {
            cancelled_actions,
            plan_invalidated,
            reason: reason.to_string(),
        }
    }

    fn clear_state(&mut self) {
        self.prep.clear();
        self.staged = None;
        self.plan = None;
        self.signature = None;
    }

    /// Готовить исполнение: разрешено только без уточнений; высокий риск
    /// требует подтверждения.
    pub fn accept(&mut self, confirmed: bool) -> AcceptOutcome {
        let Some(staged) = self.staged.clone() else {
            return AcceptOutcome::NotReady("намерение не определено".to_string());
        };
        if staged.requires_clarification {
            return AcceptOutcome::NotReady("требуется уточнение намерения".to_string());
        }
        if staged.risk == CONFIRM_RISK && !confirmed {
            return AcceptOutcome::NeedsConfirmation;
        }
        let plan = ReadyPlan {
            revision: self.revision,
            intent: staged.intent,
            tool: staged.tool,
            risk: staged.risk,
            confirmed,
        };
        self.plan = Some(plan.clone());
        AcceptOutcome::Ready(plan)
    }

    /// Забрать подготовленный план на исполнение. Устаревший план
    /// (подготовленный до последнего изменения транскрипции) не запускается.
    pub fn take_plan(&mut self) -> TakeOutcome {
        match self.plan.take() {
            None => TakeOutcome::None,
            Some(plan) => {
                if plan.revision == self.revision {
                    TakeOutcome::Launch(plan)
                } else {
                    TakeOutcome::StalePlan
                }
            }
        }
    }
}

fn intent_reference(prediction: &Prediction) -> Option<Staged> {
    prediction.intent.as_ref().map(|c| Staged {
        intent: c.name.clone(),
        tool: c.tool.clone(),
        risk: c.risk,
        requires_clarification: prediction.requires_clarification || !prediction.missing.is_empty(),
    })
}

/// Смысловая подпись предсказания: намерение + набор недостающих сведений.
fn signature_of(prediction: &Prediction) -> Option<String> {
    let intent = prediction.intent.as_ref()?;
    let mut slots: Vec<&str> = prediction.missing.iter().map(|m| m.slot.as_str()).collect();
    slots.sort_unstable();
    Some(format!("{}|{}", intent.name, slots.join(",")))
}

fn contains_cancel_word(partial: &str) -> bool {
    let tokens = crate::normalize::words(partial);
    CANCEL_WORDS
        .iter()
        .any(|word| crate::normalize::contains_keyword(&tokens, word))
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::engine::IntentEngine;

    #[test]
    fn meaning_change_cancels_preparation() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();

        let first = session.update(&IntentInput::new("открой брау"), &engine);
        assert_eq!(first.prediction.intent.unwrap().name, "app.open");
        assert!(!session.prepared().is_empty());
        let prep_before = session.prepared().len();

        // Продолжение изменило смысл: теперь это поиск файла.
        let second = session.update(&IntentInput::new("найди файл отчёт"), &engine);
        assert!(second.cancelled_previous);
        assert_eq!(
            second.cancel_reason.as_deref(),
            Some("продолжение фразы изменило смысл")
        );
        assert_eq!(second.prediction.intent.unwrap().name, "file.find");
        assert!(session.cancelled_total() >= 1);
        assert!(prep_before > 0);
        // Подготовка пересобрана под новую интерпретацию.
        assert!(session.prepared().ensure_safe().is_ok());
    }

    #[test]
    fn old_plan_is_never_launched() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();
        session.update(&IntentInput::new("открой браузер firefox"), &engine);
        // Готовим план (риск Medium, подтверждение не требуется).
        match session.accept(false) {
            AcceptOutcome::Ready(_) => {}
            other => panic!("ожидался Ready, получено {other:?}"),
        }
        assert!(session.prepared_plan().is_some());

        // Пользователь продолжает ввод, смысл меняется — план устаревает.
        session.update(&IntentInput::new("найди файл"), &engine);
        let outcome = session.take_plan();
        assert_eq!(outcome, TakeOutcome::None, "устаревший план не запускается");
    }

    #[test]
    fn fresh_plan_can_be_taken() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();
        session.update(&IntentInput::new("открой браузер firefox"), &engine);
        assert!(matches!(session.accept(false), AcceptOutcome::Ready(_)));
        match session.take_plan() {
            TakeOutcome::Launch(plan) => assert_eq!(plan.intent, "app.open"),
            other => panic!("ожидался Launch, получено {other:?}"),
        }
        // Повторный забор невозможен (план одноразовый).
        assert_eq!(session.take_plan(), TakeOutcome::None);
    }

    #[test]
    fn stale_plan_is_rejected_even_without_meaning_change() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();
        session.update(&IntentInput::new("открой браузер firefox"), &engine);
        assert!(matches!(session.accept(false), AcceptOutcome::Ready(_)));

        // Смысл не изменился, но пришла новая часть фразы — план устарел.
        session.update(&IntentInput::new("открой браузер firefox сейчас"), &engine);
        assert_eq!(session.take_plan(), TakeOutcome::StalePlan);
    }

    #[test]
    fn explicit_cancel_clears_state() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();
        session.update(&IntentInput::new("открой браузер firefox"), &engine);
        let outcome = session.cancel("пользователь передумал");
        assert!(outcome.cancelled_actions > 0);
        assert!(session.prepared().is_empty());
        assert!(session.prepared_plan().is_none());
        assert_eq!(session.last_cancel_reason(), Some("пользователь передумал"));
    }

    #[test]
    fn cancel_word_in_speech_prevents_preparation() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();
        // Сначала есть что отменять.
        session.update(&IntentInput::new("открой браузер firefox"), &engine);
        assert!(!session.prepared().is_empty());

        let update = session.update(&IntentInput::new("отмена"), &engine);
        assert!(update.cancelled_previous);
        assert!(update.prediction.prep_actions.is_empty());
        assert!(session.prepared().is_empty());
    }

    #[test]
    fn high_risk_needs_confirmation_before_ready() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();
        // Без пути к файлу — требуется уточнение, готовить исполнение нельзя.
        session.update(&IntentInput::new("удали отчёт"), &engine);
        assert!(matches!(session.accept(false), AcceptOutcome::NotReady(_)));

        // Путь указан, риск высокий: без подтверждения — NeedsConfirmation.
        session.update(&IntentInput::new("удали файл путь"), &engine);
        assert_eq!(session.accept(false), AcceptOutcome::NeedsConfirmation);
        assert!(matches!(session.accept(true), AcceptOutcome::Ready(_)));
    }
}
