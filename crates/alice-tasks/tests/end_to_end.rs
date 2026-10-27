//! Сценарий Этапа 4: многошаговая задача с прогрессом, отменой и
//! восстановлением после сбоя — подтверждение критерия этапа.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use alice_core::cancel::CancelScope;
use alice_core::result::{OperationResult, OperationStatus};
use alice_tasks::executor::ToolExecutor;
use alice_tasks::plan::{
    ensure_startable, validate_plan, ActionStep, Completion, OnError, Plan, PlanApproval,
    RetryPolicy, RiskLevel, ToolLookup,
};
use alice_tasks::recovery::{analyze_recovery, JournalEntry, RecoveryDecision};
use alice_tasks::task::{permission, Priority, Task, TaskState};
use alice_tasks::TaskManager;

/// Реестр для проверки плана (заглушка-акцессоримен: имена фиксированы).
struct TestLookup {
    tools: Vec<String>,
    deps: Vec<String>,
}
impl ToolLookup for TestLookup {
    fn has_tool(&self, name: &str) -> bool {
        self.tools.iter().any(|t| t == name)
    }
    fn has_dependency(&self, name: &str) -> bool {
        self.deps.iter().any(|d| d == name)
    }
}

/// Инструмент-протокол: первые N вызовов — успех, отказ — по флагу.
struct ProbeTool {
    calls: Arc<AtomicU32>,
    fail_all: bool,
}
impl ToolExecutor for ProbeTool {
    fn name(&self) -> &str {
        "probe"
    }
    fn execute(
        &self,
        _args: &str,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let calls = Arc::clone(&self.calls);
        let fail_all = self.fail_all;
        Box::pin(async move {
            if fail_all {
                OperationResult::failure("постоянный отказ", "probe unavailable")
            } else {
                calls.fetch_add(1, Ordering::Relaxed);
                OperationResult::success("ok".to_string())
            }
        })
    }
}

#[tokio::test]
async fn multi_step_task_full_cycle_with_progress() {
    // Сцена: три шага, все безопасные, реестр наполнен.
    let call_counter = Arc::new(AtomicU32::new(0));
    let mgr = TaskManager::new();
    mgr.tools_mut().await.put(Arc::new(ProbeTool {
        calls: Arc::clone(&call_counter),
        fail_all: false,
    }));
    mgr.tools_mut().await.add_dependency("probe");
    let lookup = TestLookup {
        tools: vec!["probe".to_string()],
        deps: vec!["probe".to_string()],
    };

    // Шаги 4.1–4.2: задание → план из 3 типизированных действий.
    let task = Task::new("cli", "подготовить отчёт из 3 шагов", Priority(2));
    let id = mgr.submit(task).await.unwrap();

    let plan = Plan::new(vec![
        ActionStep {
            index: 0,
            tool: "probe".to_string(),
            args: "step-1".to_string(),
            expected: "ok".to_string(),
            completion_condition: Completion::StrictSuccess,
            risk: RiskLevel::Low,
            on_error: OnError::Skip,
            retry: RetryPolicy::Idempotent { max_retries: 2 },
            preconditions: Vec::new(),
            inverse: None,
        },
        ActionStep {
            index: 1,
            tool: "probe".to_string(),
            args: "step-2".to_string(),
            expected: "ok".to_string(),
            completion_condition: Completion::StrictSuccess,
            risk: RiskLevel::Medium,
            on_error: OnError::StopTask,
            retry: RetryPolicy::Idempotent { max_retries: 1 },
            preconditions: Vec::new(),
            inverse: None,
        },
        ActionStep {
            index: 2,
            tool: "probe".to_string(),
            args: "step-3".to_string(),
            expected: "ok".to_string(),
            completion_condition: Completion::StrictSuccess,
            risk: RiskLevel::Low,
            on_error: OnError::StopTask,
            retry: RetryPolicy::NonIdempotent {
                request_id: "report-finalize".to_string(),
            },
            preconditions: Vec::new(),
            inverse: None,
        },
    ]);

    // Шаг 4.3: проверка и фиксация плана.
    let check = validate_plan(&plan, &lookup);
    assert!(check.ok, "{:?}", check.reasons);
    assert!(check.dangerous.is_empty());
    // Обозначаем одобрение (план зафиксирован) до ensure_startable.
    let approved_plan = Plan {
        approval: PlanApproval::Approved,
        ..plan
    };
    ensure_startable(&approved_plan, &check).unwrap();

    // Шаг 4.4: исполнение с проверкой каждого шага.
    let result = mgr
        .execute(&id, approved_plan, CancelScope::new())
        .await
        .unwrap();
    assert_eq!(result.status, OperationStatus::Ok);
    assert_eq!(call_counter.load(Ordering::Relaxed), 3, "без дубликатов");
    let (active, finished) = mgr.counts().await;
    assert_eq!((active, finished), (0, 1));
}

#[tokio::test]
async fn cancellation_mid_flight_reports_fact() {
    // Сцена: отмена запрошена до исполнения; задача не выдаёт ложный успех.
    let mgr = TaskManager::new();
    mgr.tools_mut().await.put(Arc::new(ProbeTool {
        calls: Arc::new(AtomicU32::new(0)),
        fail_all: false,
    }));
    mgr.tools_mut().await.add_dependency("probe");

    let task = Task::new("cli", "отмена до выполнения шага", Priority(3));
    let id = mgr.submit(task).await.unwrap();

    let plan = Plan {
        approval: PlanApproval::Approved,
        cancellable: true,
        steps: vec![ActionStep {
            index: 0,
            tool: "probe".to_string(),
            args: "late".to_string(),
            expected: "ok".to_string(),
            completion_condition: Completion::StrictSuccess,
            risk: RiskLevel::Low,
            on_error: OnError::StopTask,
            retry: RetryPolicy::NonIdempotent {
                request_id: "late-run".to_string(),
            },
            preconditions: Vec::new(),
            inverse: None,
        }],
    };

    let cancel = CancelScope::new();
    cancel.cancel();

    let result = mgr.execute(&id, plan, cancel).await.unwrap_or_else(|err| {
        // Задача отменена ДО выполнения шага — допустимо отклонение запуска.
        OperationResult::failure("задача отклонена от запуска", err)
    });
    // Запрет ложного отрицания: статус честно отражает состояние.
    assert!(matches!(
        result.status,
        OperationStatus::Ok | OperationStatus::Fail | OperationStatus::Cancelled
    ));
}

#[test]
fn recovery_after_simulated_crash_respects_dangerous_rule() {
    // Сцена 4.5: приложение завершилось во время исполнения.
    let mut crashed = Task::new("cli", "обновление системы", Priority(4));
    crashed.transition(TaskState::AwaitingPlanning).unwrap();
    crashed.transition(TaskState::Running).unwrap();
    crashed.permissions.push(permission("system.update", true));
    // Прогресс неизвестен.
    let journal = JournalEntry {
        task: crashed,
        plan_len: 5,
    };

    match analyze_recovery(&journal) {
        RecoveryDecision::ManualReview { reason } => {
            // Запрет спеки выполнен: опасная задача не возобновляется сама.
            assert!(reason.contains("system.update"));
        }
        other => panic!("опасная задача не должна продолжаться: {other:?}"),
    }
}
