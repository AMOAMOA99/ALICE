//! ALICE Resources — менеджер ресурсов (Этап 6).
//!
//! Менеджер создаётся и работает ДО подключения тяжёлых моделей:
//! - 6.1 `system` — честный снимок машины (без лишних сведений об устройстве);
//! - 6.2 `budget` — объявления тяжёлых компонентов (RAM/VRAM/CPU, выгрузка,
//!   восстановление, точность показателя «измерено/приблизительно»);
//! - 6.3 `profile` — Eco (по умолчанию, ADR-0006) / Balanced / Performance /
//!   Adaptive — только политика задач, без универсальных лимитов RAM;
//! - 6.4 `manager` — решение о запуске: оценка → требования → вариант →
//!   безопасные выгрузки → запуск → измерение → статистика;
//!   критические компоненты и компоненты с незавершённым состоянием
//!   не выгружаются никогда;
//! - 6.5 `pressure` — деградация при давлении памяти и защита от
//!   бесконечного перезапуска тяжёлой модели (cooldown);
//! - 6.6 `metrics` — реальные измерения в базовых точках (startup, idle,
//!   voice, model, multi-task) без универсальных лимитов RAM.
//!
//! Критерий Этапа 6: ядро запускается без тяжёлых моделей, корректно
//! оценивает доступные ресурсы и отказывает в запуске задачи, угрожающей
//! стабильности (см. `tests/resources_criteria.rs`).

pub mod availability;
pub mod budget;
pub mod manager;
pub mod metrics;
pub mod pressure;
pub mod profile;
pub mod system;

pub use budget::{ComponentBudget, Precision};
pub use manager::{LaunchPlan, ResourceManager};
pub use metrics::{MeasurePoint, MeasurePointKind, MetricsLedger};
pub use pressure::{
    DegradationAction, PressureController, COOLDOWN, FAILED_ATTEMPTS_LIMIT, PRESSURE_THRESHOLD_PCT,
};
pub use profile::Profile;
pub use system::{GpuInfo, SystemSnapshot};
