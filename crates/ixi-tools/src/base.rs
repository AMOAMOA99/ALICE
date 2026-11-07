//! Базовые инструменты v1 (Шаг 5.2 спеки).
//!
//! Группа: время, системная информация, открытие приложения, открытие URL,
//! поиск файла, чтение документа, создание заметки, изменение громкости,
//! список процессов. Все инструменты используют общие контракты ядра
//! (Result-модель, отмена) и декларируют единый контракт (Шаг 5.1).
//!
//! Честность исполнения: каждый эффект реален (файлы создаются на диске,
//! процессы порождаются операционной системой). Отсутствующие подсистемы
//! возвращают статус `Unavailable` с пояснением, а не имитируют успех:
//! аудио подключается контроллером звука, но в сборках без него инструмент
//! честно отказывает.
//!
//! Версия контракта у всех инструментов берётся из `TOOL_CONTRACT_VERSION` —
//! единственного источника правды. Раньше номер писался руками, и один
//! инструмент (`volume.set`) уехал на `2` при общей версии `1`: предпроверка
//! честно отказывала («поставщик новее потребителя»), и инструмент не
//! работал вовсе. Теперь расхождение невозможно по построению, а тест
//! `tools_declare_the_current_contract_version` это стережёт.
//!
//! Все тела возвращают `Result<OperationResult<String>, OperationResult<String>>`
//! (позволяют `?`); упаковщик `boxed` снимает оболочку.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;

use crate::contract::{
    ContractedTool, InputSchema, Postcondition, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION,
};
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
/// Инструментам ядра нельзя зависеть от `ixi-platform` (граница слоёв):
/// реализацию передаёт composition root. Платформенный запуск умеет поднимать
/// окно уже работающей программы, а `cmd start` — нет.
pub trait AppLauncher: Send + Sync {
    /// Запустить программу по имени (`notepad.exe`).
    fn launch(&self, program: &str) -> Result<Launched, String>;

    /// Передать адрес `http`/`https` браузеру по умолчанию.
    ///
    /// `Ok` означает «обработчик запущен», а не «страница открылась».
    /// По умолчанию не поддерживается: реализацию даёт платформа.
    fn open_url(&self, _url: &str) -> Result<(), String> {
        Err("открытие ссылок не подключено к платформе".to_string())
    }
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
            version: TOOL_CONTRACT_VERSION,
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
            version: TOOL_CONTRACT_VERSION,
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

/// Привычное название программы -> то, что понимает текущая система.
///
/// Модель часто просит «калькулятор» или «браузер», а запуск ищет
/// исполняемый файл по имени. Без перевода такие запросы не запускались.
/// На Linux у одной программы много реализаций (`gnome-calculator`, `kcalc`…),
/// поэтому берётся первая, что найдена в `PATH`.
pub fn resolve_app_name(name: &str) -> String {
    resolve_app_name_for(std::env::consts::OS, name, &|program| {
        program_in_path(program)
    })
}

/// То же для явно заданной системы; `exists` сообщает, есть ли программа.
///
/// Вынесено отдельно, чтобы таблицы обеих систем проверялись тестами на
/// любой машине.
pub fn resolve_app_name_for(os: &str, name: &str, exists: &dyn Fn(&str) -> bool) -> String {
    let key = name.trim().to_lowercase();
    // «Браузер» одинаков везде: без адреса это не просьба, а пустая страница.
    if matches!(
        key.as_str(),
        "браузер" | "browser" | "интернет" | "internet"
    ) {
        return "about:blank".to_string();
    }
    if os == "windows" {
        return match key.as_str() {
            "калькулятор" | "calculator" => "calc",
            "блокнот" | "notepad" => "notepad",
            "проводник" | "explorer" | "файлы" | "files" => "explorer",
            "paint" | "пейнт" | "рисование" => "mspaint",
            "word" | "ворд" => "winword",
            "excel" | "эксель" => "excel",
            "терминал" | "terminal" | "консоль" => "wt",
            "настройки" | "settings" => "ms-settings:",
            "диспетчер задач" | "task manager" => "taskmgr",
            other => other,
        }
        .to_string();
    }
    let candidates: &[&str] = match key.as_str() {
        "калькулятор" | "calculator" | "calc" => &[
            "gnome-calculator",
            "kcalc",
            "qalculate-gtk",
            "galculator",
            "mate-calc",
        ],
        "блокнот" | "notepad" => &[
            "gnome-text-editor",
            "gedit",
            "kate",
            "kwrite",
            "mousepad",
            "pluma",
        ],
        "проводник" | "explorer" | "файлы" | "files" => {
            &["nautilus", "dolphin", "thunar", "nemo", "pcmanfm"]
        }
        "paint" | "пейнт" | "рисование" => &["pinta", "kolourpaint", "krita", "gimp"],
        "word" | "ворд" => &["lowriter", "libreoffice"],
        "excel" | "эксель" => &["localc", "libreoffice"],
        "терминал" | "terminal" | "консоль" => &[
            "foot",
            "alacritty",
            "kitty",
            "wezterm",
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "xterm",
        ],
        "настройки" | "settings" => &["gnome-control-center", "systemsettings"],
        "диспетчер задач" | "task manager" => &[
            "gnome-system-monitor",
            "plasma-systemmonitor",
            "mate-system-monitor",
        ],
        _ => return name.trim().to_lowercase(),
    };
    candidates
        .iter()
        .find(|program| exists(program))
        .or_else(|| candidates.first())
        .map_or_else(|| key.clone(), |program| (*program).to_string())
}

/// Есть ли исполняемый файл с таким именем в `PATH`.
fn program_in_path(program: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| dir.join(program).is_file())
}

