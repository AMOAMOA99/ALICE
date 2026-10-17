//! ALICE Core — фундамент ядра (Этап 1, Шаг 1.3).
//!
//! Содержит только первые компоненты Слоя 0 (см. docs/COMPONENTS.md):
//! конечный автомат состояний, Result-модель, загрузку/валидацию конфигурации
//! и инициализацию журналирования. Полный Core Runtime (Этап 2) будет
//! наращиваться здесь же — по контрактам docs/ARCHITECTURE.md.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod cancel;
pub mod config;
pub mod contracts;
pub mod layers;
pub mod logging;
pub mod result;
pub mod runtime;
pub mod settings;
pub mod shutdown;
pub mod state;

pub use cancel::CancelScope;
pub use config::{AppConfig, LoadedConfig};
pub use contracts::{check_compatibility, ContractDescriptor, ALL_CONTRACTS};
pub use result::{OperationResult, OperationStatus};
pub use runtime::{CoreRuntime, InitError};
pub use settings::{ApplyError, SettingsStore};
pub use state::{AppState, AppStateError, StateMachine};
