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

/// Журнал исходов срабатываний Guard для метрики ложных срабатываний.
///
/// Guard не решает сам, было ли срабатывание ложным: это делает человек/оператор
/// (`mark_false_positive`). Счётчики позволяют честно посчитать долю ложных
/// срабатываний и не смешивать её с вероятностью обнаружения «вредоносности».
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GuardLedger {
    /// Всего выдано детекций.
    pub total: u64,
    /// Подтверждено как срабатывание (не ложное).
    pub confirmed: u64,
    /// Отмечено как ложное срабатывание.
    pub false_positive: u64,
    /// Ещё не классифицировано оператором.
    pub pending: u64,
}

impl GuardLedger {
    /// Зафиксировать выданную детекцию.
    pub fn record_detection(&mut self) {
        self.total += 1;
        self.pending += 1;
    }

    /// Оператор подтвердил срабатывание (не ложное).
    pub fn confirm(&mut self) {
        if self.pending > 0 {
            self.pending -= 1;
            self.confirmed += 1;
        }
    }

    /// Оператор отметил срабатывание как ложное.
    pub fn mark_false_positive(&mut self) {
        if self.pending > 0 {
            self.pending -= 1;
            self.false_positive += 1;
        }
    }

    /// Доля ложных срабатываний среди классифицированных (0, если нет данных).
    pub fn false_positive_rate(&self) -> f64 {
        let classified = self.confirmed + self.false_positive;
        if classified == 0 {
            0.0
        } else {
            self.false_positive as f64 / classified as f64
        }
    }
}

/// Защитный контур: набор детекторов.
#[derive(Default)]
pub struct Guard {
    detectors: Vec<Box<dyn Detector>>,
    #[allow(dead_code)]
    ledger: GuardLedger,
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
            ledger: GuardLedger::default(),
        }
    }

    /// Текущий журнал срабатываний.
    pub fn ledger(&self) -> GuardLedger {
        self.ledger
    }

    /// Отметить последнее/очередное срабатывание как ложное.
    pub fn mark_false_positive(&mut self) {
        self.ledger.mark_false_positive();
    }

    /// Зафиксировать выданные детекции (без ранжирования по детекторам).
    pub fn record_detections(&mut self, count: usize) {
        for _ in 0..count {
            self.ledger.record_detection();
        }
    }

    /// Подтвердить срабатывание.
    pub fn confirm_detection(&mut self) {
        self.ledger.confirm();
    }

    /// Оценить наблюдение всеми детекторами.
    pub fn assess(&self, obs: &NormalizedObservation) -> Vec<Detection> {
        self.detectors
            .iter()
            .filter_map(|detector| detector.detect(obs))
            .collect()
    }

    /// Оценить наблюдение и зафиксировать число выданных детекций.
    pub fn assess_recorded(&mut self, obs: &NormalizedObservation) -> Vec<Detection> {
        let detections = self.assess(obs);
        for _ in &detections {
            self.ledger.record_detection();
        }
        detections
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

    #[test]
    fn ledger_tracks_false_positive_rate_honestly() {
        let mut ledger = GuardLedger::default();
        assert_eq!(ledger.false_positive_rate(), 0.0);
        ledger.record_detection();
        ledger.record_detection();
        ledger.record_detection();
        ledger.confirm();
        ledger.mark_false_positive();
        ledger.mark_false_positive();
        assert_eq!(ledger.total, 3);
        assert_eq!(ledger.pending, 0);
        assert_eq!(ledger.false_positive_rate(), 2.0 / 3.0);
    }

    #[test]
    fn guard_records_detections_and_opinions() {
        let mut guard = Guard::new();
        assert!(!guard
            .assess_recorded(&obs(
                r#"{"type":"app_error","time_ms":1700000000000,"source":"notepad","payload":"{\"repeats\":5}"}"#,
            ))
            .is_empty());
        assert_eq!(guard.ledger().total, 1);
        assert_eq!(guard.ledger().pending, 1);
        guard.mark_false_positive();
        assert_eq!(guard.ledger().pending, 0);
        assert_eq!(guard.ledger().false_positive, 1);
        assert_eq!(guard.ledger().false_positive_rate(), 1.0);
    }
}
