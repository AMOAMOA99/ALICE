//! Жизненный цикл плагина (Шаг 10.3) и изоляция сбоев (Шаг 10.4).
//!
//! Поддерживаются: обнаружение, проверка, установка, активация, отключение,
//! обновление (с предварительной проверкой новой версии в отдельном
//! окружении), удаление и откат. Состояние сохраняется в `registry.json`,
//! поэтому установка переживает перезапуск ядра. Сбой плагина (ошибка
//! инициализации, паника, авария процесса) не ломает ядро: он превращается
//! в ошибку и статус [`PluginState::Failed`].

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::capability::CapabilityGuard;
use crate::capability::IsolationPolicy;
use crate::error::PluginError;
use crate::manifest::{
    self, InstalledSummary, ParsedManifest, Permission, PluginManifest, ValidationContext,
};
use crate::plugin::{Diagnostics, Plugin, PluginContext};
use crate::runner::{InProcessRunner, ProcessRunner, ProcessSpec, RunKind, Runner};
use crate::version::Version;

/// Фабрика плагина, исполняемого в процессе ядра.
pub type PluginFactory = Arc<dyn Fn(&PluginManifest) -> Option<Box<dyn Plugin>> + Send + Sync>;

/// Имя файла манифеста в каталоге пакета.
pub const MANIFEST_FILE: &str = "plugin.json";
/// Имя файла реестра установленных плагинов.
pub const REGISTRY_FILE: &str = "registry.json";
/// Каталог временной (отдельной) проверки обновлений.
pub const STAGING_DIR: &str = ".staging";

/// Состояние плагина (Шаг 10.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    /// Обнаружен.
    Discovered,
    /// Проверен.
    Verified,
    /// Установлен.
    Installed,
    /// Активен.
    Active,
    /// Отключён.
    Disabled,
    /// Ошибка (изолированный сбой).
    Failed,
}

impl PluginState {
    /// Строковое имя.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Discovered => "discovered",
            Self::Verified => "verified",
            Self::Installed => "installed",
            Self::Active => "active",
            Self::Disabled => "disabled",
            Self::Failed => "failed",
        }
    }
}

/// Предыдущая версия плагина (для отката).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviousVersion {
    /// Версия.
    pub version: Version,
    /// Каталог.
    pub dir: PathBuf,
    /// Экспортируемые инструменты.
    pub tools: Vec<String>,
    /// Разрешения.
    pub permissions: Vec<Permission>,
}

/// Запись об установленном плагине.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginRecord {
    /// Идентификатор.
    pub id: String,
    /// Версия.
    pub version: Version,
    /// Каталог пакета.
    pub dir: PathBuf,
    /// Экспортируемые инструменты.
    pub tools: Vec<String>,
    /// Разрешения.
    pub permissions: Vec<Permission>,
    /// Текущее состояние.
    pub state: PluginState,
    /// Предыдущая версия (если есть откат).
    pub previous: Option<PreviousVersion>,
}

/// Найденный, но не установленный плагин.
#[derive(Debug, Clone, PartialEq)]
pub struct Discovered {
    /// Идентификатор.
    pub id: String,
    /// Версия.
    pub version: Version,
    /// Каталог пакета.
    pub dir: PathBuf,
    /// Манифест.
    pub manifest: PluginManifest,
}

/// Итог обновления (Шаг 10.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// Обновление применено.
    Updated {
        /// Идентификатор.
        id: String,
        /// Версия до обновления.
        from: Version,
        /// Версия после обновления.
        to: Version,
    },
    /// Обновление отклонено (новая версия не прошла проверку).
    Rejected {
        /// Идентификатор.
        id: String,
        /// Причина.
        reason: String,
    },
}

/// Конфигурация менеджера плагинов.
#[derive(Debug, Clone)]
pub struct PluginManagerConfig {
    /// Версия ядра.
    pub core_version: Version,
    /// Инструменты ядра (занятые имена).
    pub core_tools: Vec<String>,
    /// Политика изоляции (по умолчанию запрещает всё).
    pub policy: IsolationPolicy,
    /// Доверенные ключи подписи.
    pub trusted_keys: Vec<String>,
    /// Доверенные реестры.
    pub trusted_registries: Vec<String>,
    /// Верхняя граница ожидания ответа внешнего процесса.
    pub process_timeout: Duration,
}

