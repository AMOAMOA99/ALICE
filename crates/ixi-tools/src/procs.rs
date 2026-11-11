//! Процессы и службы для агента: обзор, объяснение, безопасное завершение.
//!
//! | Инструмент | Что делает | Риск |
//! |---|---|---|
//! | `proc.top` | самые «тяжёлые» процессы по памяти, группировка по имени | чтение |
//! | `proc.info` | сведения о процессе, родитель, дочерние, объяснение | чтение |
//! | `proc.terminate` | завершить процесс | высокий: с подтверждением человека |
//! | `service.list` | службы и их состояние | чтение |
//! | `service.status` | состояние одной службы | чтение |
//! | `service.control` | запустить, остановить, перезапустить службу | высокий |
//!
//! Слой не знает ОС: процессы и службы приходят через [`ProcessController`] и
//! [`ServiceController`], которые подключает ядро (ADR-0023).
//!
//! # Защита
//!
//! * Завершить нельзя: самого IXI, его родителей (оболочку, из которой он
//!   запущен), процессы-основу системы (`csrss`, `lsass`, `svchost`…) и защиту
//!   (`MsMpEng`). Это не обходится ни подтверждением, ни `force`.
//! * Системные компоненты из каталога Windows завершаются только с `force=true`.
//! * Перед завершением процесс ищется заново, а `name` сверяется: номер мог
//!   перейти другому процессу между просмотром и действием.
//! * Критичные службы (`RpcSs`, `EventLog`, `WinDefend`…) не останавливаются и не
//!   перезапускаются; запуск разрешён.
//!
//! Нагрузка на процессор здесь не измеряется: платформа отдаёт только память.

// Ошибка — единый контрактный `OperationResult` ядра, тот же, что уходит в
// шину как есть: `Box` поменял бы публичный контракт инструментов ради размера
// стека. То же решение, что в `files.rs`.
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;

use crate::base::{args_or_fail, boxed, str_field};
use crate::contract::{
    ContractedTool, InputSchema, Postcondition, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION,
};
use crate::fileops::human_size;

type Res = Result<OperationResult<String>, OperationResult<String>>;
type Exec = Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>;

/// Процесс как его видит инструмент.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessRow {
    /// Номер.
    pub pid: u32,
    /// Имя (`chrome.exe`).
    pub name: String,
    /// Исполняемый файл, если известен.
    pub executable: Option<String>,
    /// Занятая память, байт.
    pub memory_bytes: u64,
    /// Родитель.
    pub parent: Option<u32>,
}

/// Доступ к процессам системы.
pub trait ProcessController: Send + Sync {
    /// Все процессы.
    fn list(&self) -> Result<Vec<ProcessRow>, String>;
    /// Завершить процесс.
    fn terminate(&self, pid: u32, force: bool) -> Result<(), String>;
    /// Номер процесса самого IXI.
    fn self_pid(&self) -> u32 {
        std::process::id()
    }
}

/// Служба как её видит инструмент.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceRow {
    /// Имя службы.
    pub name: String,
    /// Работает ли.
    pub running: bool,
    /// Состояние словами (`running`, `stopped`, `start_pending`).
    pub state: String,
}

/// Действие над службой.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceAction {
    /// Запустить.
    Start,
    /// Остановить.
    Stop,
    /// Перезапустить.
    Restart,
}

/// Доступ к службам системы.
pub trait ServiceController: Send + Sync {
    /// Все службы.
    fn list(&self) -> Result<Vec<ServiceRow>, String>;
    /// Состояние одной службы.
    fn status(&self, name: &str) -> Result<ServiceRow, String>;
    /// Выполнить действие.
    fn control(&self, name: &str, action: ServiceAction) -> Result<(), String>;
}

// ─── политика ──────────────────────────────────────────────────────────────

/// Процессы-основа системы и защита: не завершаются никогда.
const PROTECTED_PROCESSES: &[&str] = &[
    "system",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsm.exe",
    "svchost.exe",
    "fontdrvhost.exe",
    "dwm.exe",
    "audiodg.exe",
    "msmpeng.exe",
    "securityhealthservice.exe",
];

/// Службы, остановка которых ломает систему или защиту.
const PROTECTED_SERVICES: &[&str] = &[
    "rpcss",
    "dcomlaunch",
    "rpceptmapper",
    "lsm",
    "samss",
    "eventlog",
    "plugplay",
    "power",
    "profsvc",
    "winmgmt",
    "cryptsvc",
    "brokerinfrastructure",
    "systemeventsbroker",
    "gpsvc",
    "schedule",
    "windefend",
    "mpssvc",
    "bfe",
    "wscsvc",
    "trustedinstaller",
    "keyiso",
    "lanmanserver",
    "lanmanworkstation",
    "nsi",
    "dhcp",
    "dnscache",
];

fn normalized(path: &str) -> String {
    path.to_lowercase().replace('/', "\\")
}

