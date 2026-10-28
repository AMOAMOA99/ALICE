//! Изоляция недоверенного кода: возможности и политика (Шаг 10.4).
//!
//! Плагин не считается безопасным только потому, что у него корректный
//! манифест. Доступ к ресурсам выдаётся явно и проверяется в момент вызова:
//! политика по умолчанию запрещает всё ([`IsolationPolicy::deny_all`]), а
//! действующие разрешения — пересечение политики и объявленных плагином
//! разрешений.

use std::sync::Mutex;

use crate::error::PluginError;

/// Возможность (доступ к ресурсу), которую запрашивает плагин.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// Доступ к файловой системе.
    FileSystem,
    /// Доступ к сети.
    Network,
    /// Доступ к секретам.
    Secrets,
    /// Доступ к системным инструментам.
    SystemTools,
    /// Доступ к процессам.
    Processes,
    /// Доступ к другим плагинам.
    OtherPlugins,
}

impl Capability {
    /// Все возможности.
    pub fn all() -> &'static [Capability] {
        &[
            Self::FileSystem,
            Self::Network,
            Self::Secrets,
            Self::SystemTools,
            Self::Processes,
            Self::OtherPlugins,
        ]
    }

    /// Строковое имя.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FileSystem => "file_system",
            Self::Network => "network",
            Self::Secrets => "secrets",
            Self::SystemTools => "system_tools",
            Self::Processes => "processes",
            Self::OtherPlugins => "other_plugins",
        }
    }
}

/// Политика изоляции: белый список допустимых возможностей.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IsolationPolicy {
    allowed: Vec<Capability>,
}

impl Default for IsolationPolicy {
    /// По умолчанию запрещено всё.
    fn default() -> Self {
        Self::deny_all()
    }
}

impl IsolationPolicy {
    /// Политика, запрещающая всё.
    pub fn deny_all() -> Self {
        Self {
            allowed: Vec::new(),
        }
    }

    /// Политика с заданным набором разрешённых возможностей.
    pub fn allow(capabilities: impl IntoIterator<Item = Capability>) -> Self {
        let mut allowed: Vec<Capability> = capabilities.into_iter().collect();
        allowed.sort_unstable();
        allowed.dedup();
        Self { allowed }
    }

    /// Разрешена ли возможность.
    pub fn is_allowed(&self, capability: Capability) -> bool {
        self.allowed.contains(&capability)
    }

    /// Разрешены ли все перечисленные возможности.
    pub fn allows_all(&self, capabilities: &[Capability]) -> bool {
        capabilities.iter().all(|c| self.is_allowed(*c))
    }

    /// Разрешённые возможности.
    pub fn allowed(&self) -> &[Capability] {
        &self.allowed
    }
}

/// Сторож возможностей: проверяет доступ в момент вызова и фиксирует отказы.
#[derive(Debug)]
pub struct CapabilityGuard {
    plugin_id: String,
    policy: IsolationPolicy,
    grants: Vec<Capability>,
    denials: Mutex<Vec<String>>,
}

impl CapabilityGuard {
    /// Создать сторож. `grants` — действующие разрешения (пересечение
    /// политики и объявленных плагином разрешений).
    pub fn new(
        plugin_id: impl Into<String>,
        policy: IsolationPolicy,
        grants: impl IntoIterator<Item = Capability>,
    ) -> Self {
        let mut grants: Vec<Capability> = grants
            .into_iter()
            .filter(|c| policy.is_allowed(*c))
            .collect();
        grants.sort_unstable();
        grants.dedup();
        Self {
            plugin_id: plugin_id.into(),
            policy,
            grants,
            denials: Mutex::new(Vec::new()),
        }
    }

    /// Проверить доступ к возможности.
    ///
    /// # Errors
    /// [`PluginError::CapabilityDenied`], если возможность не предоставлена.
    pub fn check(&self, capability: Capability) -> Result<(), PluginError> {
        if self.grants.contains(&capability) {
            return Ok(());
        }
        if let Ok(mut denials) = self.denials.lock() {
            denials.push(capability.as_str().to_string());
        }
        Err(PluginError::CapabilityDenied(format!(
            "{}: {}",
            self.plugin_id,
            capability.as_str()
        )))
    }

    /// Действующие разрешения.
    pub fn grants(&self) -> &[Capability] {
        &self.grants
    }

    /// Политика.
    pub fn policy(&self) -> &IsolationPolicy {
        &self.policy
    }

    /// Журнал отказов (в порядке поступления).
    pub fn denials(&self) -> Vec<String> {
        self.denials.lock().map(|d| d.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn default_policy_denies_everything() {
        let policy = IsolationPolicy::default();
        for capability in Capability::all() {
            assert!(!policy.is_allowed(*capability));
        }
        assert!(policy.allowed().is_empty());
    }

    #[test]
    fn guard_denies_undeclared_capability_and_records_it() {
        let guard = CapabilityGuard::new(
            "demo.plugin",
            IsolationPolicy::allow([Capability::FileSystem]),
            [Capability::FileSystem],
        );
        assert!(guard.check(Capability::FileSystem).is_ok());
        let err = guard.check(Capability::Network).unwrap_err();
        assert!(matches!(err, PluginError::CapabilityDenied(_)));
        assert_eq!(guard.denials(), vec!["network".to_string()]);
    }

    #[test]
    fn policy_overrides_manifest_declaration() {
        // Плагин объявил сеть, но политика её не разрешает.
        let guard = CapabilityGuard::new(
            "demo.plugin",
            IsolationPolicy::deny_all(),
            [Capability::Network],
        );
        assert!(guard.check(Capability::Network).is_err());
        assert!(guard.grants().is_empty());
    }
}
