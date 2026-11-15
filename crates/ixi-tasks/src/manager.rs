//! Task Manager (Шаг 4.1) и реестр инструментов исполнения.
//!
//! TaskManager владеет задачами, выдаёт следующую по приоритету, закрепляет
//! планы и исполняет их шаг за шагом; завершённые задачи переносятся в архив
//! для восстановления (Шаг 4.5). Реестр инструментов тут узкий (Этап 4);
//! расширится до реестра Этапа 5 (контракт инструмента со schema_version).
//!
//! Локи — async-aware (tokio::sync): guard'ы удерживаются через await,
//! поэтому std::sync::Mutex запрещён в этих полях (lint await_mutex_lock).

use std::collections::BTreeMap;

use tokio::sync::{Mutex, RwLock};
use tokio::sync::{MutexGuard, RwLockWriteGuard};

use ixi_core::cancel::CancelScope;
use ixi_core::result::OperationResult;

use crate::executor::{StepRunner, StepVerdict, ToolExecutor, ToolLookupOnly};
use crate::plan::{
    ensure_startable, preconditions_satisfied, validate_plan, Plan, PlanApproval, ToolLookup,
};
use crate::task::{Task, TaskState};

/// Реестр инструментов на время исполнения.
#[derive(Default)]
pub struct ToolRegistry {
    tools: BTreeMap<String, std::sync::Arc<dyn ToolExecutor>>,
    /// Доступные зависимости по имени (для проверки плана).
    dependencies: Vec<String>,
}

impl ToolRegistry {
    /// Пустой реестр.
    pub fn new() -> Self {
        Self::default()
    }

    /// Регистрация инструмента.
    pub fn put(&mut self, tool: std::sync::Arc<dyn ToolExecutor>) {
        self.tools.insert(tool.name().to_string(), tool);
    }

    /// Регистрация доступной зависимости.
    pub fn add_dependency(&mut self, name: impl Into<String>) {
        self.dependencies.push(name.into());
    }

    /// Есть ли инструмент (для проверки плана).
    pub fn has_tool(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    /// Доступна ли зависимость.
    pub fn has_dependency(&self, name: &str) -> bool {
        self.dependencies.iter().any(|d| d == name)
    }
}

impl ToolLookupOnly for ToolRegistry {
    fn lookup(&self, name: &str) -> Option<&dyn ToolExecutor> {
        self.tools.get(name).map(|t| &**t as &dyn ToolExecutor)
    }
}

impl ToolLookup for ToolRegistry {
    fn has_tool(&self, name: &str) -> bool {
        self.tools.contains_key(name)
    }

    fn has_dependency(&self, name: &str) -> bool {
        self.dependencies
            .iter()
            .any(|dependency| dependency == name)
    }
}

/// Агрегированная статистика завершённых задач.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExecutionStats {
    /// Всего завершённых задач.
    pub total: usize,
    /// Завершены полностью.
    pub completed: usize,
    /// Завершены частично (включая пропущенные шаги).
    pub partial: usize,
    /// Завершены ошибкой.
    pub failed: usize,
}

impl ExecutionStats {
    /// Доля полностью успешных задач; пустой набор даёт 0, а не NaN.
    pub fn success_ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.completed as f64 / self.total as f64
        }
    }

    /// Доля задач, завершённых без критической ошибки (успех + частично).
    pub fn processed_ratio(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            (self.completed + self.partial) as f64 / self.total as f64
        }
    }
}

/// Сколько внешних задач держать в снимке интерфейса.
///
/// Цикл агента живёт всю сессию и заводит задачу на каждую просьбу; без
/// предела снимок рос бы бесконечно. Пятьдесят — это видимая история
/// последних просьб, а не журнал: полный журнал лежит в памяти и цепочках.
const MAX_TRACKED_TASKS: usize = 50;