/// Инструмент <открыть приложение>.
///
/// Запускает программу по имени; привычные названия («калькулятор»,
/// «браузер») переводит `resolve_app_name`.
#[derive(Default)]
pub struct AppOpenTool {
    /// Запуск через платформу; `None` — запуск недоступен.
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
                // Платформенный запуск поднимает окно уже работающей программы
                // вместо второго окна и знает `pid` запущенного процесса.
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
                // Платформа не подключена или не поняла имя: честно отвечаем,
                // что запустить нечем, вместо угадывания оболочки конкретной ОС.
                Ok(OperationResult::unavailable(
                    format!("не удалось запустить '{name}': платформенный запуск не принял имя"),
                    "launcher unavailable or program not found",
                ))
            }
        })
    }
}

impl ContractedTool for AppOpenTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "запуск приложения по имени (без аргументов)".to_string(),
            input: InputSchema::new(&[("app", true)]),
            output_schema: "строка подтверждения запуска".to_string(),
            permissions: vec!["app.launch".to_string()],
            risk: RiskLevel::Low,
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
    // Запрещено только то, что не бывает в честном URL: управляющие
    // символы, пробелы и кавычки-разделители. `%` и `&` здесь обязаны быть
    // разрешены: это стандартное кодирование и разделитель параметров
    // (`?v=1&list=2`, `%D0%9C...` для кириллицы). Прогон 2026-11-02:
    // прежний запрет отклонял большинство реальных ссылок, и «постоянная
    // фигня с URL» была именно этим.
    !u.chars()
        .any(|c| c.is_control() || c.is_whitespace() || "\\<>\"`|".contains(c))
}

/// Инструмент «открыть URL» (реальный запуск браузера средствами ОС).
#[derive(Default)]
pub struct UrlOpenTool {
    /// Открытие ссылок через платформу; `None` — недоступно.
    pub launcher: Option<std::sync::Arc<dyn AppLauncher>>,
}

/// Текст успеха `url.open`: что именно передано и чем подтверждать переход.
///
/// «Передан браузеру» — не «сайт открылся»: `start` только передаёт адрес, а
/// загрузилась ли страница, отсюда не видно. Без этой оговорки модель
/// докладывает об успехе, которого не наблюдала (живой прогон 2026-11-01).
fn opened_url_note(url: &str) -> String {
    format!(
        "URL передан браузеру: {url}. \
         Переход не подтверждён: проверь заголовок окна (window.list)."
    )
}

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
            let launcher = self.launcher.clone();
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
                // Как именно открыть ссылку, знает платформа (ADR-0023).
                let Some(launcher) = &launcher else {
                    return Ok(OperationResult::unavailable(
                        "открытие ссылок недоступно: платформа не подключена",
                        "launcher unavailable",
                    ));
                };
                match launcher.open_url(url) {
                    Ok(()) => Ok(OperationResult::success(opened_url_note(url))),
                    Err(reason) => Ok(OperationResult::failure("не удалось открыть URL", reason)),
                }
            }
        })
    }
}

