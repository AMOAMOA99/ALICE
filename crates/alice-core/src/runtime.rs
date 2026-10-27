//! Core Runtime, первая версия (шаг 2.1 спеки, упрощённая для Этапа 1).
//!
//! Пока управляет только: конфигурацией, состоянием и штатным завершением.
//! Полный жизненный цикл модулей, шина событий и реестр сервисов — Этап 2.

use std::path::Path;
use std::time::Duration;

use tracing::{info, warn};
use tracing_appender::non_blocking::WorkerGuard;

use crate::config::{AppConfig, LoadedConfig};
use crate::logging;
use crate::state::{AppState, StateMachine};

/// Минимальный runtime ядра.
pub struct CoreRuntime {
    state: StateMachine,
    /// Разрешённая конфигурация (см. `config`).
    pub config: AppConfig,
    /// Секреты из `secrets.toml`: загружены здесь, потому что файл лежит рядом
    /// с пользовательским конфигом, и хранятся вне `AppConfig` (ADR-0007).
    /// Значения никогда не логируются; наружу — только [`Self::secret`].
    secrets: crate::layers::Secrets,
    /// Признак деградации при загрузке: повреждённая пользовательская
    /// конфигурация была заменена на default-слой (F-05) — штатный случай.
    degraded: bool,
    degradation_reason: Option<String>,
}

/// Причина фатального отказа запуска.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum InitError {
    /// Попытка недопустимого перехода конечного автомата.
    #[error("недопустимый переход состояния ядра: {0}")]
    State(String),
    /// Ошибка инициализации журналирования.
    #[error("ошибка инициализации журналирования: {0}")]
    Logging(String),
}

impl CoreRuntime {
    /// Полный блок инициализации (журнал → конфигурация → состояние).
    ///
    /// Порядок: конфигурация загружается до инициализации журнала, потому что
    /// уровень и каталог журнала приходят именно из неё; если пользовательский
    /// файл отсутствует или повреждён — применяется default-слой
    /// (шаг 1.5, F-05).
    pub fn init(config_path: &Path) -> Result<(Self, WorkerGuard), InitError> {
        // 1. Разрешение слоёв конфигурации (Шаги 3.1–3.2): пользовательский +
        //    машинный (лежит рядом: `alice-machine.toml`), каждый повреждённый
        //    слой отбрасывается с предупреждением, следуя F-05 на уровне слоя.
        let machine_path = config_path.parent().map(|d| d.join("alice-machine.toml"));
        let resolved =
            crate::layers::resolve_layers_result(Some(config_path), machine_path.as_deref());
        let degraded = resolved.degraded || !resolved.warnings.is_empty();
        let reason = (!resolved.warnings.is_empty()).then(|| resolved.warnings.join("; "));
        let loaded = crate::config::LoadedConfig {
            config: resolved.config,
            degraded,
            reason,
        };

        // Секреты: отдельный файл `secrets.toml` рядом с пользовательским.
        // В журнал попадает только количество ключей, значения — никогда.
        let secrets_path = config_path
            .parent()
            .map(|d| d.join("secrets.toml"))
            .unwrap_or_else(|| Path::new("secrets.toml").to_path_buf());
        let (secrets, _existed) = crate::layers::Secrets::load(&secrets_path);
        // 2. Журналирование по уже разрешённой конфигурации.
        let guard = logging::init(&loaded.config).map_err(InitError::Logging)?;

        info!(target: "core::runtime", "ApplicationStarted");

        if let Some(reason) = &loaded.reason {
            warn!(target: "core::runtime", "{reason}");
        }
        info!(target: "core::runtime", "{}", secrets);

        // 3. Конечный автомат: Stopped -> Initializing -> Ready|Degraded.
        let mut state = StateMachine::new();
        state
            .transition(AppState::Initializing)
            .map_err(|e| InitError::State(e.to_string()))?;

        let mut runtime = Self {
            state,
            config: loaded.config.clone(),
            secrets,
            degraded: loaded.degraded,
            degradation_reason: loaded.reason,
        };

        runtime.report_degradation();
        runtime.transition_operational()?;

        info!(target: "core::runtime", "ядро готово: {}", runtime.diagnostics());

        Ok((runtime, guard))
    }

    fn report_degradation(&self) {
        if let Some(reason) = &self.degradation_reason {
            warn!(target: "core::config", "{reason}");
        }
    }

