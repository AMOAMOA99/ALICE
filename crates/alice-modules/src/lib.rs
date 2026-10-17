//! ALICE Modules — контракт жизненного цикла модулей и реестр
//! с построением графа зависимостей (шаги 2.2–2.3 спеки, компоненты S1.2–S1.3).

pub mod contract;
pub mod registry;

pub use contract::{Capability, Module, ModuleDescriptor, ModuleInitOutcome, ModuleState};
pub use registry::{InitReport, RegistryError};
