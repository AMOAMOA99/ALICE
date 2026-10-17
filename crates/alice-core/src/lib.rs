//! ALICE Core — фундамент ядра (Этап 1, Шаг 1.3).
//!
//! Содержит только первые компоненты Слоя 0 (см. docs/COMPONENTS.md):
//! конечный автомат состояний, Result-модель, загрузку/валидацию конфигурации
//! и инициализацию журналирования. Полный Core Runtime (Этап 2) будет
//! наращиваться здесь же — по контрактам docs/ARCHITECTURE.md.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod cancel;
pub mod config;
pub mod logging;
pub mod result;
pub mod runtime;
pub mod shutdown;
pub mod state;

pub use cancel::CancelScope;
pub use config::{AppConfig, LoadedConfig};
pub use result::{OperationResult, OperationStatus};
pub use runtime::{CoreRuntime, InitError};
pub use state::{AppState, AppStateError, StateMachine};
