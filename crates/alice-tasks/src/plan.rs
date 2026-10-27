//! План и его проверка (Шаги 4.2–4.3 спеки).
//!
//! Шаг 4.2: действие содержит входные аргументы, ожидаемый результат,
//! требования к инструментам, уровень риска, условие завершения, обработку
//! ошибки, допустимое число повторов.
//!
//! Шаг 4.3: перед исполнением проверяются существование инструментов,
//! аргументы, доступность зависимостей, опасные операции, подтверждения,
//! возможность отмены; план фиксируется (замораживается).
//! Опасные действия не запускают весь план автоматически — требуется
//! явное подтверждение пользователя.

use alice_core::result::{OperationResult, OperationStatus};

/// Уровень риска действия.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    /// Чтение и безопасные локальные операции.
    Low,
    /// Изменение состояния пользователя (файлы, настройки).
    Medium,
    /// Необратимые/внешние действия (отправка, удаление, сеть на исполнение).
    High,
}

/// Правило повтора действия: идемпотентные шаги можно повторять,
/// неидемпотентные (дубликаты!) — нет.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryPolicy {
    /// Повторы разрешены, максимум `max_retries` раз.
    Idempotent {
        /// Максимальное число повторных попыток.
        max_retries: u32,
    },
    /// Повторы запрещены: требуется идентификатор запроса + проверка
    /// фактического состояния (Шаг 4.4).
    NonIdempotent {
        /// Стабильный идентификатор запроса (для дедупликации получателем).
        request_id: String,
    },
}

/// Обработка ошибки шага.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnError {
    /// Остановить весь план (критическая ошибка).
    StopTask,
    /// Пропустить шаг и план продолжает (некритично, фиксируется частично).
    Skip,
    /// Откатить предыдущие шаги этого плана.
    Rollback,
}

/// Компенсация шага: обратное действие (Фаза 3, `Action::inverse`).
///
/// Объявляется планировщиком, который знает контекст: у шага есть отменяющее
/// действие — другой инструмент с другими аргументами («создать файл» против
/// «удалить файл»). Без объявленной компенсации откат не выполняется, а
/// фиксируется честной записью: необратимый шаг нельзя откатить «как-нибудь».
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InverseAction {
    /// Имя инструмента-компенсации.
    pub tool: String,
    /// Аргументы инструмента-компенсации.
    pub args: String,
}

/// Типизированное действие плана.
#[derive(Debug, Clone)]
pub struct ActionStep {
    /// Индекс шага в плане.
    pub index: usize,
    /// Имя требуемого инструмента.
    pub tool: String,
    /// Входные аргументы (строковое представление контракта инструмента).
    pub args: String,
    /// Ожидаемый результат (описание для проверки шага) — постусловие.
    pub expected: String,
    /// Условие завершения шага: результат со статусом успех (Ok/Partial).
    pub completion_condition: Completion,
    /// Уровень риска.
    pub risk: RiskLevel,
    /// Обработка ошибки.
    pub on_error: OnError,
    /// Правило повтора.
    pub retry: RetryPolicy,
    /// Предусловия: индексы шагов, которые обязаны быть успешно завершены
    /// до исполнения этого шага. Ссылка на несуществующий шаг — нарушение.
    pub preconditions: Vec<usize>,
    /// Компенсация шага: что выполнить, чтобы отменить его действие.
    ///
    /// Используется при `OnError::Rollback`: без неё откат не выполняется,
    /// и это фиксируется в журнале задачи, а не остаётся обещанием.
    pub inverse: Option<InverseAction>,
}

/// Условие завершения шага.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    /// Результат со статусом Ok или Partial.
    SuccessOrPartial,
    /// Строго Ok (частичность — провал шага).
    StrictSuccess,
}

/// Проверенное, зафиксированное состояние плана (Шаг 4.3 пункт 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanApproval {
    /// План не проверен — исполнение запрещено.
    Unapproved,
    /// План проверен и одобрен (безопасный).
    Approved,
    /// План одобрен с подтверждением пользователя опасных шагов.
    UserConfirmed,
    /// План отвергнут.
    Rejected,
}

