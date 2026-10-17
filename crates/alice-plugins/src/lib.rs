//! # alice-plugins — плагины и расширения (Этап 10)
//!
//! Крейт реализует раздел XIII спецификации ALICE:
//!
//! - **Шаг 10.1. Plugin API** ([`plugin`], [`manifest`]): каждый плагин имеет
//!   идентификатор, версию, описание, совместимость с ядром, зависимости,
//!   экспортируемые инструменты, конфигурацию, разрешения, требования к
//!   ресурсам, процедуры запуска/остановки и диагностические методы.
//! - **Шаг 10.2. Манифест расширения** ([`manifest::validate`]): проверяются
//!   структура, совместимость, наличие зависимостей, допустимые разрешения,
//!   конфликты идентификаторов и происхождение пакета.
//! - **Шаг 10.3. Жизненный цикл** ([`manager::PluginManager`]): обнаружение,
//!   проверка, установка, активация, отключение, обновление (с проверкой новой
//!   версии в отдельном окружении), удаление, откат; состояние переживает
//!   перезапуск.
//! - **Шаг 10.4. Изоляция сторонних модулей** ([`capability`], [`runner`]):
//!   корректного манифеста недостаточно. Доступ выдаётся явно и проверяется в
//!   момент вызова (по умолчанию запрещено всё); недоверенный код исполняется
//!   в отдельном процессе с очищенным окружением либо в процессе ядра с защитой
//!   от паники. Сбой плагина не ломает ядро.
//! - **Шаг 10.5. Пример плагина** ([`demo`]): конвертер единиц, подключаемый и
//!   отключаемый без изменения ядра.

pub mod capability;
pub mod demo;
pub mod error;
pub mod manager;
pub mod manifest;
pub mod plugin;
pub mod runner;
pub mod version;

pub use capability::{Capability, CapabilityGuard, IsolationPolicy};
pub use error::PluginError;
pub use manager::{
    Discovered, PluginFactory, PluginManager, PluginManagerConfig, PluginRecord, PluginState,
    PreviousVersion, UpdateOutcome, MANIFEST_FILE, REGISTRY_FILE, STAGING_DIR,
};
pub use manifest::{
    parse_manifest, validate, Dependency, Entry, InstalledSummary, ManifestError, ManifestSummary,
    PackageOrigin, ParsedManifest, Permission, PluginManifest, ResourceRequirements, ToolExport,
    ValidationContext, SUPPORTED_MANIFEST_SCHEMA,
};
pub use plugin::{Diagnostics, Plugin, PluginContext};
pub use runner::{InProcessRunner, ProcessRunner, ProcessSpec, RunKind, Runner};
pub use version::{Version, VersionError, VersionReq};

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use std::sync::Arc;

    fn config() -> PluginManagerConfig {
        PluginManagerConfig {
            trusted_keys: vec!["demo-key".to_string()],
            policy: IsolationPolicy::allow([Capability::FileSystem]),
            core_tools: vec!["time.get".to_string()],
            ..PluginManagerConfig::default()
        }
    }

    #[test]
    fn end_to_end_install_activate_invoke_remove() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("demo.unit-converter/1.0.0");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), demo::UNIT_CONVERTER_MANIFEST_JSON).unwrap();

        let mut manager = PluginManager::open(temp.path(), config()).unwrap();
        manager.register_factory(
            "demo.unit-converter",
            Arc::new(|_| Some(Box::new(demo::UnitConverterPlugin::new()))),
        );

        manager.install(&dir).unwrap();
        assert_eq!(
            manager.state("demo.unit-converter"),
            Some(PluginState::Installed)
        );

        manager.activate("demo.unit-converter").unwrap();
        assert_eq!(
            manager.invoke("demo.unit-converter", "unit.convert", "1 km mi"),
            Ok("0.621".to_string())
        );

        manager.deactivate("demo.unit-converter").unwrap();
        assert_eq!(
            manager.state("demo.unit-converter"),
            Some(PluginState::Disabled)
        );

        manager.remove("demo.unit-converter").unwrap();
        assert!(manager.record("demo.unit-converter").is_none());
    }
}
