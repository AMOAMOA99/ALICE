//! Модель задачи (Шаг 4.1 спеки).
//!
//! Поля по спеке: уникальный идентификатор, описание, источник запроса,
//! состояние, приоритет, план, выполненные этапы, результат, ошибки,
//! временные ограничения, требования к разрешениям.
//!
//! Состояния задачи (Шаг 4.1): Created, AwaitingPlanning, Running,
//! AwaitingConfirmation, Suspended, Cancelling, Completed, PartiallyCompleted,
//! Failed.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use alice_core::result::{OperationResult, OperationStatus};

/// Состояние задачи (Шаг 4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// Создана.
    Created,
    /// Ожидает планирования.
    AwaitingPlanning,
    /// Выполняется.
    Running,
    /// Ожидает подтверждения (опасное действие и т.п.).
    AwaitingConfirmation,
    /// Приостановлена.
    Suspended,
    /// Отменяется.
    Cancelling,
    /// Завершена.
    Completed,
    /// Завершена частично.
    PartiallyCompleted,
    /// Завершилась ошибкой.
    Failed,
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            TaskState::Created => "created",
            TaskState::AwaitingPlanning => "awaiting_planning",
            TaskState::Running => "running",
            TaskState::AwaitingConfirmation => "awaiting_confirmation",
            TaskState::Suspended => "suspended",
            TaskState::Cancelling => "cancelling",
            TaskState::Completed => "completed",
            TaskState::PartiallyCompleted => "partially_completed",
            TaskState::Failed => "failed",
        };
        f.write_str(s)
    }
}

impl TaskState {
    /// Является ли состояние терминальным.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::PartiallyCompleted | TaskState::Failed
        )
    }
}

/// Требование к разрешению (Шаг 4.1: требования к разрешениям).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionRequirement {
    /// Имя разрешения (например, "filesystem.read", "process.spawn").
    pub name: String,
    /// Требуется подтверждение пользователя.
    pub needs_confirmation: bool,
}

/// Удобный конструктор требования к разрешению.
pub fn permission(name: impl Into<String>, needs_confirmation: bool) -> PermissionRequirement {
    PermissionRequirement {
        name: name.into(),
        needs_confirmation,
    }
}

/// Приоритет задачи (меньше число — раньше исполняется планировщиком).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Priority(pub u8);

/// Запись об ошибке шага задачи.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskError {
    /// Индекс шага плана, на котором произошла ошибка.
    pub step: usize,
    /// Пользовательское сообщение.
    pub user_message: String,
    /// Техническая причина (журнал).
    pub technical_reason: String,
}

/// Запись о выполненной компенсации (откат шага, Фаза 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Compensation {
    /// Индекс отменённого шага плана.
    pub step: usize,
    /// Инструмент, которым действие шага было отменено.
    pub tool: String,
}

/// Задача (Шаг 4.1).
#[derive(Debug, Clone)]
pub struct Task {
    /// Уникальный идентификатор.
    pub id: String,
    /// Описание задачи.
    pub description: String,
    /// Источник запроса (какой компонент/интерфейс породил задачу).
    pub source: String,
    /// Текущее состояние.
    pub state: TaskState,
    /// Приоритет планирования.
    pub priority: Priority,
    /// Выполненные этапы (индексы шагов плана, завершённые успешно).
    pub completed_steps: Vec<usize>,
    /// Пропущенные шаги (`OnError::Skip`): план продолжен, но шаг не выполнен.
    pub skipped_steps: Vec<usize>,
    /// Выполненные компенсации: какие шаги отменены и чем (Фаза 3).
    pub compensated_steps: Vec<Compensation>,
    /// Результат задачи (Result-модель ядра).
    pub result: Option<OperationResult<String>>,
    /// Накопленные ошибки.
    pub errors: Vec<TaskError>,
    /// Ограничения: общий тайм-аут задачи и дедлайн (как смещение от старта).
    pub deadline: Option<Duration>,
    /// Требования к разрешениям.
    pub permissions: Vec<PermissionRequirement>,
}