/// План задачи: последовательность типизированных действий.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Шаги.
    pub steps: Vec<ActionStep>,
    /// Состояние одобрения.
    pub approval: PlanApproval,
    /// Отменяемость (Шаг 4.3 пункт 6): план прерывем CancelScope.
    pub cancellable: bool,
}

impl Plan {
    /// Новый план без одобрения.
    pub fn new(steps: Vec<ActionStep>) -> Self {
        Self {
            steps,
            approval: PlanApproval::Unapproved,
            cancellable: true,
        }
    }

    /// Есть ли в плане шаги высокого риска (Шаг 4.3 пункт 4–5).
    pub fn has_dangerous_steps(&self) -> bool {
        self.steps.iter().any(|s| s.risk == RiskLevel::High)
    }

    /// Индексы опасных шагов.
    pub fn dangerous_steps(&self) -> Vec<usize> {
        self.steps
            .iter()
            .filter(|s| s.risk == RiskLevel::High)
            .map(|s| s.index)
            .collect()
    }
}

/// Ошибки проверки плана.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    /// Инструмент отсутствует в реестре.
    #[error("инструмент '{0}' не зарегистрирован")]
    UnknownTool(String),
    /// Аргументы не пройдут типизацию (пустые при требовании).
    #[error("шаг {0}: недопустимые аргументы ({1})")]
    BadArgs(usize, String),
    /// Зависимость недоступна.
    #[error("шаг {0}: зависимость отсутствует: '{1}'")]
    MissingDependency(usize, String),
    /// Опасные шаги без подтверждения — весь план не запускается.
    #[error("план содержит опасные шаги без подтверждения: {0:?}")]
    DangerousUnconfirmed(Vec<usize>),
    /// План не зафиксирован (не одобрен перед исполнением).
    #[error("план не зафиксирован (одобрение: {0:?})")]
    NotApproved(PlanApproval),
}

/// Сводка проверки плана (Шаг 4.3).
#[derive(Debug, PartialEq, Eq)]
pub struct PlanCheck {
    /// План готов к регистрации.
    pub ok: bool,
    /// Причины отказа.
    pub reasons: Vec<String>,
    /// Опасные шаги, требующие подтверждения пользователя.
    pub dangerous: Vec<usize>,
    /// Возможна ли отмена при исполнении.
    pub cancellable: bool,
}

/// Реестр доступных инструментов и зависимостей для проверки.
pub trait ToolLookup {
    /// Есть ли инструмент с таким именем.
    fn has_tool(&self, name: &str) -> bool;
    /// Доступна ли зависимость (найден ли компонент в реестре).
    fn has_dependency(&self, name: &str) -> bool;
}

