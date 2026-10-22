//! Восстановление после отключения микрофона (Шаг 12.4).
//!
//! Если устройство захвата пропало (например, микрофон отключён), сессия не
//! должна молча «успешно» завершаться. Модуль описывает политику повторов и
//! честного отказа: ограниченное число попыток переоткрытия с задержкой,
//! затем явный вердикт «устройство недоступно» с причиной.

use std::time::Duration;

/// Решение политики восстановления после сбоя микрофона.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MicRecovery {
    /// Попробовать переоткрыть устройство через `delay`.
    Retry {
        /// Номер попытки (1-индексированно).
        attempt: u32,
        /// Задержка перед следующей попыткой.
        delay: Duration,
    },
    /// Отказаться от дальнейших попыток: устройство осталось недоступным.
    GiveUp {
        /// Причина отказа.
        reason: String,
    },
}

/// Конфигурация восстановления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MicRecoveryConfig {
    /// Максимальное число попыток переоткрытия.
    pub max_attempts: u32,
    /// Базовая задержка между попытками.
    pub base_delay: Duration,
}

impl Default for MicRecoveryConfig {
    fn default() -> Self {
        Self {
            max_attempts: 3,
            base_delay: Duration::from_millis(200),
        }
    }
}

impl MicRecoveryConfig {
    /// Следующее решение после сбоя на попытке номер `attempt` (1-индексированно).
    ///
    /// `attempt` — сколько раз устройство уже пытались переоткрыть. Если оно
    /// меньше `max_attempts` — `Retry`; иначе — `GiveUp`.
    pub fn decide(&self, attempt: u32, reason: impl Into<String>) -> MicRecovery {
        if attempt < self.max_attempts {
            let delay = self.base_delay.saturating_mul(attempt);
            MicRecovery::Retry { attempt, delay }
        } else {
            MicRecovery::GiveUp {
                reason: reason.into(),
            }
        }
    }
}

/// Статистика попыток восстановления.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MicRecoveryStats {
    /// Сколько раз устройство переоткрыто успешно.
    pub recovered: u32,
    /// Сколько раз восстановление провалилось (дано `GiveUp`).
    pub gave_up: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_up_to_limit_then_gives_up() {
        let config = MicRecoveryConfig::default();
        assert_eq!(
            config.decide(1, "устройство пропало"),
            MicRecovery::Retry {
                attempt: 1,
                delay: Duration::from_millis(200)
            }
        );
        assert!(matches!(
            config.decide(2, "устройство пропало"),
            MicRecovery::Retry { .. }
        ));
        assert!(matches!(
            config.decide(3, "устройство пропало"),
            MicRecovery::GiveUp { .. }
        ));
    }

    #[test]
    fn give_up_carries_the_reason() {
        let config = MicRecoveryConfig {
            max_attempts: 1,
            ..MicRecoveryConfig::default()
        };
        let verdict = config.decide(1, "микрофон отключён");
        match verdict {
            MicRecovery::GiveUp { reason } => assert!(reason.contains("отключён")),
            other => panic!("ожидался GiveUp, получено {other:?}"),
        }
    }

    #[test]
    fn zero_attempts_means_immediate_give_up() {
        let config = MicRecoveryConfig {
            max_attempts: 0,
            ..MicRecoveryConfig::default()
        };
        assert!(matches!(
            config.decide(0, "не настроено"),
            MicRecovery::GiveUp { .. }
        ));
        let stats = MicRecoveryStats::default();
        assert_eq!(stats.recovered, 0);
        assert_eq!(stats.gave_up, 0);
    }
}
