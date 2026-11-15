//! IXI Computer Autonomy Engine (шаг 12.6.1) и Development Manager (этап 13).
//!
//! Оркестрация поверх существующего ядра: восприятие (экран, UIA, OCR),
//! ввод, проверка результата, OPAV-цикл, браузер, документы, установка,
//! администрирование, Development Agent, память опыта и восстановление.
//! Подсистема не создаёт второй планировщик и не обходит разрешения.
//!
//! Состояние: 12.6.1.1–12.6.1.12, этапы 13–14 реализованы; UI — этап 15.

pub mod admin;
pub mod bench;
mod browser_extension;
pub mod browser_tools;
pub mod dev;
pub mod development;
pub mod download;
pub mod experience;
pub mod guard;
pub mod r#loop;
pub mod prefetch;
pub mod recovery;
pub mod roi;
pub mod schedule_tools;
pub mod snapshot;
pub mod target;
pub mod tools;
pub mod verify;
pub mod vpn;
pub mod web;
pub mod web_tools;

pub use admin::{Admin, Installer, Package, ServiceState};
pub use bench::{run_uia_benchmark, verdict_uia, GroundTruthUia, GroundingReport, Verdict};
pub use browser_tools::{
    browser_contracted_tools, BrowserClickTool, BrowserOpenTool, BrowserSearchTool,
    BrowserStateTool, InternetTool,
};
pub use dev::{DevAgent, DevCommand, DevOutcome};
pub use development::{DevelopmentManager, PreparedChange, Proposal, Signal};
pub use experience::{recall, remember, Experience, EXPERIENCE_SCHEMA};
pub use guard::{guard_uia_node, guard_window_title, GuardVerdict};
pub use prefetch::{PrefetchConfig, PrefetchStats, SnapshotRing};
pub use r#loop::{run_step, Step, StepOutcome};
pub use recovery::{
    backup_plugins, check_corrupted_backup, check_interrupted_write, inspect_core, measure_restore,
    version_changed, Backup, CoreVersion, FailureCheck, RecoveryManager,
};
pub use roi::Roi;
pub use schedule_tools::{
    schedule_contracted_tools, ScheduleCreateTool, ScheduleEnableTool, ScheduleListTool,
    SCHEDULE_PERMISSIONS, SCHEDULE_TOOLS,
};
pub use snapshot::{
    window_lines, OcrCache, ScreenSnapshot, SnapshotLimits, Source, SourceReport, MAX_WINDOWS,
    SNAPSHOT_BUDGET,
};
pub use target::{locate, Strategy, Target, TargetError, TargetQuery};
pub use tools::{vision_contracted_tools, VISION_PERMISSIONS};
pub use verify::{
    verify_with_retry, wait_for_change, wait_for_content_promise, Changes, Observation,
    PromiseVerdict, RetriedVerification, Verification, VerifyRetryConfig,
};
pub use vpn::{HappClient, VpnBackend, VpnControlTool, WarpCli, VPN_PERMISSION};
pub use web::{search, Browser, DocumentPage, Documents, SearchHit, WebError};
pub use web_tools::{shared_browser, WebReadTool, WebSearchTool};
