//! Базовые инструменты v1 (Шаг 5.2 спеки).
//!
//! Группа: время, системная информация, открытие приложения, открытие URL,
//! поиск файла, чтение документа, создание заметки, изменение громкости,
//! список процессов. Все инструменты используют общие контракты ядра
//! (Result-модель, отмена) и декларируют единый контракт (Шаг 5.1).
//!
//! Честность исполнения: каждый эффект реален (файлы создаются на диске,
//! процессы порождаются операционной системой). Отсутствующие подсистемы
//! (аудио — Этап 12) возвращают статус `Unavailable` с пояснением, а не
//! имитируют успех.
//!
//! Все тела возвращают `Result<OperationResult<String>, OperationResult<String>>`
//! (позволяют `?`); упаковщик `boxed` снимает оболочку.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use alice_core::result::OperationResult;
use alice_tasks::executor::ToolExecutor;
use alice_tasks::plan::RiskLevel;

use crate::contract::{ContractedTool, InputSchema, Postcondition, ResourceNeeds, ToolContract};
use crate::safety::parse_args;

// ─── запуск приложений ──────────────────────────────────────────────────────

/// Результат запуска приложения.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launched {
    /// Идентификатор процесса.
    pub pid: u32,
    /// Программа уже работала: окно поднято, второе не открывалось.
    pub reused: bool,
}

/// Запуск приложений, который предоставляет платформа.
///
/// Инструментам ядра нельзя зависеть от `alice-platform` (граница слоёв):
/// реализацию передаёт composition root. Платформенный запуск умеет поднимать
/// окно уже работающей программы, а `cmd start` — нет.
pub trait AppLauncher: Send + Sync {
    /// Запустить программу по имени (`notepad.exe`).
    fn launch(&self, program: &str) -> Result<Launched, String>;
}

// ─── общие помощники ────────────────────────────────────────────────────────

/// Упаковка будущего: тело инструмента коротко и с `?`;
/// `boxed` снимает двойную обёртку в единый `OperationResult`.
pub(crate) fn boxed<F>(fut: F) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>
where
    F: Future<Output = Result<OperationResult<String>, OperationResult<String>>> + Send + 'static,
{
    Box::pin(async move {
        match fut.await {
            Ok(v) => v,
            Err(e) => e,
        }
    })
}

/// Парсинг аргументов с уже подготовленным отказом.
/// Допустимо крупное `Err`: ошибок немного, ветви коротки.
#[allow(clippy::result_large_err)]
pub(crate) fn args_or_fail(args: &str) -> Result<Map<String, Value>, OperationResult<String>> {
    parse_args(args).map_err(|e| OperationResult::failure("аргументы повреждены", e))
}

/// Получение строкового поля.
pub(crate) fn str_field<'m>(args: &'m Map<String, Value>, key: &str) -> Option<&'m str> {
    args.get(key).and_then(Value::as_str)
}

// ─── 1. время ───────────────────────────────────────────────────────────────

/// Преобразование дней Unix-эпохи в гражданскую дату (алгоритм Хиннанта).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_097 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

/// Формат ISO-8601 из Unix-секунд.
pub fn format_iso(unix_secs: u64) -> String {
    let secs = unix_secs as i64;
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        tod / 3600,
        (tod % 3600) / 60,
        tod % 60
    )
}

/// Инструмент «получить время».
pub struct TimeTool;

impl TimeTool {
    const NAME: &'static str = "time.get";
}

impl ToolExecutor for TimeTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        _args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        boxed(async move {
            let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| {
                OperationResult::failure(
                    "системные часы не могут дать текущее время",
                    e.to_string(),
                )
            })?;
            Ok(OperationResult::success(format_iso(secs.as_secs())))
        })
    }
}

impl ContractedTool for TimeTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "получение текущего времени (ISO-8601)".to_string(),
            input: InputSchema::new(&[]),
            output_schema: "строка ISO-8601".to_string(),
            permissions: vec![],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 1,
            external_output: false,
        }
    }
    fn describe_action(&self, _args: &str) -> String {
        "показать текущее время".to_string()
    }
    fn postcondition(&self) -> Postcondition {
        Postcondition::NoChange
    }
}

// ─── 2. системная информация ───────────────────────────────────────────────

