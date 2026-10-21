//! Защитный контур Sentinel (Этап 7, §6 ТЗ).
//!
//! Детекторы преобразуют нормализованные наблюдения в оценку риска
//! [`Detection`]. Это **дополнение** к системным средствам защиты, а не
//! замена антивирусу. Ключевое правило ТЗ: не смешивать вероятность
//! обнаружения аномалии с вероятностью того, что объект вредоносный.
//! Поэтому `Detection` отделяет факты (`observed_facts`) от недостающих
//! сведений (`missing_info`) и никогда не объявляет уверенность 100%.

use crate::normalize::{NormalizedObservation, SystemEventKind};

/// Уровень риска.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RiskLevel {
    /// Наблюдение, требующее записи/уведомления.
    Info,
    /// Подозрение: нужна дополнительная диагностика.
    Suspicious,
    /// Высокий риск: требует внимания и подтверждения перед действием.
    High,
}

impl RiskLevel {
    /// Имя для журнала.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Suspicious => "suspicious",
            Self::High => "high",
        }
    }
}

/// Обнаружение и оценка риска.
#[derive(Debug, Clone, PartialEq)]
pub struct Detection {
    /// Краткое имя.
    pub title: String,
    /// Уровень риска.
    pub risk: RiskLevel,
    /// Уверенность в обнаружении аномалии 0..=1 (не «вредоносности»).
    pub confidence: f32,
    /// Основание оценки (человекочитаемое).
    pub explanation: String,
    /// Наблюдаемые факты.
    pub observed_facts: Vec<String>,
    /// Чего не хватает для уверенного вывода.
    pub missing_info: Vec<String>,
}

/// Правило-детектор.
trait Detector: Send + Sync {
    fn detect(&self, obs: &NormalizedObservation) -> Option<Detection>;
}

/// Повторяющаяся ошибка приложения.
struct RepeatedAppError;

impl Detector for RepeatedAppError {
    fn detect(&self, obs: &NormalizedObservation) -> Option<Detection> {
        if obs.kind != SystemEventKind::AppError {
            return None;
        }
        let repeats = obs
            .payload
            .as_deref()
            .and_then(|payload| serde_json::from_str::<serde_json::Value>(payload).ok())
            .and_then(|value| value.get("repeats").and_then(serde_json::Value::as_u64))
            .unwrap_or(0);
        Some(Detection {
            title: format!("повторяющаяся ошибка приложения «{}»", obs.source),
            risk: if repeats >= 3 {
                RiskLevel::Suspicious
            } else {
                RiskLevel::Info
            },
            confidence: 0.6,
            explanation: "несколько ошибок одного источника за короткое время".to_string(),
            observed_facts: vec![
                format!("источник: {}", obs.source),
                format!("повторов: {repeats}"),
            ],
            missing_info: vec!["журнал приложения для уточнения причины".to_string()],
        })
    }
}

/// Изменение службы/автозагрузки.
struct ServiceChanged;

impl Detector for ServiceChanged {
    fn detect(&self, obs: &NormalizedObservation) -> Option<Detection> {
        if obs.kind != SystemEventKind::ServiceChanged {
            return None;
        }
        Some(Detection {
            title: format!("изменена служба/автозагрузка: {}", obs.source),
            risk: RiskLevel::Info,
            confidence: 0.5,
            explanation: "изменение служб/автозагрузки — событие для записи; \
                         вредоносность не утверждается"
                .to_string(),
            observed_facts: vec![format!("служба: {}", obs.source)],
            missing_info: vec!["происхождение изменения (пользователь/приложение)".to_string()],
        })
    }
}

/// Ошибка драйвера/ОС.
struct DriverError;

impl Detector for DriverError {
    fn detect(&self, obs: &NormalizedObservation) -> Option<Detection> {
        if obs.kind != SystemEventKind::DriverError {
            return None;
        }
        Some(Detection {
            title: format!("ошибка драйвера/ОС: {}", obs.source),
            risk: RiskLevel::Info,
            confidence: 0.4,
            explanation: "системная ошибка — повод для диагностики, не вывод о вредоносности"
                .to_string(),
            observed_facts: vec![format!("источник: {}", obs.source)],
            missing_info: vec!["связанные события во времени".to_string()],
        })
    }
}

/// Защитный контур: набор детекторов.
#[derive(Default)]
pub struct Guard {
    detectors: Vec<Box<dyn Detector>>,
}

impl Guard {
    /// Новый контур со стандартными детекторами.
    pub fn new() -> Self {
        Self {
            detectors: vec![
                Box::new(RepeatedAppError),
                Box::new(ServiceChanged),
                Box::new(DriverError),
            ],
        }
    }

    /// Оценить наблюдение всеми детекторами.
    pub fn assess(&self, obs: &NormalizedObservation) -> Vec<Detection> {
        self.detectors
            .iter()
            .filter_map(|detector| detector.detect(obs))
            .collect()
    }

    /// Число детекторов.
    pub fn len(&self) -> usize {
        self.detectors.len()
    }

    /// Пуст ли контур.
    pub fn is_empty(&self) -> bool {
        self.detectors.is_empty()
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use crate::normalize::normalize;

    fn obs(json: &str) -> NormalizedObservation {
        normalize(json).expect("нормализация")
    }

    #[test]
    fn guard_default_has_three_detectors() {
        assert_eq!(Guard::new().len(), 3);
    }

    #[test]
    fn repeated_app_error_is_suspicious_with_repeats() {
        let guard = Guard::new();
        let detections = guard.assess(&obs(
            r#"{"type":"app_error","time_ms":1700000000000,"source":"notepad","payload":"{\"repeats\":5}"}"#,
        ));
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].risk, RiskLevel::Suspicious);
        assert!(detections[0].explanation.contains("несколько ошибок"));
        assert!(!detections[0].missing_info.is_empty());
    }

    #[test]
    fn service_change_is_info_not_threat() {
        let guard = Guard::new();
        let detections = guard.assess(&obs(
            r#"{"type":"service_changed","time_ms":1700000000000,"source":"scm"}"#,
        ));
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].risk, RiskLevel::Info);
        assert!(detections[0]
            .explanation
            .contains("вредоносность не утверждается"));
    }

    #[test]
    fn driver_error_is_diagnostics_not_verdict() {
        let guard = Guard::new();
        let detections = guard.assess(&obs(
            r#"{"type":"driver_error","time_ms":1700000000000,"source":"display"}"#,
        ));
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].risk, RiskLevel::Info);
    }

    #[test]
    fn unknown_kind_produces_no_detection() {
        let guard = Guard::new();
        assert!(guard
            .assess(&obs(
                r#"{"type":"process_started","time_ms":1700000000000,"source":"win32"}"#,
            ))
            .is_empty());
    }
}