impl Default for PluginManagerConfig {
    fn default() -> Self {
        Self {
            core_version: Version::new(0, 1, 0),
            core_tools: Vec::new(),
            policy: IsolationPolicy::deny_all(),
            trusted_keys: Vec::new(),
            trusted_registries: Vec::new(),
            process_timeout: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct RegistryFile {
    records: Vec<PluginRecord>,
}

/// Менеджер плагинов: жизненный цикл и изоляция.
pub struct PluginManager {
    root: PathBuf,
    config: PluginManagerConfig,
    records: BTreeMap<String, PluginRecord>,
    runners: BTreeMap<String, Box<dyn Runner>>,
    factories: BTreeMap<String, PluginFactory>,
}

impl PluginManager {
    /// Открыть менеджер в каталоге `root` (создаётся при необходимости)
    /// и загрузить реестр.
    ///
    /// # Errors
    /// Ошибка создания каталога или чтения реестра.
    pub fn open(
        root: impl Into<PathBuf>,
        config: PluginManagerConfig,
    ) -> Result<Self, PluginError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let records = Self::load_registry(&root)?;
        Ok(Self {
            root,
            config,
            records,
            runners: BTreeMap::new(),
            factories: BTreeMap::new(),
        })
    }

    /// Каталог плагинов.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Конфигурация.
    pub fn config(&self) -> &PluginManagerConfig {
        &self.config
    }

    /// Зарегистрировать фабрику для плагина, исполняемого в процессе ядра.
    pub fn register_factory(&mut self, id: &str, factory: PluginFactory) {
        self.factories.insert(id.to_string(), factory);
    }

    /// Все записи реестра.
    pub fn records(&self) -> Vec<&PluginRecord> {
        self.records.values().collect()
    }

    /// Запись по идентификатору.
    pub fn record(&self, id: &str) -> Option<&PluginRecord> {
        self.records.get(id)
    }

    /// Состояние плагина.
    pub fn state(&self, id: &str) -> Option<PluginState> {
        self.records.get(id).map(|r| r.state)
    }

    /// Способ исполнения активного плагина.
    pub fn runner_kind(&self, id: &str) -> Option<RunKind> {
        self.runners.get(id).map(|r| r.kind())
    }

    /// Обнаружить пакеты в каталоге плагинов.
    ///
    /// # Errors
    /// Ошибка чтения каталогов.
    pub fn discover(&self) -> Result<Vec<Discovered>, PluginError> {
        let mut found = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if entry.file_name() == STAGING_DIR {
                continue;
            }
            for nested in fs::read_dir(entry.path())? {
                let nested = nested?;
                if !nested.file_type()?.is_dir() {
                    continue;
                }
                if !nested.path().join(MANIFEST_FILE).exists() {
                    continue;
                }
                let parsed = Self::read_manifest(&nested.path())?;
                found.push(Discovered {
                    id: parsed.manifest.id.clone(),
                    version: parsed.version,
                    dir: nested.path(),
                    manifest: parsed.manifest,
                });
            }
        }
        Ok(found)
    }

    /// Проверить манифест пакета (Шаг 10.2).
    ///
    /// # Errors
    /// [`PluginError::Manifest`] с причиной отказа.
    pub fn verify(&self, dir: &Path) -> Result<ParsedManifest, PluginError> {
        let parsed = Self::read_manifest(dir)?;
        let ctx = self.validation_context(None);
        manifest::validate(&parsed.manifest, &ctx)
            .map_err(|e| PluginError::Manifest(e.to_string()))?;
        Ok(parsed)
    }

    /// Установить плагин из каталога пакета.
    ///
    /// # Errors
    /// Некорректный манифест или плагин с таким идентификатором уже установлен.
    pub fn install(&mut self, dir: &Path) -> Result<PluginRecord, PluginError> {
        let parsed = Self::read_manifest(dir)?;
        if self.records.contains_key(&parsed.manifest.id) {
            return Err(PluginError::State(format!(
                "плагин {} уже установлен; используйте update",
                parsed.manifest.id
            )));
        }
        let ctx = self.validation_context(None);
        let summary = manifest::validate(&parsed.manifest, &ctx)
            .map_err(|e| PluginError::Manifest(e.to_string()))?;
        let record = PluginRecord {
            id: summary.id.clone(),
            version: summary.version,
            dir: dir.to_path_buf(),
            tools: summary.tools.clone(),
            permissions: summary.permissions.clone(),
            state: PluginState::Installed,
            previous: None,
        };
        self.records.insert(record.id.clone(), record.clone());
        self.save_registry()?;
        Ok(record)
    }

    /// Активировать плагин.
    ///
    /// Ошибка инициализации не ломает ядро: плагин помечается
    /// [`PluginState::Failed`], ошибка возвращается вызывающему.
    ///
    /// # Errors
    /// Плагин не найден или не удалось запустить.
    pub fn activate(&mut self, id: &str) -> Result<(), PluginError> {
        if self.runners.contains_key(id) {
            return Err(PluginError::State(format!("плагин {id} уже активен")));
        }
        let record = self
            .records
            .get(id)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(id.to_string()))?;
        let runner = match self.build_runner(&record) {
            Ok(runner) => runner,
            Err(e) => {
                self.set_state(id, PluginState::Failed)?;
                return Err(e);
            }
        };
        let mut runner = runner;
        match runner.start() {
            Ok(()) => {
                self.runners.insert(id.to_string(), runner);
                self.set_state(id, PluginState::Active)?;
                Ok(())
            }
            Err(e) => {
                self.set_state(id, PluginState::Failed)?;
                Err(e)
            }
        }
    }

