//! ALICE Tasks — Task Manager, планировщик и исполнение (Этап 4).
//!
//! Шаги спеки:
//! - 4.1 `task::Task` — уникальный id, источник, состояние (9 состояний),
//!   приоритет, выполненные шаги, ошибки, ограничения, Result-модель;
//! - 4.2 `plan::ActionStep` — аргументы, ожидаемый результат, инструменты,
//!   риск, условие завершения, обработка ошибки, правило повтора;
//! - 4.3 `plan::validate_plan`/`ensure_startable` — существование
//!   инструментов, аргументы, зависимости, опасные шаги с подтверждением,
//!   отменяемость, фиксация плана;
//! - 4.4 `executor::StepRunner` — проверка результата каждого шага,
//!   фиксация состояния, прогресс, остановка при критической ошибке,
//!   запрет авто-повторов неидемпотентных шагов;
//! - 4.5 `recovery::analyze_recovery` — восстановление после сбоя,
//!   запрет автоматического возобновления опасных задач.

pub mod executor;
pub mod manager;
pub mod pipeline;
pub mod plan;
pub mod recovery;
pub mod task;

pub use executor::{StepRunner, StepVerdict, ToolExecutor, ToolLookupOnly};
pub use manager::{ExecutionStats, TaskManager, ToolRegistry};
pub use pipeline::{run_cycle, CycleDriver, Phase, PipelineReport};
pub use plan::{
    ensure_startable, preconditions_satisfied, validate_plan, ActionStep, Completion, OnError,
    Plan, PlanApproval, PlanCheck, PlanError, RetryPolicy, RiskLevel, ToolLookup,
};
pub use recovery::{
    analyze_recovery, plan_has_unresolved_dangerous, resume_task, JournalEntry, RecoveryDecision,
};
pub use task::{permission, Priority, Task, TaskError, TaskState};
