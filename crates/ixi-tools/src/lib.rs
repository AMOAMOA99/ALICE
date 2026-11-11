//! IXI Tools — единая система инструментов (Этап 5).
//!
//! Шаги спеки:
//! - 5.1 `contract` — полный контракт (имя, версия, описание, схемы,
//!   разрешения, риск, ресурсы, тайм-аут, отмена, повторы);
//! - 5.2 `base` — 9 базовых инструментов v1 (реальные эффекты);
//! - 5.3 `safety` — предпроверки до исполнения (типы, пути, разрешения,
//!   платформа, риск, подтверждение);
//! - 5.4 тестовый режим — dry-run через контур `wrapper`;
//! - 5.5 `audit` — единый журнал вызовов без секретов.
//!
//! Критерий этапа: новые инструменты регистрируются через контракт
//! без изменения планировщика (см. `tests/composition.rs`).

pub mod audit;
pub mod base;
pub mod contract;
pub mod fileops;
pub mod files;
pub mod procs;
pub mod registry;
pub mod safety;
pub mod wrapper;

pub use audit::{AuditLog, AuditRecord};
pub use contract::{
    ContractedTool, InputSchema, Postcondition, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION,
};
pub use files::{file_manager_tools, FileManager};
pub use procs::{
    process_service_tools, ProcessController, ProcessRow, ServiceAction, ServiceController,
    ServiceRow, PROCESS_PERMISSIONS,
};
pub use registry::{
    base_contracted_tools, base_contracted_tools_full, base_contracted_tools_with,
    base_contracted_tools_with_app_launcher, build_base_tools,
};
pub use safety::{check_path_within, check_schema, parse_args, preflight, Preflight};
pub use wrapper::{AuditedTool, ToolContext};