impl ContractedTool for UrlOpenTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "открытие ссылки http/https в браузере".to_string(),
            input: InputSchema::new(&[("url", true)]),
            output_schema: "строка подтверждения".to_string(),
            permissions: vec!["net.open".to_string()],
            risk: RiskLevel::Low,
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
    // Обход идёт по настоящему пути и не заходит в ссылки и junction:
    // иначе ссылка внутри корня выводила бы поиск за его пределы.
    let real = root
        .canonicalize()
        .map_err(|error| format!("корень поиска недоступен: {error}"))?;
    let mut results: Vec<PathBuf> = Vec::new();
    let mut stack = vec![(real.clone(), 0u8)];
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
            let path = dir.join(entry.file_name());
            if !crate::fileops::is_plain(&path) {
                continue;
            }
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if path
                .file_name()
                .map(|n| n.to_string_lossy().to_lowercase().contains(&needle))
                .unwrap_or(false)
            {
                // В ответе путь начинается с корня в том виде, как его задали.
                let shown = path
                    .strip_prefix(&real)
                    .map_or_else(|_| path.clone(), |rest| root.join(rest));
                results.push(shown);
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
                // Только внутри корня: раньше условие пропускало и родителя
                // корня, и поиск выходил за разрешённые каталоги.
                let allowed = roots.iter().any(|r| {
                    resolved.starts_with(r)
                        || r.canonicalize()
                            .is_ok_and(|real| resolved.starts_with(real))
                });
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
            version: TOOL_CONTRACT_VERSION,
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
            version: TOOL_CONTRACT_VERSION,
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
            version: TOOL_CONTRACT_VERSION,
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

// ─── 7а. запись файла ─────────────────────────────────────────────────────

/// Лимит записи: 1 МБ.
const FILE_WRITE_MAX_BYTES: usize = 1024 * 1024;

/// Инструмент «запись файла» (текст в разрешённых корнях записи).
///
/// Появился по итогам живого прогона 2026-11-02: записи в файл среди
/// инструментов не было, и на просьбу «запиши результат в файл» модель
/// импровизировала — вводила текст вслепую через `ui.type` в чужое окно.
/// Честный инструмент вместо импровизации: путь строго внутри корней записи,
/// размер ограничен, постусловие не привязано к экрану.
pub struct FileWriteTool {
    /// Разрешённые корни записи (пути строго внутри них).
    pub write_roots: Vec<PathBuf>,
}

impl FileWriteTool {
    const NAME: &'static str = "file.write";
}

impl ToolExecutor for FileWriteTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let roots = self.write_roots.clone();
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
                let Some(content) = str_field(&map, "content") else {
                    return Err(OperationResult::failure(
                        "не указано содержимое",
                        "нет поля 'content'",
                    ));
                };
                if content.len() > FILE_WRITE_MAX_BYTES {
                    return Err(OperationResult::failure(
                        "содержимое слишком велико для записи (>1 МБ)",
                        format!("content {} bytes", content.len()),
                    ));
                }
                let append = map.get("append").and_then(Value::as_bool).unwrap_or(false);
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
                        "путь вне разрешённых корней записи",
                        format!("path '{path}' отвергнут"),
                    ));
                };
                if cancel.is_cancelled() {
                    return Err(OperationResult::cancelled(
                        "запись отменена до обращения к файлу",
                    ));
                }
                if let Some(dir) = target.parent() {
                    if let Err(e) = std::fs::create_dir_all(dir) {
                        return Err(OperationResult::failure(
                            "не удалось подготовить каталог для записи",
                            e.to_string(),
                        ));
                    }
                }
                let written = if append {
                    use std::io::Write;
                    match std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&target)
                    {
                        Ok(mut file) => file.write_all(content.as_bytes()).map(|()| content.len()),
                        Err(e) => Err(e),
                    }
                } else {
                    std::fs::write(&target, content).map(|()| content.len())
                };
                match written {
                    Ok(bytes) => Ok(OperationResult::success(format!(
                        "записано: {} ({} байт{})",
                        target.display(),
                        bytes,
                        if append {
                            ", дописано в конец"
                        } else {
                            ""
                        }
                    ))),
                    Err(e) => Err(OperationResult::failure(
                        "не удалось записать файл",
                        e.to_string(),
                    )),
                }
            }
        })
    }
}

impl ContractedTool for FileWriteTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "запись текста в файл по пути внутри разрешённых корней (перезапись \
                          или дописывание при append=true)"
                .to_string(),
            input: InputSchema::new(&[("path", true), ("content", true), ("append", false)]),
            output_schema: "подтверждение + путь файла".to_string(),
            permissions: vec!["filesystem.write".to_string()],
            risk: RiskLevel::Medium,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            // Неидемпотентно: перезапись теряет прежнее содержимое, append
            // при повторе дублирует данные.
            max_retries: 0,
            external_output: false,
        }
    }
    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(m) => {
                let path = str_field(&m, "path").unwrap_or("(повреждено)");
                let content = str_field(&m, "content").unwrap_or("");
                let append = m.get("append").and_then(Value::as_bool).unwrap_or(false);
                format!(
                    "БУДЕТ {} файл '{path}' ({} байт)",
                    if append {
                        "дописан"
                    } else {
                        "записан"
                    },
                    content.len()
                )
            }
            Err(_) => "БУДЕТ записан файл (аргументы повреждены)".to_string(),
        }
    }
    fn postcondition(&self) -> Postcondition {
        // Запись идёт на диск, а не на экран: проверка смены интерфейса
        // дала бы ложное «изменений не видно» при честно успешной записи.
        Postcondition::NoChange
    }
}

// ─── 8. громкость ─────────────────────────────────────────────────────────

/// Состояние громкости в терминах инструмента.
///
/// Своя структура, а не платформенная: инструментам ядра нельзя зависеть от
/// `ixi-platform` (граница слоёв), а адаптер платформы переводит одно в другое.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Volume {
    /// Громкость в процентах, 0…100.
    pub percent: f32,
    /// Режим «без звука».
    pub muted: bool,
}

