//! Слои конфигурации (Шаг 3.1, расширение config.rs).
//!
//! Порядок слоёв (от низкого к высокому приоритету):
//! 1. встроенные значения по умолчанию (`AppConfig::built_in`);
//! 2. пользовательская конфигурация (файл пользователя);
//! 3. настройки конкретной машины (файл машины; машинные параметры —
//!    железо/пути — переопределяют пользовательский выбор);
//! 4. настройки конкретного модуля (секция `[modules.<имя>]`).
//!
//! Секреты **хранятся отдельно** (см. `Secrets`) и никогда не попадают
//! в `AppConfig` — запрет спеки на смешивание секретов с параметрами.
//!
//! Правило шага 3.2: повреждённый слой отбрасывается с предупреждением,
//! но НЕ заменяет уже применённые корректные слои (F-05 на уровне слоя).

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde::Deserialize;

use crate::config::{AppConfig, SCHEMA_VERSION};

/// Частичный слой конфигурации: присутствующие поля переопределяют
/// нижний слой, отсутствующие поля наследуются.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct PartialConfig {
    /// Версия схемы слоя. Отсутствие — легаси-слой (мигрируется в памяти,
    /// Шаг 3.3). Несовпадающая версия — слой отбрасывается (Шаг 3.2).
    pub schema_version: Option<u32>,
    /// Профиль ресурсов.
    pub profile: Option<String>,
    /// Слой журнала (поля секции имеют собственные умолчания).
    pub log: Option<crate::config::LogConfig>,
    /// Слой жизненного цикла.
    pub lifecycle: Option<crate::config::LifecycleConfig>,
    /// Настройки конкретных модулей: `[modules.<имя>]`.
    pub modules: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

impl PartialConfig {
    /// Накладывает верхний слой `over` на текущий (текущее = нижний слой).
    pub fn merged_with(mut self, over: &PartialConfig) -> Self {
        if over.schema_version.is_some() {
            self.schema_version = over.schema_version;
        }
        if over.profile.is_some() {
            self.profile.clone_from(&over.profile);
        }
        if over.log.is_some() {
            self.log.clone_from(&over.log);
        }
        if over.lifecycle.is_some() {
            self.lifecycle.clone_from(&over.lifecycle);
        }
        match (&mut self.modules, &over.modules) {
            (Some(base), Some(m)) => {
                for (module_name, keyvals) in m {
                    let entry = base.entry(module_name.clone()).or_default();
                    for (k, v) in keyvals {
                        entry.insert(k.clone(), v.clone());
                    }
                }
            }
            (None, Some(m)) => self.modules = Some(m.clone()),
            _ => {}
        }
        self
    }

    /// Применяет накопленные слои к встроенному default-слою.
    pub fn apply_to(&self, base: AppConfig) -> AppConfig {
        // Легаси-слой без версии считается версией 1 после миграции (Шаг 3.3).
        let effective_version = self.schema_version.unwrap_or(SCHEMA_VERSION);
        // Версия проверяется итоговой validate(); здесь только миграция памяти.
        let _ = effective_version;

        let mut c = base;
        if let Some(p) = &self.profile {
            c.profile = p.clone();
        }
        if let Some(l) = &self.log {
            c.log = l.clone();
        }
        if let Some(l) = &self.lifecycle {
            c.lifecycle = l.clone();
        }
        if let Some(m) = &self.modules {
            // Настройки модулей живут в отдельной таблице конфигурации;
            // они не влияют на поля ядра, но ретранслируются модулям
            // через ModuleContext (Шаг 2.2).
            c.modules = m.clone();
        }
        // Легаси после миграции: сам факт версии — актуальная схема.
        c.schema_version = SCHEMA_VERSION;
        c
    }
}

/// Загрузка одного слоя из TOML-файла.
///
/// Возвращает `(None, false, None)` — файл отсутствует (норма);
/// `(Some(p), false, None)` — корректный слой;
/// `(None, true, причина)` — повреждённый/несовместимый слой: он отбрасывается
/// целиком, корректные слои не затрагиваются.
pub fn load_layer(path: &Path) -> LayerLoad {
    let Ok(content) = std::fs::read_to_string(path) else {
        return LayerLoad {
            partial: Some(PartialConfig::default()),
            degraded: false,
            reason: None,
        }; // отсутствие файла — норма
    };

    let partial = match toml::from_str::<PartialConfig>(&content) {
        Ok(p) => {
            // Проверка версии схемы слоя (Шаг 3.2 пункт 6): только актуальная
            // версия или легаси (отсутствие версии — мигрируем в памяти).
            if let Some(v) = p.schema_version {
                if v != SCHEMA_VERSION {
                    return LayerLoad {
                        partial: None,
                        degraded: true,
                        reason: Some(format!(
                            "{}: версия схемы {} не поддерживается (ожидается {SCHEMA_VERSION}) — слой отброшен",
                            path.display(),
                            v
                        )),
                    };
                }
            }
            p
        }
        Err(e) => {
            return LayerLoad {
                partial: None,
                degraded: true,
                reason: Some(format!(
                    "{}: повреждённая секция ({e}) — слой отброшен",
                    path.display()
                )),
            }
        }
    };

    LayerLoad {
        partial: Some(partial),
        degraded: false,
        reason: None,
    }
}

