//! Резервные цепочки и безопасное переключение (Шаги 7.5–7.6).
//!
//! Цепочка: основной вариант → резервный (`b`) → деградация → честное
//! объяснение ограничения. При переключении (Шаг 7.6): сохраняется
//! идентификатор задачи и контекст, операция проверяется на
//! неидемпотентность — уже выполненные действия НЕ повторяются (защита
//! от двойных эффектов), причина переключения фиксируется, пользователь
//! уведомляется, если изменилось качество или доступность функции.

use alice_core::result::{OperationResult, OperationStatus};

/// Уровень качества резервного звена (для честного уведомления пользователя).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Основной компонент.
    Primary,
    /// Резервный локальный.
    Reserve,
    /// Деградированный режим (правила и инструменты / текстовый ввод).
    Degraded,
    /// Ничего не доступно — только объяснение ограничения.
    ExplanationOnly,
}

impl Tier {
    /// Меняется ли качество или доступность функции при этом звене.
    pub fn quality_change_reported(&self) -> bool {
        !matches!(self, Tier::Primary)
    }
}

/// Уже совершённое действие (для запрета дублирования, Шаг 7.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerformedAction {
    /// Устойчивый ключ действия (например, «file.copy::hash(args)»).
    pub key: String,
    /// Идентификатор задачи, в рамках которой совершено.
    pub task_id: String,
}

/// Реестр уже совершённых действий в рамках задачи.
#[derive(Debug, Default)]
pub struct PerformedRegistry {
    actions: std::sync::Mutex<Vec<PerformedAction>>,
}

impl PerformedRegistry {
    /// Пустой реестр.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<PerformedAction>> {
        self.actions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Совершено ли уже действие с таким ключом в рамках задачи.
    pub fn already_performed(&self, task_id: &str, key: &str) -> bool {
        self.lock()
            .iter()
            .any(|a| a.task_id == task_id && a.key == key)
    }

    /// Отметить действие совершённым.
    pub fn mark_performed(&self, task_id: &str, key: &str) {
        let mut guard = self.lock();
        let record = PerformedAction {
            key: key.to_string(),
            task_id: task_id.to_string(),
        };
        if !guard.contains(&record) {
            guard.push(record);
        }
    }
}

/// Контекст безопасного переключения (Шаг 7.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchContext {
    /// Сохранённый идентификатор задачи.
    pub task_id: String,
    /// Причина переключения (вид отказа, без секретов).
    pub reason: String,
    /// Что уже выполнено по задаче (запрет дублирования).
    pub performed_keys: Vec<String>,
}

/// Звено резервной цепочки: маркированный шаг с проверкой эффектов.
pub trait FallbackStep {
    /// Имя звена (для отчётов и журнала).
    fn name(&self) -> &str;

    /// Уровень звена.
    fn tier(&self) -> Tier;

    /// Может ли это звено безопасно повторить действие, совершённое
    /// предыдущим (упавшим) звеном?
    fn requires_idempotency(&self) -> bool {
        false
    }
}

/// Запуск резервной цепочки с защитой от дублирования.
///
/// Шаги вызываются по порядку; звено, требующее идемпотентности,
/// пропускается, если соответствующее действие уже совершено.
///
/// # Errors
/// Отсутствуют: результат всегда деградирует в честное объяснение.
pub fn run_chain<S, T>(
    chain: &[S],
    task_id: &str,
    action_key: &str,
    performed: &PerformedRegistry,
    mut call: impl FnMut(&S, &str) -> OperationResult<T>,
    explain: impl Fn() -> OperationResult<T>,
) -> (SwitchContext, Tier, OperationResult<T>)
where
    S: FallbackStep,
{
    // Причина переключения накапливает ВСЕ неудачные звенья (Шаг 7.6:
    // запиши причину переключения — полную, а не только последнее звено).
    let mut failures: Vec<String> = Vec::new();
    for step in chain {
        // Шаг 7.6: не дублируй уже выполненные действия.
        if performed.already_performed(task_id, action_key) && step.requires_idempotency() {
            failures.push(format!(
                "звено '{}' требует повтор уже совершённого действия — пропущено",
                step.name()
            ));
            continue;
        }
        let result = call(step, action_key);
        // Отмена — не отказ звена, а решение пользователя остановить работу.
        // Пробовать резерв бессмысленно (он тут же увидит ту же отмену), а
        // считать это отказом нельзя: иначе серия нажатий «стоп» размыкала бы
        // предохранитель и объявляла ИИ недоступным.
        if result.status == OperationStatus::Cancelled {
            let ctx = SwitchContext {
                task_id: task_id.to_string(),
                reason: format!("звено '{}': операция отменена", step.name()),
                performed_keys: performed_keys_of(performed, task_id),
            };
            return (ctx, step.tier(), result);
        }
        if result.is_success() {
            performed.mark_performed(task_id, action_key);
            let ctx = SwitchContext {
                task_id: task_id.to_string(),
                reason: if failures.is_empty() {
                    format!("успех на основном звене '{}'", step.name())
                } else {
                    format!(
                        "успех на звене '{}' после отказов: {}",
                        step.name(),
                        failures.join("; ")
                    )
                },
                performed_keys: performed_keys_of(performed, task_id),
            };
            return (ctx, step.tier(), result);
        }
        failures.push(format!(
            "звено '{}' отказало: {}",
            step.name(),
            result.technical_reason.as_deref().unwrap_or("?")
        ));
    }
    // Ни одно звено не помогло — честно объясняем ограничение.
    let reason = if failures.is_empty() {
        "цепочка пуста".to_string()
    } else {
        format!("все звенья недоступны: {}", failures.join("; "))
    };
    let ctx = SwitchContext {
        task_id: task_id.to_string(),
        reason,
        performed_keys: performed_keys_of(performed, task_id),
    };
    (ctx, Tier::ExplanationOnly, explain())
}

