//! Восстановление задач после сбоя (Шаг 4.5 спеки).
//!
//! Если приложение завершилось во время выполнения задачи:
//! - восстанови состояние из журнала;
//! - проверь уже выполненные действия;
//! - определи, можно ли безопасно продолжить;
//! - запроси подтверждение, если результат неизвестен.
//!
//! Жёсткое правило спеки: НЕ возобновлять опасную задачу автоматически,
//! если невозможно установить, какая часть была выполнена.

use crate::plan::{PlanApproval, RiskLevel};
use crate::task::{Task, TaskState};

/// Решение о судьбе восстановленной задачи.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryDecision {
    /// Продолжить безопасно: выполненные шаги зафиксированы, риск низкий.
    ContinueSafe,
    /// Продолжить, но СНАЧАЛА запросить подтверждение (результат неизвестен).
    RequireConfirmation,
    /// Резюме опасной задачи запрещено спекой: отправить на ручной разбор.
    ManualReview {
        /// Причина: какая часть неизвестна.
        reason: String,
    },
}

/// Журнальная запись состояния задачи на момент завершения приложения.
#[derive(Debug, Clone)]
pub struct JournalEntry {
    /// Задача на момент прерывания.
    pub task: Task,
    /// Длина плана (для сравнения процента выполненного).
    pub plan_len: usize,
}

/// Анализ восстановления (Шаг 4.5).
pub fn analyze_recovery(entry: &JournalEntry) -> RecoveryDecision {
    let task = &entry.task;

    // Уже завершённые (или частично завершённые на диске) — не возобновляем.
    if task.state.is_terminal() {
        return RecoveryDecision::ContinueSafe;
    }

    let unknown_progress = task.completed_steps.is_empty()
        && matches!(task.state, TaskState::Running | TaskState::Cancelling);

    // Опасные шаги в плане? Длина плана нам не видна как список здесь,
    // поэтому опасность оценивается по заявленным permission'ам задачи.
    let dangerous = task.permissions.iter().any(|p| p.needs_confirmation);

    if dangerous {
        // Правило спеки: не возобновлять опасную задачу автоматически,
        // если невозможно установить, какая часть выполнена.
        if unknown_progress {
            return RecoveryDecision::ManualReview {
                reason: format!(
                    "опасные разрешения ({}) при неизвестном прогрессе — автопродолжение запрещено",
                    task.permissions
                        .iter()
                        .filter(|p| p.needs_confirmation)
                        .map(|p| p.name.clone())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
        }
        // Часть известна: всё равно требуется подтверждение (Шаг 4.3 п.5).
        return RecoveryDecision::RequireConfirmation;
    }

    if unknown_progress {
        // Безопасная задача с неизвестным началом: подтверждение до продолжения.
        return RecoveryDecision::RequireConfirmation;
    }

    RecoveryDecision::ContinueSafe
}

/// Помощник для восстановления: готовит задачу к возобновлению.
///
/// # Errors
/// Строка при недопустимом переходе состояния.
pub fn resume_task(mut task: Task) -> Result<TaskState, String> {
    match task.state {
        TaskState::Suspended | TaskState::AwaitingConfirmation => {
            task.transition(TaskState::Running)?;
            Ok(task.state)
        }
        other => Err(format!(
            "задача в состоянии '{other}' не может быть возобновлена напрямую"
        )),
    }
}

/// Правило переноса особенностей плана: сборка опасности из шагов.
/// Используется планировщиком перед восстановлением плана из журнала.
pub fn plan_has_unresolved_dangerous(approval: PlanApproval, risks: &[RiskLevel]) -> bool {
    approval != PlanApproval::UserConfirmed && risks.contains(&RiskLevel::High)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use crate::task::{permission, Priority};
    use alice_core::result::OperationResult;

    use super::*;

    #[test]
    fn terminal_task_requires_no_recovery() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::Running).unwrap();
        t.finish(OperationResult::success("готово".to_string()))
            .unwrap();
        let entry = JournalEntry {
            task: t,
            plan_len: 3,
        };
        assert_eq!(analyze_recovery(&entry), RecoveryDecision::ContinueSafe);
    }

    #[test]
    fn safe_task_with_known_progress_continues() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::Running).unwrap();
        t.commit_step(0);
        t.commit_step(1);
        let entry = JournalEntry {
            task: t,
            plan_len: 4,
        };
        assert_eq!(analyze_recovery(&entry), RecoveryDecision::ContinueSafe);
    }

    #[test]
    fn safe_task_unknown_start_requires_confirmation() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::Running).unwrap();
        // Ни один шаг не зафиксирован — прогресс неизвестен.
        let entry = JournalEntry {
            task: t,
            plan_len: 4,
        };
        assert_eq!(
            analyze_recovery(&entry),
            RecoveryDecision::RequireConfirmation
        );
    }

    #[test]
    fn dangerous_task_unknown_progress_never_auto_resumes() {
        // Спека: опасная задача при неизвестной части — только вручную.
        let mut t = Task::new("cli", "удаление", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::Running).unwrap();
        t.permissions.push(permission("filesystem.delete", true));
        let entry = JournalEntry {
            task: t,
            plan_len: 4,
        };
        match analyze_recovery(&entry) {
            RecoveryDecision::ManualReview { reason } => {
                assert!(reason.contains("filesystem.delete"));
            }
            other => panic!("ожидался ManualReview, получено {other:?}"),
        }
    }

    #[test]
    fn dangerous_task_known_progress_still_needs_confirmation() {
        let mut t = Task::new("cli", "отправка", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::Running).unwrap();
        t.commit_step(0);
        t.permissions.push(permission("network.send", true));
        let entry = JournalEntry {
            task: t,
            plan_len: 3,
        };
        assert_eq!(
            analyze_recovery(&entry),
            RecoveryDecision::RequireConfirmation
        );
    }

    #[test]
    fn resume_rules_of_states() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::AwaitingConfirmation).unwrap();
        let resumed = resume_task(t).unwrap();
        assert_eq!(resumed, TaskState::Running);

        // Терминальная — отказ.
        let mut done = Task::new("cli", "done", Priority(1));
        done.state = TaskState::Failed;
        assert!(resume_task(done).is_err());
    }
}
