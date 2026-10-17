//! Система конфигурации (шаги 3.1–3.2 спеки, компонент S0.3).
//!
//! Слои: встроенные значения по умолчанию → пользовательский файл.
//! Правила шага 1.5 и F-05 спеки: повреждённая конфигурация НЕ применяется —
//! ядро остаётся на корректном default-слое и сообщает о деградации.

use std::fmt;
use std::path::Path;

use serde::Deserialize;
use std::collections::BTreeMap;

/// Версия схемы конфигурации. При изменении структуры — обязательная миграция
/// (шаг 3.3): бэкап → миграция → проверка → откат при неудаче.
pub const SCHEMA_VERSION: u32 = 1;

/// Уровень журналирования.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// Только ошибки.
    Error,
    /// Предупреждения и ошибки.
    Warn,
    /// Информационные сообщения (по умолчанию).
    Info,
    /// Подробная отладочная информация.
    Debug,
    /// Максимальная детализация (трассировка).
    Trace,
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        };
        f.write_str(s)
    }
}

/// Настройки журнала.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LogConfig {
    /// Уровень журнала.
    #[serde(default = "default_log_level")]
    pub level: LogLevel,
    /// Каталог файлов журнала (создаётся при старте).
    #[serde(default = "default_log_dir")]
    pub dir: String,
}

fn default_log_level() -> LogLevel {
    LogLevel::Info
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: default_log_level(),
            dir: default_log_dir(),
        }
    }
}

impl Default for LifecycleConfig {
    fn default() -> Self {
        Self {
            init_timeout_sec: default_init_timeout_s(),
            shutdown_timeout_sec: default_shutdown_timeout_s(),
        }
    }
}

impl Default for LogLevel {
    fn default() -> Self {
        default_log_level()
    }
}

fn default_log_dir() -> String {
    "logs".to_string()
}

/// Настройки жизненного цикла.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LifecycleConfig {
    /// Максимальное время инициализации модуля, секунды (шаг 2.2).
    #[serde(default = "default_init_timeout_s")]
    pub init_timeout_sec: u64,
    /// Общий тайм-аут штатного завершения, секунды (шаг 2.8).
    #[serde(default = "default_shutdown_timeout_s")]
    pub shutdown_timeout_sec: u64,
}

fn default_init_timeout_s() -> u64 {
    15
}

fn default_shutdown_timeout_s() -> u64 {
    5
}

/// Корневая конфигурация ядра.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AppConfig {
    /// Версия схемы — обязательное поле, проверяется первой.
    pub schema_version: u32,
    /// Профиль ресурсов: eco | balanced | performance | adaptive (ADR-0006).
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    /// Слой журнала (по умолчанию: info, каталог `logs`).
    pub log: LogConfig,
    #[serde(default)]
    /// Слой жизненного цикла (тайм-ауты инициализации и завершения).
    pub lifecycle: LifecycleConfig,
    #[serde(default)]
    /// Настройки конкретных модулей: `[modules.<имя>]` (Шаг 3.1).
    pub modules: BTreeMap<String, BTreeMap<String, String>>,
}

fn default_profile() -> String {
    // ADR-0006: Eco — принудительный профиль по умолчанию.
    "eco".to_string()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::built_in()
    }
}

