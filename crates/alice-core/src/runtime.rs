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