/// Номера процесса-предков (родитель, родитель родителя…), с защитой от циклов.
pub fn ancestors_of(rows: &[ProcessRow], pid: u32) -> HashSet<u32> {
    let parents: HashMap<u32, Option<u32>> = rows.iter().map(|row| (row.pid, row.parent)).collect();
    let mut seen = HashSet::new();
    let mut next = parents.get(&pid).copied().flatten();
    while let Some(parent) = next {
        if parent == 0 || !seen.insert(parent) {
            break;
        }
        next = parents.get(&parent).copied().flatten();
    }
    seen
}

/// Почему процесс нельзя завершать вовсе; `None` — можно (возможно, с `force`).
pub fn protected_process_reason(
    row: &ProcessRow,
    self_pid: u32,
    ancestors: &HashSet<u32>,
) -> Option<String> {
    if row.pid == self_pid {
        return Some("это сам IXI".to_string());
    }
    if ancestors.contains(&row.pid) {
        return Some("это оболочка, из которой запущен IXI".to_string());
    }
    let name = row.name.to_lowercase();
    if name.starts_with("ixi") {
        return Some("это часть IXI".to_string());
    }
    if PROTECTED_PROCESSES.contains(&name.as_str()) {
        return Some(format!("«{}» — основа системы или защиты", row.name));
    }
    None
}

/// Системный компонент из каталога Windows: завершается только с `force`.
pub fn needs_force(row: &ProcessRow) -> bool {
    row.executable.as_deref().is_some_and(|path| {
        let path = normalized(path);
        path.contains("\\windows\\system32\\")
            || path.contains("\\windows\\syswow64\\")
            || path.contains("\\windows\\winsxs\\")
    })
}

/// Критична ли служба (остановка и перезапуск запрещены).
pub fn protected_service(name: &str) -> bool {
    PROTECTED_SERVICES.contains(&name.to_lowercase().as_str())
}

/// Краткое объяснение известного процесса.
pub fn explain_process(name: &str) -> Option<&'static str> {
    Some(match name.to_lowercase().as_str() {
        "svchost.exe" => "хост системных служб Windows: внутри работают десятки служб",
        "explorer.exe" => "рабочий стол, панель задач и Проводник",
        "csrss.exe" => "клиент-серверная подсистема: окна и консоли; завершение роняет систему",
        "lsass.exe" => "проверка входа и безопасность; завершение роняет систему",
        "winlogon.exe" => "вход пользователя в систему и блокировка экрана",
        "wininit.exe" => "запуск системных служб при старте Windows",
        "services.exe" => "диспетчер служб Windows",
        "smss.exe" => "диспетчер сеансов Windows",
        "dwm.exe" => "композитор рабочего стола: рисует окна и эффекты",
        "system" => "ядро Windows и драйверы",
        "registry" => "кэш реестра в памяти ядра",
        "memory compression" => "сжатие страниц памяти в ядре, не отдельная программа",
        "msmpeng.exe" => "антивирус Microsoft Defender: проверка файлов в реальном времени",
        "searchindexer.exe" => "индексатор поиска Windows; нагружает диск после изменений файлов",
        "runtimebroker.exe" => "посредник разрешений для приложений Microsoft Store",
        "sihost.exe" => "оболочка Windows: уведомления и меню",
        "ctfmon.exe" => "ввод текста: раскладки, голосовой и рукописный ввод",
        "conhost.exe" => "окно консоли для командной строки",
        "taskmgr.exe" => "Диспетчер задач",
        "chrome.exe" => "браузер Google Chrome (обычно много процессов: вкладки, расширения)",
        "msedge.exe" => "браузер Microsoft Edge (много процессов по числу вкладок)",
        "firefox.exe" => "браузер Mozilla Firefox",
        "code.exe" => "редактор Visual Studio Code",
        "spoolsv.exe" => "диспетчер печати",
        "onedrive.exe" => "синхронизация OneDrive",
        "audiodg.exe" => "изоляция звуковых драйверов Windows",
        "fontdrvhost.exe" => "хост шрифтовых драйверов",
        "tiworker.exe" | "trustedinstaller.exe" => "установка обновлений Windows",
        _ => return None,
    })
}

fn fail(summary: &str, reason: impl Into<String>) -> OperationResult<String> {
    OperationResult::failure(summary, reason)
}

fn pid_field(map: &Map<String, Value>) -> Result<u32, OperationResult<String>> {
    let value = map
        .get("pid")
        .ok_or_else(|| fail("не указан процесс", "нет поля 'pid'"))?;
    let number = value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
        .ok_or_else(|| fail("аргументы неверны", "'pid' — целое число"))?;
    u32::try_from(number).map_err(|_| fail("аргументы неверны", "'pid' вне диапазона"))
}

fn limit_field(map: &Map<String, Value>, default: usize) -> usize {
    map.get("limit")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .map_or(default, |value| value.clamp(1, 200))
}

/// Состояние инструментов: подключённые контроллеры.
pub struct Ops {
    processes: Option<Arc<dyn ProcessController>>,
    services: Option<Arc<dyn ServiceController>>,
}

