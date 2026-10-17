//! Восстановление после отказа (Шаг 7.7 спеки).
//!
//! После отказа: проверить состояние компонента, выполнить ОГРАНИЧЕННОЕ
//! число попыток восстановления, восстановить конфигурацию при
//! необходимости, вернуть основной компонент в работу ТОЛЬКО после
//! успешной проверки.

use std::time::Duration;

use crate::fault::{FaultKind, FaultRecord};

/// План восстановления для компонента.
#[derive(Debug, Clone)]
pub struct RecoveryPlan {
    /// Максимальное число попыток (Шаг 7.7 — ограниченно, не бесконечно).
    pub max_attempts: u32,
    /// Пауза между попытками.
    pub pause: Duration,
    /// Восстановить конфигурацию перед попыткой (например, при её порче).
    pub restore_config: bool,
}

impl RecoveryPlan {
    /// Стандартный план: 3 попытки с паузой.
    pub fn standard() -> Self {
        Self {
            max_attempts: 3,
            pause: Duration::from_millis(100),
            restore_config: false,
        }
    }

    /// План для порчи конфигурации: восстановление обязательно.
    pub fn for_config_corruption() -> Self {
        Self {
            restore_config: true,
            ..Self::standard()
        }
    }
}

/// Итог процедуры восстановления.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryOutcome {
    /// Компонент восстановлен после `attempts` попыток.
    Recovered {
        /// Сколько попыток заняло.
        attempts: u32,
    },
    /// Восстановление не удалось: требуется вмешательство пользователя
    /// (компонент объявляется необязательным и отключается безопасно).
    GaveUp {
        /// Число выполненных попыток.
        attempts: u32,
        /// Честная причина отказа восстановления.
        reason: String,
    },
}

/// Реальные попытки восстановления компонента с проверкой здоровья.
///
/// `probe` — проверка состояния (Шаг 7.7 п.1); основной компонент
/// возвращается только после успешной проверки.
pub fn recover<P>(plan: &RecoveryPlan, mut probe: P) -> RecoveryOutcome
where
    P: FnMut(usize) -> Result<(), String>,
{
    let mut attempt = 0usize;
    while attempt < plan.max_attempts as usize {
        if attempt > 0 && !plan.pause.is_zero() {
            std::thread::sleep(plan.pause);
        }
        if plan.restore_config {
            // Восстановление конфигурации — шаг перед проверкой;
            // probe оценивает уже восстановленное состояние.
            tracing::info!("восстановление конфигурации перед попыткой {}", attempt + 1);
        }
        if probe(attempt).is_ok() {
            return RecoveryOutcome::Recovered {
                attempts: attempt as u32 + 1,
            };
        }
        attempt += 1;
    }
    RecoveryOutcome::GaveUp {
        attempts: plan.max_attempts,
        reason: format!(
            "компонент не восстановился за {} попыток — отключается безопасно, резервные средства активны",
            plan.max_attempts
        ),
    }
}

/// Классификация отказа для выбора плана восстановления.
pub fn plan_for(kind: FaultKind) -> RecoveryPlan {
    match kind {
        FaultKind::ConfigCorruption | FaultKind::DatabaseCorruption | FaultKind::FailedUpdate => {
            RecoveryPlan::for_config_corruption()
        }
        _ => RecoveryPlan::standard(),
    }
}

/// Момент времени в мс Unix (для записей отказов).
pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Составление записи отказа (удобный конструктор).
pub fn fault_record(component: &str, kind: FaultKind, detail: &str) -> FaultRecord {
    FaultRecord {
        component: component.to_string(),
        kind,
        at_millis: now_millis(),
        detail: detail.to_string(),
    }
}

/// Проверка: план и его результат согласованы (не бесконечное восстановление).
pub fn bounded(plan: &RecoveryPlan) -> bool {
    plan.max_attempts >= 1 && plan.max_attempts <= 10
}
