//! IXI Permission Engine (шаг 12.6.1.5).
//!
//! Единая точка решения «можно ли выполнить действие». До этого проверка была
//! размазана по `ixi-tools::safety::preflight`; здесь она собрана в матрицу
//! «действие × разрешение × риск», а `preflight` остаётся тонким адаптером,
//! чтобы поведение не изменилось.
//!
//! Правила:
//! * нет разрешения — отказ, независимо от модели и содержимого страницы;
//! * только опасный High-риск требует подтверждения;
//! * обычные обратимые действия по просьбе пользователя не требуют подтверждения;
//! * `dry_run` не требует подтверждения, но не обходит разрешения;
//! * неизвестное разрешение трактуется как отсутствующее (fail closed).

use std::collections::BTreeSet;

use ixi_tasks::plan::RiskLevel;

pub mod ledger;
pub mod provenance;

pub use ledger::{PermissionDecisionRecord, PermissionLedger, DEFAULT_LEDGER_CAPACITY};
pub use provenance::Provenance;

/// Категория риска действия.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskClass {
    /// Чтение и наблюдение.
    Safe,
    /// Обратимое изменение состояния пользователя.
    Significant,
    /// Необратимое/внешнее/административное действие.
    Dangerous,
}

impl RiskClass {
    /// Класс по уровню риска инструмента.
    pub fn from_tool(risk: RiskLevel) -> Self {
        match risk {
            RiskLevel::Low => Self::Safe,
            RiskLevel::Medium => Self::Significant,
            RiskLevel::High => Self::Dangerous,
        }
    }

    /// Требуется ли подтверждение для этого класса.
    pub fn needs_confirmation(self) -> bool {
        matches!(self, Self::Dangerous)
    }

    /// Описание для журнала.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Safe => "безопасное",
            Self::Significant => "значимое",
            Self::Dangerous => "опасное",
        }
    }
}

/// Решение движка.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Выполнять.
    Allow,
    /// Выполнять только после подтверждения пользователя.
    Confirm {
        /// Что именно подтверждается.
        reason: String,
    },
    /// Отказ.
    Deny {
        /// Причина.
        reason: String,
    },
}

impl Decision {
    /// Разрешено без подтверждения?
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow)
    }

    /// Нужно подтверждение?
    pub fn needs_confirmation(&self) -> bool {
        matches!(self, Self::Confirm { .. })
    }

    /// Отказ?
    pub fn is_denied(&self) -> bool {
        matches!(self, Self::Deny { .. })
    }
}

/// Запрос на решение.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionRequest {
    /// Имя инструмента/действия.
    pub action: String,
    /// Требуемые разрешения.
    pub required: Vec<String>,
    /// Класс риска.
    pub risk: RiskClass,
    /// Пользователь уже подтвердил?
    pub confirmed: bool,
    /// Тестовый режим (dry-run).
    pub dry_run: bool,
    /// Происхождение инструкции, из которой выросло действие.
    ///
    /// `Trusted` — просьба пользователя или правило ядра; `Untrusted` — данные
    /// извне (экран, страница, файл); `UserConfirmed` — человек подтвердил
    /// именно это действие. Значение по умолчанию — `Trusted`: доверенный
    /// путь должен работать без лишних указаний, а недоверенный обязан быть
    /// назван явно.
    pub provenance: Provenance,
}

impl PermissionRequest {
    /// Запрос для инструмента.
    pub fn new(
        action: impl Into<String>,
        required: Vec<String>,
        risk: RiskLevel,
        confirmed: bool,
        dry_run: bool,
    ) -> Self {
        Self {
            action: action.into(),
            required,
            risk: RiskClass::from_tool(risk),
            confirmed,
            dry_run,
            provenance: Provenance::Trusted,
        }
    }

    /// Запрос с явным происхождением.
    pub fn with_provenance(
        action: impl Into<String>,
        required: Vec<String>,
        risk: RiskLevel,
        confirmed: bool,
        dry_run: bool,
        provenance: Provenance,
    ) -> Self {
        let mut request = Self::new(action, required, risk, confirmed, dry_run);
        request.provenance = provenance;
        request
    }

    /// Почему происхождение важно для этого запроса.
    ///
    /// Формулировка идёт в интерфейс: человек должен видеть, что подтверждает
    /// он — текст со страницы, а не свою просьбу.
    pub fn provenance_reason(&self) -> String {
        match self.provenance {
            Provenance::Trusted => "действие выросло из вашей просьбы".to_string(),
            Provenance::Untrusted => {
                "действие выросло из внешних данных (экран, страница, файл)".to_string()
            }
            Provenance::UserConfirmed => "действие подтверждено вами лично".to_string(),
        }
    }
}