impl AppConfig {
    /// Встроенные значения по умолчанию (default-слой).
    pub fn built_in() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            profile: default_profile(),
            log: LogConfig {
                level: default_log_level(),
                dir: default_log_dir(),
            },
            lifecycle: LifecycleConfig {
                init_timeout_sec: default_init_timeout_s(),
                shutdown_timeout_sec: default_shutdown_timeout_s(),
            },
            modules: BTreeMap::new(),
        }
    }

    /// Проверка конфигурации до применения (шаг 3.2).
    /// Возвращает список нарушений; пустой список — конфигурация корректна.
    pub fn validate(&self) -> Result<(), String> {
        let mut errors = Vec::new();

        if self.schema_version != SCHEMA_VERSION {
            errors.push(format!(
                "неизвестная версия схемы конфигурации: {} (эта сборка поддерживает {SCHEMA_VERSION})",
                self.schema_version
            ));
        }

        match self.profile.as_str() {
            "eco" | "balanced" | "performance" | "adaptive" => {}
            other => errors.push(format!("недопустимый профиль: '{other}'")),
        }

        if self.log.dir.trim().is_empty() {
            errors.push("каталог журнала не может быть пустым".to_string());
        }
        if self.lifecycle.init_timeout_sec == 0 {
            errors.push("init_timeout_sec должен быть больше нуля".to_string());
        }
        if self.lifecycle.shutdown_timeout_sec == 0 {
            errors.push("shutdown_timeout_sec должен быть больше нуля".to_string());
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

/// Итог загрузки конфигурации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    /// Разрешённая конфигурация (default-слой при деградации).
    pub config: AppConfig,
    /// Использовались ли встроенные значения из-за отсутствия/повреждения
    /// пользовательского файла (деградация, но не отказ — шаг 1.5).
    pub degraded: bool,
    /// Причина деградации, если есть.
    pub reason: Option<String>,
}

/// Загрузка конфигурации из пользовательского TOML-файла поверх default-слоя.
///
/// Отсутствие файла — нормальный случай чистого запуска (шаг 1.5).
/// Повреждённый или невалидный файл НЕ применяется (F-05).
pub fn load_config(user_config_path: &Path) -> LoadedConfig {
    let defaults = AppConfig::built_in();

    let Ok(content) = std::fs::read_to_string(user_config_path) else {
        return LoadedConfig {
            config: defaults,
            degraded: false,
            reason: None,
        };
    };

    let parsed = match toml::from_str::<AppConfig>(&content) {
        Ok(c) => c,
        Err(e) => {
            return LoadedConfig {
                config: defaults,
                degraded: true,
                reason: Some(format!(
                    "повреждённая конфигурация {}: {e}; применён default-слой",
                    user_config_path.display()
                )),
            };
        }
    };

    if let Err(e) = parsed.validate() {
        return LoadedConfig {
            config: defaults,
            degraded: true,
            reason: Some(format!(
                "невалидная конфигурация {}: {e}; применён default-слой",
                user_config_path.display()
            )),
        };
    }

    LoadedConfig {
        config: parsed,
        degraded: false,
        reason: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_is_valid() {
        let c = AppConfig::built_in();
        assert_eq!(c.validate(), Ok(()));
        assert_eq!(c.profile, "eco"); // ADR-0006
        assert_eq!(c.schema_version, SCHEMA_VERSION);
    }

    #[test]
    fn missing_file_uses_defaults_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nonexistent/alice.toml");
        let loaded = load_config(&path);
        assert!(!loaded.degraded);
        assert!(loaded.reason.is_none());
        assert_eq!(loaded.config, AppConfig::built_in());
    }

    #[test]
    fn valid_user_file_applied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alice.toml");
        std::fs::write(&path, "schema_version = 1\nprofile = \"balanced\"\n").unwrap();
        let loaded = load_config(&path);
        assert!(!loaded.degraded, "{:?}", loaded.reason);
        assert_eq!(loaded.config.profile, "balanced");
    }

    #[test]
    fn corrupted_toml_falls_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alice.toml");
        std::fs::write(&path, "this is [ not: valid toml }}}").unwrap();
        let loaded = load_config(&path);
        assert!(loaded.degraded);
        assert_eq!(loaded.config, AppConfig::built_in());
        assert!(loaded.reason.as_deref().unwrap().contains("повреждённая"));
    }

    #[test]
    fn invalid_values_fall_back_to_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alice.toml");
        // Неверная версия схемы — обязательная проверка первой.
        std::fs::write(&path, "schema_version = 99\n").unwrap();
        let loaded = load_config(&path);
        assert!(loaded.degraded);
        assert_eq!(loaded.config, AppConfig::built_in());

        // Профиль вне допустимого набора — отклоняется целиком.
        std::fs::write(&path, "schema_version = 1\nprofile = \"turbo\"\n").unwrap();
        let loaded = load_config(&path);
        assert!(loaded.degraded);
        assert!(loaded
            .reason
            .as_deref()
            .unwrap()
            .contains("недопустимый профиль"));
    }

    #[test]
    fn empty_user_values_use_defaults_and_stay_valid() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("alice.toml");
        std::fs::write(
            &path,
            "schema_version = 1\n[lifecycle]\ninit_timeout_sec = 8\n",
        )
        .unwrap();
        let loaded = load_config(&path);
        assert!(!loaded.degraded, "{:?}", loaded.reason);
        assert_eq!(loaded.config.lifecycle.init_timeout_sec, 8);
        assert_eq!(loaded.config.lifecycle.shutdown_timeout_sec, 5); // default
    }

    #[test]
    fn validate_catches_zero_timeouts_and_empty_dir() {
        let mut c = AppConfig::built_in();
        c.lifecycle.init_timeout_sec = 0;
        assert!(c.validate().is_err());

        let mut c = AppConfig::built_in();
        c.lifecycle.shutdown_timeout_sec = 0;
        assert!(c.validate().is_err());

        let mut c = AppConfig::built_in();
        c.log.dir = "  ".to_string();
        assert!(c.validate().is_err());
    }
}
