//! Пример плагина и вспомогательные манифесты (Шаг 10.5).
//!
//! Пример — конвертер единиц (`unit.convert`). Плагин подключается и
//! отключается без изменения ядра: он реализует контракт [`Plugin`] и
//! объявляет возможности манифестом.

use std::collections::BTreeMap;

use crate::capability::Capability;
use crate::error::PluginError;
use crate::manifest::{
    Entry, PackageOrigin, Permission, PluginManifest, ResourceRequirements, ToolExport,
    SUPPORTED_MANIFEST_SCHEMA,
};
use crate::plugin::{Diagnostics, Plugin, PluginContext};

/// JSON-манифест примера (используется как файл пакета и в тестах).
pub const UNIT_CONVERTER_MANIFEST_JSON: &str =
    include_str!("../plugins/unit-converter/plugin.json");

/// Сконвертировать значение: `"<число> <из> <в>"`.
///
/// Поддержаны длина (м, км, миля, фут), масса (г, кг, фунт) и температура
/// (Цельсий, Фаренгейт). Возвращает результат с точностью 3 знака.
///
/// # Errors
/// Строка с описанием проблемы при некорректном вводе или неизвестных
/// единицах.
pub fn convert(args: &str) -> Result<String, String> {
    let parts: Vec<&str> = args.split_whitespace().collect();
    if parts.len() != 3 {
        return Err("ожидается: <число> <из> <в>".to_string());
    }
    let value: f64 = parts[0]
        .replace(',', ".")
        .parse()
        .map_err(|_| format!("не число: {}", parts[0]))?;
    let from = parts[1].to_lowercase();
    let to = parts[2].to_lowercase();

    // Температура — не линейное масштабирование.
    let is_temp = |u: &str| matches!(u, "c" | "celsius" | "f" | "fahrenheit");
    if is_temp(&from) || is_temp(&to) {
        let celsius = match from.as_str() {
            "c" | "celsius" => value,
            "f" | "fahrenheit" => (value - 32.0) * 5.0 / 9.0,
            other => return Err(format!("неизвестная единица: {other}")),
        };
        let result = match to.as_str() {
            "c" | "celsius" => celsius,
            "f" | "fahrenheit" => celsius * 9.0 / 5.0 + 32.0,
            other => return Err(format!("неизвестная единица: {other}")),
        };
        return Ok(format!("{result:.3}"));
    }

    // Коэффициенты к базовой единице: метры или граммы.
    let length = |u: &str| -> Option<f64> {
        match u {
            "m" | "м" | "meter" | "meters" => Some(1.0),
            "km" | "км" => Some(1000.0),
            "mi" | "миля" | "mile" | "miles" => Some(1609.344),
            "ft" | "фут" | "foot" | "feet" => Some(0.3048),
            _ => None,
        }
    };
    let mass = |u: &str| -> Option<f64> {
        match u {
            "g" | "г" | "gram" | "grams" => Some(1.0),
            "kg" | "кг" => Some(1000.0),
            "lb" | "фунт" | "pound" | "pounds" => Some(453.592_37),
            _ => None,
        }
    };

    let (from_factor, to_factor) = match (length(&from), length(&to)) {
        (Some(a), Some(b)) => (a, b),
        _ => match (mass(&from), mass(&to)) {
            (Some(a), Some(b)) => (a, b),
            _ => return Err(format!("несовместимые единицы: {from} → {to}")),
        },
    };
    let result = value * from_factor / to_factor;
    Ok(format!("{result:.3}"))
}

/// Пример плагина: конвертер единиц.
#[derive(Debug, Default)]
pub struct UnitConverterPlugin;

impl UnitConverterPlugin {
    /// Создать плагин.
    pub fn new() -> Self {
        Self
    }
}

impl Plugin for UnitConverterPlugin {
    fn init(&mut self, _ctx: &PluginContext) -> Result<(), PluginError> {
        Ok(())
    }

