//! Единый журнал аудита (Шаг 5.5 спеки).
//!
//! Каждый вызов инструмента фиксирует: инициатора, инструмент, время,
//! результат, наличие подтверждения и причину отказа.
//! Санитизация: значения аргументов (пути с именами, содержимым секретов)
//! в журнал НЕ попадают — только описания действий и счётчики. Секретные
//! значения, обнаруженные по имени ключа, маскируются целиком.

use std::fmt;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use alice_core::result::OperationStatus;

/// Ключи аргументов, чьи значения никогда не попадают в журнал целиком
/// (маскируются как «<секрет: имя>»).
const SECRET_KEYS: [&str; 6] = [
    "api_key",
    "token",
    "password",
    "secret",
    "authorization",
    "credentials",
];

/// Радиус кольца журнала: старые записи вытесняются.
const AUDIT_CAPACITY: usize = 512;

/// Запись аудита одного вызова инструмента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRecord {
    /// Момент записи (Unix, миллисекунды).
    pub at_millis: u64,
    /// Инициатор (источник задачи/интерфейс).
    pub initiator: String,
    /// Имя инструмента.
    pub tool: String,
    /// Версия реализации инструмента.
    pub tool_version: u32,
    /// Описание действия без значений аргументов (санитизировано).
    pub action: String,
    /// Итоговый статус Result-модели.
    pub status: OperationStatus,
    /// Было ли пользовательское подтверждение (при Medium/High риске).
    pub user_confirmed: bool,
    /// Причина отказа или особого исхода (без секретов).
    pub reason: Option<String>,
}

impl fmt::Display for AuditRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "at={} initiator='{}' tool='{}' v{} status={} confirmed={} action='{}'{}",
            self.at_millis,
            self.initiator,
            self.tool,
            self.tool_version,
            self.status,
            self.user_confirmed,
            self.action,
            self.reason
                .as_ref()
                .map(|r| format!(" reason='{r}'"))
                .unwrap_or_default()
        )
    }
}

/// Санитизация: маскирует значения по имени ключа.
pub fn sanitize_arg(key: &str) -> String {
    if SECRET_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
        format!("<секрет:{key}>")
    } else {
        key.to_string()
    }
}

/// Приводит произвольный текст к безопасной для журнала форме:
/// отбрасывает содержимое после первого「=» внутри пар «ключ=значение»
/// для ключей-секретов. Используется для действий, а не для аргументов.
pub fn sanitize_text(text: &str) -> String {
    text.lines()
        .map(|line| {
            if let Some(eq) = line.find('=') {
                let key = line[..eq].trim();
                if SECRET_KEYS.contains(&key.to_ascii_lowercase().as_str()) {
                    return format!("{key}=<секрет>");
                }
            }
            line.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Кольцевой журнал аудита.
#[derive(Default)]
pub struct AuditLog {
    records: Mutex<Vec<AuditRecord>>,
    /// Число всех записей (включая вытесненные).
    total: std::sync::atomic::AtomicU64,
}

impl AuditLog {
    /// Пустой журнал.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<AuditRecord>> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Фиксация записи. Возвращает место записи в общем счётчике.
    pub fn record(&self, record: AuditRecord) -> u64 {
        let seq = self
            .total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut guard = self.lock();
        if guard.len() >= AUDIT_CAPACITY {
            guard.remove(0);
        }
        guard.push(record);
        seq
    }

    /// Последние `n` записей (от свежих к старым).
    pub fn recent(&self, n: usize) -> Vec<AuditRecord> {
        let guard = self.lock();
        guard.iter().rev().take(n).cloned().collect()
    }

    /// Число записей в кольце.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Пуст ли журнал.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Общее число зафиксированных вызовов (включая вытесненные).
    pub fn total_recorded(&self) -> u64 {
        self.total.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl fmt::Display for AuditLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "аудит: {} записей в кольце", self.len())
    }
}

/// Текущее время в миллисекундах Unix (для записей).
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    fn rec(tool: &str, status: OperationStatus) -> AuditRecord {
        AuditRecord {
            at_millis: now_millis(),
            initiator: "cli".to_string(),
            tool: tool.to_string(),
            tool_version: 1,
            action: "описано действие".to_string(),
            status,
            user_confirmed: true,
            reason: None,
        }
    }

    #[test]
    fn records_are_appended_and_counted() {
        let log = AuditLog::new();
        log.record(rec("note.create", OperationStatus::Ok));
        log.record(rec("time.get", OperationStatus::Ok));
        log.record(rec("volume.set", OperationStatus::Unavailable));
        assert_eq!(log.len(), 3);
        assert_eq!(log.total_recorded(), 3);
        let recent = log.recent(2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].tool, "volume.set"); // свежие первыми
    }

    #[test]
    fn ring_drops_oldest_beyond_capacity() {
        let log = AuditLog::new();
        for i in 0..(AUDIT_CAPACITY + 10) {
            log.record(rec(&format!("tool-{i}"), OperationStatus::Ok));
        }
        assert_eq!(log.len(), AUDIT_CAPACITY);
        assert_eq!(log.total_recorded(), (AUDIT_CAPACITY + 10) as u64);
        // Самая свежая — последняя вставленная; вытеснены старые.
        assert!(log.recent(1)[0].tool.starts_with("tool-52"));
    }

    #[test]
    fn secrets_are_masked_by_key_name() {
        assert_eq!(sanitize_arg("api_key"), "<секрет:api_key>");
        assert_eq!(sanitize_arg("path"), "path");
        assert_eq!(
            sanitize_text("api_key=supersecret\npath=x"),
            "api_key=<секрет>\npath=x"
        );
    }

    #[test]
    fn display_does_not_leak_values_when_reason_masked() {
        let mut r = rec("note.create", OperationStatus::Fail);
        r.reason = Some(sanitize_text("password=hunter2 fourth line"));
        let display = r.to_string();
        assert!(!display.contains("hunter2"));
        assert!(display.contains("<секрет>"));
    }
}
