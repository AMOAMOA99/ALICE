//! ALICE Computer Autonomy Engine (шаг 12.6.1).
//!
//! Оркестрация поверх существующего ядра: восприятие (экран, UIA, OCR),
//! ввод, проверка результата и OPAV-цикл. Подсистема не создаёт второй
//! планировщик и не обходит разрешения: действия выполняются через
//! `alice-tasks`/`alice-tools`.
//!
//! Состояние: 12.6.1.4 (проверка результата) реализован; 12.6.1.5+ — в работе.

pub mod admin;
pub mod dev;
pub mod experience;
pub mod r#loop;
pub mod target;
pub mod verify;
pub mod web;

pub use admin::{Admin, Installer, Package, ServiceState};
pub use dev::{DevAgent, DevCommand, DevOutcome};
pub use experience::{recall, remember, Experience, EXPERIENCE_SCHEMA};
pub use r#loop::{run_step, Step, StepOutcome};
pub use target::{locate, Strategy, Target, TargetError, TargetQuery};
pub use verify::{wait_for_change, Changes, Observation, Verification};
pub use web::{search, Browser, DocumentPage, Documents, WebError};