fn performed_keys_of(performed: &PerformedRegistry, task_id: &str) -> Vec<String> {
    performed
        .lock()
        .iter()
        .filter(|a| a.task_id == task_id)
        .map(|a| a.key.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    struct Step {
        name: String,
        tier: Tier,
        ok: bool,
        idem: bool,
    }

    impl FallbackStep for Step {
        fn name(&self) -> &str {
            &self.name
        }
        fn tier(&self) -> Tier {
            self.tier
        }
        fn requires_idempotency(&self) -> bool {
            self.idem
        }
    }

    fn chain() -> Vec<Step> {
        vec![
            Step {
                name: "primary".to_string(),
                tier: Tier::Primary,
                ok: false,
                idem: false,
            },
            Step {
                name: "reserve".to_string(),
                tier: Tier::Reserve,
                ok: false,
                idem: true,
            },
        ]
    }

    #[test]
    fn cancellation_stops_the_chain_instead_of_falling_back() {
        // Отмена — решение пользователя, а не отказ звена. Резерв не должен
        // запускаться: он увидит ту же отмену, а его «отказ» разомкнёт
        // предохранитель и объявит компонент недоступным.
        let performed = PerformedRegistry::new();
        let mut calls: Vec<String> = Vec::new();
        let (ctx, tier, result) = run_chain(
            &chain(),
            "task-cancel",
            "ai::chat",
            &performed,
            |s, _k| {
                calls.push(s.name.clone());
                OperationResult::<String>::cancelled(format!(
                    "{}: отменено пользователем",
                    s.name
                ))
            },
            || OperationResult::unavailable("недоступно", "все звенья"),
        );
        assert_eq!(calls, vec!["primary".to_string()], "резерв не должен вызываться");
        assert_eq!(tier, Tier::Primary);
        assert_eq!(
            result.status,
            alice_core::result::OperationStatus::Cancelled
        );
        assert!(ctx.reason.contains("отменена"), "{:?}", ctx.reason);
    }

    #[test]
    fn chain_falls_back_and_reports_tier_change() {        let performed = PerformedRegistry::new();
        let mut last = String::new();
        let (ctx, tier, result) = run_chain(
            &chain(),
            "task-1",
            "asr::transcribe",
            &performed,
            |s, _k| {
                last = s.name.clone();
                if s.ok {
                    OperationResult::success("речь".to_string())
                } else {
                    OperationResult::failure("звено недоступно", format!("{} down", s.name))
                }
            },
            || {
                OperationResult::unavailable(
                    "распознавание недоступно, используйте текстовый ввод",
                    "all tiers failed",
                )
            },
        );
        assert!(last == "reserve");
        assert_eq!(tier, Tier::ExplanationOnly);
        assert_eq!(
            result.status,
            alice_core::result::OperationStatus::Unavailable
        );
        assert!(ctx.reason.contains("primary"), "{:?}", ctx.reason);
        assert!(
            tier.quality_change_reported(),
            "изменение качества сообщается"
        );
    }

    #[test]
    fn performed_actions_are_not_duplicated() {
        let performed = PerformedRegistry::new();
        let mut steps = chain();
        steps[0].ok = true; // основное звено работает
        let (_ctx, tier, _r) = run_chain(
            &steps,
            "task-1",
            "asr::transcribe",
            &performed,
            |s, _k| {
                if s.ok {
                    OperationResult::success("ok".to_string())
                } else {
                    OperationResult::failure("fail", "fail")
                }
            },
            || OperationResult::unavailable("unavailable", "unavailable"),
        );
        assert_eq!(tier, Tier::Primary);
        assert!(performed.already_performed("task-1", "asr::transcribe"));

        // Повторный вызов с идемпотентным звеном после отметки действия:
        // звено, требующее повтор эффекта, пропускается.
        let mut steps = chain();
        steps[1].ok = true;
        let calls: std::sync::Arc<std::sync::atomic::AtomicUsize> = Default::default();
        let calls2 = calls.clone();
        let (_ctx2, tier2, _r2) = run_chain(
            &steps,
            "task-1",
            "asr::transcribe",
            &performed,
            |s, _k| {
                if s.requires_idempotency() {
                    _ = calls2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                if s.ok {
                    OperationResult::success("ok".to_string())
                } else {
                    OperationResult::failure("fail", "fail")
                }
            },
            || OperationResult::unavailable("unavailable", "unavailable"),
        );
        assert_eq!(
            tier2,
            Tier::ExplanationOnly,
            "идемпотентное звено пропущено — действие уже совершено"
        );
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "звено НЕ вызвано — дублирование исключено"
        );
    }

    #[test]
    fn switch_context_carries_task_and_reason() {
        let performed = PerformedRegistry::new();
        let steps = chain();
        let (ctx, _t, _r) = run_chain(
            &steps,
            "task-42",
            "key",
            &performed,
            |_s, _k| OperationResult::<String>::failure("fail", "down"),
            || OperationResult::<String>::unavailable("unavailable", "unavailable"),
        );
        assert_eq!(ctx.task_id, "task-42");
        assert!(ctx.reason.contains("primary") && ctx.reason.contains("reserve"));
    }
}