impl Task {
    /// Создание задачи (состояние `Created`, уникальный id-supplied).
    ///
    /// Идентификатор составляется из источника, монотонного счётчика и
    /// миллисекундного штампа времени — уникален и пригоден для журнала.
    pub fn new(source: &str, description: impl Into<String>, priority: Priority) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        Self {
            id: format!("{source}-t{millis}-{seq}"),
            description: description.into(),
            source: source.to_string(),
            state: TaskState::Created,
            priority,
            completed_steps: Vec::new(),
            skipped_steps: Vec::new(),
            compensated_steps: Vec::new(),
            result: None,
            errors: Vec::new(),
            deadline: None,
            permissions: Vec::new(),
        }
    }

    /// Проверка допустимости перехода (автомат состояний задачи).
    pub fn can_transition(&self, to: TaskState) -> bool {
        use TaskState::*;
        let allowed: &[TaskState] = match self.state {
            Created => &[AwaitingPlanning, Failed, Cancelling],
            AwaitingPlanning => &[Running, AwaitingConfirmation, Failed, Cancelling],
            Running => &[
                AwaitingConfirmation,
                Suspended,
                Cancelling,
                Completed,
                PartiallyCompleted,
                Failed,
            ],
            AwaitingConfirmation => &[Running, Suspended, Cancelling, Failed],
            Suspended => &[Running, Cancelling, Failed],
            Cancelling => &[PartiallyCompleted, Completed, Failed],
            Completed | PartiallyCompleted | Failed => &[],
        };
        allowed.contains(&to)
    }

    /// Переход состояния с валидацией.
    ///
    /// # Errors
    /// Строка с описанием недопустимого перехода.
    pub fn transition(&mut self, to: TaskState) -> Result<(), String> {
        if self.state.is_terminal() {
            return Err(format!(
                "задача '{}' в терминальном состоянии '{}': переход в '{to}' невозможен",
                self.id, self.state
            ));
        }
        if !self.can_transition(to) {
            return Err(format!(
                "недопустимый переход задачи '{}': '{}' → '{to}'",
                self.id, self.state
            ));
        }
        self.state = to;
        Ok(())
    }

    /// Фиксация успешно выполненного шага (Шаг 4.4: зафиксируй состояние,
    /// обнови прогресс).
    pub fn commit_step(&mut self, index: usize) {
        if !self.completed_steps.contains(&index) {
            self.completed_steps.push(index);
            self.completed_steps.sort_unstable();
        }
        // Успешное выполнение отменяет более ранний пропуск.
        self.skipped_steps.retain(|&skipped| skipped != index);
    }

    /// Сделан ли шаг ранее (идемпотентность повтора — Шаг 4.4).
    pub fn is_step_completed(&self, index: usize) -> bool {
        self.completed_steps.contains(&index)
    }

    /// Зафиксировать пропуск шага по `OnError::Skip`.
    ///
    /// Пропуск — не успех: он не попадает в `completed_steps`, но исключает
    /// повторный запуск шага и делает итог задачи частичным.
    pub fn skip_step(&mut self, index: usize) {
        if !self.is_step_completed(index) && !self.is_step_skipped(index) {
            self.skipped_steps.push(index);
            self.skipped_steps.sort_unstable();
        }
    }

    /// Был ли шаг пропущен.
    pub fn is_step_skipped(&self, index: usize) -> bool {
        self.skipped_steps.contains(&index)
    }

    /// Шаг уже обработан (выполнен или пропущен).
    pub fn is_step_processed(&self, index: usize) -> bool {
        self.is_step_completed(index) || self.is_step_skipped(index)
    }

    /// Фиксация выполненной компенсации (откат шага, Фаза 3).
    ///
    /// Откат — это отдельное действие, и в журнале задачи он виден как
    /// отдельная запись: «шаг 2 отменён инструментом X». Без этой записи
    /// откат неотличим от обещания отката.
    pub fn record_compensation(&mut self, index: usize, tool: &str) {
        self.compensated_steps.push(Compensation {
            step: index,
            tool: tool.to_string(),
        });
    }

    /// Шаги, чьи действия были отменены компенсацией.
    pub fn compensated_steps(&self) -> &[Compensation] {
        &self.compensated_steps
    }

    /// Фиксация ошибки шага.
    pub fn record_error(&mut self, step: usize, user: impl Into<String>, tech: impl Into<String>) {
        self.errors.push(TaskError {
            step,
            user_message: user.into(),
            technical_reason: tech.into(),
        });
    }

    /// Итоговое завершение по Result-модели.
    pub fn finish(&mut self, result: OperationResult<String>) -> Result<(), String> {
        let target = match result.status {
            OperationStatus::Ok => TaskState::Completed,
            OperationStatus::Partial => TaskState::PartiallyCompleted,
            _ => TaskState::Failed,
        };
        self.transition(target)?;
        self.result = Some(result);
        Ok(())
    }

    /// Прогресс задачи (0–100%): доля завершённых шагов задаётся планом.
    pub fn progress_percent(&self, plan_len: usize) -> u8 {
        if plan_len == 0 {
            return 0;
        }
        ((self.completed_steps.len() * 100) / plan_len) as u8
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use alice_core::result::OperationResult;

    #[test]
    fn unique_ids_and_defaults() {
        let a = Task::new("cli", "сделать отчёт", Priority(5));
        let b = Task::new("api", "сделать отчёт", Priority(5));
        assert_ne!(a.id, b.id);
        assert_eq!(a.state, TaskState::Created);
        assert!(a.result.is_none());
        assert!(a.completed_steps.is_empty());
    }

    #[test]
    fn happy_transition_path() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::Running).unwrap();
        t.commit_step(0);
        t.commit_step(1);
        t.finish(OperationResult::success("готово".to_string()))
            .unwrap();
        assert_eq!(t.state, TaskState::Completed);
        assert_eq!(t.progress_percent(2), 100);
        assert!(t.state.is_terminal());
    }

    #[test]
    fn terminal_state_ignores_any_transitions() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.state = TaskState::Failed;
        assert!(t.transition(TaskState::Running).is_err());
    }

    #[test]
    fn illegal_jump_is_rejected() {
        let mut t = Task::new("cli", "задача", Priority(1));
        // Created → Completed без планирования — запрещено.
        assert!(t.transition(TaskState::Completed).is_err());
    }

    #[test]
    fn step_commit_is_idempotent() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.commit_step(2);
        t.commit_step(2);
        t.commit_step(0);
        assert_eq!(t.completed_steps, vec![0, 2]);
    }

    #[test]
    fn skipped_step_is_processed_but_not_completed() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.skip_step(1);
        t.skip_step(1);
        t.commit_step(1); // выполненный шаг не должен остаться пропущенным
        t.skip_step(0);
        assert_eq!(t.skipped_steps, vec![0]);
        assert!(t.is_step_skipped(0));
        assert!(!t.is_step_skipped(1));
        assert!(t.is_step_processed(0));
        assert!(t.is_step_processed(1));
        assert_eq!(t.progress_percent(2), 50);
    }

    #[test]
    fn partial_result_maps_to_partially_completed() {
        let mut t = Task::new("cli", "задача", Priority(1));
        t.transition(TaskState::AwaitingPlanning).unwrap();
        t.transition(TaskState::Running).unwrap();
        t.finish(OperationResult::partial(
            "часть".to_string(),
            "3 из 5".to_string(),
        ))
        .unwrap();
        assert!(matches!(t.state, TaskState::PartiallyCompleted));
    }
}