    /// Отключить плагин (идемпотентно).
    ///
    /// # Errors
    /// Ошибка остановки.
    pub fn deactivate(&mut self, id: &str) -> Result<(), PluginError> {
        if !self.records.contains_key(id) {
            return Err(PluginError::NotFound(id.to_string()));
        }
        if let Some(mut runner) = self.runners.remove(id) {
            let stop_result = runner.stop();
            self.set_state(id, PluginState::Disabled)?;
            stop_result?;
        }
        Ok(())
    }

    /// Вызвать инструмент активного плагина.
    ///
    /// # Errors
    /// Плагин не активен или ошибка вызова (в т. ч. отказ в возможности).
    pub fn invoke(&mut self, id: &str, tool: &str, args: &str) -> Result<String, PluginError> {
        let runner = self
            .runners
            .get_mut(id)
            .ok_or_else(|| PluginError::State(format!("плагин {id} не активен")))?;
        runner.invoke(tool, args)
    }

    /// Диагностика активного плагина.
    ///
    /// # Errors
    /// Плагин не активен.
    pub fn diagnostics(&mut self, id: &str) -> Result<Diagnostics, PluginError> {
        let runner = self
            .runners
            .get_mut(id)
            .ok_or_else(|| PluginError::State(format!("плагин {id} не активен")))?;
        runner.diagnostics()
    }

    /// Обновить плагин: сначала новая версия проверяется в отдельном
    /// окружении; при неудаче обновление отклоняется, старая версия остаётся.
    ///
    /// # Errors
    /// Плагин не найден, версия не выше текущей, ошибка копирования.
    pub fn update(&mut self, id: &str, new_dir: &Path) -> Result<UpdateOutcome, PluginError> {
        let record = self
            .records
            .get(id)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(id.to_string()))?;
        let parsed = Self::read_manifest(new_dir)?;
        if parsed.manifest.id != id {
            return Err(PluginError::Manifest(format!(
                "идентификатор пакета {} не совпадает с {id}",
                parsed.manifest.id
            )));
        }
        if parsed.version <= record.version {
            return Err(PluginError::State(format!(
                "новая версия {} не выше текущей {}",
                parsed.version, record.version
            )));
        }

        // Отдельное окружение для проверки новой версии.
        let staging_root = self
            .root
            .join(STAGING_DIR)
            .join(format!("{id}-{}", parsed.version));
        let _ = fs::remove_dir_all(&staging_root);
        let staging_target = staging_root.join(id).join(parsed.version.to_string());
        copy_dir(new_dir, &staging_target)?;
        if let Err(reason) = self.stage_check(&staging_root, &staging_target, id) {
            let _ = fs::remove_dir_all(&staging_root);
            return Ok(UpdateOutcome::Rejected {
                id: id.to_string(),
                reason,
            });
        }