/// Проверка плана перед исполнением (Шаг 4.3: все 7 пунктов).
pub fn validate_plan(plan: &Plan, tools: &dyn ToolLookup) -> PlanCheck {
    let mut reasons = Vec::new();
    let mut dangerous = Vec::new();

    for step in plan.steps.iter() {
        // Пункт 1: существование инструментов.
        if !tools.has_tool(&step.tool) {
            reasons.push(format!("инструмент '{}' не зарегистрирован", step.tool));
            continue;
        }
        // Пункт 2: аргументы (непустые считаются обязательными).
        if step.args.trim().is_empty() {
            reasons.push(format!(
                "шаг {}: аргументы обязательны, но пусты",
                step.index
            ));
        }
        // Пункт 3: доступность зависимостей.
        if !tools.has_dependency(&step.tool) {
            reasons.push(format!(
                "шаг {}: зависимость для '{}' недоступна",
                step.index, step.tool
            ));
        }
        // Компенсация — такой же вызов инструмента: неизвестный инструмент
        // означает, что откат шага не выполнится. Проверяем заранее, а не в
        // момент отката, когда уже поздно.
        if let Some(inverse) = &step.inverse {
            if !tools.has_tool(&inverse.tool) {
                reasons.push(format!(
                    "шаг {}: компенсация ссылается на неизвестный инструмент '{}'",
                    step.index, inverse.tool
                ));
            }
        }
        // Пункт 4: потенциально опасные операции.
        if step.risk == RiskLevel::High {
            dangerous.push(step.index);
        }
        // Предусловия: ссылки обязаны быть на существующие, уже выполненные
        // шаги (индекс меньше текущего), иначе зависимость недопустима.
        for &precondition in &step.preconditions {
            if precondition >= plan.steps.len() {
                reasons.push(format!(
                    "шаг {}: предусловие {precondition} вне плана",
                    step.index
                ));
            } else if precondition >= step.index {
                reasons.push(format!(
                    "шаг {}: предусловие {precondition} не может ссылаться на текущий/будущий шаг",
                    step.index
                ));
            }
        }
    }

    // Пункт 6: оценка отменяемости.
    let cancellable = plan.cancellable;

    PlanCheck {
        ok: reasons.is_empty(),
        reasons,
        dangerous,
        cancellable,
    }
}
/// Проверенный план безопасен к запуску? Требует одобренного состояния.
pub fn ensure_startable(plan: &Plan, check: &PlanCheck) -> Result<(), PlanError> {
    match plan.approval {
        PlanApproval::Approved | PlanApproval::UserConfirmed => {}
        other => return Err(PlanError::NotApproved(other)),
    }
    // Пункт 5/7: опасные шаги без подтверждения запрещают автоматический запуск.
    if !check.dangerous.is_empty() && plan.approval != PlanApproval::UserConfirmed {
        return Err(PlanError::DangerousUnconfirmed(check.dangerous.clone()));
    }
    if !check.ok {
        return Err(PlanError::NotApproved(plan.approval));
    }
    Ok(())
}

/// Выполнены ли предусловия шага (все зависимые шаги завершены успешно).
pub fn preconditions_satisfied(step: &ActionStep, completed: &[usize]) -> bool {
    step.preconditions
        .iter()
        .all(|precondition| completed.contains(precondition))
}

