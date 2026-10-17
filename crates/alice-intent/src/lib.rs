//! # alice-intent — предсказание намерений (Этап 9)
//!
//! Крейт реализует раздел XII спецификации ALICE:
//!
//! - **Шаг 9.1. Predictive Intent Engine** ([`engine`]): получает частичную
//!   транскрипцию, контекст диалога, историю разрешённых команд, активную
//!   задачу, доступные инструменты и пользовательские сокращения; возвращает
//!   предполагаемое намерение, альтернативы, уверенность, недостающие сведения
//!   и допустимые предварительные действия ([`catalog`] — каталог намерений,
//!   [`normalize`] — нормализация частичного ввода).
//! - **Шаг 9.2. Разделение подготовки и выполнения** ([`preparation`]):
//!   до окончания фразы разрешены только четыре безопасных действия
//!   (загрузить справку, подготовить кандидатов, определить приложения,
//!   проверить доступность инструмента). Запрещённые операции (удаление,
//!   отправка, публикация, смена настроек, административные команды,
//!   необратимые действия) структурно невозможны: белый список.
//! - **Шаг 9.3. Пороги уверенности** ([`confidence`], [`quality`]): порог
//!   зависит от типа задачи и риска; неоднозначные запросы требуют
//!   уточнения; сырая оценка честно помечена как неоткалиброванная, а
//!   калибровка строится на контрольных примерах ([`quality::evaluate`]).
//! - **Шаг 9.4. Отмена предположения** ([`session`]): если продолжение фразы
//!   изменило смысл — подготовленные действия отменяются, временное
//!   состояние очищается, устаревший план не запускается, новая
//!   интерпретация учитывается.
//!
//! Критерий завершения этапа: Элис способна быстрее готовиться к вероятным
//! действиям, не исполняя опасные или неподтверждённые команды. Движок
//! намерений не имеет доступа к инструментам и работает только с
//! безопасной подготовкой; исполнение — задача планировщика (Этап 4) после
//! подтверждения.

pub mod catalog;
pub mod confidence;
pub mod engine;
pub mod intent;
pub mod normalize;
pub mod preparation;
pub mod quality;
pub mod session;

pub use catalog::IntentCatalog;
pub use confidence::{
    CalibrationSample, Calibrator, Confidence, Thresholds, MIN_CALIBRATION_SAMPLES,
};
pub use engine::{IntentEngine, IntentInput, CONFIRM_RISK, MAX_ALTERNATIVES};
pub use intent::{Candidate, IntentSpec, MissingInfo, Prediction, ReadyPlan, Slot, TaskType};
pub use preparation::{PrepKind, PreparationPlan, PreparatoryAction};
pub use quality::{
    calibrate_engine, calibration_samples, evaluate, Mismatch, PredictionCase, QualityReport,
};
pub use session::{AcceptOutcome, CancelOutcome, PredictionSession, SessionUpdate, TakeOutcome};

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn end_to_end_flow_is_safe_and_prepares_only() {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();

        // Пользователь начинает фразу — движок уже готовит безопасно.
        let update = session.update(&IntentInput::new("открой брау"), &engine);
        assert_eq!(update.prediction.intent.as_ref().unwrap().name, "app.open");
        assert!(session.prepared().ensure_safe().is_ok());

        // Фраза закончена, сведения есть — можно готовить исполнение.
        session.update(&IntentInput::new("открой браузер firefox"), &engine);
        let plan = match session.accept(false) {
            AcceptOutcome::Ready(plan) => plan,
            other => panic!("ожидался Ready, получено {other:?}"),
        };
        assert_eq!(plan.intent, "app.open");
        assert_eq!(plan.risk, alice_tasks::RiskLevel::Medium);

        // Движок намерений сам ничего не исполнил: у него нет инструментов,
        // только план подготовки.
        assert!(session.prepared().ensure_safe().is_ok());
    }
}
