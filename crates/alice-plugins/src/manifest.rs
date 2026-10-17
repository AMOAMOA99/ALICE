//! Манифест расширения и его проверка (Шаги 10.1–10.2).
//!
//! Манифест описывает плагин и его возможности. Проверяются: корректность
//! структуры, совместимость с ядром, наличие зависимостей, допустимые
//! разрешения, конфликты идентификаторов, происхождение пакета.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::capability::{Capability, IsolationPolicy};
use crate::version::{Version, VersionError, VersionReq};

/// Поддерживаемая версия схемы манифеста.
pub const SUPPORTED_MANIFEST_SCHEMA: u32 = 1;

/// Разрешение, запрашиваемое плагином в манифесте.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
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

impl Permission {
    /// Соответствующая возможность изоляции.
    pub fn capability(self) -> Capability {
        match self {
            Self::FileSystem => Capability::FileSystem,
            Self::Network => Capability::Network,
            Self::Secrets => Capability::Secrets,
            Self::SystemTools => Capability::SystemTools,
            Self::Processes => Capability::Processes,
            Self::OtherPlugins => Capability::OtherPlugins,
        }
    }

    /// Строковое имя.
    pub fn as_str(self) -> &'static str {
        self.capability().as_str()
    }
}

/// Зависимость плагина.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    /// Идентификатор зависимости.
    pub id: String,
    /// Требование к версии зависимости.
    pub version: String,
}

/// Экспортируемый инструмент.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExport {
    /// Имя инструмента.
    pub name: String,
    /// Описание.
    pub description: String,
}

/// Требования к ресурсам (Шаг 10.1).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ResourceRequirements {
    /// Оперативная память, МБ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_mb: Option<u64>,
    /// Видеопамять, МБ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_mb: Option<u64>,
    /// Доля процессора (0..=1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_share: Option<f64>,
}

/// Процедуры запуска и остановки плагина (Шаг 10.1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Команда запуска (пусто — плагин исполняется хостом в процессе).
    #[serde(default)]
    pub command: String,
    /// Аргументы команды запуска.
    #[serde(default)]
    pub args: Vec<String>,
    /// Способ остановки (опционально).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<String>,
}

/// Происхождение пакета (Шаг 10.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PackageOrigin {
    /// Локальный пакет (каталог).
    Local {
        /// Путь к пакету.
        path: String,
    },
    /// Пакет из реестра с контрольной суммой.
    Registry {
        /// Адрес реестра.
        url: String,
        /// Контрольная сумма (sha256).
        sha256: String,
    },
    /// Подписанный пакет.
    Signed {
        /// Ключ/отпечаток, которым подписан пакет.
        key: String,
        /// Подпись.
        signature: String,
    },
}

impl PackageOrigin {
    /// Краткое описание происхождения.
    pub fn describe(&self) -> String {
        match self {
            Self::Local { path } => format!("local:{path}"),
            Self::Registry { url, .. } => format!("registry:{url}"),
            Self::Signed { key, .. } => format!("signed:{key}"),
        }
    }
}

/// Манифест расширения (Шаг 10.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginManifest {
    /// Версия схемы манифеста.
    pub schema: u32,
    /// Идентификатор плагина.
    pub id: String,
    /// Версия плагина.
    pub version: String,
    /// Описание.
    pub description: String,
    /// Совместимость с ядром (требование к версии).
    #[serde(default)]
    pub core: String,
    /// Зависимости.
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
    /// Экспортируемые инструменты.
    #[serde(default)]
    pub tools: Vec<ToolExport>,
    /// Конфигурация по умолчанию.
    #[serde(default)]
    pub config: BTreeMap<String, String>,
    /// Запрашиваемые разрешения.
    #[serde(default)]
    pub permissions: Vec<Permission>,
    /// Требования к ресурсам.
    #[serde(default)]
    pub resources: ResourceRequirements,
    /// Процедуры запуска/остановки.
    pub entry: Entry,
    /// Диагностические методы.
    #[serde(default)]
    pub diagnostics: Vec<String>,
    /// Происхождение пакета.
    pub origin: PackageOrigin,
}

