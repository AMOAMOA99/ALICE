//! OPAV-цикл: Observe → Plan → Act → Verify (Шаг 12.6.1.5).
//!
//! Цикл не является вторым планировщиком: он выполняет **один** шаг за раз,
//! проверяет разрешение через [`alice_security::PermissionPolicy`], выполняет
//! действие и подтверждает результат наблюдением. Длинные последовательности
//! без промежуточной проверки запрещены.
//!
//! Итог всегда честный:
//! * изменение подтверждено — `Success`;
//! * изменения нет — `NoEffect`;
//! * данных недостаточно — `Partial`;
//! * отказ разрешения — `Denied`;
//! * ошибка действия — `Failed`.

use std::time::Duration;

use alice_platform::{InputAction, Platform};
use alice_security::{Decision, PermissionPolicy, PermissionRequest};
use alice_tasks::plan::RiskLevel;
use alice_tools::contract::Postcondition;

use crate::verify::{
    wait_for_change, wait_for_content_promise, Observation, PromiseVerdict, Verification,
};

/// Один шаг автоматизации.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Имя действия для журнала.
    pub action: String,
    /// Что выполнить.
    pub input: InputAction,
    /// Разрешения, которые требуются.
    pub permissions: Vec<String>,
    /// Риск.
    pub risk: RiskLevel,
    /// Пользователь подтвердил?
    pub confirmed: bool,
    /// Постусловие: какое изменение экрана обещано (verify-контракт, Фаза 3).
    ///
    /// Проверка сверяет факт с обещанным, а не с «изменилось ли вообще».
    /// Шаги, которым экран не важен, объявляют [`Postcondition::NoChange`] —
    /// для них наблюдение до/после не гоняется и шаг не деградирует до
    /// «эффекта нет» из-за нормы, а не сбоя.
    pub postcondition: Postcondition,
    /// Компенсация: обратные действия, если они точно известны (Фаза 3,
    /// `Action::inverse`). Пустой список — шаг необратим; компенсация для
    /// таких шагов существует только в контексте собирающего её планировщика,
    /// а не в виде декларации «отменить как-нибудь».
    pub inverse: Vec<InputAction>,
}

impl Step {
    /// Шаг ввода с разрешением `input.control`.
    ///
    /// Компенсация выводится из действия: прокрутка и набор текста обратимы
    /// точно (`InputAction::inverse`), остальное — нет. Для шага с известным
    /// контекстом объявленную компенсацию можно заменить через
    /// [`Step::with_inverse`].
    pub fn input(action: impl Into<String>, input: InputAction, confirmed: bool) -> Self {
        // Компенсация вычисляется до перемещения действия в структуру.
        let inverse = input.inverse().unwrap_or_default();
        Self {
            action: action.into(),
            input,
            permissions: vec!["input.control".to_string()],
            risk: RiskLevel::Medium,
            confirmed,
            postcondition: Postcondition::InterfaceChange,
            inverse,
        }
    }

    /// Заменить выведенную компенсацию объявленной: планировщик знает контекст
    /// (например, «клик по чекбоксу» повторным кликом снимается).
    pub fn with_inverse(mut self, inverse: Vec<InputAction>) -> Self {
        self.inverse = inverse;
        self
    }
}

/// Итог шага.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    /// Действие выполнено и подтверждено.
    Success {
        /// Что изменилось.
        changes: String,
    },
    /// Действие выполнено, но обещанного изменения нет.
    NoEffect {
        /// Что обещано и чего не дождались.
        reason: String,
    },
    /// Результат не установлен.
    Partial {
        /// Причина.
        reason: String,
    },
    /// Разрешение не выдано или действие запрещено.
    Denied {
        /// Причина.
        reason: String,
    },
    /// Действие не выполнено из-за ошибки.
    Failed {
        /// Причина.
        reason: String,
    },
}

impl StepOutcome {
    /// Это успех?
    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success { .. })
    }

    /// Отказ?
    pub fn is_denied(&self) -> bool {
        matches!(self, Self::Denied { .. })
    }

    /// Краткое описание.
    pub fn describe(&self) -> String {
        match self {
            Self::Success { changes } => format!("успех: {changes}"),
            Self::NoEffect { reason } => format!("эффекта нет: {reason}"),
            Self::Partial { reason } => format!("частично: {reason}"),
            Self::Denied { reason } => format!("отказ: {reason}"),
            Self::Failed { reason } => format!("ошибка: {reason}"),
        }
    }
}

