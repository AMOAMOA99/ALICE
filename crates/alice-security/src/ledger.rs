//! Журнал решений о разрешениях (Шаг 12.6.1.5, Этап 10 UI-центры).
//!
//! Фиксирует каждое решение [`PermissionPolicy`]: действие, класс риска, исход,
//! время и источник. Это данные для единой панели разрешений и истории действий:
//! UI читает журнал, а не угадывает. Журнал ограничен по ёмкости (кольцевой),
//! чтобы не расти бесконечно.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::Decision;
use crate::Provenance;
use crate::RiskClass;

/// Запись о решении по разрешению.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionDecisionRecord {
    /// Имя действия/инструмента.
    pub action: String,
    /// Класс риска.
    pub risk: RiskClass,
    /// Принятое решение.
    pub decision: Decision,
    /// Источник запроса (cli, runtime, ui, …).
    pub source: String,
    /// Происхождение инструкции, из которой выросло действие.
    ///
    /// Нужно, чтобы по журналу было видно: действие пришло из просьбы
    /// пользователя или из внешних данных (экран, страница, файл).
    pub provenance: Provenance,
    /// Время решения (мс Unix).
    pub at_ms: i64,
}

/// Вместимость журнала по умолчанию.
pub const DEFAULT_LEDGER_CAPACITY: usize = 512;

/// Журнал решений о разрешениях (кольцевой, ограниченный).
#[derive(Debug)]
pub struct PermissionLedger {
    records: Mutex<Vec<PermissionDecisionRecord>>,
    capacity: usize,
}

impl PermissionLedger {
    /// Новый журнал с заданной ёмкостью.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            records: Mutex::new(Vec::new()),
            capacity: capacity.max(1),
        }
    }

    /// Новый журнал с ёмкостью по умолчанию.
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_LEDGER_CAPACITY)
    }

    /// Записать решение.
    pub fn record(
        &self,
        action: impl Into<String>,
        risk: RiskClass,
        decision: Decision,
        source: impl Into<String>,
    ) {
        self.record_with_provenance(action, risk, decision, source, Provenance::Trusted);
    }

    /// Записать решение с происхождением инструкции.
    pub fn record_with_provenance(
        &self,
        action: impl Into<String>,
        risk: RiskClass,
        decision: Decision,
        source: impl Into<String>,
        provenance: Provenance,
    ) {
        let at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        if records.len() >= self.capacity {
            // Кольцевая замена: вытесняем самую старую запись.
            let drop = records.len() - self.capacity + 1;
            records.drain(..drop);
        }
        records.push(PermissionDecisionRecord {
            action: action.into(),
            risk,
            decision,
            source: source.into(),
            provenance,
            at_ms,
        });
    }

    /// Число записей.
    pub fn len(&self) -> usize {
        self.records.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Пуст ли журнал.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Копия записей (новейшие последние).
    pub fn records(&self) -> Vec<PermissionDecisionRecord> {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Последние `n` записей (новейшие в конце).
    pub fn recent(&self, n: usize) -> Vec<PermissionDecisionRecord> {
        let records = self.records();
        let skip = records.len().saturating_sub(n);
        records.into_iter().skip(skip).collect()
    }

    /// Очистить журнал.
    pub fn clear(&self) {
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

impl Default for PermissionLedger {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_kept_in_order_and_recent_truncates() {
        let ledger = PermissionLedger::with_capacity(4);
        for i in 0..6 {
            ledger.record(
                format!("action-{i}"),
                RiskClass::Safe,
                Decision::Allow,
                "test",
            );
        }
        assert_eq!(ledger.len(), 4);
        let recent = ledger.recent(2);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].action, "action-4");
        assert_eq!(recent[1].action, "action-5");
    }

    #[test]
    fn record_carries_decision_and_source() {
        let ledger = PermissionLedger::new();
        ledger.record(
            "open",
            RiskClass::Dangerous,
            Decision::Deny {
                reason: "нет".into(),
            },
            "ui",
        );
        let records = ledger.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].source, "ui");
        assert_eq!(records[0].risk, RiskClass::Dangerous);
        assert!(matches!(&records[0].decision, Decision::Deny { .. }));
        assert!(records[0].at_ms > 0);
    }

    #[test]
    fn clear_empties_the_ledger() {
        let ledger = PermissionLedger::new();
        ledger.record("a", RiskClass::Safe, Decision::Allow, "test");
        assert!(!ledger.is_empty());
        ledger.clear();
        assert!(ledger.is_empty());
        assert_eq!(ledger.len(), 0);
    }

    #[test]
    fn record_keeps_provenance_of_the_source() {
        let ledger = PermissionLedger::new();
        ledger.record_with_provenance(
            "screen.see",
            RiskClass::Safe,
            Decision::Allow,
            "runtime",
            Provenance::Untrusted,
        );
        let records = ledger.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].provenance, Provenance::Untrusted);
        assert_eq!(records[0].provenance.as_str(), "untrusted");
    }
}