/// Разобранный манифест и его версия.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedManifest {
    /// Манифест.
    pub manifest: PluginManifest,
    /// Разобранная версия.
    pub version: Version,
}

/// Разобрать манифест из JSON.
///
/// # Errors
/// [`ManifestError::Structure`] при неверном JSON или нехватке полей,
/// [`ManifestError::Version`] при некорректной версии.
pub fn parse_manifest(json: &str) -> Result<ParsedManifest, ManifestError> {
    let manifest: PluginManifest = serde_json::from_str(json)
        .map_err(|e| ManifestError::Structure(format!("не удалось разобрать манифест: {e}")))?;
    let version =
        Version::parse(&manifest.version).map_err(|e| ManifestError::Version(e.to_string()))?;
    Ok(ParsedManifest { manifest, version })
}

/// Сводка об установленном плагине (для проверки зависимостей и конфликтов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledSummary {
    /// Идентификатор.
    pub id: String,
    /// Версия.
    pub version: Version,
    /// Экспортируемые инструменты.
    pub tools: Vec<String>,
}

/// Контекст проверки манифеста.
#[derive(Debug, Clone)]
pub struct ValidationContext {
    /// Версия ядра.
    pub core_version: Version,
    /// Инструменты ядра (занятые имена).
    pub core_tools: Vec<String>,
    /// Установленные плагины.
    pub installed: Vec<InstalledSummary>,
    /// Допустимые политикой возможности.
    pub policy: IsolationPolicy,
    /// Доверенные ключи подписи.
    pub trusted_keys: Vec<String>,
    /// Доверенные реестры.
    pub trusted_registries: Vec<String>,
}

/// Итог успешной проверки манифеста.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestSummary {
    /// Идентификатор.
    pub id: String,
    /// Версия.
    pub version: Version,
    /// Экспортируемые инструменты.
    pub tools: Vec<String>,
    /// Запрашиваемые разрешения.
    pub permissions: Vec<Permission>,
    /// Происхождение.
    pub origin: String,
}

/// Ошибка проверки манифеста (Шаг 10.2).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// Некорректная структура.
    #[error("структура манифеста: {0}")]
    Structure(String),
    /// Некорректная версия.
    #[error("версия: {0}")]
    Version(String),
    /// Неподдерживаемая схема.
    #[error("неподдерживаемая схема манифеста: {0}")]
    UnsupportedSchema(u32),
    /// Некорректный идентификатор.
    #[error("некорректный идентификатор: {0}")]
    InvalidId(String),
    /// Зарезервированный идентификатор.
    #[error("идентификатор зарезервирован ядром: {0}")]
    ReservedId(String),
    /// Пустое описание.
    #[error("пустое описание плагина")]
    EmptyDescription,
    /// Не указана совместимость с ядром.
    #[error("не указана совместимость с ядром")]
    MissingCoreCompat,
    /// Несовместимость с ядром.
    #[error("несовместимость с ядром: требуется {required}, ядро {core}")]
    Incompatible {
        /// Требование плагина.
        required: String,
        /// Текущая версия ядра.
        core: Version,
    },
    /// Некорректное требование к версии.
    #[error("требование версии: {0}")]
    BadVersionReq(String),
    /// Отсутствует зависимость.
    #[error("отсутствует зависимость: {0}")]
    MissingDependency(String),
    /// Конфликт версии зависимости.
    #[error("конфликт версии зависимости {id}: требуется {required}, установлено {installed}")]
    DependencyVersion {
        /// Идентификатор зависимости.
        id: String,
        /// Требуемая версия.
        required: String,
        /// Установленная версия.
        installed: Version,
    },
    /// Зависимость на самого себя.
    #[error("зависимость на самого себя: {0}")]
    SelfDependency(String),
    /// Разрешение недопустимо политикой.
    #[error("недопустимое разрешение: {0}")]
    PermissionNotAllowed(String),
    /// Конфликт имени инструмента.
    #[error("конфликт имени инструмента: {0}")]
    ToolConflict(String),
    /// Повтор инструмента внутри манифеста.
    #[error("инструмент объявлен дважды: {0}")]
    DuplicateTool(String),
    /// Некорректное требование к ресурсам.
    #[error("некорректные требования к ресурсам: {0}")]
    InvalidResource(String),
    /// Недоверенное происхождение пакета.
    #[error("недоверенное происхождение пакета: {0}")]
    UntrustedOrigin(String),
}