    /// Целевое рабочее состояние: READY полностью или DEGRADED при деградации.
    fn transition_operational(&mut self) -> Result<(), InitError> {
        let target = if self.degraded {
            AppState::Degraded
        } else {
            AppState::Ready
        };
        self.state
            .transition(target)
            .map_err(|e| InitError::State(e.to_string()))?;
        Ok(())
    }

    /// Текущее состояние ядра.
    pub fn state(&self) -> AppState {
        self.state.current()
    }

    /// Признак деградации (default-слой конфигурации вместо пользовательского).
    pub fn is_degraded(&self) -> bool {
        self.degraded
    }

    /// Причина деградации, если она есть.
    pub fn degradation_reason(&self) -> Option<&str> {
        self.degradation_reason.as_deref()
    }

    /// Значение секрета по имени.
    ///
    /// Единственный способ достать значение из `secrets.toml`: модули просят
    /// ключ по имени (`remote_api_key` и т.п.), а не читают файл сами —
    /// так значения не расползаются по кодовой базе и не могут попасть в
    /// журнал мимо правила «секреты не логируются».
    pub fn secret(&self, key: &str) -> Option<&str> {
        self.secrets.get(key)
    }

    /// Диагностика состояния ядра (минимум для Шага 1.3; развивается в Этап 2).
    pub fn diagnostics(&self) -> String {
        format!(
            "состояние={}; деградация={}; профиль={}; init_timeout={}s; shutdown_timeout={}s",
            self.state.current(),
            self.degraded,
            self.config.profile,
            self.config.lifecycle.init_timeout_sec,
            self.config.lifecycle.shutdown_timeout_sec
        )
    }

    /// Штатное завершение по шагам 2.8 (упрощённая версия Этапа 1).
    ///
    /// Из 8 шагов спеки сейчас имеют смысл: прекращение приёма новых задач,
    /// сохранение состояний (нечего сохранять), освобождение ресурсов,
    /// завершение журналирования, подтверждение. Остальные шаги наполняются
    /// содержимым по мере появления модулей (Этап 2+). Общий тайм-аут
    /// завершения берётся из конфигурации.
    pub async fn shutdown(&mut self, guard: WorkerGuard) -> Result<(), String> {
        let timeout = Duration::from_secs(self.config.lifecycle.shutdown_timeout_sec);

        self.state
            .transition(AppState::ShuttingDown)
            .map_err(|e| e.to_string())?;

        info!(target: "core::runtime", "штатное завершение: начато (тайм-аут {timeout:?})");

        // Шаг 1: приём новых задач прекращён (источников задач ещё нет — Этап 2).
        // Шаги 2–5: активных операций, фоновых процессов и соединений нет (Этап 2).
        // Шаг 6: освобождение ресурсов.
        info!(target: "core::runtime", "шаг 6/8: ресурсы освобождены");
        // Шаг 7: завершение журналирования.
        drop(guard);

        self.state
            .transition(AppState::Stopped)
            .map_err(|e| e.to_string())?;

        // Шаг 8: подтверждение после журнала — только консоль оператора.
        eprintln!("ALICE завершена штатно.");
        Ok(())
    }
}

/// Этап загрузки конфигурации с явным представлением результата.
pub fn load_config_with_report(config_path: &Path) -> LoadedConfig {
    crate::config::load_config(config_path)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;

    /// Секреты, загруженные ядром, отдаются по имени через единственную
    /// точку доступа. Файл настоящий (временный), чтобы проверить путь
    /// `CoreRuntime::init` хотя бы на уровне загрузки `Secrets`.
    #[test]
    fn secrets_are_reachable_by_name_through_the_runtime() {
        let dir = tempfile::tempdir().expect("каталог");
        let config_path = dir.path().join("alice.toml");
        std::fs::write(&config_path, "").expect("пустой конфиг");
        std::fs::write(
            dir.path().join("secrets.toml"),
            "remote_api_key = \"sk-test-123\"\n",
        )
        .expect("секреты");

        let (runtime, _guard) = CoreRuntime::init(&config_path).expect("ядро");
        assert_eq!(runtime.secret("remote_api_key"), Some("sk-test-123"));
        assert_eq!(runtime.secret("нет_такого"), None);
    }
}