/// Инструмент «системная информация».
pub struct SysInfoTool;

impl SysInfoTool {
    const NAME: &'static str = "sys.info";
}

impl ToolExecutor for SysInfoTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        _args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        boxed(async move {
            let cpus = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(0);
            let cwd = std::env::current_dir()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "<недоступен>".to_string());
            let report = format!(
                "os={} arch={} cpus={} cwd={cwd}",
                std::env::consts::OS,
                std::env::consts::ARCH,
                cpus
            );
            Ok(OperationResult::success(report))
        })
    }
}

impl ContractedTool for SysInfoTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "операционная система, архитектура, процессоры, рабочий каталог"
                .to_string(),
            input: InputSchema::new(&[]),
            output_schema: "ключ=значение, по строке на элемент".to_string(),
            permissions: vec![],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 1,
            external_output: false,
        }
    }
    fn describe_action(&self, _args: &str) -> String {
        "показать системную информацию".to_string()
    }
    fn postcondition(&self) -> Postcondition {
        Postcondition::NoChange
    }
}

// ─── 3. открытие приложения ────────────────────────────────────────────────

/// Допустимость имени приложения: одна лексема без спецсимволов и разделителей.
pub fn is_safe_executable_name(name: &str) -> bool {
    let n = name.trim();
    if n.is_empty() || n.len() > 128 {
        return false;
    }
    if n.contains(['\\', '/', ':', ';', '&', '|', '<', '>', '^', '%', '"', '\'']) {
        return false;
    }
    // «notepad» — да; «a b» — нет (аргументы отвергаются мерой спеки).
    !n.chars().any(char::is_whitespace)
}

/// Привычное название программы -> то, что понимает Windows.
///
/// Модель часто просит «калькулятор» или «браузер», а `start` ищет
/// исполняемый файл по имени. Без перевода такие запросы не запускались.
pub fn resolve_app_name(name: &str) -> String {
    let key = name.trim().to_lowercase();
    match key.as_str() {
        "калькулятор" | "calculator" => "calc".to_string(),
        "блокнот" | "notepad" => "notepad".to_string(),
        "браузер" | "browser" | "интернет" | "internet" => "about:blank".to_string(),
        "проводник" | "explorer" | "файлы" | "files" => "explorer".to_string(),
        "paint" | "пейнт" | "рисование" => "mspaint".to_string(),
        "word" | "ворд" => "winword".to_string(),
        "excel" | "эксель" => "excel".to_string(),
        "терминал" | "terminal" | "консоль" => "wt".to_string(),
        "настройки" | "settings" => "ms-settings:".to_string(),
        "диспетчер задач" | "task manager" => "taskmgr".to_string(),
        other => other.to_string(),
    }
}

/// Инструмент <открыть приложение>.
///
/// Запускает программу по имени; привычные названия («калькулятор»,
/// «браузер») переводит `resolve_app_name`.
#[derive(Default)]
pub struct AppOpenTool {
    /// Запуск через платформу; `None` — через оболочку (`cmd start`).
    pub launcher: Option<std::sync::Arc<dyn AppLauncher>>,
}

impl AppOpenTool {
    const NAME: &'static str = "app.open";
}