/// Выполнить один шаг с проверкой.
pub fn run_step(
    platform: &Platform,
    policy: &PermissionPolicy,
    step: &Step,
    verify_timeout: Duration,
) -> StepOutcome {
    let request = PermissionRequest::new(
        step.action.clone(),
        step.permissions.clone(),
        step.risk,
        step.confirmed,
        false,
    );
    match policy.decide(&request) {
        Decision::Deny { reason } => return StepOutcome::Denied { reason },
        Decision::Confirm { reason } => {
            return StepOutcome::Denied {
                reason: format!("требуется подтверждение: {reason}"),
            }
        }
        Decision::Allow => {}
    }

    // Изменение экрана не обещано: наблюдение до/после не нужно. Успех —
    // это выполненное действие, а не изменившийся экран; иначе снимок
    // процессов или чтение документа «не давали эффекта» в норме.
    let no_change = matches!(step.postcondition, Postcondition::NoChange);
    let before = if no_change {
        None
    } else {
        Some(Observation::capture(platform, Duration::from_secs(10)))
    };
    if let Err(error) = platform.input().perform(&step.input) {
        let _ = platform.input().release_all();
        return StepOutcome::Failed {
            reason: error.to_string(),
        };
    }
    // Освобождение ввода — часть шага, а не отдельная просьба.
    let _ = platform.input().release_all();

    if no_change {
        return StepOutcome::Success {
            changes: "выполнено; изменение экрана не обещано".to_string(),
        };
    }

    match &step.postcondition {
        Postcondition::InterfaceChange => {
            let Some(before) = before else {
                return StepOutcome::Partial {
                    reason: "наблюдение «до» действия не снято; проверка невозможна".to_string(),
                };
            };
            match wait_for_change(platform, &before, verify_timeout) {
                Verification::Changed(changes) => StepOutcome::Success {
                    changes: describe(&changes),
                },
                Verification::Unchanged => StepOutcome::NoEffect {
                    reason: "изменений на экране не видно".to_string(),
                },
                Verification::Unknown(reason) => StepOutcome::Partial { reason },
            }
        }
        // Содержательные постусловия: обещан конкретный текст или заголовок,
        // а не «какое-то изменение». «Какое-то» здесь — не подтверждение:
        // экран меняется и без обещанного.
        content => match wait_for_content_promise(platform, content, verify_timeout) {
            Some(PromiseVerdict::Kept(what)) => StepOutcome::Success { changes: what },
            Some(PromiseVerdict::Unmet(reason)) => StepOutcome::NoEffect { reason },
            Some(PromiseVerdict::Indeterminate(reason)) => StepOutcome::Partial { reason },
            None => StepOutcome::Partial {
                reason: "постусловие шага не проверяется по содержимому".to_string(),
            },
        },
    }
}

fn describe(changes: &crate::verify::Changes) -> String {
    let mut parts = Vec::new();
    if changes.window {
        parts.push("окно");
    }
    if changes.tree {
        parts.push("дерево");
    }
    if changes.text {
        parts.push("текст");
    }
    if changes.pixels {
        parts.push("пиксели");
    }
    parts.join(", ")
}

