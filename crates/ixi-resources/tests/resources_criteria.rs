//! Критерий Этапа 6: ядро запускается без тяжёлых моделей, корректно
//! оценивает доступные ресурсы и отказывает в запуске задачи, угрожающей
//! стабильности.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use ixi_core::result::{OperationResult, OperationStatus};
use ixi_resources::budget::{ComponentBudget, Precision};
use ixi_resources::manager::{LaunchPlan, ResourceManager};
use ixi_resources::metrics::{MeasurePointKind, MetricsLedger};
use ixi_resources::pressure;
use ixi_resources::profile::Profile;
use ixi_resources::supervisor::{Restart, WorkerSupervisor};
use ixi_resources::system::SystemSnapshot;

#[test]
fn core_starts_without_heavy_models_and_sees_real_resources() {
    // Снимок реальной машины — без тяжёлых моделей и лишних сведений.
    let snap = SystemSnapshot::capture();
    assert!(snap.total_ram_bytes > 0);
    assert!(snap.available_ram_bytes <= snap.total_ram_bytes);
    assert!(snap.logical_cpus >= 1);
    assert!(snap.captured_at_millis > 0);
}

#[test]
fn launch_of_destabilizing_task_is_denied() {
    let rm = ResourceManager::with_profile(Profile::Eco);
    let snap = SystemSnapshot::capture();

    // Задача, требующая заведомо больше памяти, чем есть на любой машине:
    // её запуск угрожает стабильности — честный отказ.
    let mut huge = ComponentBudget::light("nlp.huge");
    huge.ram_bytes = u64::MAX / 2;
    huge.ram_precision = Precision::Measured;

    match rm.decide_launch(&huge, &snap, &[]) {
        LaunchPlan::Denied { reason } => {
            assert!(reason.contains("недостаточно RAM"), "{reason}");
        }
        other => panic!("огромная задача должна быть отклонена: {other:?}"),
    }
}

#[test]
fn normal_light_task_is_approved_in_eco() {
    let rm = ResourceManager::with_profile(Profile::Eco);
    let snap = SystemSnapshot::capture();
    let budget = ComponentBudget::light("tools.light");
    match rm.decide_launch(&budget, &snap, &[]) {
        LaunchPlan::Approved { unload_first } => assert!(unload_first.is_empty()),
        other => panic!("лёгкая задача должна пройти: {other:?}"),
    }
}

#[test]
fn pressure_mitigation_never_unloads_critical_or_stateful() {
    let mut snap = SystemSnapshot::capture();
    // Искусственно зажимаем доступную RAM до давления (<15%).
    snap.total_ram_bytes = 8 * 1024 * 1024 * 1024;
    snap.available_ram_bytes = 512 * 1024 * 1024;
    assert!(pressure::is_pressure(&snap));

    let mut critical = ComponentBudget::light("task.storage");
    critical.executing_critical = true;
    critical.unloadable = false;
    let mut holding = ComponentBudget::light("task.memory");
    holding.holds_state = true;
    holding.unloadable = true;
    let mut safe = ComponentBudget::light("task.cache");
    safe.ram_bytes = 256 * 1024 * 1024;
    safe.ram_precision = Precision::Measured;

    let action = pressure::mitigation(&snap, &[critical, holding, safe], Some("model.tiny"));
    assert!(action.unload.contains(&"task.cache".to_string()));
    assert!(!action.unload.contains(&"task.storage".to_string()));
    assert!(!action.unload.contains(&"task.memory".to_string()));
    assert_eq!(action.parallel_limit_reduced_to, Some(1));
    assert!(
        !action.user_notice.is_empty(),
        "пользователь уведомляется о деградации"
    );
}

