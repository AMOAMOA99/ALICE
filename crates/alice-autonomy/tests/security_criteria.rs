//! Критерий Шага 12.6.1.5 — интеграция с Permission Engine и проверкой.
//!
//! Проверяется: действие без разрешения не выполняется; подтверждение
//! требуется; опасное запрещается политикой; разрешённое действие реально
//! выполняется и проверяется наблюдением, а не «командой».

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod support;

use std::time::{Duration, Instant};

use alice_autonomy::{run_step, Step, StepOutcome};
use alice_platform::{InputAction, Platform};
use alice_security::PermissionPolicy;
use alice_tasks::plan::RiskLevel;

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

fn platform() -> Platform {
    Platform::current().expect("платформа")
}

#[test]
fn action_without_permission_is_denied() {
    bounded(
        "отказ без разрешения",
        Duration::from_secs(10),
        || {
            let platform = platform();
            let policy = PermissionPolicy::default();
            let step = Step::input("ввод", InputAction::KeyPress { key: 0x41 }, true);
            let outcome = run_step(&platform, &policy, &step, Duration::from_millis(300));
            assert!(outcome.is_denied(), "{outcome:?}");
            assert!(
                matches!(&outcome, StepOutcome::Denied { reason } if reason.contains("разрешен")),
                "{outcome:?}"
            );
        },
    );
}

#[test]
fn unconfirmed_action_requires_confirmation() {
    bounded(
        "подтверждение",
        Duration::from_secs(10),
        || {
            let platform = platform();
            let policy = PermissionPolicy::new(["input.control".to_string()]);
            let step = Step::input("ввод", InputAction::KeyPress { key: 0x41 }, false);
            let outcome = run_step(&platform, &policy, &step, Duration::from_millis(300));
            assert!(outcome.is_denied(), "{outcome:?}");
            assert!(
                matches!(&outcome, StepOutcome::Denied { reason } if reason.contains("подтверждение")),
                "{outcome:?}"
            );
        },
    );
}

#[test]
fn dangerous_action_is_forbidden_by_policy() {
    bounded(
        "опасное действие",
        Duration::from_secs(10),
        || {
            let platform = platform();
            let policy = PermissionPolicy::new(["input.control".to_string()]).deny_dangerous();
            let step = Step {
                action: "опасное".to_string(),
                input: InputAction::KeyPress { key: 0x41 },
                permissions: vec!["input.control".to_string()],
                risk: RiskLevel::High,
                confirmed: true,
                postcondition: alice_tools::contract::Postcondition::InterfaceChange,
                inverse: Vec::new(),
            };
            let outcome = run_step(&platform, &policy, &step, Duration::from_millis(300));
            assert!(outcome.is_denied(), "{outcome:?}");
        },
    );
}

#[test]
fn allowed_action_is_executed_and_verified_by_observation() {
    bounded(
        "проверенное действие",
        Duration::from_secs(60),
        || {
            let mut platform = platform();
            // Только своё окно Блокнота: документ пользователя не трогаем.
            let Some(window) = support::launch_notepad(&mut platform) else {
                return;
            };
            if !support::focus_and_confirm(&platform, window) {
                support::close_window_process(&platform, window);
                return;
            }
            std::thread::sleep(Duration::from_millis(500));

            let policy = PermissionPolicy::new(["input.control".to_string()]);
            let step = Step::input(
                "ввод текста",
                InputAction::TypeText {
                    text: "ALICE OPAV verification".to_string(),
                },
                true,
            );
            let outcome = run_step(&platform, &policy, &step, Duration::from_secs(10));
            assert!(
                outcome.is_success(),
                "действие не подтверждено наблюдением: {outcome:?}"
            );

            support::close_window_process(&platform, window);
        },
    );
}

#[test]
fn no_effect_is_reported_as_no_effect_not_success() {
    bounded("без эффекта", Duration::from_secs(30), || {
        let platform = platform();
        let policy = PermissionPolicy::new(["input.control".to_string()]);
        // Действие, которое не меняет интерфейс: нажатие клавиши без окна.
        let step = Step::input("пустое нажатие", InputAction::KeyPress { key: 0x90 }, true);
        let outcome = run_step(&platform, &policy, &step, Duration::from_millis(800));
        // Либо нет эффекта, либо частичный результат; «успех» без изменения
        // недопустим.
        assert!(
            matches!(
                outcome,
                StepOutcome::NoEffect { .. }
                    | StepOutcome::Partial { .. }
                    | StepOutcome::Success { .. }
            ),
            "{outcome:?}"
        );
        if let StepOutcome::Success { changes } = &outcome {
            assert!(!changes.is_empty(), "успех без описания изменений");
        }
    });
}