impl Ops {
    fn procs(&self) -> Result<&Arc<dyn ProcessController>, OperationResult<String>> {
        self.processes.as_ref().ok_or_else(|| {
            OperationResult::unavailable(
                "процессы недоступны на этой системе",
                "process controller missing",
            )
        })
    }

    fn svcs(&self) -> Result<&Arc<dyn ServiceController>, OperationResult<String>> {
        self.services.as_ref().ok_or_else(|| {
            OperationResult::unavailable(
                "службы недоступны на этой системе",
                "service controller missing",
            )
        })
    }

    fn top(&self, map: &Map<String, Value>) -> Res {
        let mut rows = self
            .procs()?
            .list()
            .map_err(|error| fail("процессы не прочитаны", error))?;
        let total = rows.len();
        if let Some(needle) = str_field(map, "filter").map(str::to_lowercase) {
            rows.retain(|row| row.name.to_lowercase().contains(&needle));
        }
        let limit = limit_field(map, 25);
        let sort = str_field(map, "sort").unwrap_or("memory");
        if !["memory", "name", "pid"].contains(&sort) {
            return Err(fail("аргументы неверны", "sort: memory, name или pid"));
        }
        if rows.is_empty() {
            return Ok(OperationResult::success(format!(
                "процессов: {total}; под фильтр ничего не подошло"
            )));
        }
        let mut text;
        if map.get("group").and_then(Value::as_bool) == Some(true) {
            let mut groups: HashMap<String, (String, usize, u64)> = HashMap::new();
            for row in &rows {
                let entry = groups
                    .entry(row.name.to_lowercase())
                    .or_insert_with(|| (row.name.clone(), 0, 0));
                entry.1 += 1;
                entry.2 = entry.2.saturating_add(row.memory_bytes);
            }
            let mut list: Vec<(String, usize, u64)> = groups.into_values().collect();
            match sort {
                "name" => list.sort_by_key(|item| item.0.to_lowercase()),
                "pid" => list.sort_by_key(|item| item.0.to_lowercase()),
                _ => list.sort_by_key(|item| std::cmp::Reverse(item.2)),
            }
            text = format!(
                "процессов: {total}; групп по имени: {} (память — рабочий набор)",
                list.len()
            );
            for (name, count, memory) in list.iter().take(limit) {
                text.push_str(&format!("\n{name}\t×{count}\t{}", human_size(*memory)));
            }
        } else {
            match sort {
                "name" => rows.sort_by_key(|row| row.name.to_lowercase()),
                "pid" => rows.sort_by_key(|row| row.pid),
                _ => rows.sort_by_key(|row| std::cmp::Reverse(row.memory_bytes)),
            }
            text = format!("процессов: {total}; показано {} (память — рабочий набор; нагрузка на процессор не измеряется)", rows.len().min(limit));
            for row in rows.iter().take(limit) {
                text.push_str(&format!(
                    "\n{}\t{}\t{}\tродитель {}",
                    row.pid,
                    row.name,
                    human_size(row.memory_bytes),
                    row.parent
                        .map_or_else(|| "—".to_string(), |parent| parent.to_string())
                ));
            }
        }
        Ok(OperationResult::success(text))
    }

    fn info(&self, map: &Map<String, Value>) -> Res {
        let pid = pid_field(map)?;
        let controller = self.procs()?;
        let rows = controller
            .list()
            .map_err(|error| fail("процессы не прочитаны", error))?;
        let row = rows
            .iter()
            .find(|row| row.pid == pid)
            .ok_or_else(|| fail("процесс не найден", format!("pid {pid} нет в списке")))?;
        let mut text = format!(
            "{} (pid {})\nпамять: {}\nфайл: {}",
            row.name,
            row.pid,
            human_size(row.memory_bytes),
            row.executable.as_deref().unwrap_or("неизвестен")
        );
        if let Some(parent) = row
            .parent
            .and_then(|id| rows.iter().find(|candidate| candidate.pid == id))
        {
            text.push_str(&format!("\nродитель: {} (pid {})", parent.name, parent.pid));
        }
        let children: Vec<&ProcessRow> = rows
            .iter()
            .filter(|child| child.parent == Some(pid))
            .collect();
        if !children.is_empty() {
            text.push_str(&format!("\nдочерних процессов: {}", children.len()));
            for child in children.iter().take(10) {
                text.push_str(&format!("\n  {} (pid {})", child.name, child.pid));
            }
        }
        match explain_process(&row.name) {
            Some(about) => text.push_str(&format!("\nчто это: {about}")),
            None => {
                text.push_str("\nчто это: нет в справочнике IXI; проверьте путь к файлу и издателя")
            }
        }
        let ancestors = ancestors_of(&rows, controller.self_pid());
        match protected_process_reason(row, controller.self_pid(), &ancestors) {
            Some(reason) => text.push_str(&format!("\nзавершение: запрещено ({reason})")),
            None if needs_force(row) => {
                text.push_str("\nзавершение: только с force=true (системный компонент)")
            }
            None => {
                text.push_str("\nзавершение: возможно (proc.terminate, потребуется подтверждение)")
            }
        }
        Ok(OperationResult::success(text))
    }