/// Итог загрузки одного слоя.
#[derive(Debug, Clone, PartialEq)]
pub struct LayerLoad {
    /// Корректный слой или `None` (отсутствует файл/отброшен).
    pub partial: Option<PartialConfig>,
    /// Слой был отброшен из-за повреждения/несовместимости.
    pub degraded: bool,
    /// Причина отбрасывания.
    pub reason: Option<String>,
}

/// Итог разрешения всех слоёв.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedLayers {
    /// Итоговая конфигурация (валидация прошла — Шаг 3.2).
    pub config: AppConfig,
    /// Была ли деградация (повреждённые слои отброшены).
    pub degraded: bool,
    /// Предупреждения по каждому отброшенному слою.
    pub warnings: Vec<String>,
}

/// Это выполняет resolve через предоставленные PartialConfig (для тестов).
#[allow(clippy::too_many_arguments)]
pub fn resolve_layers_result(
    user_path: Option<&Path>,
    machine_path: Option<&Path>,
) -> LoadedLayers {
    let mut warnings = Vec::new();
    let mut degraded = false;

    let mut eff = PartialConfig::default();
    let files = [user_path, machine_path];

    for file in files.iter().flatten() {
        let result = load_layer(file);
        if result.degraded {
            degraded = true;
            if let Some(reason) = result.reason {
                warnings.push(reason);
            }
            continue; // повреждённый слой не участвует
        }
        if let Some(p) = result.partial {
            eff = eff.merged_with(&p);
        }
    }

    let candidate = eff.apply_to(AppConfig::built_in());
    match candidate.validate() {
        Ok(()) => LoadedLayers {
            config: candidate,
            degraded,
            warnings,
        },
        Err(e) => LoadedLayers {
            // НЕ заменяем корректную конфигурацию повреждённой (Шаг 3.2).
            config: AppConfig::built_in(),
            degraded: true,
            warnings: [
                warnings,
                vec![format!(
                    "итоговая конфигурация невалидна ({e}) — применён default-слой"
                )],
            ]
            .concat(),
        },
    }
}

/// Секреты — отдельное хранилище (требование спеки шага 3.1).
///
/// Никогда не сериализуются вместе с `AppConfig`; содержимое не логируется
/// и не попадает в диагностику — наружу идут только имена (redacted).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Secrets {
    #[serde(flatten)]
    values: BTreeMap<String, String>,
}

impl Secrets {
    /// Пустое хранилище.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Загрузка секретов из отдельного TOML-файла. Отсутствие файла — норма.
    pub fn load(path: &Path) -> (Self, bool) {
        let Ok(content) = std::fs::read_to_string(path) else {
            return (Self::empty(), false);
        };
        (
            toml::from_str::<Secrets>(&content).unwrap_or_else(|_| Self::empty()),
            true,
        )
    }

    /// Значение по имени ключа.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(|s| s.as_str())
    }

    /// Представление без значений (для журнала и диагностики).
    pub fn redacted(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }
}