/// Решение об итоговом статусе шага по Result-модели и условия завершения.
pub fn step_done(step: &ActionStep, result: &OperationResult<String>) -> bool {
    match step.completion_condition {
        Completion::SuccessOrPartial => {
            matches!(
                result.status,
                OperationStatus::Ok | OperationStatus::Partial
            )
        }
        Completion::StrictSuccess => result.status == OperationStatus::Ok,
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::manager::plan_approved;

    /// Тестовый реестр: инструменты и зависимости по спискам.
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

    fn step(index: usize, tool: &str, risk: RiskLevel) -> ActionStep {
        ActionStep {
            index,
            tool: tool.to_string(),
            args: "arg".to_string(),
            expected: "готово".to_string(),
            completion_condition: Completion::StrictSuccess,
            risk,
            on_error: OnError::StopTask,
            retry: RetryPolicy::Idempotent { max_retries: 1 },
            preconditions: Vec::new(),
            inverse: None,
        }
    }

    #[test]
    fn valid_safe_plan_passes() {
        let plan = Plan::new(vec![step(0, "echo", RiskLevel::Low)]);
        let lookup = TestLookup {
            tools: vec!["echo".to_string()],
            deps: vec!["echo".to_string()],
        };
        let check = validate_plan(&plan, &lookup);
        assert!(check.ok, "{:?}", check.reasons);
        assert!(check.dangerous.is_empty());
        assert!(check.cancellable);
    }

    #[test]
    fn preconditions_must_reference_existing_earlier_steps() {
        // Валидные предусловия: ссылка на ранее завершённый шаг.
        let good = Plan::new(vec![
            step(0, "echo", RiskLevel::Low),
            ActionStep {
                preconditions: vec![0],
                ..step(1, "echo", RiskLevel::Low)
            },
        ]);
        let check = validate_plan(
            &good,
            &TestLookup {
                tools: vec!["echo".to_string()],
                deps: vec!["echo".to_string()],
            },
        );
        assert!(check.ok, "{:?}", check.reasons);

        // Ссылка на несуществующий шаг — нарушение.
        let bad = Plan::new(vec![ActionStep {
            preconditions: vec![5],
            ..step(0, "echo", RiskLevel::Low)
        }]);
        let check = validate_plan(
            &bad,
            &TestLookup {
                tools: vec!["echo".to_string()],
                deps: vec!["echo".to_string()],
            },
        );
        assert!(!check.ok);
        assert!(check.reasons.iter().any(|r| r.contains("вне плана")));

        // Ссылка на текущий/будущий шаг — нарушение.
        let forward = Plan::new(vec![
            ActionStep {
                preconditions: vec![1],
                ..step(0, "echo", RiskLevel::Low)
            },
            step(1, "echo", RiskLevel::Low),
        ]);
        let check = validate_plan(
            &forward,
            &TestLookup {
                tools: vec!["echo".to_string()],
                deps: vec!["echo".to_string()],
            },
        );
        assert!(!check.ok);
        assert!(check.reasons.iter().any(|r| r.contains("текущий/будущий")));
    }

    #[test]
    fn unknown_tool_rejected_with_reason() {
        let plan = Plan::new(vec![step(0, "phantom", RiskLevel::Low)]);
        let lookup = TestLookup {
            tools: vec![],
            deps: vec![],
        };
        let check = validate_plan(&plan, &lookup);
        assert!(!check.ok);
        assert!(check.reasons.iter().any(|r| r.contains("phantom")));
    }

    #[test]
    fn empty_args_rejected_when_required() {
        let mut s = step(0, "echo", RiskLevel::Low);
        s.args = "   ".to_string();
        let plan = Plan::new(vec![s]);
        let lookup = TestLookup {
            tools: vec!["echo".to_string()],
            deps: vec!["echo".to_string()],
        };
        let check = validate_plan(&plan, &lookup);
        assert!(!check.ok);
        assert!(check.reasons.iter().any(|r| r.contains("аргументы")));
    }

    #[test]
    fn missing_dependency_rejected() {
        let plan = Plan::new(vec![step(0, "echo", RiskLevel::Low)]);
        let lookup = TestLookup {
            tools: vec!["echo".to_string()],
            deps: vec![],
        };
        let check = validate_plan(&plan, &lookup);
        assert!(!check.ok);
        assert!(check.reasons.iter().any(|r| r.contains("зависимость")));
    }

    #[test]
    fn dangerous_steps_flagged_and_block_auto_start() {
        let plan = Plan::new(vec![
            step(0, "echo", RiskLevel::Low),
            step(1, "rm", RiskLevel::High),
        ]);
        let lookup = TestLookup {
            tools: vec!["echo".to_string(), "rm".to_string()],
            deps: vec!["echo".to_string(), "rm".to_string()],
        };
        let check = validate_plan(&plan, &lookup);
        assert!(check.ok);
        assert_eq!(check.dangerous, vec![1]);

        // Не одобренный план не запускается вовсе.
        assert!(ensure_startable(&plan, &check).is_err());
        // Одобрение без подтверждения недостаточно для опасного плана.
        let mut approved = plan.clone();
        approved.approval = PlanApproval::Approved;
        let err = ensure_startable(&approved, &check);
        assert!(
            matches!(
                err,
                Err(PlanError::DangerousUnconfirmed(ref bad)) if bad == &vec![1]
            ),
            "ожидался DangerousUnconfirmed, получено {err:?}"
        );
        // С подтверждением пользователя — допускается.
        let mut confirmed = plan;
        confirmed.approval = PlanApproval::UserConfirmed;
        assert!(ensure_startable(&confirmed, &check).is_ok());
    }

    #[test]
    fn plan_approval_states_recorded() {
        let mut plan = Plan::new(vec![step(0, "echo", RiskLevel::Low)]);
        assert!(!plan_approved(&plan));
        plan.approval = PlanApproval::Approved;
        assert!(plan_approved(&plan));
        assert_eq!(plan.dangerous_steps(), Vec::<usize>::new());
    }
}