impl Volume {
    /// Как об этом сказать человеку: коротко и без «0.00».
    pub fn label(&self) -> String {
        let percent = self.percent.round().clamp(0.0, 100.0);
        if self.muted {
            format!("звук выключен ({percent:.0}%)")
        } else {
            format!("{percent:.0}%")
        }
    }
}

/// Управление системной громкостью, которое предоставляет платформа.
///
/// Реализацию передаёт composition root: Windows — Core Audio
/// (`IAudioEndpointVolume`), Linux — `wpctl`/`pactl`. Инструмент не знает, что
/// под ним, и не притворяется, что знает.
pub trait VolumeController: Send + Sync {
    /// Текущее состояние.
    fn state(&self) -> Result<Volume, String>;
    /// Установить громкость в процентах (0…100).
    fn set_percent(&self, percent: f32) -> Result<Volume, String>;
    /// Включить или выключить звук.
    fn set_muted(&self, muted: bool) -> Result<Volume, String>;
}

/// Инструмент «изменение громкости».
///
/// Без контроллера честно отвечает `Unavailable`: подсистема не подключена —
/// это отказ, а не «громкость изменена».
pub struct VolumeSetTool {
    controller: Option<Arc<dyn VolumeController>>,
}

impl VolumeSetTool {
    const NAME: &'static str = "volume.set";

    /// Инструмент с настоящей подсистемой звука.
    pub fn new(controller: Arc<dyn VolumeController>) -> Self {
        Self {
            controller: Some(controller),
        }
    }

    /// Инструмент без подсистемы звука: честный отказ.
    pub fn without_controller() -> Self {
        Self { controller: None }
    }
}

impl Default for VolumeSetTool {
    fn default() -> Self {
        Self::without_controller()
    }
}

/// Число из аргумента: матчер подставляет группы захвата строками, модель
/// присылает числа — оба вида обязаны работать.
fn number_field(map: &Map<String, Value>, key: &str) -> Option<f64> {
    match map.get(key)? {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().replace(',', ".").parse::<f64>().ok(),
        _ => None,
    }
}

impl ToolExecutor for VolumeSetTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        // Аргументы и контроллер забираются в будущее: тело живёт дольше
        // вызова, а ссылка на `self` — нет.
        let args = args.to_string();
        let controller = self.controller.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            let Some(controller) = controller else {
                return Ok(OperationResult::unavailable(
                    "аудиосистема не подключена",
                    "no volume controller injected",
                ));
            };
            let muted = map.get("muted").and_then(Value::as_bool);
            let level = number_field(&map, "level");
            let delta = number_field(&map, "delta");

            let changed = match (muted, level, delta) {
                (Some(muted), _, _) => controller.set_muted(muted),
                (None, Some(level), _) => controller.set_percent(level as f32),
                (None, None, Some(delta)) => {
                    // Относительная правка: шаг считается от текущего значения,
                    // а не от нуля — иначе «громче» на тихом звуке делает громко.
                    controller.state().and_then(|current| {
                        let target = (current.percent + delta as f32).clamp(0.0, 100.0);
                        controller.set_percent(target)
                    })
                }
                (None, None, None) => controller.state(),
            };
            match changed {
                Ok(volume) => Ok(OperationResult::success(volume.label())),
                Err(reason) => Err(OperationResult::failure("громкость не изменилась", reason)),
            }
        })
    }
}

impl ContractedTool for VolumeSetTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "громкость: установить уровень, изменить на шаг или выключить звук"
                .to_string(),
            input: InputSchema::new(&[("level", false), ("delta", false), ("muted", false)]),
            output_schema: "текущая громкость строкой".to_string(),
            permissions: vec![],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }
    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(m) => {
                if let Some(muted) = m.get("muted").and_then(Value::as_bool) {
                    return if muted {
                        "ВЫКЛЮЧИТ звук".to_string()
                    } else {
                        "ВКЛЮЧИТ звук".to_string()
                    };
                }
                if let Some(level) = number_field(&m, "level") {
                    return format!("УСТАНОВИТ громкость {}%", level.round());
                }
                if let Some(delta) = number_field(&m, "delta") {
                    let word = if delta >= 0.0 {
                        "громче"
                    } else {
                        "тише"
                    };
                    return format!("СДЕЛАЕТ {word} на {}%", delta.abs().round());
                }
                "ПОКАЖЕТ текущую громкость".to_string()
            }
            Err(_) => "ИЗМЕНИТ громкость (аргументы повреждены)".to_string(),
        }
    }
    fn postcondition(&self) -> Postcondition {
        // Звук меняется, экран — нет: проверка смены интерфейса дала бы
        // ложное «изменений не видно» при честно изменённой громкости.
        Postcondition::NoChange
    }
}