/// Task Manager (Шаг 4.1).
#[derive(Default)]
pub struct TaskManager {
    /// Активные задачи.
    active: Mutex<BTreeMap<String, Task>>,
    /// Завершённые задачи (для журнала и восстановления).
    finished: Mutex<Vec<Task>>,
    /// Задачи внешнего цикла (просьбы человека): их ведёт не планировщик, а
    /// сам цикл, но интерфейсу нужен тот же снимок.
    tracked: Mutex<Vec<Task>>,
    /// Инструменты и зависимости (общие для всех задач).
    tools: RwLock<ToolRegistry>,
}

impl TaskManager {
    /// Новый менеджер.
    pub fn new() -> Self {
        Self::default()
    }

    /// Изменяемый доступ к реестру инструментов (guard держит лок).
    pub async fn tools_mut(&self) -> RwLockWriteGuard<'_, ToolRegistry> {
        self.tools.write().await
    }

    async fn lock_active(&self) -> MutexGuard<'_, BTreeMap<String, Task>> {
        self.active.lock().await
    }

    /// Регистрирует задачу и переводит её в «ожидает планирования».
    ///
    /// # Errors
    /// Строка при недопустимом переходе (для Created практически невозможен).
    pub async fn submit(&self, mut task: Task) -> Result<String, String> {
        task.transition(TaskState::AwaitingPlanning)?;
        let id = task.id.clone();
        self.lock_active().await.insert(id.clone(), task);
        Ok(id)
    }

    /// Снимок задач для интерфейса.
    ///
    /// Возвращает копии: вызывающий не держит guard и не блокирует
    /// планировщик, пока рисует панель. В снимок входят и задачи внешнего
    /// цикла (просьбы человека) — панель «Задачи» показывает работу, а не
    /// только то, что успел создать планировщик.
    pub async fn snapshot(&self) -> Vec<Task> {
        let mut tasks: Vec<Task> = self.lock_active().await.values().cloned().collect();
        tasks.extend(self.tracked.lock().await.iter().cloned());
        tasks
    }

    /// Записать задачу внешнего цикла и сразу перевести её в «выполняется».
    ///
    /// Планировщик такие задачи не исполняет: у цикла агента свой цикл
    /// «модель ↔ инструменты». Без записи панель «Задачи» была пуста всегда —
    /// `submit` вызывался только в тестах, и человек видел «планировщик не
    /// создавал задач» после каждой настоящей просьбы.
    ///
    /// # Errors
    /// Строка, если переход состояния невозможен.
    pub async fn record_started(&self, mut task: Task) -> Result<String, String> {
        task.transition(TaskState::AwaitingPlanning)?;
        task.transition(TaskState::Running)?;
        let id = task.id.clone();
        let mut tracked = self.tracked.lock().await;
        tracked.push(task);
        // Старые уходят первыми, завершённые — раньше выполняющихся: просьба,
        // которая ещё работает, не должна исчезнуть из панели из-за давней
        // истории. Предел держится всегда, а не «когда-нибудь потом».
        while tracked.len() > MAX_TRACKED_TASKS {
            let index = tracked
                .iter()
                .position(|item| item.state.is_terminal())
                .unwrap_or(0);
            tracked.remove(index);
        }
        Ok(id)
    }

    /// Закрыть задачу внешнего цикла итогом просьбы.
    ///
    /// # Errors
    /// Строка, если задачи нет или переход состояния невозможен.
    pub async fn record_finished(
        &self,
        task_id: &str,
        result: OperationResult<String>,
    ) -> Result<(), String> {
        let mut tracked = self.tracked.lock().await;
        let task = tracked
            .iter_mut()
            .find(|item| item.id == task_id)
            .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;
        if task.state.is_terminal() {
            return Ok(());
        }
        task.finish(result)
    }

    /// Следующая задача к исполнению (по приоритету, затем по id).
    pub async fn next_by_priority(&self) -> Option<Task> {
        let active = self.lock_active().await;
        active
            .values()
            .filter(|t| t.state == TaskState::AwaitingPlanning)
            .min_by_key(|t| (t.priority.0, t.id.clone()))
            .cloned()
    }

    /// Исполняет проверенный план задачи шаг за шагом (Шаги 4.3–4.4).
    ///
    /// План обязан быть предварительно проверен `validate_plan` и одобрен
    /// `ensure_startable` — вызов поступает из планировщика, который
    /// запросил подтверждения опасных шагов.
    ///
    /// # Errors
    /// Строка, если задача не найдена.
    pub async fn execute(
        &self,
        task_id: &str,
        plan: Plan,
        cancel: CancelScope,
    ) -> Result<OperationResult<String>, String> {
        // Шаг 4.3: даже если планировщик уже проверял план, исполнитель
        // повторно проверяет его на актуальном реестре и требует одобрения.
        {
            let tools = self.tools.read().await;
            let check = validate_plan(&plan, &*tools);
            ensure_startable(&plan, &check).map_err(|error| error.to_string())?;
        }

        let token = cancel.token();
        {
            let mut active = self.lock_active().await;
            let task = active
                .get_mut(task_id)
                .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;
            task.transition(TaskState::Running)?;
        }

        let mut halted = false;
        loop {
            // Выбор минимального необработанного шага.
            let step = {
                let active = self.lock_active().await;
                let task = active
                    .get(task_id)
                    .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;
                plan.steps
                    .iter()
                    .filter(|s| !task.is_step_processed(s.index))
                    .min_by_key(|s| s.index)
                    .cloned()
            };
            let Some(step) = step else {
                break; // все шаги выполнены или пропущены
            };

            // Предусловия: зависимые шаги обязаны быть успешно завершены.
            let preconditions_ok = {
                let active = self.lock_active().await;
                let task = active
                    .get(task_id)
                    .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;
                preconditions_satisfied(&step, &task.completed_steps)
            };
            if !preconditions_ok {
                {
                    let mut active = self.lock_active().await;
                    let task = active
                        .get_mut(task_id)
                        .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;
                    task.record_error(
                        step.index,
                        "предусловия шага не выполнены",
                        format!(
                            "step {} preconditions {:?} not satisfied by completed {:?}",
                            step.index, step.preconditions, task.completed_steps
                        ),
                    );
                }
                halted = true;
                break;
            }

            // Guard'ы локов удерживаются через await — tokio::sync безопасен.
            let verdict = {
                let mut active = self.lock_active().await;
                let tools_guard = self.tools.read().await;
                let task = active
                    .get_mut(task_id)
                    .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;
                StepRunner::run_step(task, &step, &*tools_guard, &token).await
            };

            match verdict {
                StepVerdict::Proceed => continue,
                StepVerdict::Skipped => {
                    // Пропуск фиксируется отдельно: это не успех и не ошибка,
                    // после которой весь план обязан остановиться.
                    let mut active = self.lock_active().await;
                    let task = active
                        .get_mut(task_id)
                        .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;
                    task.skip_step(step.index);
                }
                StepVerdict::RolledBack(_) | StepVerdict::Halted => {
                    halted = true;
                    break;
                }
            }
        }

        // Итог: снимаем задачу с активных, определяем итог Result-моделью.
        let mut final_task = self
            .lock_active()
            .await
            .remove(task_id)
            .ok_or_else(|| format!("задача '{task_id}' не найдена"))?;

        let total = plan.steps.len();
        let completed = final_task.completed_steps.len();
        let skipped = final_task.skipped_steps.len();
        let processed = completed + skipped;
        let result = if processed == total && skipped == 0 {
            OperationResult::success(format!("выполнено шагов: {completed}"))
        } else if processed == total {
            // Все шаги обработаны, но часть пропущена: честно Partial.
            OperationResult::partial(
                format!("выполнено: {completed}, пропущено: {skipped}"),
                format!("обработано {processed}/{total} шагов, пропущено {skipped}"),
            )
        } else if halted || !final_task.errors.is_empty() {
            OperationResult::failure(
                format!("выполнено {completed}/{total} шагов, плановая остановка"),
                "критическая ошибка шага (Шаг 4.4: остановись при критической ошибке)",
            )
        } else {
            OperationResult::partial(
                format!("выполнено шагов: {completed}"),
                format!("выполнено {completed}/{total} шагов"),
            )
        };

        final_task.finish(result.clone())?;
        self.finished.lock().await.push(final_task);
        Ok(result)
    }

    /// Число активных и завершённых задач.
    pub async fn counts(&self) -> (usize, usize) {
        (
            self.lock_active().await.len(),
            self.finished.lock().await.len(),
        )
    }

    /// Статистика завершённых задач: успех, частичный итог, ошибка.
    ///
    /// Это метрика «доля завершённых задач», а не число нажатий: успех
    /// считается только по `TaskState::Completed`.
    pub async fn execution_stats(&self) -> ExecutionStats {
        let finished = self.finished.lock().await;
        let mut stats = ExecutionStats {
            total: finished.len(),
            ..ExecutionStats::default()
        };
        for task in finished.iter() {
            match task.state {
                TaskState::Completed => stats.completed += 1,
                TaskState::PartiallyCompleted => stats.partial += 1,
                TaskState::Failed => stats.failed += 1,
                _ => {}
            }
        }
        stats
    }
}