/// Выполнить компенсацию шага: обратные действия, объявленные в
/// [`Step::inverse`] (Фаза 3, `Action::inverse`).
///
/// Правила те же, что у шага: разрешение проверяется, неподтверждённый откат
/// не выполняется. Отличие от [`run_step`] в постусловии: компенсация обязана
/// вернуть видимое изменение (то, что сделал шаг), поэтому экран проверяется
/// как `InterfaceChange`. Шаг без объявленной компенсации — `Denied` с честной
/// причиной: «необратимо» не превращается в «отменили как-нибудь».
pub fn compensate(
    platform: &Platform,
    policy: &PermissionPolicy,
    step: &Step,
    verify_timeout: Duration,
) -> StepOutcome {
    if step.inverse.is_empty() {
        return StepOutcome::Denied {
            reason: "обратное действие не объявлено: шаг необратим".to_string(),
        };
    }
    let request = PermissionRequest::new(
        format!("откат: {}", step.action),
        step.permissions.clone(),
        step.risk,
        step.confirmed,
        false,
    );
    match policy.decide(&request) {
        Decision::Deny { reason } => return StepOutcome::Denied { reason },
        Decision::Confirm { reason } => {
            return StepOutcome::Denied {
                reason: format!("требуется подтверждение: {reason}"),
            }
        }
        Decision::Allow => {}
    }

    let before = Observation::capture(platform, Duration::from_secs(10));
    for action in &step.inverse {
        if let Err(error) = platform.input().perform(action) {
            let _ = platform.input().release_all();
            return StepOutcome::Failed {
                reason: format!("компенсация не выполнена: {error}"),
            };
        }
    }
    let _ = platform.input().release_all();

    match wait_for_change(platform, &before, verify_timeout) {
        Verification::Changed(changes) => StepOutcome::Success {
            changes: format!(
                "откат шага «{}»; изменилось: {}",
                step.action,
                describe(&changes)
            ),
        },
        Verification::Unchanged => StepOutcome::NoEffect {
            reason: "компенсация выполнена, изменений на экране не видно".to_string(),
        },
        Verification::Unknown(reason) => StepOutcome::Partial { reason },
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    use alice_security::PermissionPolicy;

    fn step() -> Step {
        Step::input("тестовый ввод", InputAction::KeyPress { key: 0x41 }, false)
    }

    #[test]
    fn unconfirmed_step_is_denied_not_executed() {
        let platform = Platform::current().expect("платформа");
        let policy = PermissionPolicy::new(["input.control".to_string()]);
        let outcome = run_step(&platform, &policy, &step(), Duration::from_millis(500));
        assert!(outcome.is_denied(), "{outcome:?}");
        assert!(outcome.describe().contains("подтверждение"), "{outcome:?}");
    }

    #[test]
    fn missing_permission_is_denied() {
        let platform = Platform::current().expect("платформа");
        let policy = PermissionPolicy::default();
        let outcome = run_step(&platform, &policy, &step(), Duration::from_millis(500));
        assert!(outcome.is_denied(), "{outcome:?}");
        assert!(
            matches!(&outcome, StepOutcome::Denied { reason } if reason.contains("разрешен")),
            "{outcome:?}"
        );
    }

    #[test]
    fn confirmed_step_is_allowed_to_execute() {
        let platform = Platform::current().expect("платформа");
        let policy = PermissionPolicy::new(["input.control".to_string()]);
        let confirmed = Step::input("тестовый ввод", InputAction::KeyPress { key: 0x41 }, true);
        let outcome = run_step(&platform, &policy, &confirmed, Duration::from_millis(300));
        // Действие выполняется; итог зависит от интерфейса, но не Denied.
        assert!(!outcome.is_denied(), "{outcome:?}");
    }

    #[test]
    fn dangerous_policy_blocks_even_confirmed_actions() {
        let platform = Platform::current().expect("платформа");
        let policy = PermissionPolicy::new(["input.control".to_string()]).deny_dangerous();
        let dangerous = Step {
            action: "опасное".to_string(),
            input: InputAction::KeyPress { key: 0x41 },
            permissions: vec!["input.control".to_string()],
            risk: RiskLevel::High,
            confirmed: true,
            postcondition: Postcondition::InterfaceChange,
            inverse: Vec::new(),
        };
        let outcome = run_step(&platform, &policy, &dangerous, Duration::from_millis(300));
        assert!(outcome.is_denied(), "{outcome:?}");
    }

    /// Компенсация выводится из действия: прокрутка и текст обратимы точно,
    /// клики и одиночные клавиши — нет.
    #[test]
    fn inverse_is_derived_from_the_input() {
        let scroll = Step::input("прокрутка", InputAction::Scroll { amount: -3 }, true);
        assert_eq!(scroll.inverse, vec![InputAction::Scroll { amount: 3 }]);

        let typed = Step::input(
            "набор",
            InputAction::TypeText {
                text: "тест".to_string(),
            },
            true,
        );
        assert_eq!(typed.inverse.len(), 4);

        assert!(Step::input(
            "клик",
            InputAction::Click {
                button: alice_platform::MouseButton::Left,
                count: 1
            },
            true
        )
        .inverse
        .is_empty());

        // Объявленную компенсацию планировщик может заменить своей.
        let override_step = Step::input("клик", InputAction::KeyPress { key: 0x41 }, true)
            .with_inverse(vec![InputAction::KeyPress { key: 0x41 }]);
        assert_eq!(override_step.inverse.len(), 1);
    }

    /// Необратимый шаг не компенсируется «как-нибудь»: честный отказ.
    #[test]
    fn compensation_of_an_irreversible_step_is_denied() {
        let platform = Platform::current().expect("платформа");
        let policy = PermissionPolicy::new(["input.control".to_string()]);
        let click = Step::input(
            "клик",
            InputAction::Click {
                button: alice_platform::MouseButton::Left,
                count: 1,
            },
            true,
        );
        let outcome = compensate(&platform, &policy, &click, Duration::from_millis(200));
        assert!(
            matches!(&outcome, StepOutcome::Denied { reason } if reason.contains("необратим")),
            "{outcome:?}"
        );
    }

    /// Неподтверждённый откат не выполняется: компенсация — то же действие
    /// ввода со всеми правилами.
    #[test]
    fn unconfirmed_compensation_is_denied() {
        let platform = Platform::current().expect("платформа");
        let policy = PermissionPolicy::new(["input.control".to_string()]);
        let scroll = Step::input("прокрутка", InputAction::Scroll { amount: -3 }, false);
        let outcome = compensate(&platform, &policy, &scroll, Duration::from_millis(200));
        assert!(outcome.is_denied(), "{outcome:?}");
        assert!(outcome.describe().contains("подтверждение"), "{outcome:?}");
    }

    /// Подтверждённая компенсация выполняется с проверкой разрешения; итог
    /// зависит от живого интерфейса, но не Denied и не Failed.
    #[test]
    fn confirmed_compensation_is_allowed_to_execute() {
        let platform = Platform::current().expect("платформа");
        let policy = PermissionPolicy::new(["input.control".to_string()]);
        let scroll = Step::input("прокрутка", InputAction::Scroll { amount: 1 }, true);
        let outcome = compensate(&platform, &policy, &scroll, Duration::from_millis(300));
        assert!(!outcome.is_denied(), "{outcome:?}");
        assert!(
            !matches!(outcome, StepOutcome::Failed { .. }),
            "{outcome:?}"
        );
    }
}