/// Проверить манифест (Шаг 10.2).
///
/// # Errors
/// [`ManifestError`] с конкретной причиной отказа.
pub fn validate(
    manifest: &PluginManifest,
    ctx: &ValidationContext,
) -> Result<ManifestSummary, ManifestError> {
    if manifest.schema != SUPPORTED_MANIFEST_SCHEMA {
        return Err(ManifestError::UnsupportedSchema(manifest.schema));
    }
    validate_id(&manifest.id)?;
    let version =
        Version::parse(&manifest.version).map_err(|e| ManifestError::Version(e.to_string()))?;
    if manifest.description.trim().is_empty() {
        return Err(ManifestError::EmptyDescription);
    }

    // Совместимость с ядром.
    if manifest.core.trim().is_empty() {
        return Err(ManifestError::MissingCoreCompat);
    }
    let core_req = VersionReq::parse(&manifest.core)
        .map_err(|e| ManifestError::BadVersionReq(e.to_string()))?;
    if !core_req.matches(&ctx.core_version) {
        return Err(ManifestError::Incompatible {
            required: manifest.core.clone(),
            core: ctx.core_version,
        });
    }

    // Зависимости.
    for dep in &manifest.dependencies {
        if dep.id == manifest.id {
            return Err(ManifestError::SelfDependency(dep.id.clone()));
        }
        validate_id(&dep.id)?;
        let req = VersionReq::parse(&dep.version)
            .map_err(|e| ManifestError::BadVersionReq(e.to_string()))?;
        match ctx.installed.iter().find(|i| i.id == dep.id) {
            None => return Err(ManifestError::MissingDependency(dep.id.clone())),
            Some(found) => {
                if Version::parse(&found.version.to_string()).is_ok()
                    && !req.matches(&found.version)
                {
                    return Err(ManifestError::DependencyVersion {
                        id: dep.id.clone(),
                        required: dep.version.clone(),
                        installed: found.version,
                    });
                }
            }
        }
    }

    // Разрешения против политики.
    for permission in &manifest.permissions {
        if !ctx.policy.is_allowed(permission.capability()) {
            return Err(ManifestError::PermissionNotAllowed(
                permission.as_str().to_string(),
            ));
        }
    }

    // Инструменты: без повторов и конфликтов.
    let mut seen = Vec::new();
    let mut tools = Vec::new();
    for tool in &manifest.tools {
        if tool.name.trim().is_empty() {
            return Err(ManifestError::ToolConflict("<пустое имя>".to_string()));
        }
        if seen.contains(&tool.name) {
            return Err(ManifestError::DuplicateTool(tool.name.clone()));
        }
        if ctx.core_tools.contains(&tool.name) {
            return Err(ManifestError::ToolConflict(tool.name.clone()));
        }
        if ctx
            .installed
            .iter()
            .any(|i| i.tools.iter().any(|t| t == &tool.name))
        {
            return Err(ManifestError::ToolConflict(tool.name.clone()));
        }
        seen.push(tool.name.clone());
        tools.push(tool.name.clone());
    }

    // Ресурсы.
    if let Some(cpu) = manifest.resources.cpu_share {
        if !(0.0..=1.0).contains(&cpu) {
            return Err(ManifestError::InvalidResource(format!("cpu_share={cpu}")));
        }
    }
    if manifest.resources.ram_mb == Some(0) {
        return Err(ManifestError::InvalidResource("ram_mb=0".to_string()));
    }
    if manifest.resources.vram_mb == Some(0) {
        return Err(ManifestError::InvalidResource("vram_mb=0".to_string()));
    }

    // Происхождение пакета.
    let origin = match &manifest.origin {
        PackageOrigin::Local { path } => {
            if path.trim().is_empty() {
                return Err(ManifestError::UntrustedOrigin("пустой путь".to_string()));
            }
            format!("local:{path}")
        }
        PackageOrigin::Registry { url, sha256 } => {
            if url.trim().is_empty() || sha256.trim().is_empty() {
                return Err(ManifestError::UntrustedOrigin(
                    "реестр без url/sha256".to_string(),
                ));
            }
            if !ctx.trusted_registries.iter().any(|t| t == url) {
                return Err(ManifestError::UntrustedOrigin(format!("реестр {url}")));
            }
            format!("registry:{url}")
        }
        PackageOrigin::Signed { key, signature } => {
            if key.trim().is_empty() || signature.trim().is_empty() {
                return Err(ManifestError::UntrustedOrigin(
                    "подпись без ключа/подписи".to_string(),
                ));
            }
            if !ctx.trusted_keys.iter().any(|t| t == key) {
                return Err(ManifestError::UntrustedOrigin(format!("ключ {key}")));
            }
            format!("signed:{key}")
        }
    };

    Ok(ManifestSummary {
        id: manifest.id.clone(),
        version,
        tools,
        permissions: manifest.permissions.clone(),
        origin,
    })
}

