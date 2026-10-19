//! Состояния ядра и motion-правила (VE-2, VE-3).
//!
//! Состояние отображается только по реальным событиям: запрос к модели,
//! воспроизведение речи, выполнение действия, ошибка. В `Idle` движение
//! спокойное; в `Error`/`Warning` — заметное, но не агрессивное.

use std::time::{Duration, Instant};

/// Реальное состояние ALICE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreState {
    /// Ожидание.
    Idle,
    /// Слушает микрофон.
    Listening,
    /// Обрабатывает запрос.
    Thinking,
    /// Говорит.
    Speaking,
    /// Выполняет действие.
    #[allow(dead_code)]
    Executing,
    /// Успех (кратко).
    Success,
    /// Предупреждение.
    #[allow(dead_code)]
    Warning,
    /// Ошибка.
    Error,
    /// Пауза.
    #[allow(dead_code)]
    Paused,
}

impl CoreState {
    /// Подпись для интерфейса (используется боковой панелью и телеметрией).
    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Готова",
            Self::Listening => "Слушаю",
            Self::Thinking => "Думаю",
            Self::Speaking => "Говорю",
            Self::Executing => "Выполняю",
            Self::Success => "Готово",
            Self::Warning => "Внимание",
            Self::Error => "Ошибка",
            Self::Paused => "Пауза",
        }
    }

    /// Базовая скорость вращения колец.
    pub fn spin(self) -> f32 {
        match self {
            Self::Idle => 0.18,
            Self::Listening => 0.55,
            Self::Thinking => 0.90,
            Self::Speaking => 0.45,
            Self::Executing => 0.70,
            Self::Success => 1.20,
            Self::Warning => 0.35,
            Self::Error => 0.25,
            Self::Paused => 0.04,
        }
    }

    /// Амплитуда пульса.
    pub fn pulse(self) -> f32 {
        match self {
            Self::Idle => 0.03,
            Self::Listening => 0.10,
            Self::Thinking => 0.07,
            Self::Speaking => 0.12,
            Self::Executing => 0.08,
            Self::Success => 0.16,
            Self::Warning => 0.05,
            Self::Error => 0.04,
            Self::Paused => 0.0,
        }
    }

    /// Сколько держать «временное» состояние (Success/Error), затем Idle.
    pub fn transient(self) -> Option<Duration> {
        match self {
            Self::Success => Some(Duration::from_millis(1800)),
            Self::Error | Self::Warning => Some(Duration::from_millis(3000)),
            _ => None,
        }
    }
}

/// Графический профиль.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// Максимум эффектов.
    High,
    /// Рекомендуемый.
    Balanced,
    /// Минимум фоновой активности.
    Eco,
}

impl Quality {
    /// Подпись.
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "Качество",
            Self::Balanced => "Баланс",
            Self::Eco => "Экономия",
        }
    }

    /// Сегментов в кольце.
    pub fn ring_segments(self) -> usize {
        match self {
            Self::High => 96,
            Self::Balanced => 72,
            Self::Eco => 40,
        }
    }

    /// Число орбитальных частиц.
    pub fn particles(self) -> usize {
        match self {
            Self::High => 12,
            Self::Balanced => 8,
            Self::Eco => 0,
        }
    }

    /// Слоёв свечения.
    pub fn glow_layers(self) -> usize {
        match self {
            Self::High => 8,
            Self::Balanced => 5,
            Self::Eco => 0,
        }
    }

    /// Частота кадров анимации.
    pub fn frame_interval(self) -> Duration {
        match self {
            // Ядро анимируется на частоте монитора: при 33 мс заметна
            // «дёрганость», поэтому плавный профиль тоже идёт на 60 Гц.
            Self::High => Duration::from_millis(16),
            Self::Balanced => Duration::from_millis(16),
            Self::Eco => Duration::from_millis(120),
        }
    }

    /// Ключ для файла настроек (не зависит от языка интерфейса).
    pub fn key(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Balanced => "balanced",
            Self::Eco => "eco",
        }
    }

    /// Прочитать ключ из файла настроек.
    pub fn from_key(value: &str) -> Option<Self> {
        match value.trim() {
            "high" => Some(Self::High),
            "balanced" => Some(Self::Balanced),
            "eco" => Some(Self::Eco),
            _ => None,
        }
    }
}

/// Параметры движения.
#[derive(Clone, Debug)]
pub struct Motion {
    /// Анимация включена.
    pub animate: bool,
    /// Уменьшить движение (доступность).
    pub reduced: bool,
    /// Профиль.
    pub quality: Quality,
    /// Окно активно.
    pub focused: bool,
    /// Временное состояние.
    transient_until: Option<Instant>,
}

impl Motion {
    /// Новые параметры.
    pub fn new(quality: Quality) -> Self {
        Self {
            animate: true,
            reduced: false,
            quality,
            focused: true,
            transient_until: None,
        }
    }

    /// Нужно ли перерисовывать и с какой частотой.
    pub fn frame_interval(&self) -> Option<Duration> {
        if !self.animate || self.reduced || !self.focused {
            return None;
        }
        Some(self.quality.frame_interval())
    }

    /// Показать временное состояние.
    pub fn flash(&mut self, state: CoreState) {
        self.transient_until = state.transient().map(|duration| Instant::now() + duration);
    }

    /// Снять временное состояние, если истекло.
    pub fn settle(&mut self, current: CoreState) -> CoreState {
        let Some(until) = self.transient_until else {
            return current;
        };
        if Instant::now() >= until {
            self.transient_until = None;
            return CoreState::Idle;
        }
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_is_calmer_than_thinking() {
        assert!(CoreState::Idle.spin() < CoreState::Thinking.spin());
        assert!(CoreState::Idle.pulse() < CoreState::Thinking.pulse());
        assert!(CoreState::Paused.spin() < CoreState::Idle.spin());
    }

    #[test]
    fn eco_is_cheaper_than_quality() {
        assert!(Quality::Eco.ring_segments() < Quality::High.ring_segments());
        assert!(Quality::Eco.particles() < Quality::High.particles());
        assert!(Quality::Eco.glow_layers() < Quality::High.glow_layers());
        assert!(Quality::Eco.frame_interval() > Quality::High.frame_interval());
    }

    #[test]
    fn reduced_motion_and_unfocused_window_stop_animation() {
        let mut motion = Motion::new(Quality::Balanced);
        assert!(motion.frame_interval().is_some());
        motion.reduced = true;
        assert!(motion.frame_interval().is_none());
        motion.reduced = false;
        motion.focused = false;
        assert!(motion.frame_interval().is_none());
    }

    #[test]
    fn transient_state_returns_to_idle() {
        let mut motion = Motion::new(Quality::Balanced);
        motion.flash(CoreState::Success);
        assert_eq!(motion.settle(CoreState::Success), CoreState::Success);
        std::thread::sleep(Duration::from_millis(1900));
        assert_eq!(motion.settle(CoreState::Success), CoreState::Idle);
    }
}
