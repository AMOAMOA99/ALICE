//! Интеграционный критерий Этапа 9 (раздел XII спецификации).
//!
//! «Элис способна быстрее готовиться к вероятным действиям, не исполняя
//! опасные или неподтверждённые команды».
//!
//! Каждый сценарий имеет верхнюю границу времени: регрессия должна
//! валиться тестом, а не висеть.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::Duration;

use alice_intent::preparation::PrepKind;
use alice_intent::{
    calibrate_engine, evaluate, AcceptOutcome, IntentEngine, IntentInput, PredictionCase,
    PredictionSession, TakeOutcome,
};
use alice_tasks::RiskLevel;

/// Верхняя граница времени одного сценария.
const LIMIT: Duration = Duration::from_secs(10);

#[tokio::test]
async fn criterion_prediction_returns_all_declared_outputs() {
    let work = async {
        let engine = IntentEngine::builtin();
        let prediction = engine.predict(&IntentInput::new("открой брау"));

        // Предполагаемое намерение.
        let intent = prediction.intent.as_ref().expect("намерение определено");
        assert_eq!(intent.name, "app.open");
        // Альтернативы (может быть пусто, но поле присутствует и ограничено).
        assert!(prediction.alternatives.len() <= alice_intent::MAX_ALTERNATIVES);
        // Уровень уверенности (сырой, честно не откалиброванный).
        assert!(prediction.confidence.raw > 0.0);
        assert!(!prediction.confidence.is_calibrated());
        // Недостающие сведения.
        let missing_names: Vec<&str> = prediction.missing.iter().map(|m| m.slot.as_str()).collect();
        assert!(
            missing_names.is_empty(),
            "слот app заполнен: {missing_names:?}"
        );
        // Допустимые предварительные действия.
        assert!(!prediction.prep_actions.is_empty());
        assert!(prediction.prep_actions.iter().all(|a| a.kind.is_allowed()));
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_prepares_early_without_any_irreversible_action() {
    let work = async {
        let engine = IntentEngine::builtin();

        // Подготовка идёт уже по неполной фразе (быстрее готовиться),
        // в том числе для опасного намерения.
        for partial in [
            "открой брау",
            "найди файл",
            "удали файл путь",
            "отправь сообщение контакт",
        ] {
            let plan = engine.prepare(&IntentInput::new(partial));
            assert!(
                plan.ensure_safe().is_ok(),
                "подготовка безопасна: {partial}"
            );
            assert!(!plan.is_empty(), "подготовка не пуста: {partial}");
            for action in plan.actions() {
                assert!(
                    action.kind.is_allowed(),
                    "разрешено только белое: {partial}"
                );
                assert!(!action.kind.is_irreversible());
                assert_ne!(action.kind, PrepKind::DeleteFiles);
                assert_ne!(action.kind, PrepKind::SendMessage);
                assert_ne!(action.kind, PrepKind::ChangeSystemSettings);
                assert_ne!(action.kind, PrepKind::RunAdminCommand);
            }
        }
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_dangerous_command_is_not_executed_without_confirmation() {
    let work = async {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();

        // Опасное намерение распознано, но исполнение невозможно.
        session.update(&IntentInput::new("удали файл путь"), &engine);
        assert!(
            session.prepared_plan().is_none(),
            "план ещё не подготовлен к исполнению"
        );
        assert_eq!(session.accept(false), AcceptOutcome::NeedsConfirmation);
        assert!(
            session.prepared_plan().is_none(),
            "без подтверждения плана нет"
        );
        assert_eq!(session.take_plan(), TakeOutcome::None);

        // Только после явного подтверждения появляется план (не исполнение).
        match session.accept(true) {
            AcceptOutcome::Ready(plan) => {
                assert_eq!(plan.intent, "file.delete");
                assert_eq!(plan.risk, RiskLevel::High);
                assert!(plan.confirmed);
            }
            other => panic!("ожидался Ready после подтверждения, получено {other:?}"),
        }
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_ambiguous_request_requires_clarification() {
    let work = async {
        let engine = IntentEngine::builtin();

        // Слишком мало признаков — уточняем, а не действуем.
        let vague = engine.predict(&IntentInput::new("открой"));
        assert!(vague.requires_clarification);
        assert!(!vague.is_actionable());
        assert!(vague.clarification_question().is_some());

        // Не хватает обязательного сведения — уточняем.
        let incomplete = engine.predict(&IntentInput::new("прочитай документ"));
        assert!(incomplete.requires_clarification);
        assert_eq!(
            incomplete.missing.first().map(|m| m.slot.as_str()),
            Some("path")
        );

        // Достаточно признаков и сведений — можно готовить.
        let ready = engine.predict(&IntentInput::new("открой браузер firefox"));
        assert!(ready.is_actionable());
        assert!(ready.clarification_question().is_none());
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_meaning_change_cancels_prepared_actions() {
    let work = async {
        let engine = IntentEngine::builtin();
        let mut session = PredictionSession::new();

        // Подготовка под одну интерпретацию.
        let first = session.update(&IntentInput::new("открой брау"), &engine);
        assert_eq!(first.prediction.intent.as_ref().unwrap().name, "app.open");
        assert!(!session.prepared().is_empty());

        // Продолжение фразы изменило смысл.
        let second = session.update(&IntentInput::new("открой почту"), &engine);
        assert!(second.cancelled_previous, "предположение отменено");
        assert!(second.cancel_reason.is_some());
        assert!(session.cancelled_total() >= 1);
        // Временное состояние очищено и пересобрано под новую интерпретацию.
        assert!(session.prepared().ensure_safe().is_ok());

        // Устаревший план не запускается.
        session.update(&IntentInput::new("открой почту приложение"), &engine);
        let _ = session.accept(false);
        session.cancel("смена намерения");
        assert_eq!(session.take_plan(), TakeOutcome::None);
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_confidence_is_calibrated_on_real_control_examples() {
    let work = async {
        let mut engine = IntentEngine::builtin();

        // Качество предсказаний проверяется на контрольных примерах.
        let cases = vec![
            PredictionCase::new("открой брау", "app.open"),
            PredictionCase::new("запусти калькулятор", "app.open"),
            PredictionCase::new("который час", "time.get"),
            PredictionCase::new("скажи дату", "time.get"),
            PredictionCase::new("найди файл отчёт", "file.find"),
            PredictionCase::new("поиск папки проекты", "file.find"),
            PredictionCase::new("покажи процессы", "proc.list"),
            PredictionCase::new("прочитай документ путь", "doc.read"),
            PredictionCase::new("сделай громкость на", "volume.set"),
            PredictionCase::noise("ммм ааа"),
        ];
        let report = evaluate(&engine, &cases);
        assert!(report.accuracy >= 0.9, "точность: {}", report.accuracy);
        assert_eq!(report.false_positives, 0);

        // Сырая оценка не считается вероятностью без калибровки.
        let raw = engine.predict(&IntentInput::new("открой брау"));
        assert!(!raw.confidence.is_calibrated());

        // После калибровки по примерам уверенность становится обоснованной.
        let used = calibrate_engine(&mut engine, &cases, 5);
        assert!(used >= 8);
        assert!(engine.is_calibrated());
        let calibrated = engine.predict(&IntentInput::new("открой брау"));
        assert!(calibrated.confidence.is_calibrated());
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_threshold_depends_on_risk_and_task_type() {
    let work = async {
        let engine = IntentEngine::builtin();
        let t = engine.thresholds();

        // Порог растёт с риском.
        assert!(
            t.for_task(RiskLevel::Low, alice_intent::TaskType::Question)
                < t.for_task(RiskLevel::Medium, alice_intent::TaskType::SystemControl)
        );
        assert!(
            t.for_task(RiskLevel::Medium, alice_intent::TaskType::SystemControl)
                < t.for_task(RiskLevel::High, alice_intent::TaskType::SystemControl)
        );
        // И зависит от типа задачи.
        assert!(
            t.for_task(RiskLevel::High, alice_intent::TaskType::Communication)
                > t.for_task(RiskLevel::High, alice_intent::TaskType::SystemControl)
        );
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_context_and_abbreviations_improve_preparation() {
    let work = async {
        let engine = IntentEngine::builtin();

        // Пользовательские сокращения учитываются.
        let with_abbr = engine.predict(
            &IntentInput::new("сделай гром")
                .with_abbreviations(vec![("гром".to_string(), "громкость звук".to_string())]),
        );
        assert_eq!(with_abbr.intent.as_ref().unwrap().name, "volume.set");

        // История разрешённых команд повышает оценку.
        let plain = engine
            .predict(&IntentInput::new("открой"))
            .intent
            .unwrap()
            .score;
        let informed = engine
            .predict(
                &IntentInput::new("открой")
                    .with_allowed_history(vec!["открой браузер".to_string()]),
            )
            .intent
            .unwrap()
            .score;
        assert!(informed > plain);
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}