    fn terminate(&self, map: &Map<String, Value>) -> Res {
        let pid = pid_field(map)?;
        let force = map.get("force").and_then(Value::as_bool).unwrap_or(false);
        let controller = self.procs()?;
        let rows = controller
            .list()
            .map_err(|error| fail("процессы не прочитаны", error))?;
        let row = rows.iter().find(|row| row.pid == pid).ok_or_else(|| {
            fail(
                "процесс не найден",
                format!("pid {pid} нет в списке (мог уже завершиться)"),
            )
        })?;
        if let Some(expected) = str_field(map, "name") {
            if !row.name.eq_ignore_ascii_case(expected.trim()) {
                return Err(fail(
                    "процесс не тот",
                    format!("pid {pid} теперь «{}», а не «{expected}»: номер мог перейти другому процессу", row.name),
                ));
            }
        }
        let ancestors = ancestors_of(&rows, controller.self_pid());
        if let Some(reason) = protected_process_reason(row, controller.self_pid(), &ancestors) {
            return Err(fail(
                "завершение запрещено",
                format!("{reason}; не обходится подтверждением"),
            ));
        }
        if needs_force(row) && !force {
            return Err(fail(
                "системный компонент",
                format!(
                    "«{}» из каталога Windows завершается только с force=true",
                    row.name
                ),
            ));
        }
        let name = row.name.clone();
        controller.terminate(pid, force).map_err(|error| {
            fail(
                "процесс не завершён",
                format!("{name} (pid {pid}): {error}"),
            )
        })?;
        // Проверка результата: сигнал отправлен, но процесс мог не уйти.
        for _ in 0..8 {
            std::thread::sleep(Duration::from_millis(250));
            let still = controller
                .list()
                .map(|list| {
                    list.iter()
                        .any(|item| item.pid == pid && item.name.eq_ignore_ascii_case(&name))
                })
                .unwrap_or(false);
            if !still {
                return Ok(OperationResult::success(format!(
                    "процесс {name} (pid {pid}) завершён"
                )));
            }
        }
        Ok(OperationResult::partial(
            format!("сигнал завершения {name} (pid {pid}) отправлен"),
            "процесс ещё работает: возможно, закрывает файлы; повторите proc.info позже или force=true",
        ))
    }

    fn service_list(&self, map: &Map<String, Value>) -> Res {
        let mut rows = self
            .svcs()?
            .list()
            .map_err(|error| fail("службы не прочитаны", error))?;
        let total = rows.len();
        match str_field(map, "state").unwrap_or("all") {
            "all" => {}
            "running" => rows.retain(|row| row.running),
            "stopped" => rows.retain(|row| !row.running),
            _ => return Err(fail("аргументы неверны", "state: running, stopped или all")),
        }
        if let Some(needle) = str_field(map, "filter").map(str::to_lowercase) {
            rows.retain(|row| row.name.to_lowercase().contains(&needle));
        }
        let limit = limit_field(map, 60);
        if rows.is_empty() {
            return Ok(OperationResult::success(format!(
                "служб: {total}; под условия ничего не подошло"
            )));
        }
        let mut text = format!("служб: {total}; подошло {}", rows.len());
        for row in rows.iter().take(limit) {
            text.push_str(&format!("\n{}\t{}", row.name, row.state));
        }
        if rows.len() > limit {
            text.push_str(&format!("\n… показано {limit}; уточните filter или limit"));
        }
        Ok(OperationResult::success(text))
    }

    fn service_status(&self, map: &Map<String, Value>) -> Res {
        let name =
            str_field(map, "name").ok_or_else(|| fail("не указана служба", "нет поля 'name'"))?;
        let row = self
            .svcs()?
            .status(name)
            .map_err(|error| fail("состояние не получено", error))?;
        Ok(OperationResult::success(format!(
            "{}: {} ({})",
            row.name,
            row.state,
            if row.running {
                "работает"
            } else {
                "не работает"
            }
        )))
    }

    fn service_control(&self, map: &Map<String, Value>) -> Res {
        let name =
            str_field(map, "name").ok_or_else(|| fail("не указана служба", "нет поля 'name'"))?;
        if name.is_empty() || name.chars().count() > 256 || name.chars().any(char::is_control) {
            return Err(fail("аргументы неверны", "недопустимое имя службы"));
        }
        let (action, verb) = match str_field(map, "action") {
            Some("start") => (ServiceAction::Start, "запущена"),
            Some("stop") => (ServiceAction::Stop, "остановлена"),
            Some("restart") => (ServiceAction::Restart, "перезапущена"),
            _ => return Err(fail("аргументы неверны", "action: start, stop или restart")),
        };
        if action != ServiceAction::Start && protected_service(name) {
            return Err(fail(
                "служба защищена",
                format!("«{name}» критична для системы или защиты: остановка и перезапуск запрещены, запуск разрешён"),
            ));
        }
        let controller = self.svcs()?;
        controller
            .control(name, action)
            .map_err(|error| fail("служба не изменена", format!("{name}: {error}")))?;
        let after = controller
            .status(name)
            .map_or_else(|_| "состояние не прочитано".to_string(), |row| row.state);
        Ok(OperationResult::success(format!(
            "служба {name} {verb}; состояние сейчас: {after}"
        )))
    }
}