impl ToolExecutor for AppOpenTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        boxed({
            let args = args.to_string();
            let cancel = cancel.clone();
            let launcher = self.launcher.clone();
            async move {
                let map = args_or_fail(&args)?;
                let Some(name) = str_field(&map, "app") else {
                    return Err(OperationResult::failure(
                        "не указано приложение",
                        "нет поля 'app'",
                    ));
                };
                // «Калькулятор» и «браузер» переводим в реальные имена.
                let name = resolve_app_name(name);
                let name = name.as_str();
                // `app.open` не умеет открывать сайты: «браузер» без адреса —
                // это пустая страница, а не выполненная просьба. Отказываем
                // честно, чтобы модель вызвала `url.open` с адресом.
                if name == "about:blank" {
                    return Err(OperationResult::failure(
                        "нельзя открыть сайт через app.open: нужен адрес",
                        "используй url.open с полным адресом https://…",
                    ));
                }
                if !is_safe_executable_name(name) {
                    return Err(OperationResult::failure(
                        "имя приложения отклонено проверкой безопасности",
                        format!("unsafe executable name '{name}'"),
                    ));
                }
                if cancel.is_cancelled() {
                    return Err(OperationResult::cancelled(
                        "запуск приложения отменён до старта",
                    ));
                }
                // Платформенный запуск: он поднимает окно уже работающей
                // программы, а `cmd start` открывает второе. Если платформа
                // имя не поняла (его знает только оболочка), идём через неё.
                if let Some(launcher) = &launcher {
                    match launcher.launch(name) {
                        Ok(done) if done.reused => {
                            return Ok(OperationResult::success(format!(
                                "уже запущено: {name} — окно поднято"
                            )));
                        }
                        Ok(done) => {
                            return Ok(OperationResult::success(format!(
                                "запущено: {name} (pid {})",
                                done.pid
                            )));
                        }
                        Err(_) => {}
                    }
                }
                // Реальный запуск на Windows: cmd /C start "" app
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    let started = std::process::Command::new("cmd")
                        .args(["/C", "start", "", name])
                        // CREATE_NO_WINDOW: иначе рядом вспыхивает окно.
                        .creation_flags(0x0800_0000)
                        .stdin(std::process::Stdio::null())
                        .output();
                    match started {
                        Ok(output) if output.status.success() => {
                            Ok(OperationResult::success(format!("запущено: {name}")))
                        }
                        Ok(output) => Ok(OperationResult::failure(
                            format!("не удалось запустить '{name}'"),
                            String::from_utf8_lossy(&output.stderr).trim().to_string(),
                        )),
                        Err(e) => Ok(OperationResult::failure(
                            format!("не удалось запустить '{name}'"),
                            e.to_string(),
                        )),
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = name;
                    Ok(OperationResult::unavailable(
                        "запуск приложений пока поддерживается только на Windows",
                        "platform unsupported",
                    ))
                }
            }
        })
    }
}

impl ContractedTool for AppOpenTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "запуск приложения по имени (без аргументов)".to_string(),
            input: InputSchema::new(&[("app", true)]),
            output_schema: "строка подтверждения запуска".to_string(),
            permissions: vec!["app.launch".to_string()],
            risk: RiskLevel::Medium,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }
    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(m) => match str_field(&m, "app") {
                Some(n) => format!("БУДЕТ запущено приложение '{n}'"),
                None => "БУДЕТ запущено приложение (имя отсутствует)".to_string(),
            },
            Err(_) => "БУДЕТ запущено приложение (имя повреждено в аргументах)".to_string(),
        }
    }
}

// ─── 4. открытие URL ───────────────────────────────────────────────────────

/// Допустимость URL: схемы http/https, без управляющих символов и
/// символов-инъекций оболочки.
pub fn is_safe_url(url: &str) -> bool {
    let u = url.trim();
    let ok_scheme = u.starts_with("http://") || u.starts_with("https://");
    if !ok_scheme || u.len() > 2048 {
        return false;
    }
    !u.chars()
        .any(|c| c.is_control() || "\\ <>\"'`^|&%".contains(c))
}

/// Инструмент «открыть URL» (реальный запуск браузера средствами ОС).
pub struct UrlOpenTool;

impl UrlOpenTool {
    const NAME: &'static str = "url.open";
}

impl ToolExecutor for UrlOpenTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        boxed({
            let args = args.to_string();
            let cancel = cancel.clone();
            async move {
                let map = args_or_fail(&args)?;
                let Some(url) = str_field(&map, "url") else {
                    return Err(OperationResult::failure("не указан URL", "нет поля 'url'"));
                };
                if !is_safe_url(url) {
                    return Err(OperationResult::failure(
                        "URL отклонён проверкой безопасности",
                        format!("unsafe url '{url}'"),
                    ));
                }
                if cancel.is_cancelled() {
                    return Err(OperationResult::cancelled(
                        "открытие URL отменено до старта",
                    ));
                }
                #[cfg(windows)]
                {
                    use std::os::windows::process::CommandExt;
                    let spawned = std::process::Command::new("cmd")
                        .args(["/C", "start", "", url])
                        // CREATE_NO_WINDOW: иначе рядом вспыхивает окно.
                        .creation_flags(0x0800_0000)
                        .spawn();
                    match spawned {
                        Ok(_) => Ok(OperationResult::success("URL передан браузеру".to_string())),
                        Err(e) => Ok(OperationResult::failure(
                            "не удалось открыть URL",
                            e.to_string(),
                        )),
                    }
                }
                #[cfg(not(windows))]
                {
                    let _ = url;
                    Ok(OperationResult::unavailable(
                        "открытие URL пока поддерживается только на Windows",
                        "platform unsupported",
                    ))
                }
            }
        })
    }
}