    fn invoke(
        &mut self,
        tool: &str,
        args: &str,
        _ctx: &PluginContext,
    ) -> Result<String, PluginError> {
        if tool != "unit.convert" {
            return Err(PluginError::State(format!(
                "неизвестный инструмент: {tool}"
            )));
        }
        convert(args).map_err(PluginError::Protocol)
    }

    fn diagnostics(&self) -> Diagnostics {
        Diagnostics::new("demo.unit-converter", true, "конвертер готов")
    }

    fn stop(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    fn tools(&self) -> Vec<String> {
        vec!["unit.convert".to_string()]
    }
}

/// Пример плагина, проверяющего действующие разрешения.
///
/// Манифест объявляет доступ к файловой системе, но не к сети. При вызове
/// `probe.fs network` плагин запрашивает сеть и обязан получить отказ —
/// манифест не является индульгенцией.
#[derive(Debug, Default)]
pub struct FileSystemProbePlugin;

impl FileSystemProbePlugin {
    /// Создать плагин.
    pub fn new() -> Self {
        Self
    }
}

impl Plugin for FileSystemProbePlugin {
    fn init(&mut self, _ctx: &PluginContext) -> Result<(), PluginError> {
        Ok(())
    }

    fn invoke(
        &mut self,
        tool: &str,
        args: &str,
        ctx: &PluginContext,
    ) -> Result<String, PluginError> {
        if tool != "probe.fs" {
            return Err(PluginError::State(format!(
                "неизвестный инструмент: {tool}"
            )));
        }
        match args.trim() {
            "network" => {
                ctx.check(Capability::Network)?;
                Ok("network-allowed".to_string())
            }
            _ => {
                ctx.check(Capability::FileSystem)?;
                Ok("fs-allowed".to_string())
            }
        }
    }

    fn diagnostics(&self) -> Diagnostics {
        Diagnostics::new("demo.fs-probe", true, "проба готова")
    }

    fn stop(&mut self) -> Result<(), PluginError> {
        Ok(())
    }

    fn tools(&self) -> Vec<String> {
        vec!["probe.fs".to_string()]
    }
}

/// Разобрать манифест примера из встроенного JSON.
///
/// # Errors
/// Ошибка разбора манифеста.
pub fn unit_converter_manifest() -> Result<PluginManifest, crate::manifest::ManifestError> {
    Ok(crate::manifest::parse_manifest(UNIT_CONVERTER_MANIFEST_JSON)?.manifest)
}

/// Манифест плагина-пробы с указанной версией.
pub fn fs_probe_manifest(version: &str, core: &str) -> PluginManifest {
    PluginManifest {
        schema: SUPPORTED_MANIFEST_SCHEMA,
        id: "demo.fs-probe".to_string(),
        version: version.to_string(),
        description: "Проба действующих разрешений".to_string(),
        core: core.to_string(),
        dependencies: Vec::new(),
        tools: vec![ToolExport {
            name: "probe.fs".to_string(),
            description: "Проверить разрешение".to_string(),
        }],
        config: BTreeMap::new(),
        permissions: vec![Permission::FileSystem],
        resources: ResourceRequirements::default(),
        entry: Entry {
            command: String::new(),
            args: Vec::new(),
            stop: None,
        },
        diagnostics: vec!["health".to_string()],
        origin: PackageOrigin::Signed {
            key: "demo-key".to_string(),
            signature: "demo-signature".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn converts_length_mass_and_temperature() {
        assert_eq!(convert("1 km mi").unwrap(), "0.621");
        assert_eq!(convert("100 c f").unwrap(), "212.000");
        assert_eq!(convert("2 kg lb").unwrap(), "4.409");
        assert!(convert("1 km kg").is_err());
        assert!(convert("abc km mi").is_err());
        assert!(convert("1 km").is_err());
    }

    #[test]
    fn builtin_example_manifest_is_valid_json_and_parses() {
        let manifest = unit_converter_manifest().unwrap();
        assert_eq!(manifest.id, "demo.unit-converter");
        assert_eq!(manifest.tools.len(), 1);
        assert!(manifest.permissions.is_empty());
    }
}
