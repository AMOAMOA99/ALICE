//! Конечный автомат состояний приложения (шаг 2.1 спеки).
//!
//! Только Core Runtime меняет глобальное состояние; валидация переходов
//! сосредоточена здесь и не позволяет модулям независимо ломать состояние.

use std::fmt;

/// Состояния приложения — минимальный набор из спеки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState {
    /// Процесс не работает.
    Stopped,
    /// Загрузка модулей и конфигурации.
    Initializing,
    /// Полное функционирование.
    Ready,
    /// Часть функций недоступна (fallback-режим) — штатная деградация.
    Degraded,
    /// Штатное завершение (8 шагов).
    ShuttingDown,
    /// Критический сбой ядра.
    Failed,
}

impl AppState {
    /// Допустимые переходы. Всё, что не перечислено, — запрещено.
    pub fn allowed_transition(self, to: AppState) -> bool {
        use AppState::*;
        matches!(
            (self, to),
            (Stopped, Initializing)
                | (Initializing, Ready)
                | (Initializing, Degraded) // деградация при загрузке (шаг 1.5, F-05)
                | (Initializing, Failed)
                | (Ready, Degraded)
                | (Ready, ShuttingDown)
                // Гарда: деградация не открывает переход в Failed автоматически,
                // это решение только зарегистрированного сбоя компонента (шаг 7).
                | (Degraded, Ready)
                | (Degraded, ShuttingDown)
                | (ShuttingDown, Stopped)
                | (Failed, Stopped)
        )
    }

    /// Терминальные или «住 выдающие» состояния для оператора/CLI.
    pub fn is_operational(self) -> bool {
        matches!(self, AppState::Ready | AppState::Degraded)
    }
}

impl fmt::Display for AppState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            AppState::Stopped => "STOPPED",
            AppState::Initializing => "INITIALIZING",
            AppState::Ready => "READY",
            AppState::Degraded => "DEGRADED",
            AppState::ShuttingDown => "SHUTTING_DOWN",
            AppState::Failed => "FAILED",
        };
        f.write_str(s)
    }
}

/// Ошибка попытки некорректного перехода.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
#[error("недопустимый переход состояния: {from} -> {to}")]
pub struct AppStateError {
    /// Исходное состояние (переход из которого был отклонён).
    pub from: AppState,
    /// Запрошенное состояние.
    pub to: AppState,
}

/// Единственный владелец глобального состояния приложения.
///
/// Инварианты:
/// - начальное состояние — всегда `Stopped`;
/// - каждый переход проверяется таблицей допустимых переходов;
/// - запрещённые переходы возвращают ошибку и не меняют состояние.
#[derive(Debug)]
pub struct StateMachine {
    current: AppState,
}

impl StateMachine {
    /// Новый автомат в состоянии `Stopped`.
    pub fn new() -> Self {
        Self {
            current: AppState::Stopped,
        }
    }

    /// Текущее состояние.
    pub fn current(&self) -> AppState {
        self.current
    }

    /// Попытка перехода. Возвращает новое состояние или ошибку.
    pub fn transition(&mut self, to: AppState) -> Result<AppState, AppStateError> {
        if !self.current.allowed_transition(to) {
            return Err(AppStateError {
                from: self.current,
                to,
            });
        }
        self.current = to;
        Ok(self.current)
    }

    /// Перевод в `Initializing` из `Stopped` (старт/перезапуск).
    pub fn start_initializing(&mut self) -> Result<AppState, AppStateError> {
        self.transition(AppState::Initializing)
    }
}

impl Default for StateMachine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_ok(from: AppState, to: AppState) {
        let mut sm = StateMachine { current: from };
        assert_eq!(sm.transition(to), Ok(to), "переход {from} -> {to}");
    }

    fn assert_rejected(from: AppState, to: AppState) {
        let mut sm = StateMachine { current: from };
        let err = sm.transition(to).is_err();
        assert!(err, "переход {from} -> {to} должен быть отклонён");
        assert_eq!(
            sm.current(),
            from,
            "состояние не должно меняться при отказе"
        );
    }

    #[test]
    fn happy_path_stopped_to_ready_to_stopped() {
        assert_ok(AppState::Stopped, AppState::Initializing);
        assert_ok(AppState::Initializing, AppState::Ready);
        assert_ok(AppState::Ready, AppState::ShuttingDown);
        assert_ok(AppState::ShuttingDown, AppState::Stopped);
    }

    #[test]
    fn degraded_transitions_valid() {
        assert_ok(AppState::Ready, AppState::Degraded);
        assert_ok(AppState::Degraded, AppState::Ready);
        assert_ok(AppState::Degraded, AppState::ShuttingDown);
    }

    #[test]
    fn failure_paths_valid() {
        assert_ok(AppState::Initializing, AppState::Failed);
        assert_ok(AppState::Failed, AppState::Stopped);
    }

    #[test]
    fn invalid_transitions_rejected() {
        // Нельзя пропустить INITIALIZING
        assert_rejected(AppState::Stopped, AppState::Ready);
        assert_rejected(AppState::Stopped, AppState::Degraded);
        assert_rejected(AppState::Stopped, AppState::ShuttingDown);
        // Нельзя перезапуститься из READY напрямую
        assert_rejected(AppState::Ready, AppState::Initializing);
        // Нельзя вернуться в INITIALIZING
        assert_rejected(AppState::Degraded, AppState::Initializing);
        assert_rejected(AppState::ShuttingDown, AppState::Ready);
        assert_rejected(AppState::Failed, AppState::Ready);
        assert_rejected(AppState::Failed, AppState::Initializing);
        // FAILED не переход в SHUTTING_DOWN
        assert_rejected(AppState::Failed, AppState::ShuttingDown);
        // STOPPED финальное для штатного пути
        assert_rejected(AppState::Stopped, AppState::Stopped);
        assert_rejected(AppState::Initializing, AppState::Stopped);
        // READY в FAILED — только через зарегистрированный сбой, запрещено
        assert_rejected(AppState::Ready, AppState::Failed);
    }

    #[test]
    fn full_lifecycle_walk() {
        let mut sm = StateMachine::new();
        assert_eq!(sm.current(), AppState::Stopped);
        assert_eq!(
            sm.transition(AppState::Initializing),
            Ok(AppState::Initializing)
        );
        assert_eq!(sm.transition(AppState::Ready), Ok(AppState::Ready));
        assert_eq!(sm.transition(AppState::Degraded), Ok(AppState::Degraded));
        assert_eq!(sm.transition(AppState::Ready), Ok(AppState::Ready));
        assert_eq!(
            sm.transition(AppState::ShuttingDown),
            Ok(AppState::ShuttingDown)
        );
        assert_eq!(sm.transition(AppState::Stopped), Ok(AppState::Stopped));
    }
}