impl ContractedTool for UrlOpenTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "открытие ссылки http/https в браузере".to_string(),
            input: InputSchema::new(&[("url", true)]),
            output_schema: "строка подтверждения".to_string(),
            permissions: vec!["net.open".to_string()],
            risk: RiskLevel::Medium,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }
    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(m) if str_field(&m, "url").is_some() => {
                // Значение URL не показываем (данные в журнал не пишем).
                "БУДЕТ открыт URL (схема и хост проверены, значение скрыто)".to_string()
            }
            _ => "БУДЕТ открыт URL (аргументы повреждены)".to_string(),
        }
    }
}

// ─── 5. поиск файла ────────────────────────────────────────────────────────

/// Рекурсивный поиск имён по подстроке (case-insensitive), с ограничениями
/// глубины и числа результатов.
pub fn walk_find(
    root: &Path,
    pattern: &str,
    max_depth: u8,
    max_results: usize,
) -> Result<Vec<PathBuf>, String> {
    if pattern.trim().is_empty() {
        return Err("шаблон поиска пуст".to_string());
    }
    let mut results: Vec<PathBuf> = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0u8)];
    let needle = pattern.to_lowercase();
    while let Some((dir, depth)) = stack.pop() {
        if depth > max_depth || results.len() >= max_results {
            continue;
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue, // недоступные каталоги пропускаем честно
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase().contains(&needle))
                .unwrap_or(false)
            {
                results.push(path);
                if results.len() >= max_results {
                    break;
                }
            }
        }
    }
    Ok(results)
}

/// Инструмент «поиск файла».
pub struct FileFindTool {
    /// Разрешённые корни для поиска (файл ищется только внутри них).
    pub read_roots: Vec<PathBuf>,
}

impl FileFindTool {
    const NAME: &'static str = "file.find";
}

impl ToolExecutor for FileFindTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let roots = self.read_roots.clone();
        boxed({
            let args = args.to_string();
            let cancel = cancel.clone();
            async move {
                let map = args_or_fail(&args)?;
                let Some(pattern) = str_field(&map, "pattern") else {
                    return Err(OperationResult::failure(
                        "не указан шаблон поиска",
                        "нет поля 'pattern'",
                    ));
                };
                let root_arg = str_field(&map, "root").unwrap_or(".").to_string();
                let resolved: PathBuf = if root_arg == "." {
                    roots
                        .first()
                        .ok_or_else(|| {
                            OperationResult::failure(
                                "нет разрешённых корней поиска",
                                "empty read_roots",
                            )
                        })?
                        .clone()
                } else {
                    Path::new(&root_arg).canonicalize().map_err(|e| {
                        OperationResult::failure(
                            format!("корень '{root_arg}' недоступен"),
                            e.to_string(),
                        )
                    })?
                };
                // Проверка вхождения в разрешённые корни.
                let allowed = roots
                    .iter()
                    .any(|r| resolved.starts_with(r) || r.starts_with(&resolved));
                if !allowed {
                    return Err(OperationResult::failure(
                        "корень поиска вне разрешённых каталогов",
                        format!("root '{root_arg}' не разрешён"),
                    ));
                }
                if cancel.is_cancelled() {
                    return Err(OperationResult::cancelled("поиск отменён до начала обхода"));
                }
                let found = match walk_find(&resolved, pattern, 12, 100) {
                    Ok(f) => f,
                    Err(e) => return Err(OperationResult::failure("поиск не выполнен", e)),
                };
                if found.is_empty() {
                    Ok(OperationResult::partial(
                        "ничего не найдено".to_string(),
                        format!("просмотрён '{root_arg}', шаблон скрыт (в журнале не сохраняется)"),
                    ))
                } else {
                    Ok(OperationResult::success(
                        found
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    ))
                }
            }
        })
    }
}

