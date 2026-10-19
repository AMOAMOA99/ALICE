//! Сборка единого реестра инструментов (Шаги 5.2–5.3).
//!
//! Все инструменты обёрнуты в единый контур (предпроверка → dry-run →
//! исполнение → аудит) и регистрируются в реестре планировщика
//! `alice_tasks::ToolRegistry` БЕЗ изменения его внутренней логики —
//! это подтверждает критерий этапа (см. tests/composition.rs).

use std::path::PathBuf;
use std::sync::Arc;

use alice_tasks::ToolRegistry;

use crate::audit::AuditLog;
use crate::base::{
    AppOpenTool, DocReadTool, FileFindTool, NoteCreateTool, ProcListTool, SysInfoTool, TimeTool,
    UrlOpenTool, VolumeSetTool,
};
use crate::contract::ContractedTool;
use crate::wrapper::{AuditedTool, ToolContext};

/// Полный набор базовых инструментов, обёрнутый общим контуром.
/// Инструменты в том виде, в котором их ждёт `alice_ai::tools::ToolBridge`.
///
/// `build_base_tools` оборачивает их в `AuditedTool` для планировщика
/// задач; здесь нужен исходный контракт, чтобы модель могла вызывать
/// инструменты напрямую и получать результат.
pub fn base_contracted_tools(
    read_roots: Vec<PathBuf>,
    notes_dir: PathBuf,
) -> Vec<std::sync::Arc<dyn ContractedTool>> {
    base_contracted_tools_with_app_launcher(read_roots, notes_dir, None)
}

/// То же, но `app.open` запускает через платформу.
///
/// Платформенный запуск поднимает окно уже работающей программы, а не
/// открывает второе; без него остаётся оболочка (`cmd start`).
pub fn base_contracted_tools_with_app_launcher(
    read_roots: Vec<PathBuf>,
    notes_dir: PathBuf,
    launcher: Option<std::sync::Arc<dyn crate::base::AppLauncher>>,
) -> Vec<std::sync::Arc<dyn ContractedTool>> {
    vec![
        std::sync::Arc::new(TimeTool),
        std::sync::Arc::new(SysInfoTool),
        std::sync::Arc::new(AppOpenTool { launcher }),
        std::sync::Arc::new(UrlOpenTool),
        std::sync::Arc::new(FileFindTool {
            read_roots: read_roots.clone(),
        }),
        std::sync::Arc::new(DocReadTool { read_roots }),
        std::sync::Arc::new(NoteCreateTool { notes_dir }),
        std::sync::Arc::new(VolumeSetTool),
        std::sync::Arc::new(ProcListTool),
    ]
}

/// Собрать набор базовых инструментов, доступных ядру.
///
/// Инструменты оборачиваются в `AuditedTool`: каждое действие попадает
/// в журнал аудита.
pub fn build_base_tools(
    read_roots: Vec<PathBuf>,
    notes_dir: PathBuf,
    allowed_permissions: Vec<String>,
    initiator: &str,
) -> (ToolRegistry, Arc<ToolContext>) {
    let ctx = Arc::new(ToolContext {
        allowed_permissions,
        platform_supported: true,
        audit: Arc::new(AuditLog::new()),
        initiator: initiator.to_string(),
    });

    let contracted: Vec<Arc<dyn ContractedTool>> = vec![
        Arc::new(TimeTool),
        Arc::new(SysInfoTool),
        Arc::new(AppOpenTool::default()),
        Arc::new(UrlOpenTool),
        Arc::new(FileFindTool {
            read_roots: read_roots.clone(),
        }),
        Arc::new(DocReadTool {
            read_roots: read_roots.clone(),
        }),
        Arc::new(NoteCreateTool {
            notes_dir: notes_dir.clone(),
        }),
        Arc::new(VolumeSetTool),
        Arc::new(ProcListTool),
    ];

    let mut registry = ToolRegistry::new();
    for tool in contracted {
        registry.put(Arc::new(AuditedTool::new(tool, Arc::clone(&ctx))));
    }
    (registry, ctx)
}
