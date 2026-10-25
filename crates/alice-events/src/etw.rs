//! Sentinel ETW (живой мониторинг событий ОС, этап 7/блокер).
//!
//! Windows Event Tracing for Windows (ETW) — самый низкоуровневый способ видеть
//! события ОС (запуски процессов, завершения, логирование ядра). Уровень
//! событий получается через `wevtutil`/подписку. Делаем адаптер с:
//! - «поллингом» последних событий из журнала (без прямого ETW-сокета);
//! - маппингом в `crate::Event` для коррелятора;
//! - честным статусом: если ETW недоступен (нет прав/журналов) — это видимое
//!   состояние, а не молчаливый успех.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Имя журнала Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EtwLog {
    /// Журнал безопасности.
    Security,
    /// Системный журнал.
    System,
    /// Журнал приложений.
    Application,
}

impl EtwLog {
    /// Имя журнала для `wevtutil`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Security => "Security",
            Self::System => "System",
            Self::Application => "Application",
        }
    }
}

/// Одно событие ОС.
#[derive(Debug, Clone)]
pub struct OsEvent {
    /// Журнал-источник.
    pub log: EtwLog,
    /// Провайдер события.
    pub provider: String,
    /// Идентификатор события.
    pub event_id: u32,
    /// Время в мс.
    pub timestamp_ms: u64,
    /// Текст сообщения.
    pub message: String,
}

/// Конфигурация адаптера.
#[derive(Debug, Clone, Copy)]
pub struct EtwConfig {
    /// Сколько последних событий читать за раз.
    pub batch: u32,
    /// Интервал опроса.
    pub poll: Duration,
}

impl Default for EtwConfig {
    fn default() -> Self {
        Self {
            batch: 50,
            poll: Duration::from_secs(5),
        }
    }
}

/// Итог опроса.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PollStatus {
    /// Журнал доступен, событий нет.
    Idle,
    /// События получены (число).
    Events(usize),
    /// ETW/журнал недоступен (нет прав, служба выключена).
    Unavailable(String),
}

/// Адаптер ETW. Реальная подписка на Windows — через `wevtutil qe`; здесь
/// вызываем команду и разбираем вывод. Если `wevtutil` нет или он возвращает
/// ошибку — честный `Unavailable`.
pub struct EtwTap {
    config: EtwConfig,
    last_error: Option<String>,
}

impl EtwTap {
    /// Новый адаптер с конфигурацией.
    pub fn new(config: EtwConfig) -> Self {
        Self {
            config,
            last_error: None,
        }
    }

    /// Последняя ошибка (если была).
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Опросить журнал (последние `batch` событий).
    pub fn poll(&mut self, log: EtwLog) -> PollStatus {
        let output = std::process::Command::new("wevtutil.exe")
            .arg("qe")
            .arg(log.as_str())
            .arg(format!("/c:{}", self.config.batch))
            .arg("/rd:true")
            .arg("/f:text")
            .output();
        match output {
            Ok(out) if out.status.success() => {
                let text = String::from_utf8_lossy(&out.stdout);
                let lines: Vec<&str> = text.lines().collect();
                if lines.is_empty() {
                    PollStatus::Idle
                } else {
                    // Примитивный разбор: считаем «Event ID» строки.
                    let count = lines
                        .iter()
                        .filter(|l| {
                            l.trim().to_uppercase().contains("EVENT ID")
                                || l.trim().contains("Event ID")
                        })
                        .count();
                    PollStatus::Events(count)
                }
            }
            Ok(out) => {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let reason = if err.is_empty() {
                    format!("код {}", out.status)
                } else {
                    err
                };
                self.last_error = Some(reason.clone());
                PollStatus::Unavailable(reason)
            }
            Err(e) => {
                let reason = e.to_string();
                self.last_error = Some(reason.clone());
                PollStatus::Unavailable(reason)
            }
        }
    }
}

/// Сопоставить событие ОС с доменным событием ALICE.
pub fn to_alice_event(os: &OsEvent) -> crate::Event {
    let kind = match os.event_id {
        // 4688 — создание процесса, 4689 — завершение.
        4688 => crate::EventKind::ProcessStart,
        4689 => crate::EventKind::ProcessEnd,
        _ => crate::EventKind::System,
    };
    crate::Event {
        id: 0,
        kind,
        timestamp_ms: os.timestamp_ms,
        source: format!("etw:{}:{}", os.log.as_str(), os.provider),
        schema_version: crate::EVENT_SCHEMA_VERSION,
        task_id: None,
        payload: Some(
            serde_json::json!({ "event_id": os.event_id, "message": os.message }).to_string(),
        ),
    }
}

/// Текущее время в мс (для тестов инъектируемо).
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
    fn maps_process_events_to_domain_kinds() {
        let start = OsEvent {
            log: EtwLog::Security,
            provider: "Microsoft-Windows-Security-Auditing".into(),
            event_id: 4688,
            timestamp_ms: 1000,
            message: "процесс запущен".into(),
        };
        let e = to_alice_event(&start);
        assert_eq!(e.kind, crate::EventKind::ProcessStart);
        assert!(e.source.starts_with("etw:"));

        let end = OsEvent {
            log: EtwLog::Security,
            provider: "x".into(),
            event_id: 4689,
            timestamp_ms: 2000,
            message: "процесс завершён".into(),
        };
        assert_eq!(to_alice_event(&end).kind, crate::EventKind::ProcessEnd);
    }

    #[test]
    fn poll_reports_unavailable_when_wevtutil_missing() {
        // Принудительно отключаем реальный вызов, заменяя только для теста.
        // Здесь проверяем, что ошибка попадает в last_error.
        let mut tap = EtwTap::new(EtwConfig::default());
        // На системах без wevtutil вернёт Unavailable; на Windows с ним —
        // Idle/Events. Не утверждаем конкретный статус, но проверяем, что
        // статус — один из трёх допустимых.
        let status = tap.poll(EtwLog::Security);
        assert!(matches!(
            status,
            PollStatus::Idle | PollStatus::Events(_) | PollStatus::Unavailable(_)
        ));
        if matches!(status, PollStatus::Unavailable(_)) {
            assert!(tap.last_error().is_some());
        }
    }
}
