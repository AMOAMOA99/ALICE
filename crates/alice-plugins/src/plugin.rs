//! Plugin API: контракт плагина, контекст исполнения и диагностика (Шаг 10.1).

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::capability::{Capability, CapabilityGuard};
use crate::error::PluginError;

/// Контекст, передаваемый плагину при каждом вызове.
///
/// Плагин не имеет прямого доступа к ресурсам: он обязан спросить разрешение
/// через [`PluginContext::check`]. Действующие разрешения — пересечение
/// политики изоляции ядра и разрешений, объявленных в манифесте.
#[derive(Debug, Clone)]
pub struct PluginContext {
    /// Идентификатор плагина.
    pub plugin_id: String,
    /// Конфигурация плагина.
    pub config: BTreeMap<String, String>,
    guard: Arc<CapabilityGuard>,
}

impl PluginContext {
    /// Создать контекст.
    pub fn new(
        plugin_id: impl Into<String>,
        config: BTreeMap<String, String>,
        guard: Arc<CapabilityGuard>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            config,
            guard,
        }
    }

    /// Проверить доступ к возможности.
    ///
    /// # Errors
    /// [`PluginError::CapabilityDenied`] при отсутствии разрешения.
    pub fn check(&self, capability: Capability) -> Result<(), PluginError> {
        self.guard.check(capability)
    }

    /// Действующие разрешения.
    pub fn grants(&self) -> &[Capability] {
        self.guard.grants()
    }

    /// Журнал отказов в доступе.
    pub fn denials(&self) -> Vec<String> {
        self.guard.denials()
    }
}

/// Диагностика плагина (Шаг 10.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostics {
    /// Идентификатор плагина.
    pub plugin_id: String,
    /// Работоспособен ли плагин.
    pub healthy: bool,
    /// Подробности.
    pub detail: String,
}

impl Diagnostics {
    /// Создать диагностику.
    pub fn new(plugin_id: impl Into<String>, healthy: bool, detail: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            healthy,
            detail: detail.into(),
        }
    }
}

/// Контракт плагина (Шаг 10.1).
///
/// Плагин объявляет свои возможности в манифесте
/// ([`crate::manifest::PluginManifest`]), реализует запуск (`init`), остановку (`stop`), вызов инструментов
/// (`invoke`) и диагностику ([`Plugin::diagnostics`]).
pub trait Plugin: Send {
    /// Процедура запуска. Возврат ошибки означает неудачную инициализацию,
    /// которая не должна ломать ядро.
    fn init(&mut self, ctx: &PluginContext) -> Result<(), PluginError>;

    /// Вызвать экспортируемый инструмент.
    fn invoke(
        &mut self,
        tool: &str,
        args: &str,
        ctx: &PluginContext,
    ) -> Result<String, PluginError>;

    /// Диагностика состояния.
    fn diagnostics(&self) -> Diagnostics;

    /// Процедура остановки.
    fn stop(&mut self) -> Result<(), PluginError>;

    /// Список экспортируемых инструментов (по умолчанию пусто).
    fn tools(&self) -> Vec<String> {
        Vec::new()
    }
}
