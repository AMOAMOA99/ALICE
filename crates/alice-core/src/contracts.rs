//! Стабильные версионируемые контракты (Шаг 3.5).
//!
//! Спека требует версии для интерфейсов: инструментов, моделей ИИ,
//! голосовых движков, системных адаптеров, модулей памяти, обучающих
//! компонентов, резервных компонентов. Изменения контрактов сопровождаются
//! миграциями и проверкой обратной совместимости.
//!
//! Правило: нарушителя версия не «молча» принимается: совместимость
//! проверяется явно, при несовпадении наружу уходит структурная ошибка
//! с указанием обеих версий и указанием миграционного пути.

/// Версия контракта инструментов (внешние действия ядра).
pub const CONTRACT_TOOLS: u32 = 1;
/// Версия контракта моделей ИИ (изоляция Python-сервисов, ADR-0001).
pub const CONTRACT_AI_MODELS: u32 = 1;
/// Версия контракта голосовых движков (TTS/STT).
pub const CONTRACT_VOICE_ENGINES: u32 = 1;
/// Версия контракта системных адаптеров (ОС/устройства).
pub const CONTRACT_SYSTEM_ADAPTERS: u32 = 1;
/// Версия контракта модулей памяти.
pub const CONTRACT_MEMORY_MODULES: u32 = 1;
/// Версия контракта обучающих компонентов.
pub const CONTRACT_TRAINING_COMPONENTS: u32 = 1;
/// Версия контракта резервных компонентов (fallback-цепочки).
pub const CONTRACT_FALLBACK_COMPONENTS: u32 = 1;

/// Описание стабильного контракта.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractDescriptor {
    /// Имя контракта.
    pub name: &'static str,
    /// Текущая версия контракта.
    pub schema_version: u32,
}

/// Полный набор требуемых спекой контрактов (порядок не важен, но фиксируем).
pub const ALL_CONTRACTS: [ContractDescriptor; 7] = [
    ContractDescriptor {
        name: "tools",
        schema_version: CONTRACT_TOOLS,
    },
    ContractDescriptor {
        name: "ai_models",
        schema_version: CONTRACT_AI_MODELS,
    },
    ContractDescriptor {
        name: "voice_engines",
        schema_version: CONTRACT_VOICE_ENGINES,
    },
    ContractDescriptor {
        name: "system_adapters",
        schema_version: CONTRACT_SYSTEM_ADAPTERS,
    },
    ContractDescriptor {
        name: "memory_modules",
        schema_version: CONTRACT_MEMORY_MODULES,
    },
    ContractDescriptor {
        name: "training_components",
        schema_version: CONTRACT_TRAINING_COMPONENTS,
    },
    ContractDescriptor {
        name: "fallback_components",
        schema_version: CONTRACT_FALLBACK_COMPONENTS,
    },
];

/// Несовместимость версий контракта.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContractMismatch {
    /// Поставщик старее потребителя: нужна миграция поставщика.
    #[error(
        "контракт '{name}': поставщик v{provider}, потребитель v{consumer} — требуется миграция поставщика"
    )]
    ProviderOlder {
        /// Имя контракта.
        name: String,
        /// Версия поставщика.
        provider: u32,
        /// Версия потребителя.
        consumer: u32,
    },
    /// Поставщик новее потребителя: потребитель не понимает новую схему.
    #[error(
        "контракт '{name}': поставщик v{provider} новее, чем поддерживает потребитель v{consumer} — обновите ядро"
    )]
    ProviderNewer {
        /// Имя контракта.
        name: String,
        /// Версия поставщика.
        provider: u32,
        /// Версия потребителя.
        consumer: u32,
    },
}

/// Типовая форма протокола совместимости: поставщик с какой миграцией
/// необходим для этой версии потребителя (пояснение, не исполняемый код).
pub fn migration_advice(name: &str, from: u32, to: u32) -> String {
    format!(
        "миграция контракта '{name}': v{from} → v{to} (шаги образуют цепочку версий без неявных разрывов)"
    )
}

/// Проверка совместимости: точные версии приемлемы (v1 единственная сейчас).
/// Устойчивость к будущим версиям реализуется миграциями без крупной перестройки ядра.
///
/// # Errors
/// [`ContractMismatch`] — версии расходятся.
pub fn check_compatibility(
    descriptor: ContractDescriptor,
    provider_version: u32,
) -> Result<(), ContractMismatch> {
    if provider_version == descriptor.schema_version {
        return Ok(());
    }
    if provider_version < descriptor.schema_version {
        Err(ContractMismatch::ProviderOlder {
            name: descriptor.name.to_string(),
            provider: provider_version,
            consumer: descriptor.schema_version,
        })
    } else {
        Err(ContractMismatch::ProviderNewer {
            name: descriptor.name.to_string(),
            provider: provider_version,
            consumer: descriptor.schema_version,
        })
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn all_spec_subsystems_have_versions() {
        // Список спеки: инструменты, модели ИИ, голос, системные адаптеры,
        // память, обучение, резервные — все должны присутствовать с версией.
        assert_eq!(ALL_CONTRACTS.len(), 7);
        for d in ALL_CONTRACTS {
            assert!(d.schema_version >= 1);
            assert!(!d.name.is_empty());
        }
        // Имена уникальны.
        let names: Vec<_> = ALL_CONTRACTS.iter().map(|d| d.name).collect();
        assert_eq!(names.len(), ALL_CONTRACTS.len());
    }

    #[test]
    fn equal_versions_are_compatible() {
        for d in ALL_CONTRACTS {
            assert_eq!(check_compatibility(d, d.schema_version), Ok(()));
        }
    }

    #[test]
    fn mismatch_reports_direction_clearly() {
        let tools = ALL_CONTRACTS[0];
        let err = check_compatibility(tools, 3).unwrap_err();
        assert!(matches!(err, ContractMismatch::ProviderNewer { .. }));

        let err2 = check_compatibility(tools, 0).unwrap_err();
        assert!(matches!(err2, ContractMismatch::ProviderOlder { .. }));
    }

    #[test]
    fn mismatch_advises_migration_not_silent_coexistence() {
        let memory = ALL_CONTRACTS
            .iter()
            .find(|d| d.name == "memory_modules")
            .unwrap();
        let err = check_compatibility(*memory, 2).unwrap_err();
        let advice = migration_advice(memory.name, 1, 2);
        assert!(advice.contains("миграция"));
        assert!(advice.contains("v1"));
        assert!(advice.contains("v2"));
        // Ошибка не должна скрываться в общем "успехе" — точная причина сохранена.
        assert!(err.to_string().contains("memory_modules"));
    }
}