#[test]
fn endless_restart_of_oversized_model_is_blocked() {
    let mut supervisor =
        WorkerSupervisor::with_policy(Duration::from_millis(100), Duration::from_millis(400), 3);
    let now = Instant::now();
    let mut delays = Vec::new();
    for _ in 0..5 {
        if let Restart::Wait { delay, .. } = supervisor.record_failure("nlp.huge", now) {
            delays.push(delay);
        }
    }
    // Пауза растёт и упирается в потолок: цикл «упал — сразу снова» невозможен,
    // а цена неудачного запуска не платится на каждом запросе.
    assert_eq!(
        delays,
        vec![
            Duration::from_millis(100),
            Duration::from_millis(200),
            Duration::from_millis(400),
            Duration::from_millis(400),
            Duration::from_millis(400),
        ],
        "бесконечный перезапуск тяжёлой модели не допускается"
    );
    assert!(matches!(
        supervisor.allow("nlp.huge", now),
        Restart::Wait { .. }
    ));
    // Но и навсегда модель не отключается: сбой драйвера не должен требовать
    // перезапуска приложения. После паузы — одна попытка.
    assert_eq!(
        supervisor.allow("nlp.huge", now + Duration::from_millis(400)),
        Restart::Now
    );
}

#[test]
fn budgets_carry_measured_or_approximate_mark() {
    let mut b = ComponentBudget::light("mark.check");
    b.cold_start = Duration::from_millis(40);
    b.response_time = Duration::from_millis(90);
    b.ram_precision = Precision::Approximate;
    assert!(b.validate().is_ok());

    // Противоречивые объявления отклоняются (Шаг 6.2: согласованность).
    let mut bad = b.clone();
    bad.executing_critical = true;
    bad.unloadable = true;
    assert!(bad.validate().is_err());
}

#[test]
fn metrics_base_points_are_recorded_without_universal_ram_limits() {
    let ledger = MetricsLedger::new();
    // Базовые точки Шага 6.6, которые можем измерить в v1 (голос/модель
    // не активны, точки фиксируются для сопоставимой базы).
    ledger.record(MeasurePointKind::Startup);
    ledger.record(MeasurePointKind::Idle);
    ledger.record(MeasurePointKind::MultiTask);
    assert_eq!(ledger.len(), 3);
    // Пик и средняя — считаются из реальных измерений.
    let peak = ledger.peak_process_ram();
    assert!(peak > 0, "резидентная память процесса измерена");
    assert!(ledger.average_available_ram().is_some());
    // Никакого общего лимита RAM не появилось: числа только для наблюдения.
    let pts = ledger.snapshot();
    assert!(pts.iter().all(|p| p.system_total_ram_bytes > 0));
}

#[tokio::test]
async fn resource_decision_integrates_with_task_result_contract() {
    // Решение диспетчера кладётся в Result-модель ядра — планировщик
    // получает один и тот же контракт отказов/успехов.
    let rm = ResourceManager::with_profile(Profile::Eco);
    let snap = SystemSnapshot::capture();
    let mut huge = ComponentBudget::light("nlp.huge");
    huge.ram_bytes = u64::MAX / 2;

    let planned = rm.decide_launch(&huge, &snap, &[]);
    let result: OperationResult<String> = match planned {
        LaunchPlan::Denied { reason } => OperationResult::unavailable(
            format!("запуск отклонён менеджером ресурсов: {reason}"),
            "resource manager denial",
        ),
        LaunchPlan::Approved { .. } => OperationResult::success_unit(),
    };
    assert_eq!(result.status, OperationStatus::Unavailable);
    assert!(result
        .user_message
        .unwrap_or_default()
        .contains("недостаточно RAM"));
}

/// Тест с верхней границей времени: решающий запуск тяжёлой задачи не висит.
#[tokio::test]
async fn decision_completes_within_bound() {
    let bound = std::time::Duration::from_secs(10);
    let done = tokio::time::timeout(bound, async {
        let rm = ResourceManager::with_profile(Profile::Eco);
        let snap = SystemSnapshot::capture();
        let budget = ComponentBudget::light("x");
        rm.decide_launch(&budget, &snap, &[])
    })
    .await;
    assert!(done.is_ok(), "решение диспетчера не должно зависать");
    assert!(matches!(done.unwrap(), LaunchPlan::Approved { .. }));
}