/// Разрешённые пользователем возможности.
#[derive(Clone, Debug, Default)]
pub struct PermissionPolicy {
    granted: BTreeSet<String>,
    /// Запрет на любые опасные действия, даже подтверждённые.
    deny_dangerous: bool,
}

impl PermissionPolicy {
    /// Политика из списка разрешений.
    pub fn new(granted: impl IntoIterator<Item = String>) -> Self {
        Self {
            granted: granted.into_iter().collect(),
            deny_dangerous: false,
        }
    }

    /// Запретить опасные действия полностью (например, для автономного режима).
    pub fn deny_dangerous(mut self) -> Self {
        self.deny_dangerous = true;
        self
    }

    /// Выдано ли разрешение.
    pub fn is_granted(&self, permission: &str) -> bool {
        self.granted.contains(permission)
    }

    /// Список выданных разрешений (для диагностики).
    pub fn granted(&self) -> Vec<String> {
        self.granted.iter().cloned().collect()
    }

    /// Принять решение.
    ///
    /// Порядок проверок важен: сначала разрешения (fail closed), потом
    /// запреты политики, потом происхождение, и только потом подтверждение.
    /// Так отказ никогда не «размывается» более поздним правилом.
    pub fn decide(&self, request: &PermissionRequest) -> Decision {
        // 1. Разрешения: fail closed. Неизвестное = не выдано.
        let missing: Vec<&String> = request
            .required
            .iter()
            .filter(|permission| !self.is_granted(permission))
            .collect();
        if !missing.is_empty() {
            let names = missing
                .iter()
                .map(|permission| permission.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Decision::Deny {
                reason: format!(
                    "не выданы разрешения: {names} (действие «{}»)",
                    request.action
                ),
            };
        }

        // 2. Опасные действия могут быть запрещены политикой.
        if self.deny_dangerous && request.risk == RiskClass::Dangerous {
            return Decision::Deny {
                reason: format!(
                    "действие «{}» отнесено к опасным, а политика запрещает их",
                    request.action
                ),
            };
        }

        // 3. Происхождение: инструкции со страниц и из файлов не могут
        //    запускать опасные или значимые действия. Отказываем вместо
        //    подтверждающего диалога: текст не писал пользователь. Low-риск
        //    чтение и управление интерфейсом остаются доступными.
        if request.provenance.is_untrusted() {
            if request.risk == RiskClass::Dangerous {
                return Decision::Deny {
                    reason: format!(
                        "действие «{}» пришло из недоверенного источника: опасные действия \
                         по внешним данным запрещены",
                        request.action
                    ),
                };
            }
            if request.risk == RiskClass::Significant && !request.dry_run {
                return Decision::Deny {
                    reason: format!(
                        "значимое действие «{}» выведено из недоверенного содержимого",
                        request.action
                    ),
                };
            }
        }

        // 4. Подтверждение оставлено только для опасных действий. Low и
        //    Significant включают обычные обратимые действия, запись заметок,
        //    ввод/клики, громкость и открытие страниц; разрешения проверены выше.
        let confirmed = request.confirmed || request.provenance.is_user_confirmed();
        if request.risk.needs_confirmation() && !request.dry_run && !confirmed {
            return Decision::Confirm {
                reason: format!(
                    "действие «{}» относится к классу «{}» и требует подтверждения",
                    request.action,
                    request.risk.as_str()
                ),
            };
        }

        Decision::Allow
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> PermissionPolicy {
        PermissionPolicy::new([
            "screen.capture".to_string(),
            "input.control".to_string(),
            "sys.admin".to_string(),
        ])
    }

    #[test]
    fn safe_action_with_permission_is_allowed() {
        let request = PermissionRequest::new(
            "screen.capture",
            vec!["screen.capture".into()],
            RiskLevel::Low,
            false,
            false,
        );
        assert_eq!(policy().decide(&request), Decision::Allow);
    }

    #[test]
    fn missing_permission_denies_even_with_confirmation() {
        let request = PermissionRequest::new(
            "browser.control",
            vec!["browser.control".into()],
            RiskLevel::Low,
            false,
            false,
        );
        let decision = policy().decide(&request);
        assert!(decision.is_denied(), "{decision:?}");
        assert!(
            matches!(&decision, Decision::Deny { reason } if reason.contains("browser.control")),
            "{decision:?}"
        );
    }

    #[test]
    fn significant_action_is_allowed_without_confirmation() {
        let request = PermissionRequest::new(
            "input.control",
            vec!["input.control".into()],
            RiskLevel::Medium,
            false,
            false,
        );
        assert_eq!(policy().decide(&request), Decision::Allow);
    }

    #[test]
    fn confirmed_significant_action_is_allowed() {
        let request = PermissionRequest::new(
            "input.control",
            vec!["input.control".into()],
            RiskLevel::Medium,
            true,
            false,
        );
        assert_eq!(policy().decide(&request), Decision::Allow);
    }

    #[test]
    fn dry_run_does_not_require_confirmation_but_still_needs_permission() {
        let allowed = PermissionRequest::new(
            "input.control",
            vec!["input.control".into()],
            RiskLevel::Medium,
            false,
            true,
        );
        assert_eq!(policy().decide(&allowed), Decision::Allow);

        let missing = PermissionRequest::new(
            "software.install",
            vec!["software.install".into()],
            RiskLevel::Medium,
            false,
            true,
        );
        assert!(policy().decide(&missing).is_denied());
    }

    #[test]
    fn deny_dangerous_overrides_confirmation() {
        let request = PermissionRequest::new(
            "sys.admin",
            vec!["sys.admin".into()],
            RiskLevel::High,
            true,
            false,
        );
        assert_eq!(policy().decide(&request), Decision::Allow);
        let strict = policy().deny_dangerous();
        assert!(strict.decide(&request).is_denied());
    }

    #[test]
    fn risk_classes_map_soundly() {
        assert_eq!(RiskClass::from_tool(RiskLevel::Low), RiskClass::Safe);
        assert_eq!(
            RiskClass::from_tool(RiskLevel::Medium),
            RiskClass::Significant
        );
        assert_eq!(RiskClass::from_tool(RiskLevel::High), RiskClass::Dangerous);
        assert!(!RiskClass::Safe.needs_confirmation());
        assert!(!RiskClass::Significant.needs_confirmation());
        assert!(RiskClass::Dangerous.needs_confirmation());
    }

    #[test]
    fn unknown_permission_is_not_granted() {
        let policy = PermissionPolicy::default();
        assert!(!policy.is_granted("anything"));
        let request =
            PermissionRequest::new("x", vec!["anything".into()], RiskLevel::Low, false, false);
        assert!(policy.decide(&request).is_denied());
    }

    // ── Происхождение (Фаза 0, PDP) ────────────────────────────────────────

    #[test]
    fn untrusted_source_cannot_run_dangerous_action() {
        let request = PermissionRequest::with_provenance(
            "ui.click",
            vec!["input.control".into()],
            RiskLevel::High,
            true,
            false,
            Provenance::Untrusted,
        );
        let decision = policy().decide(&request);
        assert!(decision.is_denied(), "{decision:?}");
        assert!(
            matches!(&decision, Decision::Deny { reason } if reason.contains("недоверенн")),
            "{decision:?}"
        );
    }

    #[test]
    fn untrusted_source_denies_significant_action_without_prompt() {
        let request = PermissionRequest::with_provenance(
            "ui.click",
            vec!["input.control".into()],
            RiskLevel::Medium,
            false,
            false,
            Provenance::Untrusted,
        );
        let decision = policy().decide(&request);
        assert!(decision.is_denied(), "{decision:?}");
        assert!(!decision.needs_confirmation());
    }

    #[test]
    fn dangerous_action_still_requires_confirmation() {
        let request = PermissionRequest::new(
            "system.shutdown",
            vec!["sys.admin".into()],
            RiskLevel::High,
            false,
            false,
        );
        assert!(policy().decide(&request).needs_confirmation());
    }

    #[test]
    fn untrusted_source_may_still_read() {
        let request = PermissionRequest::with_provenance(
            "screen.see",
            vec!["screen.capture".into()],
            RiskLevel::Low,
            false,
            false,
            Provenance::Untrusted,
        );
        assert_eq!(policy().decide(&request), Decision::Allow);
    }

    #[test]
    fn user_confirmation_satisfies_significant_action() {
        let request = PermissionRequest::with_provenance(
            "ui.click",
            vec!["input.control".into()],
            RiskLevel::Medium,
            false,
            false,
            Provenance::UserConfirmed,
        );
        assert_eq!(policy().decide(&request), Decision::Allow);
    }

    #[test]
    fn missing_permission_still_denies_before_provenance_is_considered() {
        let request = PermissionRequest::with_provenance(
            "browser.control",
            vec!["browser.control".into()],
            RiskLevel::Low,
            false,
            false,
            Provenance::UserConfirmed,
        );
        assert!(policy().decide(&request).is_denied());
    }

    #[test]
    fn dry_run_from_untrusted_source_is_allowed() {
        // Тестовый режим ничего не меняет: подтверждать нечего.
        let request = PermissionRequest::with_provenance(
            "ui.click",
            vec!["input.control".into()],
            RiskLevel::Medium,
            false,
            true,
            Provenance::Untrusted,
        );
        assert_eq!(policy().decide(&request), Decision::Allow);
    }
}