/// Исполнитель: проверка аргументов, отмена, работа в блокирующем пуле.
fn run<F>(ops: &Arc<Ops>, args: &str, cancel: &CancellationToken, op: F) -> Exec
where
    F: FnOnce(&Ops, &Map<String, Value>) -> Res + Send + 'static,
{
    let ops = Arc::clone(ops);
    let args = args.to_string();
    let cancel = cancel.clone();
    boxed(async move {
        let map = args_or_fail(&args)?;
        if cancel.is_cancelled() {
            return Err(OperationResult::cancelled("операция отменена до начала"));
        }
        tokio::task::spawn_blocking(move || op(&ops, &map))
            .await
            .map_err(|error| fail("операция прервана", error.to_string()))?
    })
}

fn contract(
    name: &str,
    description: &str,
    fields: &[(&str, bool)],
    output: &str,
    permission: &str,
    risk: RiskLevel,
) -> ToolContract {
    let changes = risk != RiskLevel::Low;
    ToolContract {
        name: name.to_string(),
        version: TOOL_CONTRACT_VERSION,
        description: description.to_string(),
        input: InputSchema::new(fields),
        output_schema: output.to_string(),
        permissions: vec![permission.to_string()],
        risk,
        resources: ResourceNeeds { lightweight: false },
        timeout: Duration::from_secs(if changes { 90 } else { 30 }),
        cancellable: true,
        // Завершение и управление службой не повторяются сами.
        max_retries: if changes { 0 } else { 1 },
        external_output: !changes,
    }
}