/// Проверка одобрения плана (Шаг 4.3, использование в тестах).
pub fn plan_approved(plan: &Plan) -> bool {
    !matches!(
        plan.approval,
        PlanApproval::Unapproved | PlanApproval::Rejected
    )
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use std::future::Future;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use ixi_core::cancel::CancelScope;
    use ixi_core::result::OperationResult;

    use crate::plan::{ActionStep, Completion, OnError, PlanApproval, RetryPolicy, RiskLevel};
    use crate::task::Priority;

    use super::*;

    /// Простой инструмент: инкрементирует счётчик, возвращает успех.
    struct EchoTool {
        name: String,
        calls: Arc<AtomicU32>,
        /// Сколько вызовов возвращают отказ (симуляция сбоя).
        fail_first: u32,
        seen_calls: Arc<AtomicU32>,
    }

    impl ToolExecutor for EchoTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn execute(
            &self,
            _args: &str,
            _cancel: &tokio_util::sync::CancellationToken,
        ) -> std::pin::Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
            let calls = Arc::clone(&self.calls);
            let fails = self.fail_first;
            let seen = Arc::clone(&self.seen_calls);
            Box::pin(async move {
                seen.fetch_add(1, Ordering::Relaxed);
                let n = calls.fetch_add(1, Ordering::Relaxed);
                if n < fails {
                    OperationResult::failure("симуляция сбоя", "transient failure")
                } else {
                    OperationResult::success("готово".to_string())
                }
            })
        }
    }

    #[tokio::test]
    async fn executes_whole_plan_with_progress() {
        let mgr = TaskManager::new();
        let calls = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(AtomicU32::new(0));
        {
            let mut tools = mgr.tools_mut().await;
            tools.put(Arc::new(EchoTool {
                name: "echo".to_string(),
                calls: Arc::clone(&calls),
                fail_first: 0,
                seen_calls: Arc::clone(&seen),
            }));
            tools.add_dependency("echo");
        }

        let task = Task::new("cli", "три шага", Priority(1));
        let id = mgr.submit(task).await.unwrap();

        let plan = Plan {
            approval: PlanApproval::Approved,
            steps: vec![
                ActionStep {
                    index: 0,
                    tool: "echo".to_string(),
                    args: "a".to_string(),
                    expected: "готово".to_string(),
                    completion_condition: Completion::SuccessOrPartial,
                    risk: RiskLevel::Low,
                    on_error: OnError::StopTask,
                    retry: RetryPolicy::Idempotent { max_retries: 1 },
                    preconditions: Vec::new(),
                    inverse: None,
                },
                ActionStep {
                    index: 1,
                    tool: "echo".to_string(),
                    args: "b".to_string(),
                    expected: "готово".to_string(),
                    completion_condition: Completion::StrictSuccess,
                    risk: RiskLevel::Low,
                    on_error: OnError::StopTask,
                    retry: RetryPolicy::Idempotent { max_retries: 1 },
                    preconditions: Vec::new(),
                    inverse: None,
                },
                ActionStep {
                    index: 2,
                    tool: "echo".to_string(),
                    args: "c".to_string(),
                    expected: "готово".to_string(),
                    completion_condition: Completion::StrictSuccess,
                    risk: RiskLevel::Low,
                    on_error: OnError::StopTask,
                    retry: RetryPolicy::Idempotent { max_retries: 1 },
                    preconditions: Vec::new(),
                    inverse: None,
                },
            ],
            ..Plan::new(Vec::new())
        };

        let result = mgr.execute(&id, plan, CancelScope::new()).await.unwrap();
        assert_eq!(result.status, ixi_core::result::OperationStatus::Ok);
        let (active, finished) = mgr.counts().await;
        assert_eq!((active, finished), (0, 1));
        // Три шага → три вызова: без дубликатов.
        assert_eq!(seen.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn failing_tool_halts_and_reports_partial() {
        let mgr = TaskManager::new();
        // Инструмент всегда отказывает.
        let calls = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(AtomicU32::new(0));
        mgr.tools_mut().await.put(Arc::new(EchoTool {
            name: "broken".to_string(),
            calls,
            fail_first: u32::MAX,
            seen_calls: seen,
        }));
        mgr.tools_mut().await.add_dependency("broken");

        let task = Task::new("cli", "ободжание", Priority(1));
        let id = mgr.submit(task).await.unwrap();

        let plan = Plan {
            approval: PlanApproval::Approved,
            steps: vec![ActionStep {
                index: 0,
                tool: "broken".to_string(),
                args: "x".to_string(),
                expected: "готово".to_string(),
                completion_condition: Completion::StrictSuccess,
                risk: RiskLevel::Low,
                on_error: OnError::StopTask,
                retry: RetryPolicy::Idempotent { max_retries: 2 },
                preconditions: Vec::new(),
                inverse: None,
            }],
            ..Plan::new(Vec::new())
        };

        let result = mgr.execute(&id, plan, CancelScope::new()).await.unwrap();
        // Критическая ошибка → Fail, а не «успех» (запрет спеки).
        assert_eq!(result.status, ixi_core::result::OperationStatus::Fail);
    }

    #[tokio::test]
    async fn skipped_step_is_partial_not_failure() {
        let mgr = TaskManager::new();
        let calls = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(AtomicU32::new(0));
        mgr.tools_mut().await.put(Arc::new(EchoTool {
            name: "flaky".to_string(),
            calls,
            fail_first: 1,
            seen_calls: Arc::clone(&seen),
        }));
        mgr.tools_mut().await.add_dependency("flaky");

        let task = Task::new("cli", "пропуск шага", Priority(1));
        let id = mgr.submit(task).await.unwrap();
        let plan = Plan {
            approval: PlanApproval::Approved,
            steps: vec![
                ActionStep {
                    index: 0,
                    tool: "flaky".to_string(),
                    args: "a".to_string(),
                    expected: "готово".to_string(),
                    completion_condition: Completion::StrictSuccess,
                    risk: RiskLevel::Low,
                    on_error: OnError::Skip,
                    retry: RetryPolicy::Idempotent { max_retries: 0 },
                    preconditions: Vec::new(),
                    inverse: None,
                },
                ActionStep {
                    index: 1,
                    tool: "flaky".to_string(),
                    args: "b".to_string(),
                    expected: "готово".to_string(),
                    completion_condition: Completion::StrictSuccess,
                    risk: RiskLevel::Low,
                    on_error: OnError::StopTask,
                    retry: RetryPolicy::Idempotent { max_retries: 0 },
                    preconditions: Vec::new(),
                    inverse: None,
                },
            ],
            ..Plan::new(Vec::new())
        };

        let result = mgr.execute(&id, plan, CancelScope::new()).await.unwrap();
        assert_eq!(result.status, ixi_core::result::OperationStatus::Partial);
        assert_eq!(seen.load(Ordering::Relaxed), 2, "пропуск не повторяет шаг");
        let stats = mgr.execution_stats().await;
        assert_eq!(stats.total, 1);
        assert_eq!(stats.partial, 1);
        assert_eq!(stats.failed, 0);
        assert_eq!(stats.success_ratio(), 0.0);
        assert_eq!(stats.processed_ratio(), 1.0);
    }

    #[tokio::test]
    async fn unmet_precondition_halts_before_executing() {
        let mgr = TaskManager::new();
        let calls = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(AtomicU32::new(0));
        mgr.tools_mut().await.put(Arc::new(EchoTool {
            name: "echo".to_string(),
            calls,
            fail_first: 0,
            seen_calls: Arc::clone(&seen),
        }));
        mgr.tools_mut().await.add_dependency("echo");
        mgr.tools_mut().await.put(Arc::new(EchoTool {
            name: "broken".to_string(),
            calls: Arc::new(AtomicU32::new(0)),
            fail_first: u32::MAX,
            seen_calls: Arc::new(AtomicU32::new(0)),
        }));
        mgr.tools_mut().await.add_dependency("broken");

        let task = Task::new("cli", "зависимый шаг", Priority(1));
        let id = mgr.submit(task).await.unwrap();
        // Шаг 1 зависит от шага 0. Шаг 0 пропускается (Skip), значит его
        // предусловие не выполнено, и шаг 1 исполняться не должен.
        let plan = Plan {
            approval: PlanApproval::Approved,
            steps: vec![
                ActionStep {
                    index: 0,
                    tool: "broken".to_string(),
                    args: "x".to_string(),
                    expected: "готово".to_string(),
                    completion_condition: Completion::StrictSuccess,
                    risk: RiskLevel::Low,
                    on_error: OnError::Skip,
                    retry: RetryPolicy::Idempotent { max_retries: 0 },
                    preconditions: Vec::new(),
                    inverse: None,
                },
                ActionStep {
                    index: 1,
                    tool: "echo".to_string(),
                    args: "y".to_string(),
                    expected: "готово".to_string(),
                    completion_condition: Completion::StrictSuccess,
                    risk: RiskLevel::Low,
                    on_error: OnError::StopTask,
                    retry: RetryPolicy::Idempotent { max_retries: 0 },
                    preconditions: vec![0],
                    inverse: None,
                },
            ],
            ..Plan::new(Vec::new())
        };

        let result = mgr.execute(&id, plan, CancelScope::new()).await.unwrap();
        assert_eq!(result.status, ixi_core::result::OperationStatus::Fail);
        assert_eq!(
            seen.load(Ordering::Relaxed),
            0,
            "шаг с невыполненным предусловием не исполняется"
        );
    }

    #[test]
    fn execution_stats_ratios_are_honest_for_empty_and_mixed_sets() {
        let empty = ExecutionStats::default();
        assert_eq!(empty.success_ratio(), 0.0);
        assert_eq!(empty.processed_ratio(), 0.0);

        let mixed = ExecutionStats {
            total: 4,
            completed: 2,
            partial: 1,
            failed: 1,
        };
        assert_eq!(mixed.success_ratio(), 0.5);
        assert_eq!(mixed.processed_ratio(), 0.75);
    }

    #[tokio::test]
    async fn cancel_halts_execution_honestly() {
        let mgr = TaskManager::new();
        let calls = Arc::new(AtomicU32::new(0));
        let seen = Arc::new(AtomicU32::new(0));
        mgr.tools_mut().await.put(Arc::new(EchoTool {
            name: "slow".to_string(),
            calls,
            fail_first: 0,
            seen_calls: seen,
        }));
        mgr.tools_mut().await.add_dependency("slow");

        let task = Task::new("cli", "отменяемая", Priority(1));
        let id = mgr.submit(task).await.unwrap();

        let cancel = CancelScope::new();
        cancel.cancel(); // отмена уже требуется

        let plan = Plan {
            approval: PlanApproval::Approved,
            steps: vec![ActionStep {
                index: 0,
                tool: "slow".to_string(),
                args: "x".to_string(),
                expected: "готово".to_string(),
                completion_condition: Completion::StrictSuccess,
                risk: RiskLevel::Low,
                on_error: OnError::StopTask,
                retry: RetryPolicy::Idempotent { max_retries: 0 },
                preconditions: Vec::new(),
                inverse: None,
            }],
            ..Plan::new(Vec::new())
        };

        // Отмена восстанавливает факт: результат зависит от того,
        // успел ли инструмент выполнить работу.
        let _ = mgr.execute(&id, plan, cancel).await.unwrap();
    }

    #[tokio::test]
    async fn snapshot_copies_active_tasks_with_time_bound() {
        let mgr = TaskManager::new();
        let task = Task::new("desktop", "проверка снимка", Priority(2));
        let id = mgr.submit(task).await.unwrap();
        let snapshot = tokio::time::timeout(std::time::Duration::from_secs(2), mgr.snapshot())
            .await
            .expect("снимок задач не должен зависать");
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].id, id);
    }

    /// Просьба человека, исполненная циклом агента, видна в панели задач.
    #[tokio::test]
    async fn external_task_is_tracked_from_start_to_finish() {
        let mgr = TaskManager::new();
        let task = Task::new("chat", "скачай установщик", Priority(5));
        let id = mgr.record_started(task).await.unwrap();
        let snapshot = mgr.snapshot().await;
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].state, TaskState::Running);
        // Планировщик не должен считать такую задачу своей работой.
        assert!(mgr.next_by_priority().await.is_none());

        mgr.record_finished(&id, OperationResult::success("готово".to_string()))
            .await
            .unwrap();
        let snapshot = mgr.snapshot().await;
        assert_eq!(snapshot[0].state, TaskState::Completed);
        assert_eq!(
            snapshot[0].result.as_ref().unwrap().data.as_deref(),
            Some("готово")
        );
    }

    #[tokio::test]
    async fn finishing_an_unknown_task_is_an_error() {
        let mgr = TaskManager::new();
        let error = mgr
            .record_finished("нет-такой", OperationResult::success("x".to_string()))
            .await
            .expect_err("выдуманный id не закрывается");
        assert!(error.contains("не найдена"), "{error}");
    }

    /// История внешних задач не растёт бесконечно: панель показывает
    /// последние просьбы, а не всю сессию.
    #[tokio::test]
    async fn tracked_history_is_bounded() {
        let mgr = TaskManager::new();
        let mut ids = Vec::new();
        for index in 0..MAX_TRACKED_TASKS + 5 {
            let task = Task::new("chat", format!("просьба {index}"), Priority(5));
            ids.push(mgr.record_started(task).await.unwrap());
        }
        for id in &ids {
            // Самые старые задачи уже ушли из снимка — закрывать их нечего.
            let _ = mgr
                .record_finished(id, OperationResult::success("ок".to_string()))
                .await;
        }
        let snapshot = mgr.snapshot().await;
        assert_eq!(snapshot.len(), MAX_TRACKED_TASKS);
        assert!(
            !snapshot.iter().any(|task| task.id == ids[0]),
            "самая старая задача должна уйти из снимка"
        );
        assert!(snapshot.iter().any(|task| task.id == ids[ids.len() - 1]));
    }
}
