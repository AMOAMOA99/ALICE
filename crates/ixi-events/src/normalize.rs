//! Нормализация системных наблюдений в единую схему (Этап 7, §5.4).
//!
//! Разные источники (телеметрия, процессы, службы, журналы) отдают сырые
//! строки/JSON. [`normalize`] приводит их к канонической записи
//! [`NormalizedObservation`]: разбирает тип по словарю, валидирует время и
//! источник, отделяет полезную нагрузку.
//!
//! Нормализатор не «выдумывает» данные: неизвестный тип или отсутствие
//! обязательных полей — ошибка, а не молчаливая подмена.

use serde::{Deserialize, Serialize};

/// Канонические типы системных событий Sentinel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemEventKind {
    /// Процесс запущен.
    ProcessStarted,
    /// Процесс завершён.
    ProcessStopped,
    /// Изменилась служба/автозагрузка.
    ServiceChanged,
    /// Ошибка драйвера/ОС.
    DriverError,
    /// Обнаружено давление на ресурсы.
    ResourcePressure,
    /// Повторяющаяся ошибка приложения.
    AppError,
}

impl SystemEventKind {
    /// Имя в snake_case.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProcessStarted => "process_started",
            Self::ProcessStopped => "process_stopped",
            Self::ServiceChanged => "service_changed",
            Self::DriverError => "driver_error",
            Self::ResourcePressure => "resource_pressure",
            Self::AppError => "app_error",
        }
    }
}

/// Словарь: синонимы/сырые строки → канонический тип.
fn lookup_kind(raw: &str) -> Option<SystemEventKind> {
    let raw = raw.trim().to_ascii_lowercase();
    match raw.as_str() {
        "process_start" | "process.started" | "process_started" | "proc.start" => {
            Some(SystemEventKind::ProcessStarted)
        }
        "process_stop" | "process.stopped" | "process_stopped" | "proc.stop" => {
            Some(SystemEventKind::ProcessStopped)
        }
        "service_changed" | "service.changed" | "autostart_changed" => {
            Some(SystemEventKind::ServiceChanged)
        }
        "driver_error" | "driver.error" | "os_error" => Some(SystemEventKind::DriverError),
        "resource_pressure" | "resource.pressure" | "pressure" => {
            Some(SystemEventKind::ResourcePressure)
        }
        "app_error" | "application.error" | "error.repeated" => Some(SystemEventKind::AppError),
        _ => None,
    }
}

/// Нормализованное наблюдение.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedObservation {
    /// Unix-мс.
    pub time_ms: u64,
    /// Источник.
    pub source: String,
    /// Тип.
    pub kind: SystemEventKind,
    /// Идентификатор задачи (опционально).
    pub task_id: Option<String>,
    /// Полезная нагрузка (JSON, опционально).
    pub payload: Option<String>,
}

/// Ошибка нормализации.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NormalizeError {
    /// Неверный JSON.
    #[error("неверный JSON: {0}")]
    BadJson(String),
    /// Неизвестный тип события.
    #[error("неизвестный тип события: {0}")]
    UnknownKind(String),
    /// Отсутствуют обязательные поля.
    #[error("отсутствует обязательное поле: {0}")]
    MissingField(&'static str),
    /// Непредвиденный тип поля.
    #[error("поле {0} имеет неверный тип")]
    BadField(&'static str),
}

/// Сырое наблюдение на входе.
#[derive(Debug, Clone, Deserialize)]
struct RawObservation {
    #[serde(rename = "type")]
    kind: Option<serde_json::Value>,
    time_ms: Option<serde_json::Value>,
    source: Option<String>,
    task_id: Option<String>,
    #[serde(default)]
    payload: Option<String>,
}

/// Нормализовать JSON-строку в каноническое наблюдение.
pub fn normalize(input: &str) -> Result<NormalizedObservation, NormalizeError> {
    let raw: RawObservation =
        serde_json::from_str(input).map_err(|e| NormalizeError::BadJson(e.to_string()))?;

    let kind_value = raw.kind.ok_or(NormalizeError::MissingField("type"))?;
    let kind = kind_value
        .as_str()
        .ok_or(NormalizeError::BadField("type"))?;
    let kind = lookup_kind(kind).ok_or_else(|| NormalizeError::UnknownKind(kind.to_string()))?;

    let time_ms = match raw.time_ms {
        Some(serde_json::Value::Number(n)) => {
            n.as_u64().ok_or(NormalizeError::BadField("time_ms"))?
        }
        Some(_) => return Err(NormalizeError::BadField("time_ms")),
        None => return Err(NormalizeError::MissingField("time_ms")),
    };

    let source = raw
        .source
        .filter(|s| !s.trim().is_empty())
        .ok_or(NormalizeError::MissingField("source"))?;

    Ok(NormalizedObservation {
        time_ms,
        source,
        kind,
        task_id: raw.task_id.filter(|t| !t.trim().is_empty()),
        payload: raw.payload,
    })
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    #[test]
    fn normalizes_known_kind() {
        let obs =
            normalize(r#"{"type":"process_started","time_ms":1700000000000,"source":"win32"}"#)
                .unwrap();
        assert_eq!(obs.kind, SystemEventKind::ProcessStarted);
        assert_eq!(obs.time_ms, 1_700_000_000_000);
        assert_eq!(obs.source, "win32");
        assert!(obs.task_id.is_none());
    }

    #[test]
    fn normalizes_synonym_and_payload() {
        let obs = normalize(
            r#"{"type":"service.changed","time_ms":1700000001000,"source":"scm","task_id":"jobs","payload":"{\"svc\":\"x\"}"}"#,
        )
        .unwrap();
        assert_eq!(obs.kind, SystemEventKind::ServiceChanged);
        assert_eq!(obs.task_id.as_deref(), Some("jobs"));
        assert!(obs.payload.is_some());
    }

    #[test]
    fn rejects_unknown_kind() {
        let error = normalize(r#"{"type":"mystery","time_ms":1,"source":"a"}"#).unwrap_err();
        assert!(matches!(error, NormalizeError::UnknownKind(_)));
    }

    #[test]
    fn rejects_missing_time_and_source() {
        assert!(matches!(
            normalize(r#"{"type":"process_started","source":"a"}"#),
            Err(NormalizeError::MissingField("time_ms"))
        ));
        assert!(matches!(
            normalize(r#"{"type":"process_started","time_ms":1}"#),
            Err(NormalizeError::MissingField("source"))
        ));
    }

    #[test]
    fn rejects_bad_json_and_bad_type() {
        assert!(matches!(
            normalize("not json"),
            Err(NormalizeError::BadJson(_))
        ));
        assert!(matches!(
            normalize(r#"{"type":42,"time_ms":1,"source":"a"}"#),
            Err(NormalizeError::BadField("type"))
        ));
    }
}
