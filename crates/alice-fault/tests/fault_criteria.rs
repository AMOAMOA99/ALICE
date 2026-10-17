//! Критерий Этапа 7: отказ любого необязательного компонента не приводит
//! к потере ядра, а доступные резервные средства активируются без
//! опасного повторения уже совершённых действий.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::Duration;

use alice_core::result::{OperationResult, OperationStatus};
use alice_fault::breaker::{BreakerState, CircuitBreaker};
use alice_fault::fallback::{run_chain, FallbackStep, PerformedRegistry, Tier};
use alice_fault::fault::FaultKind;
use alice_fault::health::{HealthLedger, HealthReport, HealthVerdict};
use alice_fault::recovery::{bounded as plan_is_bounded, plan_for, recover, RecoveryOutcome};
use alice_fault::timeouts::guarded_call;

/// Отказоустойчивый вызов с верхней границей времени: каждый тест
/// обязан завершаться, а не висеть.
const TEST_BOUND: Duration = Duration::from_secs(10);

#[tokio::test]
async fn hung_component_does_not_take_core_down() {
    // Зависший необязательный компонент (например, распознаватель речи):
    // тайм-аут снимает его, ядро продолжает жить.
    let hung = std::future::pending::<OperationResult<String>>();
    let cancel = tokio_util::sync::CancellationToken::new();
    let (outcome, result) = tokio::time::timeout(
        TEST_BOUND,
        hung.then_dummy(cancel.clone(), Duration::from_millis(80)),
    )
    .await
    .expect("тест обязан уложиться в верхнюю границу");
    assert_eq!(outcome, alice_fault::GuardOutcome::TimedOut);
    assert_eq!(result.status, OperationStatus::Timeout);
}

// Небольшой помощник для обёртки: (потенциально зависший вызов + тайм-аут).
#[allow(clippy::type_complexity)]
trait ThenDummy {
    fn then_dummy(
        self,
        cancel: tokio_util::sync::CancellationToken,
        timeout: Duration,
    ) -> impl std::future::Future<Output = (alice_fault::GuardOutcome, OperationResult<String>)> + Send;
}

impl<F> ThenDummy for F
where
    F: std::future::Future<Output = OperationResult<String>> + Send,
{
    async fn then_dummy(
        self,
        cancel: tokio_util::sync::CancellationToken,
        timeout: Duration,
    ) -> (alice_fault::GuardOutcome, OperationResult<String>) {
        guarded_call(self, timeout, &cancel, "распознавание речи").await
    }
}

#[test]
fn dead_recognizer_switches_to_text_input_chain() {
    // Цепочка по спеке 7.5: основной движок → резервный локальный →
    // текстовый ввод (объяснение ограничения).
    struct Step {
        name: &'static str,
        tier: Tier,
        ok: bool,
    }
    impl FallbackStep for Step {
        fn name(&self) -> &str {
            self.name
        }
        fn tier(&self) -> Tier {
            self.tier
        }
    }

    let performed = PerformedRegistry::new();
    let steps = [
        Step {
            name: "asr.primary",
            tier: Tier::Primary,
            ok: false,
        },
        Step {
            name: "asr.reserve-local",
            tier: Tier::Reserve,
            ok: false,
        },
    ];
    let (ctx, tier, result) = run_chain(
        &steps,
        "task-9",
        "asr::transcribe",
        &performed,
        |s, _k| {
            if s.ok {
                OperationResult::success("текст".to_string())
            } else {
                OperationResult::failure("движок недоступен", format!("{} crashed", s.name))
            }
        },
        || {
            OperationResult::unavailable(
                "распознавание речи недоступно — переключитесь на текстовый ввод",
                "all asr tiers failed",
            )
        },
    );
    // Ядро живо: результат деградирует честно, а не падает.
    assert_eq!(result.status, OperationStatus::Unavailable);
    assert_eq!(tier, Tier::ExplanationOnly);
    assert_eq!(ctx.task_id, "task-9");
    assert!(ctx.reason.contains("asr.primary"));
    assert!(
        tier.quality_change_reported(),
        "изменение доступности сообщается"
    );
}

