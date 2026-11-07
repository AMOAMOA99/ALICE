//! Сборка единого реестра инструментов (Шаги 5.2–5.3).
//!
//! Все инструменты обёрнуты в единый контур (предпроверка → dry-run →
//! исполнение → аудит) и регистрируются в реестре планировщика
//! `ixi_tasks::ToolRegistry` БЕЗ изменения его внутренней логики —
//! это подтверждает критерий этапа (см. tests/composition.rs).

use std::path::PathBuf;
use std::sync::Arc;

use ixi_tasks::ToolRegistry;

use crate::audit::AuditLog;
use crate::base::{
    AppOpenTool, DocReadTool, FileFindTool, FileWriteTool, NoteCreateTool, ProcListTool,
    SysInfoTool, TimeTool, TimerSetTool, UrlOpenTool, VolumeController, VolumeSetTool,
};
use crate::contract::ContractedTool;
use crate::wrapper::{AuditedTool, ToolContext};

/// Полный набор базовых инструментов, обёрнутый общим контуром.
/// Инструменты в том виде, в котором их ждёт `ixi_ai::tools::ToolBridge`.
///
/// `build_base_tools` оборачивает их в `AuditedTool` для планировщика
/// задач; здесь нужен исходный контракт, чтобы модель могла вызывать
/// инструменты напрямую и получать результат.
pub fn base_contracted_tools(
    read_roots: Vec<PathBuf>,
    write_roots: Vec<PathBuf>,
    notes_dir: PathBuf,
) -> Vec<std::sync::Arc<dyn ContractedTool>> {
    base_contracted_tools_with_app_launcher(read_roots, write_roots, notes_dir, None)
}

/// То же, но `app.open` запускает через платформу.
///
/// Платформенный запуск поднимает окно уже работающей программы, а не
/// открывает второе; без платформы `app.open` честно отвечает «недоступно».
pub fn base_contracted_tools_with_app_launcher(
    read_roots: Vec<PathBuf>,
    write_roots: Vec<PathBuf>,
    notes_dir: PathBuf,
    launcher: Option<std::sync::Arc<dyn crate::base::AppLauncher>>,
) -> Vec<std::sync::Arc<dyn ContractedTool>> {
    base_contracted_tools_with(read_roots, write_roots, notes_dir, launcher, None)
}

/// Полный набор с обеими платформенными подсистемами: запуском приложений и
/// звуком.
///
/// Громкость передаётся отдельно, потому что без неё инструмент обязан
/// отвечать «подсистема не подключена», а не делать вид, что изменил звук.
pub fn base_contracted_tools_with(
    read_roots: Vec<PathBuf>,
    write_roots: Vec<PathBuf>,
    notes_dir: PathBuf,
    launcher: Option<std::sync::Arc<dyn crate::base::AppLauncher>>,
    volume: Option<std::sync::Arc<dyn VolumeController>>,
) -> Vec<std::sync::Arc<dyn ContractedTool>> {
    let volume_tool = match volume {
        Some(controller) => VolumeSetTool::new(controller),
        None => VolumeSetTool::without_controller(),
    };
    vec![
        std::sync::Arc::new(TimeTool),
        std::sync::Arc::new(SysInfoTool),
        std::sync::Arc::new(AppOpenTool {
            launcher: launcher.clone(),
        }),
        std::sync::Arc::new(UrlOpenTool { launcher }),
        std::sync::Arc::new(FileFindTool {
            read_roots: read_roots.clone(),
        }),
        std::sync::Arc::new(DocReadTool { read_roots }),
        std::sync::Arc::new(FileWriteTool { write_roots }),
        std::sync::Arc::new(NoteCreateTool { notes_dir }),
        std::sync::Arc::new(volume_tool),
        std::sync::Arc::new(TimerSetTool::new()),
        std::sync::Arc::new(ProcListTool),
    ]
}

/// Полный набор: базовые инструменты плюс файловый менеджер.
///
/// `fm_read_roots` и `write_roots` задают границы файлового менеджера, а
/// `trash_dir` — корзину и журнал его операций (обычно каталог данных
/// приложения). Без корзины изменяющие операции не предлагаются вовсе.
pub fn base_contracted_tools_full(
    read_roots: Vec<PathBuf>,
    write_roots: Vec<PathBuf>,
    notes_dir: PathBuf,
    launcher: Option<std::sync::Arc<dyn crate::base::AppLauncher>>,
    volume: Option<std::sync::Arc<dyn VolumeController>>,
    fm_read_roots: &[PathBuf],
    trash_dir: PathBuf,
) -> Vec<std::sync::Arc<dyn ContractedTool>> {
    let mut tools =
        base_contracted_tools_with(read_roots, write_roots.clone(), notes_dir, launcher, volume);
    tools.extend(crate::files::file_manager_tools(
        fm_read_roots,
        &write_roots,
        trash_dir,
    ));
    tools
}

/// Собрать набор базовых инструментов, доступных ядру.
///
/// Инструменты оборачиваются в `AuditedTool`: каждое действие попадает
/// в журнал аудита.
pub fn build_base_tools(
    read_roots: Vec<PathBuf>,
    write_roots: Vec<PathBuf>,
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
        Arc::new(UrlOpenTool::default()),
        Arc::new(FileFindTool {
            read_roots: read_roots.clone(),
        }),
        Arc::new(DocReadTool {
            read_roots: read_roots.clone(),
        }),
        Arc::new(FileWriteTool {
            write_roots: write_roots.clone(),
        }),
        Arc::new(NoteCreateTool { notes_dir }),
        Arc::new(VolumeSetTool::without_controller()),
        Arc::new(TimerSetTool::new()),
        Arc::new(ProcListTool),
    ];

    let mut registry = ToolRegistry::new();
    for tool in contracted {
        registry.put(Arc::new(AuditedTool::new(tool, Arc::clone(&ctx))));
    }
    (registry, ctx)
}
