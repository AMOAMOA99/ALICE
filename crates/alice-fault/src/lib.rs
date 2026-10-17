//! ALICE Fault — менеджер отказоустойчивости (Этап 7).
//!
//! - 7.1 `fault` — единая модель отказов (10 видов) с политиками
//!   (ретраить / резерв / сообщать пользователю);
//! - 7.2 `health` — отчёты компонентов: живой процесс ≠ работающий сервис,
//!   готовность, время обработки, ошибки, наличие резерва;
//! - 7.3 `timeouts` — РЕАЛЬНЫЕ тайм-ауты с отменой: зависший источник
//!   не блокирует TaskManager;
//! - 7.4 `breaker` — Circuit Breaker: повторные ошибки → Open (вызовы
//!   прекращены) → Half-Open (один пробный вызов) → Closed/Open;
//!   бесконечные повторные запросы невозможны структурно;
//! - 7.5–7.6 `fallback` — резервные цепочки (основной → резервный →
//!   деградация → объяснение ограничения) и безопасное переключение:
//!   сохранение задачи/контекста, запрет дублирования уже совершённых
//!   действий, причина и уведомление пользователя;
//! - 7.7 `recovery` — ограниченные попытки восстановления с проверкой
//!   здоровья; возврат основного компонента только после успешной проверки.
//!
//! Критерий Этапа 7 (см. `tests/fault_criteria.rs`): отказ любого
//! необязательного компонента не приводит к потере ядра, резервные
//! средства активируются без опасного повторения уже совершённых действий.

pub mod breaker;
pub mod fallback;
pub mod fault;
pub mod health;
pub mod recovery;
pub mod timeouts;

pub use breaker::{BreakerState, CircuitBreaker};
pub use fallback::{run_chain, FallbackStep, PerformedRegistry, SwitchContext, Tier};
pub use fault::{FaultKind, FaultRecord};
pub use health::{verdict as health_verdict, HealthLedger, HealthReport, HealthVerdict};
pub use recovery::{
    bounded as plan_is_bounded, fault_record, now_millis, plan_for, recover, RecoveryOutcome,
    RecoveryPlan,
};
pub use timeouts::{guarded_call, GuardOutcome};