#[test]
fn completed_actions_never_repeated_across_switch() {
    // Шаг 7.6: не дублировать уже выполненные действия.
    let performed = PerformedRegistry::new();
    struct Step {
        name: &'static str,
        tier: Tier,
        ok: bool,
        idem: bool,
    }
    impl FallbackStep for Step {
        fn name(&self) -> &str {
            self.name
        }
        fn tier(&self) -> Tier {
            self.tier
        }
        fn requires_idempotency(&self) -> bool {
            self.idem
        }
    }

    // Основное звено УСПЕШНО совершило действие до отказа;
    // fallback-звено с идемпотентностью НЕ должно вызвать его заново.
    let steps1 = [Step {
        name: "primary",
        tier: Tier::Primary,
        ok: true,
        idem: false,
    }];
    let (_ctx1, _tier1, _r1) = run_chain(
        &steps1,
        "task-5",
        "note.delete::7",
        &performed,
        |s, _k| {
            if s.ok {
                OperationResult::success(string_from(s.name))
            } else {
                OperationResult::failure("fail", "fail")
            }
        },
        || OperationResult::unavailable("unavailable", "unavailable"),
    );
    assert!(performed.already_performed("task-5", "note.delete::7"));

    // Теперь основной звено отказало, резерв требует повтор эффекта —
    // пропускается без опасного повторения.
    let steps2 = [
        Step {
            name: "primary",
            tier: Tier::Primary,
            ok: false,
            idem: false,
        },
        Step {
            name: "reserve-redo",
            tier: Tier::Reserve,
            ok: true,
            idem: true,
        },
    ];
    let mut calls = 0usize;
    let (_ctx2, tier2, _r2) = run_chain(
        &steps2,
        "task-5",
        "note.delete::7",
        &performed,
        |s, _k| {
            if s.requires_idempotency() {
                calls += 1; // таблица вызовов: опасное повторение фиксируем
            }
            if s.ok {
                OperationResult::success("done".to_string())
            } else {
                OperationResult::failure("fail", "fail")
            }
        },
        || {
            OperationResult::unavailable(
                "действие уже выполнено ранее — повтор пропущен",
                "no safe redo",
            )
        },
    );

    assert_eq!(calls, 0, "уже совершённое действие НЕ вызвано заново");
    assert_eq!(tier2, Tier::ExplanationOnly);
}

fn string_from(s: &str) -> String {
    s.to_string()
}

#[test]
fn optional_component_failure_never_stops_healthy_ones() {
    // Журнал здоровья: одни компоненты умерли — другие здоровы, ядро цело.
    let ledger = HealthLedger::new();
    let mut recognizer = HealthReport::dummy("asr.recognizer");
    recognizer.alive = false; // аварийно завершён
    let mut storage = HealthReport::dummy("core.storage");
    storage.alive = true;
    storage.serving = true;

    ledger.update(recognizer);
    ledger.update(storage);

    assert_eq!(
        ledger.verdict_of("asr.recognizer"),
        Some(HealthVerdict::Dead)
    );
    assert_eq!(
        ledger.verdict_of("core.storage"),
        Some(HealthVerdict::Healthy),
        "отказ необязательного компонента не задел ядро"
    );

    // «Висит, но жив» — тоже НЕ работающий сервис.
    let mut hung = HealthReport::dummy("planner");
    hung.alive = true;
    hung.serving = false;
    ledger.update(hung);
    assert_eq!(
        ledger.verdict_of("planner"),
        Some(HealthVerdict::AliveButNotServing)
    );
}

#[tokio::test]
async fn breaker_stops_repeated_calls_to_broken_component() {
    // Шаг 7.4: не допускать бесконечных повторных запросов.
    let mut breaker = CircuitBreaker::new("llm.wobbly", 2, Duration::from_millis(30));
    let fail_and_check_open = |b: &mut CircuitBreaker| {
        b.record_failure();
        b.state() == BreakerState::Open
    };
    // Первая ошибка не открывает, вторая — открывает.
    let _ = fail_and_check_open(&mut breaker);
    let opened = fail_and_check_open(&mut breaker);
    assert!(opened);

    // Пока Open: вызовов нет вовсе.
    assert!(!breaker.allow_call());

    // После паузы: ОДНА проба; успех закрывает — основной компонент
    // возвращается ТОЛЬКО после успешной проверки (Шаг 7.7).
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(breaker.state(), BreakerState::HalfOpen);
    assert!(breaker.allow_call());
    breaker.record_success();
    assert_eq!(breaker.state(), BreakerState::Closed);
    assert!(
        breaker.allow_call(),
        "после успешной проверки вызовы снова идут"
    );
}

#[test]
fn recovery_is_bounded_and_honest() {
    // План всегда ограничен (не бесконечное восстановление).
    let plan = plan_for(FaultKind::NetworkUnavailable);
    assert!(plan_is_bounded(&plan), "{plan:?}");

    // Успех на второй попытке.
    let attempts_holder = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let holder = attempts_holder.clone();
    let outcome = recover(&plan, move |attempt| {
        assert_eq!(
            holder.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
            attempt
        );
        if attempt == 1 {
            Ok(())
        } else {
            Err("ещё не готов".to_string())
        }
    });
    assert_eq!(outcome, RecoveryOutcome::Recovered { attempts: 2 });

    // Полная неудача: честная причина и безопасное отключение.
    let plan = plan_for(FaultKind::DatabaseCorruption);
    assert!(
        plan.restore_config,
        "порча данных/конфигурации требует восстановления"
    );
    let outcome = recover(&plan, |_a| Err("база не читается".to_string()));
    match outcome {
        RecoveryOutcome::GaveUp { attempts, reason } => {
            assert_eq!(attempts, plan.max_attempts);
            assert!(reason.contains("безопасно"), "{reason}");
        }
        other => panic!("ожидался честный отказ восстановления: {other:?}"),
    }
}