/// Проверить формат идентификатора плагина.
fn validate_id(id: &str) -> Result<(), ManifestError> {
    if id.chars().count() < 3 || id.chars().count() > 64 {
        return Err(ManifestError::InvalidId(id.to_string()));
    }
    if !id.contains('.') || id.starts_with('.') || id.ends_with('.') || id.contains("..") {
        return Err(ManifestError::InvalidId(id.to_string()));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
    {
        return Err(ManifestError::InvalidId(id.to_string()));
    }
    if id.starts_with("alice.") {
        return Err(ManifestError::ReservedId(id.to_string()));
    }
    Ok(())
}

/// Преобразовать ошибку версии в ошибку манифеста.
impl From<VersionError> for ManifestError {
    fn from(value: VersionError) -> Self {
        Self::Version(value.to_string())
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    fn base_manifest() -> PluginManifest {
        PluginManifest {
            schema: SUPPORTED_MANIFEST_SCHEMA,
            id: "demo.unit-converter".to_string(),
            version: "1.0.0".to_string(),
            description: "Конвертер единиц".to_string(),
            core: "^0.1".to_string(),
            dependencies: Vec::new(),
            tools: vec![ToolExport {
                name: "unit.convert".to_string(),
                description: "Конвертировать единицы".to_string(),
            }],
            config: BTreeMap::new(),
            permissions: Vec::new(),
            resources: ResourceRequirements::default(),
            entry: Entry {
                command: String::new(),
                args: Vec::new(),
                stop: None,
            },
            diagnostics: vec!["health".to_string()],
            origin: PackageOrigin::Signed {
                key: "demo-key".to_string(),
                signature: "sig".to_string(),
            },
        }
    }

    fn context() -> ValidationContext {
        ValidationContext {
            core_version: Version::new(0, 1, 0),
            core_tools: vec!["time.get".to_string(), "app.open".to_string()],
            installed: Vec::new(),
            policy: IsolationPolicy::allow([Capability::FileSystem]),
            trusted_keys: vec!["demo-key".to_string()],
            trusted_registries: vec!["https://registry.example".to_string()],
        }
    }

    #[test]
    fn valid_manifest_passes() {
        let summary = validate(&base_manifest(), &context()).unwrap();
        assert_eq!(summary.id, "demo.unit-converter");
        assert_eq!(summary.version, Version::new(1, 0, 0));
        assert_eq!(summary.tools, vec!["unit.convert".to_string()]);
    }

    #[test]
    fn rejects_bad_structure_schema_and_id() {
        let mut bad = base_manifest();
        bad.schema = 99;
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::UnsupportedSchema(99))
        ));

        let mut bad = base_manifest();
        bad.id = "Alice..Weird".to_string();
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::InvalidId(_))
        ));

        let mut bad = base_manifest();
        bad.id = "alice.core-extension".to_string();
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::ReservedId(_))
        ));

        let mut bad = base_manifest();
        bad.description = "   ".to_string();
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::EmptyDescription)
        ));
    }

    #[test]
    fn rejects_incompatible_core_and_missing_dependency() {
        let mut bad = base_manifest();
        bad.core = "^9.0".to_string();
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::Incompatible { .. })
        ));

        let mut bad = base_manifest();
        bad.core = " ".to_string();
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::MissingCoreCompat)
        ));

        let mut bad = base_manifest();
        bad.dependencies = vec![Dependency {
            id: "demo.missing".to_string(),
            version: "^1.0".to_string(),
        }];
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::MissingDependency(_))
        ));

        // Зависимость на себя.
        let mut bad = base_manifest();
        bad.dependencies = vec![Dependency {
            id: "demo.unit-converter".to_string(),
            version: "^1.0".to_string(),
        }];
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::SelfDependency(_))
        ));
    }

    #[test]
    fn dependency_version_must_match() {
        let mut ctx = context();
        ctx.installed = vec![InstalledSummary {
            id: "demo.base".to_string(),
            version: Version::new(1, 0, 0),
            tools: Vec::new(),
        }];
        let mut good = base_manifest();
        good.dependencies = vec![Dependency {
            id: "demo.base".to_string(),
            version: "^1.0".to_string(),
        }];
        assert!(validate(&good, &ctx).is_ok());

        let mut bad = base_manifest();
        bad.dependencies = vec![Dependency {
            id: "demo.base".to_string(),
            version: "^2.0".to_string(),
        }];
        assert!(matches!(
            validate(&bad, &ctx),
            Err(ManifestError::DependencyVersion { .. })
        ));
    }

    #[test]
    fn rejects_disallowed_permission_and_tool_conflicts() {
        let mut bad = base_manifest();
        bad.permissions = vec![Permission::Network];
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::PermissionNotAllowed(_))
        ));

        let mut bad = base_manifest();
        bad.tools = vec![ToolExport {
            name: "time.get".to_string(),
            description: "копия ядра".to_string(),
        }];
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::ToolConflict(_))
        ));

        let mut bad = base_manifest();
        bad.tools = vec![
            ToolExport {
                name: "dup.tool".to_string(),
                description: "a".to_string(),
            },
            ToolExport {
                name: "dup.tool".to_string(),
                description: "b".to_string(),
            },
        ];
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::DuplicateTool(_))
        ));

        // Конфликт с инструментом другого установленного плагина.
        let mut ctx = context();
        ctx.installed = vec![InstalledSummary {
            id: "demo.other".to_string(),
            version: Version::new(1, 0, 0),
            tools: vec!["unit.convert".to_string()],
        }];
        assert!(matches!(
            validate(&base_manifest(), &ctx),
            Err(ManifestError::ToolConflict(_))
        ));
    }

    #[test]
    fn rejects_untrusted_origin_and_bad_resources() {
        let mut bad = base_manifest();
        bad.origin = PackageOrigin::Signed {
            key: "unknown".to_string(),
            signature: "sig".to_string(),
        };
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::UntrustedOrigin(_))
        ));

        let mut bad = base_manifest();
        bad.origin = PackageOrigin::Registry {
            url: "https://evil.example".to_string(),
            sha256: "abc".to_string(),
        };
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::UntrustedOrigin(_))
        ));

        let mut bad = base_manifest();
        bad.resources.cpu_share = Some(1.5);
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::InvalidResource(_))
        ));

        let mut bad = base_manifest();
        bad.resources.ram_mb = Some(0);
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::InvalidResource(_))
        ));

        let mut bad = base_manifest();
        bad.origin = PackageOrigin::Local {
            path: "  ".to_string(),
        };
        assert!(matches!(
            validate(&bad, &context()),
            Err(ManifestError::UntrustedOrigin(_))
        ));
    }

    #[test]
    fn parses_manifest_from_json() {
        let json = r#"{
            "schema": 1,
            "id": "demo.unit-converter",
            "version": "1.2.0",
            "description": "Конвертер",
            "core": "^0.1",
            "tools": [{"name": "unit.convert", "description": "convert"}],
            "entry": {"command": ""},
            "origin": {"kind": "signed", "key": "demo-key", "signature": "sig"}
        }"#;
        let parsed = parse_manifest(json).unwrap();
        assert_eq!(parsed.version, Version::new(1, 2, 0));
        assert_eq!(parsed.manifest.tools.len(), 1);
        assert!(validate(&parsed.manifest, &context()).is_ok());

        assert!(matches!(
            parse_manifest("{ not json"),
            Err(ManifestError::Structure(_))
        ));
    }
}