impl ContractedTool for FileFindTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "поиск имён файлов по подстроке в разрешённых корнях".to_string(),
            input: InputSchema::new(&[("pattern", true), ("root", false)]),
            output_schema: "список путей, по одному в строке".to_string(),
            permissions: vec!["filesystem.read".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: Duration::from_secs(15),
            cancellable: true,
            max_retries: 1,
            external_output: true,
        }
    }
    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ выполнен поиск файла (только чтение)".to_string()
    }
    fn postcondition(&self) -> Postcondition {
        Postcondition::NoChange
    }
}

// ─── 6. чтение документа ──────────────────────────────────────────────────

/// Максимальный размер читаемого текстового документа (2 МБ).
const DOC_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Инструмент «чтение документа» (текстовые файлы в разрешённых корнях).
pub struct DocReadTool {
    /// Разрешённые корни для чтения (пути строго внутри них).
    pub read_roots: Vec<PathBuf>,
}

impl DocReadTool {
    const NAME: &'static str = "doc.read";
}

impl ToolExecutor for DocReadTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let roots = self.read_roots.clone();
        boxed({
            let args = args.to_string();
            let cancel = cancel.clone();
            async move {
                let map = args_or_fail(&args)?;
                let Some(path) = str_field(&map, "path") else {
                    return Err(OperationResult::failure(
                        "не указан путь",
                        "нет поля 'path'",
                    ));
                };
                // Путь обязан быть в пределах одного из разрешённых корней.
                let mut resolved: Option<PathBuf> = None;
                for root in &roots {
                    if let Ok(r) = crate::safety::check_path_within(root, path) {
                        resolved = Some(r);
                        break;
                    }
                }
                let Some(target) = resolved else {
                    return Err(OperationResult::failure(
                        "путь вне разрешённых корней",
                        format!("path '{path}' отвергнут"),
                    ));
                };
                if cancel.is_cancelled() {
                    return Err(OperationResult::cancelled(
                        "чтение отменено до обращения к файлу",
                    ));
                }
                match std::fs::metadata(&target) {
                    Ok(meta) if meta.len() > DOC_MAX_BYTES => Err(OperationResult::failure(
                        "документ слишком велик для чтения (>2 МБ)",
                        format!("size {} bytes", meta.len()),
                    )),
                    Ok(_) => match std::fs::read_to_string(&target) {
                        Ok(text) => Ok(OperationResult::success(text)),
                        Err(e) => Err(OperationResult::failure(
                            "файл недоступен для чтения (возможно, не текстовый)",
                            e.to_string(),
                        )),
                    },
                    Err(e) => Err(OperationResult::failure("файл недоступен", e.to_string())),
                }
            }
        })
    }
}

impl ContractedTool for DocReadTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "чтение текстового документа до 2 МБ в разрешённых корнях".to_string(),
            input: InputSchema::new(&[("path", true)]),
            output_schema: "текст документа".to_string(),
            permissions: vec!["filesystem.read".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 1,
            external_output: true,
        }
    }
    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ прочитан документ (только чтение)".to_string()
    }
    fn postcondition(&self) -> Postcondition {
        Postcondition::NoChange
    }
}

// ─── 7. создание заметки ──────────────────────────────────────────────────

/// Лимит заметки: 100 КБ.
const NOTE_MAX_BYTES: usize = 100 * 1024;

/// Инструмент «создание заметки» (реальная запись в каталоге заметок).
pub struct NoteCreateTool {
    /// Каталог, в который пишутся заметки (пути строго внутри него).
    pub notes_dir: PathBuf,
}

impl NoteCreateTool {
    const NAME: &'static str = "note.create";
}