        // Применение обновления.
        let install_dir = self.root.join(id).join(parsed.version.to_string());
        let _ = fs::remove_dir_all(&install_dir);
        copy_dir(&staging_target, &install_dir)?;
        let _ = fs::remove_dir_all(&staging_root);

        let ctx = self.validation_context(Some(id));
        let summary = manifest::validate(&parsed.manifest, &ctx)
            .map_err(|e| PluginError::Manifest(e.to_string()))?;

        self.deactivate(id)?;
        let previous = Some(PreviousVersion {
            version: record.version,
            dir: record.dir.clone(),
            tools: record.tools.clone(),
            permissions: record.permissions.clone(),
        });
        let new_record = PluginRecord {
            id: id.to_string(),
            version: summary.version,
            dir: install_dir,
            tools: summary.tools.clone(),
            permissions: summary.permissions.clone(),
            state: PluginState::Installed,
            previous,
        };
        self.records.insert(id.to_string(), new_record);
        self.save_registry()?;
        self.activate(id)?;
        Ok(UpdateOutcome::Updated {
            id: id.to_string(),
            from: record.version,
            to: summary.version,
        })
    }

    /// Откатить плагин к предыдущей версии.
    ///
    /// # Errors
    /// Плагин не найден или нет предыдущей версии.
    pub fn rollback(&mut self, id: &str) -> Result<Version, PluginError> {
        let record = self
            .records
            .get(id)
            .cloned()
            .ok_or_else(|| PluginError::NotFound(id.to_string()))?;
        let previous = record
            .previous
            .clone()
            .ok_or_else(|| PluginError::State(format!("у плагина {id} нет предыдущей версии")))?;
        self.deactivate(id)?;
        let restored = PluginRecord {
            id: id.to_string(),
            version: previous.version,
            dir: previous.dir,
            tools: previous.tools,
            permissions: previous.permissions,
            state: PluginState::Installed,
            previous: None,
        };
        let version = restored.version;
        self.records.insert(id.to_string(), restored);
        self.save_registry()?;
        self.activate(id)?;
        Ok(version)
    }

    /// Удалить плагин (отключает и удаляет пакет).
    ///
    /// # Errors
    /// Плагин не найден.
    pub fn remove(&mut self, id: &str) -> Result<(), PluginError> {
        self.deactivate(id)?;
        let record = self
            .records
            .remove(id)
            .ok_or_else(|| PluginError::NotFound(id.to_string()))?;
        let _ = fs::remove_dir_all(&record.dir);
        self.save_registry()?;
        Ok(())
    }

    fn stage_check(
        &self,
        staging_root: &Path,
        staging_target: &Path,
        id: &str,
    ) -> Result<(), String> {
        let mut staging =
            PluginManager::open(staging_root, self.config.clone()).map_err(|e| e.to_string())?;
        for (key, factory) in &self.factories {
            staging.register_factory(key, factory.clone());
        }
        staging.install(staging_target).map_err(|e| e.to_string())?;
        staging.activate(id).map_err(|e| e.to_string())?;
        let _ = staging.deactivate(id);
        Ok(())
    }

    fn build_runner(&self, record: &PluginRecord) -> Result<Box<dyn Runner>, PluginError> {
        let parsed = Self::read_manifest(&record.dir)?;
        let guard = Arc::new(CapabilityGuard::new(
            &record.id,
            self.config.policy.clone(),
            record.permissions.iter().map(|p| p.capability()),
        ));
        let ctx = PluginContext::new(&record.id, parsed.manifest.config.clone(), guard);
        if let Some(factory) = self.factories.get(&record.id) {
            let plugin = factory(&parsed.manifest).ok_or_else(|| {
                PluginError::InitFailed(format!("фабрика не создала плагин {}", record.id))
            })?;
            return Ok(Box::new(InProcessRunner::new(plugin, ctx)));
        }
        if parsed.manifest.entry.command.trim().is_empty() {
            return Err(PluginError::InitFailed(format!(
                "для {} не задана команда запуска и нет фабрики",
                record.id
            )));
        }
        let spec = ProcessSpec {
            command: parsed.manifest.entry.command.clone(),
            args: parsed.manifest.entry.args.clone(),
            timeout: self.config.process_timeout,
        };
        Ok(Box::new(ProcessRunner::new(&record.id, spec, ctx)))
    }

    fn validation_context(&self, exclude: Option<&str>) -> ValidationContext {
        ValidationContext {
            core_version: self.config.core_version,
            core_tools: self.config.core_tools.clone(),
            installed: self
                .records
                .values()
                .filter(|r| Some(r.id.as_str()) != exclude)
                .map(|r| InstalledSummary {
                    id: r.id.clone(),
                    version: r.version,
                    tools: r.tools.clone(),
                })
                .collect(),
            policy: self.config.policy.clone(),
            trusted_keys: self.config.trusted_keys.clone(),
            trusted_registries: self.config.trusted_registries.clone(),
        }
    }

    fn set_state(&mut self, id: &str, state: PluginState) -> Result<(), PluginError> {
        if let Some(record) = self.records.get_mut(id) {
            record.state = state;
        }
        self.save_registry()
    }

    fn read_manifest(dir: &Path) -> Result<ParsedManifest, PluginError> {
        let path = dir.join(MANIFEST_FILE);
        let text = fs::read_to_string(&path)
            .map_err(|e| PluginError::Manifest(format!("{}: {e}", path.display())))?;
        manifest::parse_manifest(&text).map_err(|e| PluginError::Manifest(e.to_string()))
    }

    fn load_registry(root: &Path) -> Result<BTreeMap<String, PluginRecord>, PluginError> {
        let path = root.join(REGISTRY_FILE);
        if !path.exists() {
            return Ok(BTreeMap::new());
        }
        let text = fs::read_to_string(&path)?;
        let file: RegistryFile = serde_json::from_str(&text)
            .map_err(|e| PluginError::Io(format!("реестр плагинов: {e}")))?;
        let mut records = BTreeMap::new();
        for mut record in file.records {
            // После перезапуска ядра активных исполнителей нет.
            if record.state == PluginState::Active {
                record.state = PluginState::Installed;
            }
            records.insert(record.id.clone(), record);
        }
        Ok(records)
    }

    fn save_registry(&self) -> Result<(), PluginError> {
        let file = RegistryFile {
            records: self.records.values().cloned().collect(),
        };
        let json = serde_json::to_string_pretty(&file)
            .map_err(|e| PluginError::Io(format!("реестр плагинов: {e}")))?;
        fs::write(self.root.join(REGISTRY_FILE), json)?;
        Ok(())
    }
}

