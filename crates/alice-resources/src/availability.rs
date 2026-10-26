//! Доступность (этапы 16–17): контроль состояния «доступности» интерфейса и
//! системного здоровья. Показатели считаются из наблюдаемых данных, а не
//! назначаются: каждое направление имеет источник и время последней проверки.

use std::time::{SystemTime, UNIX_EPOCH};

/// Направление доступности.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AvailabilityAspect {
    /// Интерфейс отвечает (IPC/UI).
    UiResponsive,
    /// Ядро живо.
    CoreAlive,
    /// Голосовая подсистема готова.
    Voice,
    /// Модель/LLM доступна.
    Model,
    /// Зрение (OCR/захват) доступно.
    Vision,
    /// Память/хранилище доступны.
    Memory,
    /// Сеть доступна (если требуется).
    Network,
}

impl AvailabilityAspect {
    /// Стабильное машинное имя направления (для IPC и журнала).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UiResponsive => "ui_responsive",
            Self::CoreAlive => "core_alive",
            Self::Voice => "voice",
            Self::Model => "model",
            Self::Vision => "vision",
            Self::Memory => "memory",
            Self::Network => "network",
        }
    }
}

/// Статус направления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvailabilityStatus {
    /// Всё работает.
    Ok,
    /// Частично/деградировало.
    Degraded,
    /// Недоступно (честный отказ).
    Unavailable,
}

/// Наблюдение по направлению.
#[derive(Debug, Clone)]
pub struct AvailabilitySample {
    /// Направление, к которому относится наблюдение.
    pub aspect: AvailabilityAspect,
    /// Состояние на момент наблюдения.
    pub status: AvailabilityStatus,
    /// Краткое пояснение (причина).
    pub note: String,
    /// Время наблюдения, мс от эпохи.
    pub at_ms: u64,
}

/// Монитор доступности.
#[derive(Debug, Clone, Default)]
pub struct AvailabilityMonitor {
    /// История наблюдений в порядке поступления.
    pub samples: Vec<AvailabilitySample>,
}

impl AvailabilityMonitor {
    /// Пустой монитор: наблюдений нет, всё считается недоступным.
    pub fn new() -> Self {
        Self::default()
    }

    /// Зафиксировать состояние направления.
    pub fn record(
        &mut self,
        aspect: AvailabilityAspect,
        status: AvailabilityStatus,
        note: impl Into<String>,
    ) {
        self.samples.push(AvailabilitySample {
            aspect,
            status,
            note: note.into(),
            at_ms: now_ms(),
        });
    }

    /// Актуальное состояние направления (последнее наблюдение).
    pub fn status(&self, aspect: AvailabilityAspect) -> AvailabilityStatus {
        self.samples
            .iter()
            .rev()
            .find(|s| s.aspect == aspect)
            .map(|s| s.status)
            .unwrap_or(AvailabilityStatus::Unavailable)
    }

    /// Все ли направления в статусе Ok.
    pub fn all_ok(&self) -> bool {
        let seen: Vec<AvailabilityAspect> = self.samples.iter().map(|s| s.aspect).collect();
        // Проверяем только те направления, про которые есть наблюдения.
        seen.iter()
            .all(|a| self.status(*a) == AvailabilityStatus::Ok)
    }

    /// Общий статус: Ok, если всё хорошо; Degraded, если есть лишь degraded;
    /// иначе Unavailable.
    pub fn overall(&self) -> AvailabilityStatus {
        let seen: std::collections::BTreeSet<AvailabilityAspect> =
            self.samples.iter().map(|s| s.aspect).collect();
        if seen.is_empty() {
            return AvailabilityStatus::Unavailable;
        }
        let mut has_degraded = false;
        for aspect in &seen {
            match self.status(*aspect) {
                AvailabilityStatus::Unavailable => return AvailabilityStatus::Unavailable,
                AvailabilityStatus::Degraded => has_degraded = true,
                AvailabilityStatus::Ok => {}
            }
        }
        if has_degraded {
            AvailabilityStatus::Degraded
        } else {
            AvailabilityStatus::Ok
        }
    }
}

/// Текущее время, мс от эпохи (`0`, если часы сбиты).
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_aspect_is_unavailable() {
        let m = AvailabilityMonitor::new();
        assert_eq!(m.overall(), AvailabilityStatus::Unavailable);
        assert_eq!(
            m.status(AvailabilityAspect::Voice),
            AvailabilityStatus::Unavailable
        );
    }

    #[test]
    fn recency_wins() {
        let mut m = AvailabilityMonitor::new();
        m.record(
            AvailabilityAspect::Voice,
            AvailabilityStatus::Degraded,
            "прогрев",
        );
        assert_eq!(
            m.status(AvailabilityAspect::Voice),
            AvailabilityStatus::Degraded
        );
        m.record(AvailabilityAspect::Voice, AvailabilityStatus::Ok, "готов");
        assert_eq!(m.status(AvailabilityAspect::Voice), AvailabilityStatus::Ok);
    }

    #[test]
    fn one_unavailable_poisons_overall() {
        let mut m = AvailabilityMonitor::new();
        m.record(AvailabilityAspect::CoreAlive, AvailabilityStatus::Ok, "");
        m.record(
            AvailabilityAspect::Network,
            AvailabilityStatus::Unavailable,
            "нет сети",
        );
        assert_eq!(m.overall(), AvailabilityStatus::Unavailable);
    }

    #[test]
    fn degraded_only_gives_degraded() {
        let mut m = AvailabilityMonitor::new();
        m.record(AvailabilityAspect::CoreAlive, AvailabilityStatus::Ok, "");
        m.record(
            AvailabilityAspect::Voice,
            AvailabilityStatus::Degraded,
            "голос греется",
        );
        assert_eq!(m.overall(), AvailabilityStatus::Degraded);
    }

    #[test]
    fn all_ok_gives_ok() {
        let mut m = AvailabilityMonitor::new();
        m.record(AvailabilityAspect::CoreAlive, AvailabilityStatus::Ok, "");
        m.record(AvailabilityAspect::Memory, AvailabilityStatus::Ok, "");
        assert_eq!(m.overall(), AvailabilityStatus::Ok);
        assert!(m.all_ok());
    }
}