impl ToolExecutor for NoteCreateTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let notes_dir = self.notes_dir.clone();
        boxed({
            let args = args.to_string();
            let cancel = cancel.clone();
            async move {
                let map = args_or_fail(&args)?;
                let Some(title) = str_field(&map, "title") else {
                    return Err(OperationResult::failure(
                        "не указан заголовок заметки",
                        "нет поля 'title'",
                    ));
                };
                let Some(body) = str_field(&map, "body") else {
                    return Err(OperationResult::failure(
                        "не указан текст заметки",
                        "нет поля 'body'",
                    ));
                };
                if body.len() > NOTE_MAX_BYTES {
                    return Err(OperationResult::failure(
                        "заметка слишком велика (>100 КБ)",
                        format!("body {} bytes", body.len()),
                    ));
                }
                if !crate::safety::is_safe_note_title(title) {
                    return Err(OperationResult::failure(
                        "заголовок отклонён: содержит недопустимые символы",
                        format!("unsafe title '{title}'"),
                    ));
                }
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                let file_name = format!("{ts}-{title}.md");
                let target = match crate::safety::check_path_within(&notes_dir, &file_name) {
                    Ok(t) => t,
                    Err(e) => {
                        return Err(OperationResult::failure("служба заметок отклонила путь", e))
                    }
                };
                if cancel.is_cancelled() {
                    return Err(OperationResult::cancelled(
                        "заметка не создана: отмена до записи",
                    ));
                }
                if let Some(dir) = target.parent() {
                    if let Err(e) = std::fs::create_dir_all(dir) {
                        return Err(OperationResult::failure(
                            "не удалось подготовить каталог заметок",
                            e.to_string(),
                        ));
                    }
                }
                match std::fs::write(&target, body) {
                    Ok(()) => Ok(OperationResult::success(format!(
                        "заметка создана: {} ({} байт)",
                        target.display(),
                        body.len()
                    ))),
                    Err(e) => Err(OperationResult::failure(
                        "не удалось записать заметку",
                        e.to_string(),
                    )),
                }
            }
        })
    }
}

impl ContractedTool for NoteCreateTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "создание текстовой заметки в каталоге заметок".to_string(),
            input: InputSchema::new(&[("title", true), ("body", true)]),
            output_schema: "подтверждение + путь заметки".to_string(),
            permissions: vec!["filesystem.write".to_string()],
            risk: RiskLevel::Medium,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 0, // неидемпотентно: двойной вызов — дубликат файла
            external_output: false,
        }
    }
    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(m) => {
                let title = str_field(&m, "title").unwrap_or("(повреждено)");
                let body = str_field(&m, "body").unwrap_or("");
                format!(
                    "БУДЕТ создана заметка '{title}' в каталоге заметок ({} байт)",
                    body.len()
                )
            }
            Err(_) => "БУДЕТ создана заметка (аргументы повреждены)".to_string(),
        }
    }
    fn postcondition(&self) -> Postcondition {
        // Заметка пишется в файл, а не на экран: проверка смены интерфейса
        // дала бы ложное «изменений не видно» при честно успешной записи.
        Postcondition::NoChange
    }
}

// ─── 8. громкость ─────────────────────────────────────────────────────────

/// Инструмент «изменение громкости» — подсистема аудио подключается в Этапе 12.
pub struct VolumeSetTool;

impl VolumeSetTool {
    const NAME: &'static str = "volume.set";
}

impl ToolExecutor for VolumeSetTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        _args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        boxed(async move {
            // Честно: голосовой контур (Этап 12) ещё не существует.
            Ok(OperationResult::unavailable(
                "аудиосистема ещё не подключена (Этап 12 спецификации)",
                "audio subsystem not integrated yet",
            ))
        })
    }
}

impl ContractedTool for VolumeSetTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "изменение громкости (требует аудиоподсистемы)".to_string(),
            input: InputSchema::new(&[("level", true)]),
            output_schema: "— (честный отказ подсистемы)".to_string(),
            permissions: vec![],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }
    fn describe_action(&self, _args: &str) -> String {
        "ИЗМЕНИТ громкость (после подключения аудиоподсистемы)".to_string()
    }
}

// ─── 9. список процессов ──────────────────────────────────────────────────

/// Инструмент «список процессов» (read-only снимок через tasklist).
pub struct ProcListTool;

impl ProcListTool {
    const NAME: &'static str = "proc.list";
}

