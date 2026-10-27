//! Откат шага по объявленной компенсации (Фаза 3, `Action::inverse`).
//!
//! Проверяется главное: `OnError::Rollback` больше не обещание. Если у шага
//! объявлена компенсация — она выполняется и фиксируется в задаче; если не
//! объявлена — отказ фиксируется честной записью, а не обещанием отката.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use alice_core::result::OperationResult;
use alice_tasks::executor::{StepRunner, StepVerdict, ToolExecutor};
use alice_tasks::plan::{
    validate_plan, ActionStep, Completion, InverseAction, OnError, RetryPolicy, RiskLevel,
    ToolLookup,
};
use alice_tasks::task::{Priority, Task};

use tokio_util::sync::CancellationToken;

/// Инструмент, который всегда отказывает: им помечается провалившийся шаг.
struct FailingTool {
    calls: Arc<AtomicU32>,
}
impl ToolExecutor for FailingTool {
    fn name(&self) -> &str {
        "create-file"
    }
    fn execute(
        &self,
        _args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::Relaxed);
            OperationResult::failure("шаг не выполнен", "tool failed")
        })
    }
}

/// Инструмент-компенсация: считает свои вызовы.
struct CompensatingTool {
    calls: Arc<AtomicU32>,
}
impl ToolExecutor for CompensatingTool {
    fn name(&self) -> &str {
        "delete-file"
    }
    fn execute(
        &self,
        _args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let calls = Arc::clone(&self.calls);
        Box::pin(async move {
            calls.fetch_add(1, Ordering::Relaxed);
            OperationResult::success("отменено".to_string())
        })
    }
}

/// Реестр для проверки плана.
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

/// Шаг, который падает и требует отката.
fn failing_step(inverse: Option<InverseAction>) -> ActionStep {
    ActionStep {
        index: 0,
        tool: "create-file".to_string(),
        args: "отчёт.txt".to_string(),
        expected: "файл создан".to_string(),
        completion_condition: Completion::StrictSuccess,
        risk: RiskLevel::Medium,
        on_error: OnError::Rollback,
        retry: RetryPolicy::Idempotent { max_retries: 0 },
        preconditions: Vec::new(),
        inverse,
    }
}

/// Объявленная компенсация выполняется, а её результат фиксируется в задаче.
#[tokio::test]
async fn a_declared_inverse_is_executed_on_rollback() {
    let failed = Arc::new(AtomicU32::new(0));
    let compensated = Arc::new(AtomicU32::new(0));

    let mut tools = alice_tasks::manager::ToolRegistry::new();
    tools.put(Arc::new(FailingTool {
        calls: Arc::clone(&failed),
    }));
    tools.put(Arc::new(CompensatingTool {
        calls: Arc::clone(&compensated),
    }));

    let step = failing_step(Some(InverseAction {
        tool: "delete-file".to_string(),
        args: "отчёт.txt".to_string(),
    }));
    let mut task = Task::new("cli", "создать отчёт", Priority(1));
    let verdict = StepRunner::run_step(&mut task, &step, &tools, &CancellationToken::new()).await;

    assert_eq!(verdict, StepVerdict::RolledBack(1), "{verdict:?}");
    // Провалившийся шаг пробовали один раз (повторов не было), компенсация —
    // один раз.
    assert_eq!(failed.load(Ordering::Relaxed), 1);
    assert_eq!(compensated.load(Ordering::Relaxed), 1);
    // Компенсация видна в задаче: откат — отдельная запись, а не пустота.
    assert_eq!(task.compensated_steps().len(), 1);
    assert_eq!(task.compensated_steps()[0].step, 0);
    assert_eq!(task.compensated_steps()[0].tool, "delete-file");
}

/// Без объявленной компенсации отката нет — и это записано, а не обещано.
#[tokio::test]
async fn a_step_without_inverse_reports_an_impossible_rollback() {
    let failed = Arc::new(AtomicU32::new(0));
    let mut tools = alice_tasks::manager::ToolRegistry::new();
    tools.put(Arc::new(FailingTool {
        calls: Arc::clone(&failed),
    }));

    let step = failing_step(None);
    let mut task = Task::new("cli", "создать отчёт", Priority(1));
    let verdict = StepRunner::run_step(&mut task, &step, &tools, &CancellationToken::new()).await;

    // Ноль отменённых шагов: отката не было.
    assert_eq!(verdict, StepVerdict::RolledBack(0), "{verdict:?}");
    assert!(task.compensated_steps().is_empty());
    // Причина — в журнале задачи, а не только в коде.
    assert!(
        task.errors
            .iter()
            .any(|e| e.user_message.contains("обратное действие не объявлено")),
        "{:?}",
        task.errors
    );
}

/// Компенсация, ссылающаяся на неизвестный инструмент, — нарушение плана:
/// откат не выполнился бы, и это ловится заранее.
#[test]
fn an_inverse_with_an_unknown_tool_is_rejected_by_the_plan_check() {
    let step = failing_step(Some(InverseAction {
        tool: "нет-такого".to_string(),
        args: "x".to_string(),
    }));
    let plan = alice_tasks::plan::Plan::new(vec![step]);
    let lookup = TestLookup {
        tools: vec!["create-file".to_string()],
        deps: vec!["create-file".to_string()],
    };
    let check = validate_plan(&plan, &lookup);
    assert!(!check.ok, "{:?}", check.reasons);
    assert!(
        check
            .reasons
            .iter()
            .any(|r| r.contains("компенсация") && r.contains("нет-такого")),
        "{:?}",
        check.reasons
    );
}