/// Рекурсивно скопировать каталог.
fn copy_dir(from: &Path, to: &Path) -> Result<(), PluginError> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn copy_dir_is_recursive() {
        let temp = tempfile::tempdir().unwrap();
        let src = temp.path().join("src");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::write(src.join("nested/b.txt"), "b").unwrap();
        let dst = temp.path().join("dst");
        copy_dir(&src, &dst).unwrap();
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(dst.join("nested/b.txt")).unwrap(), "b");
    }

    #[test]
    fn registry_survives_reopen() {
        let temp = tempfile::tempdir().unwrap();
        let config = PluginManagerConfig::default();
        {
            let mut manager = PluginManager::open(temp.path(), config.clone()).unwrap();
            manager.records.insert(
                "demo.x".to_string(),
                PluginRecord {
                    id: "demo.x".to_string(),
                    version: Version::new(1, 0, 0),
                    dir: temp.path().join("demo.x/1.0.0"),
                    tools: vec!["x.tool".to_string()],
                    permissions: Vec::new(),
                    state: PluginState::Installed,
                    previous: None,
                },
            );
            manager.save_registry().unwrap();
        }
        let reopened = PluginManager::open(temp.path(), config).unwrap();
        assert_eq!(reopened.records().len(), 1);
        assert_eq!(
            reopened.state("demo.x"),
            Some(PluginState::Installed),
            "активные состояния нормализуются после перезапуска"
        );
    }
}
