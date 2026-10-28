//! Circuit Breaker (Шаг 7.4 спеки).
//!
//! При повторных ошибках временно прекращаются вызовы неисправного
//! компонента (Open), после ограниченной паузы разрешается пробная
//! проверка восстановления (Half-Open); успех закрывает цепь, новый
//! провал открывает её заново. Бесконечные повторные запросы исключены
//! структурой состояний: в Open вызовов не происходит вовсе, в
//! Half-Open — только одна проба за паузу.

use std::time::{Duration, Instant};

/// Три состояния автоматического выключателя.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakerState {
    /// Нормальная работа: вызовы идут.
    Closed,
    /// Разомкнут: вызовы прекращены до конца паузы.
    Open,
    /// Пробная проверка восстановления: максимум один пробный вызов.
    HalfOpen,
}

/// Circuit Breaker с внутренней механикой спеки.
pub struct CircuitBreaker {
    /// Имя компонента.
    pub component: String,
    /// Сколько ошибок подряд открывают цепь.
    failures_to_open: u32,
    /// Длительность паузы в Open.
    cool: Duration,
    state: BreakerState,
    consecutive_failures: u32,
    opened_at: Option<Instant>,
    /// Флаг «проба уже выдана в Half-Open» (запрет параллельных проб).
    probe_used: bool,
}

impl CircuitBreaker {
    /// Новый закрытый выключатель.
    pub fn new(component: &str, failures_to_open: u32, cool: Duration) -> Self {
        Self {
            component: component.to_string(),
            failures_to_open: failures_to_open.max(1),
            cool,
            state: BreakerState::Closed,
            consecutive_failures: 0,
            opened_at: None,
            probe_used: false,
        }
    }

    /// Текущее состояние.
    pub fn state(&self) -> BreakerState {
        // Ленивый переход Open → Half-Open по истечении паузы.
        if self.state == BreakerState::Open {
            if let Some(at) = self.opened_at {
                if at.elapsed() >= self.cool {
                    return BreakerState::HalfOpen;
                }
            }
        }
        self.state
    }

    /// Разрешён ли вызов компонента прямо сейчас (и это не вторая проба).
    pub fn allow_call(&mut self) -> bool {
        match self.state() {
            BreakerState::Closed => true,
            BreakerState::Open => false,
            BreakerState::HalfOpen => {
                if self.probe_used {
                    false
                } else {
                    self.probe_used = true;
                    true
                }
            }
        }
    }

    /// Регистрация результата попытки.
    pub fn record_failure(&mut self) {
        self.consecutive_failures += 1;
        match self.state {
            BreakerState::Closed => {
                if self.consecutive_failures >= self.failures_to_open {
                    self.state = BreakerState::Open;
                    self.opened_at = Some(Instant::now());
                    self.probe_used = false;
                }
            }
            // Провал пробы: разом снова размыкаем цепь.
            BreakerState::HalfOpen | BreakerState::Open => {
                self.state = BreakerState::Open;
                self.opened_at = Some(Instant::now());
                self.probe_used = false;
            }
        }
    }

    /// Регистрация успеха (в Closed обнуляет счётчик; в Half-Open — закрывает).
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.probe_used = false;
        self.state = BreakerState::Closed;
        self.opened_at = None;
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    fn breaker() -> CircuitBreaker {
        CircuitBreaker::new("model", 3, Duration::from_millis(50))
    }

    #[test]
    fn opens_only_after_repeated_failures() {
        let mut b = breaker();
        b.record_failure();
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Closed, "до лимита вызовы идут");
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
        assert!(!b.allow_call(), "в Open вызовы прекращены");
    }

    #[test]
    fn half_open_allows_single_probe_only() {
        let mut b = CircuitBreaker::new("model", 1, Duration::from_millis(1));
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(b.state(), BreakerState::HalfOpen);
        // Первая проба разрешена, вторая — нет (бесконечные повторы исключены).
        assert!(b.allow_call());
        assert!(!b.allow_call());
    }

    #[test]
    fn failed_probe_reopens() {
        let mut b = CircuitBreaker::new("model", 1, Duration::from_millis(1));
        b.record_failure();
        std::thread::sleep(Duration::from_millis(5));
        assert!(b.allow_call());
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open, "провал пробы размыкает цепь");
        assert!(!b.allow_call());
    }

    #[test]
    fn successful_probe_closes_and_resets_streak() {
        let mut b = CircuitBreaker::new("model", 1, Duration::from_millis(1));
        b.record_failure();
        std::thread::sleep(Duration::from_millis(5));
        assert!(b.allow_call());
        b.record_success();
        assert_eq!(b.state(), BreakerState::Closed);
        assert!(b.allow_call());
        // Счётчик обнулён успешно: нужен снова полный лимит отказов.
        // (порог 1 → один новый отказ снова открывает — как и положено)
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
        // Проверим сброс серии на пороге 3.
        let mut b = CircuitBreaker::new("model", 3, Duration::from_millis(1));
        b.record_failure();
        b.record_success();
        b.record_failure();
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Closed, "серия прервана успехом");
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
    }

    #[test]
    fn success_in_closed_resets_streak() {
        let mut b = breaker();
        b.record_failure();
        b.record_failure();
        b.record_success();
        b.record_failure();
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Closed, "серия прервана успехом");
        b.record_failure();
        assert_eq!(b.state(), BreakerState::Open);
    }
}