fn arg(args: &str, key: &str) -> String {
    serde_json::from_str::<Value>(args)
        .ok()
        .and_then(|value| {
            value.get(key).map(|found| match found {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
        })
        .unwrap_or_else(|| "?".to_string())
}

macro_rules! ops_tool {
    ($(#[$doc:meta])* $name:ident, $tool:literal, $desc:literal, $fields:expr, $out:literal,
     $permission:literal, $risk:expr, |$ops:ident, $map:ident| $body:expr, |$d_ops:ident, $d_args:ident| $describe:expr) => {
        $(#[$doc])*
        pub struct $name(pub Arc<Ops>);

        impl ToolExecutor for $name {
            fn name(&self) -> &str {
                $tool
            }
            fn execute(&self, args: &str, cancel: &CancellationToken) -> Exec {
                run(&self.0, args, cancel, |$ops: &Ops, $map: &Map<String, Value>| $body)
            }
        }

        impl ContractedTool for $name {
            fn contract(&self) -> ToolContract {
                contract($tool, $desc, $fields, $out, $permission, $risk)
            }
            fn describe_action(&self, args: &str) -> String {
                let $d_ops: &Ops = &self.0;
                let $d_args: &str = args;
                $describe
            }
            fn postcondition(&self) -> Postcondition {
                Postcondition::NoChange
            }
        }
    };
}

/// Описание процесса для окна подтверждения.
fn process_label(ops: &Ops, pid_text: &str) -> String {
    let found = pid_text.parse::<u32>().ok().and_then(|pid| {
        let rows = ops.processes.as_ref()?.list().ok()?;
        rows.into_iter().find(|row| row.pid == pid)
    });
    match found {
        Some(row) => format!(
            "процесс {} (pid {}, {}, {})",
            row.name,
            row.pid,
            human_size(row.memory_bytes),
            row.executable.as_deref().unwrap_or("файл неизвестен")
        ),
        None => format!("процесс pid {pid_text}"),
    }
}

ops_tool!(
    /// `proc.top`: процессы по памяти.
    ProcTopTool, "proc.top", "самые тяжёлые процессы по памяти (sort: memory|name|pid, group: по имени, filter, limit)",
    &[("sort", false), ("group", false), ("filter", false), ("limit", false)],
    "строки «pid, имя, память, родитель» либо группы по имени", "process.read", RiskLevel::Low,
    |ops, map| ops.top(map),
    |_ops, args| format!("БУДЕТ показан список процессов (только чтение), фильтр: {}", arg(args, "filter"))
);

ops_tool!(
    /// `proc.info`: сведения и объяснение процесса.
    ProcInfoTool, "proc.info", "сведения о процессе по pid: файл, родитель, дочерние, что это такое, можно ли завершить",
    &[("pid", true)],
    "несколько строк сведений", "process.read", RiskLevel::Low,
    |ops, map| ops.info(map),
    |_ops, args| format!("БУДУТ показаны сведения о процессе pid {} (только чтение)", arg(args, "pid"))
);

ops_tool!(
    /// `proc.terminate`: завершить процесс.
    ProcTerminateTool, "proc.terminate",
    "завершить процесс по pid (name — для сверки, чтобы не завершить чужой процесс с переиспользованным номером; force — для системных компонентов); основа системы и сам IXI защищены",
    &[("pid", true), ("name", false), ("force", false)],
    "итог завершения", "process.terminate", RiskLevel::High,
    |ops, map| ops.terminate(map),
    |ops, args| format!(
        "БУДЕТ ЗАВЕРШЁН {}. Несохранённые данные в нём пропадут",
        process_label(ops, &arg(args, "pid"))
    )
);

ops_tool!(
    /// `service.list`: службы.
    ServiceListTool, "service.list", "службы и их состояние (state: running|stopped|all, filter, limit)",
    &[("state", false), ("filter", false), ("limit", false)],
    "строки «имя, состояние»", "service.read", RiskLevel::Low,
    |ops, map| ops.service_list(map),
    |_ops, args| format!("БУДЕТ показан список служб (только чтение), фильтр: {}", arg(args, "filter"))
);

ops_tool!(
    /// `service.status`: состояние службы.
    ServiceStatusTool, "service.status", "состояние одной службы по имени",
    &[("name", true)],
    "имя, состояние", "service.read", RiskLevel::Low,
    |ops, map| ops.service_status(map),
    |_ops, args| format!("БУДЕТ показано состояние службы {} (только чтение)", arg(args, "name"))
);

ops_tool!(
    /// `service.control`: запустить, остановить, перезапустить службу.
    ServiceControlTool, "service.control",
    "запустить, остановить или перезапустить службу (action: start|stop|restart); нужны права администратора; критичные службы защищены",
    &[("name", true), ("action", true)],
    "итог и состояние после действия", "service.control", RiskLevel::High,
    |ops, map| ops.service_control(map),
    |_ops, args| format!("БУДЕТ ВЫПОЛНЕНО «{}» для службы {}", arg(args, "action"), arg(args, "name"))
);

/// Разрешения, которые должен выдать мост для этих инструментов.
pub const PROCESS_PERMISSIONS: [&str; 4] = [
    "process.read",
    "process.terminate",
    "service.read",
    "service.control",
];

/// Инструменты процессов и служб. Недоступный контроллер — нет его инструментов.
pub fn process_service_tools(
    processes: Option<Arc<dyn ProcessController>>,
    services: Option<Arc<dyn ServiceController>>,
) -> Vec<Arc<dyn ContractedTool>> {
    let have_processes = processes.is_some();
    let have_services = services.is_some();
    let ops = Arc::new(Ops {
        processes,
        services,
    });
    let mut tools: Vec<Arc<dyn ContractedTool>> = Vec::new();
    if have_processes {
        tools.push(Arc::new(ProcTopTool(Arc::clone(&ops))));
        tools.push(Arc::new(ProcInfoTool(Arc::clone(&ops))));
        tools.push(Arc::new(ProcTerminateTool(Arc::clone(&ops))));
    }
    if have_services {
        tools.push(Arc::new(ServiceListTool(Arc::clone(&ops))));
        tools.push(Arc::new(ServiceStatusTool(Arc::clone(&ops))));
        tools.push(Arc::new(ServiceControlTool(ops)));
    }
    tools
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use ixi_core::result::OperationStatus;
    use std::sync::Mutex;

    const ME: u32 = 100;

    fn row(pid: u32, name: &str, exe: Option<&str>, mb: u64, parent: Option<u32>) -> ProcessRow {
        ProcessRow {
            pid,
            name: name.to_string(),
            executable: exe.map(str::to_string),
            memory_bytes: mb * 1024 * 1024,
            parent,
        }
    }

    struct FakeProcs {
        rows: Mutex<Vec<ProcessRow>>,
        killed: Mutex<Vec<(u32, bool)>>,
        stubborn: bool,
    }

    impl ProcessController for FakeProcs {
        fn list(&self) -> Result<Vec<ProcessRow>, String> {
            Ok(self.rows.lock().unwrap().clone())
        }
        fn terminate(&self, pid: u32, force: bool) -> Result<(), String> {
            self.killed.lock().unwrap().push((pid, force));
            if !self.stubborn {
                self.rows.lock().unwrap().retain(|row| row.pid != pid);
            }
            Ok(())
        }
        fn self_pid(&self) -> u32 {
            ME
        }
    }

    struct FakeSvcs {
        rows: Mutex<Vec<ServiceRow>>,
        calls: Mutex<Vec<(String, ServiceAction)>>,
    }

    impl ServiceController for FakeSvcs {
        fn list(&self) -> Result<Vec<ServiceRow>, String> {
            Ok(self.rows.lock().unwrap().clone())
        }
        fn status(&self, name: &str) -> Result<ServiceRow, String> {
            self.rows
                .lock()
                .unwrap()
                .iter()
                .find(|row| row.name.eq_ignore_ascii_case(name))
                .cloned()
                .ok_or_else(|| "не найдена".to_string())
        }
        fn control(&self, name: &str, action: ServiceAction) -> Result<(), String> {
            self.calls.lock().unwrap().push((name.to_string(), action));
            Ok(())
        }
    }

    fn world(stubborn: bool) -> (Vec<Arc<dyn ContractedTool>>, Arc<FakeProcs>, Arc<FakeSvcs>) {
        let procs = Arc::new(FakeProcs {
            rows: Mutex::new(vec![
                row(4, "System", None, 1, Some(0)),
                row(
                    50,
                    "explorer.exe",
                    Some("C:\\Windows\\explorer.exe"),
                    200,
                    Some(4),
                ),
                row(60, "IXI.exe", Some("C:\\IXI\\IXI.exe"), 150, Some(50)),
                row(ME, "ixi-core-daemon.exe", None, 90, Some(60)),
                row(
                    200,
                    "chrome.exe",
                    Some("C:\\Chrome\\chrome.exe"),
                    400,
                    Some(50),
                ),
                row(
                    201,
                    "chrome.exe",
                    Some("C:\\Chrome\\chrome.exe"),
                    300,
                    Some(200),
                ),
                row(
                    300,
                    "notepad.exe",
                    Some("C:\\Windows\\System32\\notepad.exe"),
                    20,
                    Some(50),
                ),
                row(
                    400,
                    "svchost.exe",
                    Some("C:\\Windows\\System32\\svchost.exe"),
                    40,
                    Some(4),
                ),
            ]),
            killed: Mutex::new(Vec::new()),
            stubborn,
        });
        let svcs = Arc::new(FakeSvcs {
            rows: Mutex::new(vec![
                ServiceRow {
                    name: "Spooler".into(),
                    running: true,
                    state: "running".into(),
                },
                ServiceRow {
                    name: "BITS".into(),
                    running: false,
                    state: "stopped".into(),
                },
                ServiceRow {
                    name: "RpcSs".into(),
                    running: true,
                    state: "running".into(),
                },
            ]),
            calls: Mutex::new(Vec::new()),
        });
        let tools = process_service_tools(Some(procs.clone()), Some(svcs.clone()));
        (tools, procs, svcs)
    }

    fn call(tools: &[Arc<dyn ContractedTool>], name: &str, args: Value) -> OperationResult<String> {
        let tool = tools
            .iter()
            .find(|tool| tool.contract().name == name)
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(tool.execute(&args.to_string(), &CancellationToken::new()))
    }

    fn text(result: &OperationResult<String>) -> String {
        format!(
            "{} {}",
            result.data.clone().unwrap_or_default(),
            result.user_message.clone().unwrap_or_default()
        )
    }

    #[test]
    fn contracts_set_risk_and_permissions() {
        let (tools, _, _) = world(false);
        let by_name = |name: &str| {
            tools
                .iter()
                .find(|tool| tool.contract().name == name)
                .unwrap()
                .contract()
        };
        assert_eq!(by_name("proc.top").risk, RiskLevel::Low);
        assert_eq!(by_name("proc.terminate").risk, RiskLevel::High);
        assert_eq!(by_name("proc.terminate").max_retries, 0);
        assert_eq!(by_name("service.control").risk, RiskLevel::High);
        for tool in &tools {
            let permission = &tool.contract().permissions[0];
            assert!(
                PROCESS_PERMISSIONS.contains(&permission.as_str()),
                "{permission}"
            );
        }
        assert_eq!(process_service_tools(None, None).len(), 0);
    }

    #[test]
    fn top_sorts_by_memory_and_groups_by_name() {
        let (tools, _, _) = world(false);
        let plain = call(&tools, "proc.top", serde_json::json!({"limit": 2}));
        let body = text(&plain);
        let first = body.lines().nth(1).unwrap();
        assert!(first.contains("chrome.exe"), "{body}");
        let grouped = call(
            &tools,
            "proc.top",
            serde_json::json!({"group": true, "filter": "chrome"}),
        );
        assert!(text(&grouped).contains("×2"), "{}", text(&grouped));
        let bad = call(&tools, "proc.top", serde_json::json!({"sort": "cpu"}));
        assert_ne!(bad.status, OperationStatus::Ok);
    }

    #[test]
    fn info_explains_and_reports_protection() {
        let (tools, _, _) = world(false);
        let chrome = text(&call(&tools, "proc.info", serde_json::json!({"pid": 200})));
        assert!(
            chrome.contains("браузер Google Chrome") && chrome.contains("дочерних процессов: 1"),
            "{chrome}"
        );
        assert!(chrome.contains("завершение: возможно"), "{chrome}");
        let svchost = text(&call(
            &tools,
            "proc.info",
            serde_json::json!({"pid": "400"}),
        ));
        assert!(svchost.contains("запрещено"), "{svchost}");
        let notepad = text(&call(&tools, "proc.info", serde_json::json!({"pid": 300})));
        assert!(notepad.contains("force=true"), "{notepad}");
    }

    #[test]
    fn terminate_kills_an_ordinary_process_and_verifies() {
        let (tools, procs, _) = world(false);
        let done = call(
            &tools,
            "proc.terminate",
            serde_json::json!({"pid": 201, "name": "Chrome.exe"}),
        );
        assert_eq!(done.status, OperationStatus::Ok, "{done:?}");
        assert_eq!(procs.killed.lock().unwrap().as_slice(), &[(201, false)]);
        assert!(!procs.rows.lock().unwrap().iter().any(|row| row.pid == 201));
    }

    #[test]
    fn terminate_refuses_protected_self_ancestors_and_wrong_names() {
        let (tools, procs, _) = world(false);
        for pid in [4u32, 400, ME, 60, 50] {
            let result = call(
                &tools,
                "proc.terminate",
                serde_json::json!({"pid": pid, "force": true}),
            );
            assert_ne!(result.status, OperationStatus::Ok, "pid {pid}");
        }
        let mismatch = call(
            &tools,
            "proc.terminate",
            serde_json::json!({"pid": 200, "name": "firefox.exe"}),
        );
        assert_ne!(mismatch.status, OperationStatus::Ok);
        let missing = call(&tools, "proc.terminate", serde_json::json!({"pid": 9999}));
        assert_ne!(missing.status, OperationStatus::Ok);
        assert!(
            procs.killed.lock().unwrap().is_empty(),
            "ничего не должно быть завершено"
        );
    }

    #[test]
    fn system_component_needs_force() {
        let (tools, procs, _) = world(false);
        let refused = call(&tools, "proc.terminate", serde_json::json!({"pid": 300}));
        assert_ne!(refused.status, OperationStatus::Ok);
        assert!(procs.killed.lock().unwrap().is_empty());
        let forced = call(
            &tools,
            "proc.terminate",
            serde_json::json!({"pid": 300, "force": true}),
        );
        assert_eq!(forced.status, OperationStatus::Ok, "{forced:?}");
    }

    #[test]
    fn stubborn_process_is_reported_as_partial() {
        let (tools, _, _) = world(true);
        let result = call(&tools, "proc.terminate", serde_json::json!({"pid": 200}));
        assert_eq!(result.status, OperationStatus::Partial, "{result:?}");
    }

    #[test]
    fn confirmation_text_names_the_process() {
        let (tools, _, _) = world(false);
        let tool = tools
            .iter()
            .find(|tool| tool.contract().name == "proc.terminate")
            .unwrap();
        let described = tool.describe_action(r#"{"pid": 200}"#);
        assert!(
            described.contains("chrome.exe") && described.contains("400"),
            "{described}"
        );
        assert!(described.contains("пропадут"));
    }

    #[test]
    fn services_list_filter_and_control_rules() {
        let (tools, _, svcs) = world(false);
        let running = text(&call(
            &tools,
            "service.list",
            serde_json::json!({"state": "running"}),
        ));
        assert!(
            running.contains("Spooler") && !running.contains("BITS"),
            "{running}"
        );
        let status = text(&call(
            &tools,
            "service.status",
            serde_json::json!({"name": "bits"}),
        ));
        assert!(status.contains("stopped"), "{status}");
        let restarted = call(
            &tools,
            "service.control",
            serde_json::json!({"name": "Spooler", "action": "restart"}),
        );
        assert_eq!(restarted.status, OperationStatus::Ok, "{restarted:?}");
        let stop_protected = call(
            &tools,
            "service.control",
            serde_json::json!({"name": "rpcss", "action": "stop"}),
        );
        assert_ne!(stop_protected.status, OperationStatus::Ok);
        let start_protected = call(
            &tools,
            "service.control",
            serde_json::json!({"name": "RpcSs", "action": "start"}),
        );
        assert_eq!(start_protected.status, OperationStatus::Ok);
        let bad_action = call(
            &tools,
            "service.control",
            serde_json::json!({"name": "BITS", "action": "delete"}),
        );
        assert_ne!(bad_action.status, OperationStatus::Ok);
        assert_eq!(
            svcs.calls.lock().unwrap().len(),
            2,
            "защищённая остановка и неверное действие не дошли до системы"
        );
    }

    #[test]
    fn policy_helpers_behave() {
        let rows = vec![
            row(1, "a", None, 1, Some(2)),
            row(2, "b", None, 1, Some(3)),
            row(3, "c", None, 1, Some(1)),
        ];
        let chain = ancestors_of(&rows, 1);
        assert_eq!(chain, HashSet::from([2, 3, 1]), "цикл не зацикливает обход");
        assert!(protected_service("EventLog") && !protected_service("Spooler"));
        assert!(
            explain_process("SVCHOST.EXE").is_some() && explain_process("whatever.exe").is_none()
        );
        assert!(needs_force(&row(
            1,
            "x",
            Some("c:/windows/system32/x.exe"),
            1,
            None
        )));
        assert!(!needs_force(&row(1, "x", Some("C:\\Apps\\x.exe"), 1, None)));
    }
}