impl ToolExecutor for ProcListTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        boxed({
            let args = args.to_string();
            let cancel = cancel.clone();
            async move {
                let map = args_or_fail(&args)?;
                let max = map
                    .get("max")
                    .and_then(Value::as_u64)
                    .map(|m| m.clamp(1, 200) as usize)
                    .unwrap_or(50);
                if cancel.is_cancelled() {
                    return Err(OperationResult::cancelled(
                        "запрос списка процессов отменён до запуска",
                    ));
                }
                // Блокирующий вызов переносим в пул блокирующих задач.
                let snap = tokio::task::spawn_blocking(move || {
                    std::process::Command::new("tasklist")
                        .args(["/FO", "CSV", "/NH"])
                        .output()
                })
                .await;
                match snap {
                    Ok(Ok(out)) => {
                        let text = String::from_utf8_lossy(&out.stdout);
                        // CSV: "имя",PID,...
                        let mut names: Vec<String> = Vec::new();
                        for line in text.lines() {
                            if let Some(rest) = line.strip_prefix('"') {
                                if let Some(end) = rest.find('"') {
                                    names.push(rest[..end].to_string());
                                }
                            }
                            if names.len() >= max {
                                break;
                            }
                        }
                        if names.is_empty() {
                            Ok(OperationResult::partial(
                                "список процессов пуст или не разобран".to_string(),
                                "tasklist gave no names",
                            ))
                        } else {
                            Ok(OperationResult::success(names.join("\n")))
                        }
                    }
                    Ok(Err(e)) => Err(OperationResult::failure(
                        "не удалось получить список процессов",
                        e.to_string(),
                    )),
                    Err(e) => Err(OperationResult::failure(
                        "фоновый процесс списка завершился ошибкой",
                        e.to_string(),
                    )),
                }
            }
        })
    }
}

impl ContractedTool for ProcListTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: 1,
            description: "список процессов (read-only снимок)".to_string(),
            input: InputSchema::new(&[("max", false)]),
            output_schema: "имена процессов, по одному в строке".to_string(),
            permissions: vec!["system.observe".to_string()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: false },
            timeout: Duration::from_secs(15),
            cancellable: true,
            max_retries: 1,
            external_output: true,
        }
    }
    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ получен снимок списка процессов (только чтение)".to_string()
    }
    fn postcondition(&self) -> Postcondition {
        Postcondition::NoChange
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;

    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use alice_core::result::OperationStatus;

    /// Платформа сообщает, что программа уже работала.
    struct ReusedLauncher;

    impl AppLauncher for ReusedLauncher {
        fn launch(&self, _program: &str) -> Result<Launched, String> {
            Ok(Launched {
                pid: 4242,
                reused: true,
            })
        }
    }

    #[tokio::test]
    async fn app_open_reports_reused_window_instead_of_second_launch() {
        let started = Instant::now();
        let tool = AppOpenTool {
            launcher: Some(Arc::new(ReusedLauncher)),
        };
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            tool.execute(r#"{"app":"notepad.exe"}"#, &CancellationToken::new()),
        )
        .await
        .expect("верхняя граница времени");
        assert_eq!(outcome.status, OperationStatus::Ok);
        let text = outcome.data.unwrap_or_default();
        assert!(text.contains("окно поднято"), "{text}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    /// Инструменты, которым экран не важен, обязаны обещать `NoChange`.
    ///
    /// Проверка результата сравнивает фактическое изменение с обещанным
    /// постусловием. Если инструмент, которому экран не важен, обещает смену
    /// интерфейса, проверка будет гоняться впустую — а иногда и давать ложный
    /// `Partial`: снимок процессов экран не меняет, и «изменений не видно»
    /// было бы не сбоем, а нормой. Набор задан поимённо, чтобы новый
    /// инструмент не проскочил молча.
    #[test]
    fn screen_agnostic_tools_promise_no_change() {
        let dir = tempfile::tempdir().expect("каталог");
        let tools = crate::registry::base_contracted_tools(
            vec![dir.path().to_path_buf()],
            dir.path().join("notes"),
        );
        let screen_agnostic = [
            "time.get",
            "sys.info",
            "file.find",
            "doc.read",
            "proc.list",
            "note.create",
        ];
        for tool in &tools {
            let name = tool.contract().name;
            let postcondition = tool.postcondition();
            if screen_agnostic.contains(&name.as_str()) {
                assert_eq!(
                    postcondition,
                    Postcondition::NoChange,
                    "инструмент {name} не меняет экран и должен обещать NoChange"
                );
            } else {
                assert_ne!(
                    postcondition,
                    Postcondition::NoChange,
                    "инструмент {name} меняет интерфейс и не должен обещать NoChange"
                );
            }
        }
    }
}
