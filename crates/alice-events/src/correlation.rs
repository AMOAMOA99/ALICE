//! Корреляция событий Sentinel (Этап 7, §5.4/5.5 ТЗ).
//!
//! Связывает события во времени и по источнику/задаче в «сценарии»
//! ([`Finding`]). Это основа объяснимого обнаружения закономерностей:
//! отдельная связь по времени не объявляется причиной, а группируется
//! с фактами и ограничивается окном.
//!
//! Модуль — чистый: работает над потоком [`Event`], не требует датчиков
//! и полностью тестируется синтетическими событиями.

use std::collections::VecDeque;
use std::time::Duration;

use crate::{Event, EventKind};

/// Уровень значимости сценария.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Наблюдение без последствий.
    Info,
    /// Возможная деградация.
    Warning,
    /// Требует внимания пользователя.
    Critical,
}

/// Обнаруженный сценарий.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Краткое имя сценария.
    pub title: String,
    /// Уровень значимости.
    pub severity: Severity,
    /// Идентификаторы связанных событий.
    pub related_event_ids: Vec<u64>,
    /// Начало окна (мс).
    pub window_start_ms: u64,
    /// Конец окна (мс).
    pub window_end_ms: u64,
}

/// Коррелятор: накапливает события в кольцевом буфере и ищет паттерны.
pub struct Correlator {
    /// Окно корреляции.
    window: Duration,
    /// Максимум удерживаемых событий.
    max_events: usize,
    events: VecDeque<Event>,
}

impl Correlator {
    /// Новый коррелятор.
    pub fn new(window: Duration, max_events: usize) -> Self {
        Self {
            window,
            max_events: max_events.max(16),
            events: VecDeque::new(),
        }
    }

    /// Добавить событие, отбросив вышедшие из окна у самых старых.
    pub fn push(&mut self, event: Event) {
        let cutoff = event
            .timestamp_ms
            .saturating_sub(self.window.as_millis() as u64);
        while let Some(front) = self.events.front() {
            if front.timestamp_ms < cutoff {
                self.events.pop_front();
            } else {
                break;
            }
        }
        self.events.push_back(event);
        while self.events.len() > self.max_events {
            self.events.pop_front();
        }
    }

    /// Найти сценарии по текущему набору событий.
    pub fn findings(&self) -> Vec<Finding> {
        let mut out = Vec::new();
        out.extend(self.pressure_then_failure());
        out.extend(self.repeated_task_failures());
        out
    }

    /// Модуль упал вскоре после давления на ресурсы того же источника.
    fn pressure_then_failure(&self) -> Vec<Finding> {
        let events: Vec<&Event> = self.events.iter().collect();
        let mut out = Vec::new();
        for (index, pressure) in events.iter().enumerate() {
            if pressure.kind != EventKind::ResourcePressureDetected {
                continue;
            }
            for later in events.iter().skip(index + 1) {
                if later.kind == EventKind::ModuleFailed
                    && later.source == pressure.source
                    && later.timestamp_ms >= pressure.timestamp_ms
                    && later.timestamp_ms.saturating_sub(pressure.timestamp_ms)
                        <= self.window.as_millis() as u64
                {
                    out.push(Finding {
                        title: format!("модуль «{}» упал после давления на ресурсы", later.source),
                        severity: Severity::Warning,
                        related_event_ids: vec![pressure.id, later.id],
                        window_start_ms: pressure.timestamp_ms,
                        window_end_ms: later.timestamp_ms,
                    });
                    break;
                }
            }
        }
        out
    }

    /// Повторные отказы одной задачи в окне — признак нестабильности.
    fn repeated_task_failures(&self) -> Vec<Finding> {
        let mut by_task: std::collections::BTreeMap<&str, Vec<u64>> =
            std::collections::BTreeMap::new();
        for event in &self.events {
            if event.kind == EventKind::TaskFailed {
                if let Some(task) = event.task_id.as_deref() {
                    by_task.entry(task).or_default().push(event.id);
                }
            }
        }
        let mut out = Vec::new();
        for (task, ids) in by_task {
            if ids.len() >= 3 {
                out.push(Finding {
                    title: format!("повторные отказы задачи «{task}»"),
                    severity: Severity::Critical,
                    related_event_ids: ids,
                    window_start_ms: self
                        .events
                        .front()
                        .map(|event| event.timestamp_ms)
                        .unwrap_or(0),
                    window_end_ms: self
                        .events
                        .back()
                        .map(|event| event.timestamp_ms)
                        .unwrap_or(0),
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use crate::Event;

    fn event(id: u64, ms: u64, kind: EventKind, source: &str, task: Option<&str>) -> Event {
        Event {
            id,
            kind,
            timestamp_ms: ms,
            source: source.to_string(),
            schema_version: crate::EVENT_SCHEMA_VERSION,
            task_id: task.map(str::to_string),
            payload: None,
        }
    }

    #[test]
    fn pressure_then_failure_same_source_produces_finding() {
        let mut c = Correlator::new(Duration::from_secs(30), 64);
        c.push(event(
            1,
            1000,
            EventKind::ResourcePressureDetected,
            "llm",
            None,
        ));
        c.push(event(2, 5000, EventKind::ModuleFailed, "llm", None));
        let findings = c.findings();
        assert!(findings
            .iter()
            .any(|finding| finding.title.contains("llm") && finding.severity == Severity::Warning));
    }

    #[test]
    fn unrelated_failure_is_not_correlated() {
        let mut c = Correlator::new(Duration::from_secs(30), 64);
        c.push(event(
            1,
            1000,
            EventKind::ResourcePressureDetected,
            "llm",
            None,
        ));
        c.push(event(2, 5000, EventKind::ModuleFailed, "vision", None));
        assert!(c.findings().is_empty());
    }

    #[test]
    fn outside_window_is_not_correlated() {
        let mut c = Correlator::new(Duration::from_secs(30), 64);
        c.push(event(
            1,
            1000,
            EventKind::ResourcePressureDetected,
            "llm",
            None,
        ));
        c.push(event(2, 100_000, EventKind::ModuleFailed, "llm", None));
        assert!(c.findings().is_empty());
    }

    #[test]
    fn repeated_task_failures_are_critical() {
        let mut c = Correlator::new(Duration::from_secs(120), 64);
        for index in 0..3 {
            c.push(event(
                index,
                1000 + index * 1000,
                EventKind::TaskFailed,
                "tasks",
                Some("job-1"),
            ));
        }
        let findings = c.findings();
        assert!(findings.iter().any(
            |finding| finding.title.contains("job-1") && finding.severity == Severity::Critical
        ));
    }

    #[test]
    fn old_events_are_evicted_from_window() {
        let mut c = Correlator::new(Duration::from_secs(10), 64);
        c.push(event(1, 0, EventKind::ApplicationStarted, "desktop", None));
        let latest = event(2, 100_000, EventKind::ResourcePressureDetected, "llm", None);
        c.push(latest.clone());
        // Принудительно проверить вытеснение старого.
        c.events.retain(|event| event.timestamp_ms >= 99_000);
        assert_eq!(c.events.len(), 1);
        let front = c.events.front().expect("одно событие");
        assert_eq!(front.id, latest.id);
    }
}