// ─── 10. таймер ───────────────────────────────────────────────────────────

/// Сигнал по истечении таймера.
///
/// Трейт, а не прямой вызов платформы: инструментам ядра запрещено зависеть
/// от `ixi-platform` (граница слоёв), а звук — это платформа. Реализацию
/// передаёт composition root; без неё таймер честно отказывается.
pub trait Alarm: Send + Sync {
    /// Подать сигнал человеку: короткий звук и, если есть, голос.
    fn ring(&self, label: &str);
}

/// Сигнал процесса.
///
/// Глобальный, потому что мост инструментов собирается свободной функцией без
/// доступа к состоянию `Runtime`, а таймер должен звенеть и в быстром пути
/// матчера, где `Runtime` не участвует. Явно переданный сигнал сильнее
/// общего — так тесты не зависят от порядка инициализации.
static ALARM: std::sync::OnceLock<Arc<dyn Alarm>> = std::sync::OnceLock::new();

/// Назначить общий сигнал таймера. Первый назначенный побеждает.
pub fn set_alarm(alarm: Arc<dyn Alarm>) {
    let _ = ALARM.set(alarm);
}

/// Общий сигнал, если он назначен.
pub fn global_alarm() -> Option<Arc<dyn Alarm>> {
    ALARM.get().cloned()
}

/// Инструмент «поставить таймер».
///
/// Отвечает сразу: таймер — это обещание будущего сигнала, а не ожидание.
/// Сигнал подаётся отдельным потоком, поэтому блокирующий `sleep` здесь
/// допустим и не держит ни исполнителя, ни очередь.
pub struct TimerSetTool {
    alarm: Option<Arc<dyn Alarm>>,
}

impl TimerSetTool {
    const NAME: &'static str = "timer.set";

    /// Самая длинная дистанция таймера: сутки. Дольше — это уже календарь,
    /// а не таймер, и обещать такое голосом нечестно.
    const MAX_SECONDS: f64 = 86_400.0;

    /// Инструмент с явным сигналом (тесты и нестандартные сборки).
    pub fn with_alarm(alarm: Arc<dyn Alarm>) -> Self {
        Self { alarm: Some(alarm) }
    }

    /// Инструмент с общим сигналом процесса.
    pub fn new() -> Self {
        Self { alarm: None }
    }
}

impl Default for TimerSetTool {
    fn default() -> Self {
        Self::new()
    }
}

/// Длительность по-человечески: «45 с», «5 мин», «1 мин 30 с».
fn human_duration(total: f64) -> String {
    let total = total.round().max(0.0) as u64;
    let minutes = total / 60;
    let seconds = total % 60;
    match (minutes, seconds) {
        (0, seconds) => format!("{seconds} с"),
        (minutes, 0) => format!("{minutes} мин"),
        (minutes, seconds) => format!("{minutes} мин {seconds} с"),
    }
}

impl ToolExecutor for TimerSetTool {
    fn name(&self) -> &str {
        Self::NAME
    }
    fn execute(
        &self,
        args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let alarm = self.alarm.clone();
        boxed(async move {
            let map = args_or_fail(&args)?;
            let minutes = number_field(&map, "minutes").unwrap_or(0.0);
            let seconds = number_field(&map, "seconds").unwrap_or(0.0);
            let total = minutes * 60.0 + seconds;
            if !total.is_finite() || total <= 0.0 {
                return Err(OperationResult::failure(
                    "таймер не поставлен",
                    "длительность должна быть больше нуля",
                ));
            }
            if total > Self::MAX_SECONDS {
                return Err(OperationResult::failure(
                    "таймер не поставлен: дольше суток",
                    "duration exceeds 24 hours",
                ));
            }
            let alarm = alarm.or_else(global_alarm);
            let Some(alarm) = alarm else {
                return Ok(OperationResult::unavailable(
                    "сигнал таймера не подключён",
                    "no alarm sink registered",
                ));
            };
            let label = str_field(&map, "label").unwrap_or("").trim().to_string();
            let wait = Duration::from_secs_f64(total);
            let spoken = human_duration(total);
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                tracing::info!(seconds = total, label = %label, "таймер сработал");
                alarm.ring(&label);
            });
            Ok(OperationResult::success(format!("таймер на {spoken}")))
        })
    }
}

