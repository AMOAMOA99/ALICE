//! ALICE Computer Autonomy Engine (шаг 12.6.1).
//!
//! Оркестрация поверх существующего ядра: восприятие (экран, UIA, OCR),
//! ввод, проверка результата и OPAV-цикл. Подсистема не создаёт второй
//! планировщик и не обходит разрешения: действия выполняются через
//! `alice-tasks`/`alice-tools`.
//!
//! Состояние: 12.6.1.4 (проверка результата) реализован; 12.6.1.5+ — в работе.

pub mod r#loop;
pub mod target;
pub mod verify;

pub use r#loop::{run_step, Step, StepOutcome};
pub use target::{locate, Strategy, Target, TargetError, TargetQuery};
pub use verify::{wait_for_change, Changes, Observation, Verification};