impl fmt::Display for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "секреты: {} ключей (значения скрыты)", self.values.len())
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::config::LogConfig;

    #[test]
    fn machine_overrides_user_for_present_fields() {
        let user = PartialConfig {
            schema_version: Some(SCHEMA_VERSION),
            profile: Some("balanced".to_string()),
            log: Some(LogConfig::default()),
            ..PartialConfig::default()
        };
        let machine = PartialConfig {
            schema_version: Some(SCHEMA_VERSION),
            log: Some(LogConfig {
                level: crate::config::LogLevel::Debug,
                dir: "C:\\machine-logs".to_string(),
            }),
            ..PartialConfig::default()
        };
        let merged = user.merged_with(&machine).apply_to(AppConfig::built_in());
        assert_eq!(merged.profile, "balanced"); // пользовательский сохранился
        assert_eq!(merged.log.dir, "C:\\machine-logs"); // машинный переопределил
        assert_eq!(merged.log.level, crate::config::LogLevel::Debug);
    }

    #[test]
    fn module_layer_merges_per_key() {
        let user = PartialConfig {
            schema_version: Some(SCHEMA_VERSION),
            modules: Some(
                [
                    (
                        "stt".to_string(),
                        [("model".to_string(), "small".to_string())].into(),
                    ),
                    (
                        "tts".to_string(),
                        [("voice".to_string(), "a".to_string())].into(),
                    ),
                ]
                .into(),
            ),
            ..PartialConfig::default()
        };
        let machine = PartialConfig {
            schema_version: Some(SCHEMA_VERSION),
            modules: Some(
                [(
                    "stt".to_string(),
                    [("device".to_string(), "cpu".to_string())].into(),
                )]
                .into(),
            ),
            ..PartialConfig::default()
        };
        let merged = user.merged_with(&machine);
        let mods = merged.modules.expect("модули");
        assert_eq!(mods["stt"].len(), 2); // ключи объединились
        assert_eq!(mods["stt"]["model"], "small");
        assert_eq!(mods["stt"]["device"], "cpu");
        assert_eq!(mods["tts"]["voice"], "a");
    }

    #[test]
    fn unsupported_layer_version_discarded_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let user_path = dir.path().join("alice-user.toml");
        let machine_path = dir.path().join("alice-machine.toml");
        std::fs::write(&user_path, "schema_version = 1\nprofile = \"balanced\"\n").unwrap();
        std::fs::write(&machine_path, "schema_version = 42\nprofile = \"bad\"\n").unwrap();

        let res = resolve_layers_result(Some(&user_path), Some(&machine_path));
        assert!(res.degraded); // машинный слой отброшен
        assert_eq!(res.config.profile, "balanced"); // пользовательский цел
        assert!(res.warnings.iter().any(|w| w.contains("не поддерживается")));
    }

    #[test]
    fn broken_layer_does_not_replace_good_config() {
        let dir = tempfile::tempdir().unwrap();
        let user_path = dir.path().join("alice-user.toml");
        let machine_path = dir.path().join("alice-machine.toml");
        std::fs::write(&user_path, "schema_version = 1\nprofile = \"balanced\"\n").unwrap();
        std::fs::write(&machine_path, "malformed |||| TOML").unwrap();

        let res = resolve_layers_result(Some(&user_path), Some(&machine_path));
        assert!(res.degraded);
        assert_eq!(res.config.profile, "balanced");
        assert!(res
            .warnings
            .iter()
            .any(|w| w.contains("повреждённая секция")));
    }

    #[test]
    fn invalid_final_config_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let user_path = dir.path().join("alice-user.toml");
        std::fs::write(&user_path, "schema_version = 1\nprofile = \"turbo\"\n").unwrap();
        let res = resolve_layers_result(Some(&user_path), None);
        assert!(res.degraded);
        assert_eq!(res.config, AppConfig::built_in());
    }

    #[test]
    fn legacy_layer_without_version_migrates_in_memory() {
        // Шаг 3.3: слой-легаси (нет schema_version) мигрирует в памяти
        // к актуальной версии; на диске предыдущая версия сохраняется.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.toml");
        std::fs::write(&path, "profile = \"balanced\"\n").unwrap();

        let layer = load_layer(&path);
        assert!(
            layer.partial.is_some() && !layer.degraded,
            "легаси принимается с миграцией в памяти"
        );
        let applied = layer.partial.unwrap().apply_to(AppConfig::built_in());
        assert_eq!(applied.schema_version, SCHEMA_VERSION);
        assert_eq!(applied.profile, "balanced");
        // Предыдущая версия на диске не тронута: файл остался без версии.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("schema_version"));
    }

    #[test]
    fn secrets_are_separate_and_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.toml");
        std::fs::write(&path, "api_key = \"supersecret\"\nmqtt_user = \"alice\"\n").unwrap();
        let (secrets, existed) = Secrets::load(&path);
        assert!(existed);
        assert_eq!(secrets.get("api_key"), Some("supersecret"));
        // Внутри AppConfig секретов нет по построению (тип не содержит их).
        let app_cfg = AppConfig::built_in();
        let recall = format!("{app_cfg:?}");
        assert!(!recall.contains("supersecret"));
        // Наружа — только имена.
        assert_eq!(secrets.redacted(), vec!["api_key", "mqtt_user"]);
        let display = format!("{secrets}");
        assert!(!display.contains("supersecret"));
    }
}