impl ContractedTool for TimerSetTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "таймер: подать сигнал через заданное время".to_string(),
            input: InputSchema::new(&[("minutes", false), ("seconds", false), ("label", false)]),
            output_schema: "подтверждение с длительностью".to_string(),
            permissions: vec![],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            // Отменить уже запущенный таймер нечем: поток спит и не слушает
            // токен. Обещать отмену, которой нет, — хуже, чем не обещать.
            cancellable: false,
            max_retries: 0,
            external_output: false,
        }
    }
    fn describe_action(&self, args: &str) -> String {
        match args_or_fail(args) {
            Ok(m) => {
                let total = number_field(&m, "minutes").unwrap_or(0.0) * 60.0
                    + number_field(&m, "seconds").unwrap_or(0.0);
                format!("ПОСТАВИТ таймер на {}", human_duration(total))
            }
            Err(_) => "ПОСТАВИТ таймер (аргументы повреждены)".to_string(),
        }
    }
    fn postcondition(&self) -> Postcondition {
        Postcondition::NoChange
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
            version: TOOL_CONTRACT_VERSION,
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

    use ixi_core::result::OperationStatus;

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

    // ─── запись файла ─────────────────────────────────────────────────────

    fn write_tool(root: &Path) -> FileWriteTool {
        FileWriteTool {
            write_roots: vec![root.to_path_buf()],
        }
    }

    #[tokio::test]
    async fn file_write_creates_the_file_inside_the_root() {
        let dir = tempfile::tempdir().expect("каталог");
        let target = dir.path().join("sub").join("out.txt");
        let args = format!(
            r#"{{"path":{},"content":"391"}}"#,
            serde_json::to_string(&target.display().to_string()).expect("путь в JSON")
        );
        let outcome = write_tool(dir.path())
            .execute(&args, &CancellationToken::new())
            .await;
        assert_eq!(
            outcome.status,
            OperationStatus::Ok,
            "{:?}",
            outcome.technical_reason
        );
        assert_eq!(std::fs::read_to_string(&target).expect("файл"), "391");
    }

    #[tokio::test]
    async fn file_write_appends_when_asked() {
        let dir = tempfile::tempdir().expect("каталог");
        let target = dir.path().join("log.txt");
        let tool = write_tool(dir.path());
        for line in ["первая", "вторая"] {
            let args = format!(
                r#"{{"path":{},"content":"{line}\n","append":true}}"#,
                serde_json::to_string(&target.display().to_string()).expect("путь в JSON")
            );
            let outcome = tool.execute(&args, &CancellationToken::new()).await;
            assert_eq!(
                outcome.status,
                OperationStatus::Ok,
                "{:?}",
                outcome.technical_reason
            );
        }
        let text = std::fs::read_to_string(&target).expect("файл");
        assert_eq!(text, "первая\nвторая\n");
    }

    #[tokio::test]
    async fn file_write_rejects_paths_outside_the_roots() {
        let dir = tempfile::tempdir().expect("каталог");
        let outside = std::env::temp_dir().join("ixi-file-write-escape-test.txt");
        let args = format!(r#"{{"path":"{}","content":"нет"}}"#, outside.display());
        let outcome = write_tool(dir.path())
            .execute(&args, &CancellationToken::new())
            .await;
        assert_eq!(outcome.status, OperationStatus::Fail);
        assert!(!outside.exists(), "файл вне корней не должен создаваться");
    }

    #[tokio::test]
    async fn file_write_rejects_parent_escape() {
        let dir = tempfile::tempdir().expect("каталог");
        let args = format!(
            r#"{{"path":"{}","content":"нет"}}"#,
            dir.path().join("..").join("escape.txt").display()
        );
        let outcome = write_tool(dir.path())
            .execute(&args, &CancellationToken::new())
            .await;
        assert_eq!(outcome.status, OperationStatus::Fail);
    }

    #[tokio::test]
    async fn file_write_requires_path_and_content() {
        let dir = tempfile::tempdir().expect("каталог");
        let tool = write_tool(dir.path());
        for args in [r#"{}"#, r#"{"path":"a.txt"}"#, r#"{"content":"текст"}"#] {
            let outcome = tool.execute(args, &CancellationToken::new()).await;
            assert_eq!(outcome.status, OperationStatus::Fail, "args: {args}");
        }
    }

    #[tokio::test]
    async fn file_write_contract_promises_no_change() {
        let dir = tempfile::tempdir().expect("каталог");
        assert_eq!(
            write_tool(dir.path()).postcondition(),
            Postcondition::NoChange
        );
    }

    // ─── громкость ─────────────────────────────────────────────────────────

    /// Подставная звуковая подсистема: запоминает, что у неё попросили.
    struct FakeVolume {
        state: std::sync::Mutex<Volume>,
        last_call: std::sync::Mutex<&'static str>,
    }

    impl FakeVolume {
        fn new(percent: f32, muted: bool) -> Arc<Self> {
            Arc::new(Self {
                state: std::sync::Mutex::new(Volume { percent, muted }),
                last_call: std::sync::Mutex::new("none"),
            })
        }

        fn current(&self) -> Volume {
            *self.state.lock().expect("состояние громкости")
        }
    }

    impl VolumeController for FakeVolume {
        fn state(&self) -> Result<Volume, String> {
            *self.last_call.lock().expect("журнал вызовов") = "state";
            Ok(self.current())
        }

        fn set_percent(&self, percent: f32) -> Result<Volume, String> {
            *self.last_call.lock().expect("журнал вызовов") = "set_percent";
            let mut state = self.state.lock().expect("состояние громкости");
            state.percent = percent.clamp(0.0, 100.0);
            Ok(*state)
        }

        fn set_muted(&self, muted: bool) -> Result<Volume, String> {
            *self.last_call.lock().expect("журнал вызовов") = "set_muted";
            let mut state = self.state.lock().expect("состояние громкости");
            state.muted = muted;
            Ok(*state)
        }
    }

    #[tokio::test]
    async fn volume_level_is_set_to_the_asked_percent() {
        let controller = FakeVolume::new(30.0, false);
        let tool = VolumeSetTool::new(controller.clone());
        let outcome = tool
            .execute(r#"{"level":55}"#, &CancellationToken::new())
            .await;
        assert_eq!(outcome.status, OperationStatus::Ok);
        assert!((controller.current().percent - 55.0).abs() < f32::EPSILON);
        assert_eq!(outcome.data.as_deref(), Some("55%"));
    }

    #[tokio::test]
    async fn a_relative_step_starts_from_the_current_level() {
        // Матчер подставляет группы захвата строками: «громкость 50» приходит
        // как "50", а не как число. Оба вида обязаны работать.
        let controller = FakeVolume::new(20.0, false);
        let tool = VolumeSetTool::new(controller.clone());
        tool.execute(r#"{"level":"50"}"#, &CancellationToken::new())
            .await;
        assert!((controller.current().percent - 50.0).abs() < f32::EPSILON);

        tool.execute(r#"{"delta":-15}"#, &CancellationToken::new())
            .await;
        assert!((controller.current().percent - 35.0).abs() < f32::EPSILON);
    }

    #[tokio::test]
    async fn volume_steps_stop_at_the_edges_instead_of_wrapping() {
        let controller = FakeVolume::new(95.0, false);
        let tool = VolumeSetTool::new(controller.clone());
        tool.execute(r#"{"delta":30}"#, &CancellationToken::new())
            .await;
        assert!((controller.current().percent - 100.0).abs() < f32::EPSILON);

        tool.execute(r#"{"delta":-500}"#, &CancellationToken::new())
            .await;
        assert!((controller.current().percent - 0.0).abs() < f32::EPSILON);
    }

    #[tokio::test]
    async fn muting_does_not_change_the_level() {
        let controller = FakeVolume::new(40.0, false);
        let tool = VolumeSetTool::new(controller.clone());
        let outcome = tool
            .execute(r#"{"muted":true}"#, &CancellationToken::new())
            .await;
        assert_eq!(outcome.status, OperationStatus::Ok);
        assert!(controller.current().muted);
        assert!((controller.current().percent - 40.0).abs() < f32::EPSILON);
        assert_eq!(
            outcome.data.as_deref(),
            Some("звук выключен (40%)"),
            "ответ обязан назвать и режим, и уровень"
        );
    }

    #[tokio::test]
    async fn without_a_controller_the_tool_refuses_instead_of_pretending() {
        let tool = VolumeSetTool::without_controller();
        let outcome = tool
            .execute(r#"{"level":50}"#, &CancellationToken::new())
            .await;
        assert_eq!(
            outcome.status,
            OperationStatus::Unavailable,
            "без звуковой подсистемы «громкость изменена» было бы ложью"
        );
    }

    // ─── таймер ────────────────────────────────────────────────────────────

    /// Подставной сигнал: запоминает, когда и с какой подписью прозвенел.
    struct RecordingAlarm {
        rings: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl Alarm for RecordingAlarm {
        fn ring(&self, label: &str) {
            self.rings
                .lock()
                .expect("журнал сигналов")
                .push(label.to_string());
        }
    }

    #[tokio::test]
    async fn a_timer_answers_at_once_and_rings_afterwards() {
        let rings = Arc::new(std::sync::Mutex::new(Vec::new()));
        let tool = TimerSetTool::with_alarm(Arc::new(RecordingAlarm {
            rings: Arc::clone(&rings),
        }));
        let started = Instant::now();
        let outcome = tool
            .execute(
                r#"{"seconds":0.05,"label":"чай"}"#,
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(outcome.status, OperationStatus::Ok);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "таймер обязан ответить сразу, а не ждать своего срока"
        );
        assert!(
            rings.lock().expect("журнал сигналов").is_empty(),
            "сигнал не должен звенеть раньше срока"
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        while rings.lock().expect("журнал сигналов").is_empty() && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            rings.lock().expect("журнал сигналов").as_slice(),
            ["чай".to_string()],
            "сигнал должен прозвенеть ровно один раз"
        );
    }

    #[tokio::test]
    async fn a_timer_needs_a_positive_duration() {
        let tool = TimerSetTool::with_alarm(Arc::new(RecordingAlarm {
            rings: Arc::new(std::sync::Mutex::new(Vec::new())),
        }));
        for args in [r#"{"seconds":0}"#, r#"{"minutes":-5}"#, r#"{}"#] {
            let outcome = tool.execute(args, &CancellationToken::new()).await;
            assert_eq!(
                outcome.status,
                OperationStatus::Fail,
                "нулевой или отрицательный срок — не таймер: {args}"
            );
        }
    }

    #[tokio::test]
    async fn a_timer_longer_than_a_day_is_refused() {
        let tool = TimerSetTool::with_alarm(Arc::new(RecordingAlarm {
            rings: Arc::new(std::sync::Mutex::new(Vec::new())),
        }));
        let outcome = tool
            .execute(r#"{"minutes":1500}"#, &CancellationToken::new())
            .await;
        assert_eq!(outcome.status, OperationStatus::Fail);
        assert!(
            outcome.user_message.unwrap_or_default().contains("суток"),
            "отказ обязан называть причину"
        );
    }

    #[tokio::test]
    async fn without_an_alarm_the_timer_refuses() {
        // Явного сигнала нет, общий в тестах не назначается: честный отказ.
        let tool = TimerSetTool::new();
        if global_alarm().is_some() {
            // Другой тест процесса уже назначил общий сигнал — тогда проверять
            // нечего, и это не ошибка этой сборки.
            return;
        }
        let outcome = tool
            .execute(r#"{"minutes":1}"#, &CancellationToken::new())
            .await;
        assert_eq!(outcome.status, OperationStatus::Unavailable);
    }

    /// Привычные названия переводятся в программы каждой системы.
    #[test]
    fn app_names_resolve_per_operating_system() {
        let none = |_: &str| false;
        assert_eq!(
            resolve_app_name_for("windows", "Калькулятор", &none),
            "calc"
        );
        assert_eq!(resolve_app_name_for("windows", "notepad", &none), "notepad");
        assert_eq!(resolve_app_name_for("windows", "chrome", &none), "chrome");
        // Без найденных программ берётся первый кандидат, а не пустая строка.
        assert_eq!(
            resolve_app_name_for("linux", "калькулятор", &none),
            "gnome-calculator"
        );
        // Найденная в PATH программа предпочтительнее первой в списке.
        let only_kcalc = |program: &str| program == "kcalc";
        assert_eq!(
            resolve_app_name_for("linux", "calculator", &only_kcalc),
            "kcalc"
        );
        // Незнакомое имя на Linux остаётся как есть (в нижнем регистре).
        assert_eq!(resolve_app_name_for("linux", "Firefox", &none), "firefox");
    }

    /// «Браузер» без адреса одинаково отвергается на всех системах.
    #[test]
    fn browser_alias_is_blank_on_every_system() {
        let none = |_: &str| false;
        for os in ["windows", "linux", "macos"] {
            assert_eq!(resolve_app_name_for(os, "браузер", &none), "about:blank");
        }
    }

    /// `url.open` сообщает адрес и прямо говорит, что переход не подтверждён.
    ///
    /// Иначе модель считает «передан браузеру» доказанным «сайт открылся»:
    /// так и случилось в живом прогоне 2026-11-01 на 9B.
    #[test]
    fn url_open_reports_the_address_but_not_a_completed_navigation() {
        let note = opened_url_note("https://example.com/page");
        assert!(note.contains("https://example.com/page"), "{note}");
        assert!(note.contains("не подтверждён"), "{note}");
        assert!(note.contains("window.list"), "{note}");
    }

    /// Честные URL обязаны проходить проверку: параметры через `&` и
    /// процентное кодирование — это стандарт, а не атака. Прогон
    /// 2026-11-02: проверка отклоняла большинство реальных ссылок, модель
    /// получала «URL отклонён проверкой безопасности» на ровном месте.
    #[test]
    fn real_world_urls_pass_the_safety_check() {
        for url in [
            "https://www.youtube.com/watch?v=abc&list=xyz",
            "https://www.metеoblue.com/ru/%D0%BF%D0%BE%D0%B3%D0%BE%D0%B4%D0%B0",
            "https://ru.wikipedia.org/wiki/%D0%9C%D0%BE%D1%81%D0%BA%D0%B2%D0%B0",
            "https://example.com/path?q=тест",
            "http://example.com/a'b",
        ] {
            assert!(is_safe_url(url), "отклонён честный URL: {url}");
        }
        for url in [
            "javascript:alert(1)",
            "example.com",                    // нет схемы
            "https://example.com/a b",        // пробел
            "https://example.com/\"quoted\"", // кавычки
        ] {
            assert!(!is_safe_url(url), "пропущен опасный URL: {url}");
        }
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
            vec![dir.path().to_path_buf()],
            dir.path().join("notes"),
        );
        let screen_agnostic = [
            "time.get",
            "sys.info",
            "file.find",
            "doc.read",
            "file.write",
            "proc.list",
            "note.create",
            "volume.set",
            "timer.set",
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
