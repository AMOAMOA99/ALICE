//! Удалённые хосты: реестр, состояние соединения и безопасные операции.
//!
//! Шаги 11.5–11.6 спеки. Три правила, которые здесь соблюдаются буквально:
//!
//! 1. **Секреты не хранятся открытым текстом.** [`HostRecord`] содержит только
//!    [`SecretRef`] — *ссылку* на источник секрета (переменную окружения или
//!    файл). Значение попадает только в окружение дочернего процесса удалённого
//!    клиента и никогда — в командную строку, файл реестра или журнал.
//! 2. **Операции предопределены.** [`RemoteOperation`] — закрытое перечисление;
//!    его аргументы проверяются ([`ServiceName`]), а текст команды собирается из
//!    фиксированного шаблона. Произвольный текст пользователя в удалённую
//!    оболочку не передаётся.
//! 3. **Административные действия требуют отдельного разрешения.** Операция с
//!    [`RemoteOperation::requires_admin`] выполняется только при `allow_admin`
//!    у хоста и при её наличии в списке разрешённых действий.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::capabilities::{CommandProbe, OsKind, PathCommandProbe};
use crate::error::{PlatformError, Result};
use crate::exec;

/// Источник секрета. Значение никогда не сериализуется вместе с хостом.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SecretRef {
    /// Секрета нет (например, вход по ключу без пароля).
    None,
    /// Значение берётся из переменной окружения ядра.
    Env {
        /// Имя переменной.
        var: String,
    },
    /// Значение берётся из файла (например, файл ключа или пароля).
    File {
        /// Путь к файлу.
        path: PathBuf,
    },
}

impl SecretRef {
    /// Получить значение секрета (в память вызывающего, не в журнал).
    pub fn resolve(&self) -> Result<Option<String>> {
        match self {
            Self::None => Ok(None),
            Self::Env { var } => match std::env::var(var) {
                Ok(value) if !value.is_empty() => Ok(Some(value)),
                _ => Err(PlatformError::unavailable(
                    format!("секрет хоста в переменной {var}"),
                    "переменная окружения не задана или пуста",
                )),
            },
            Self::File { path } => {
                let text = std::fs::read_to_string(path).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::NotFound {
                        PlatformError::not_found(format!(
                            "файл секрета: {}",
                            crate::error::display_path(path)
                        ))
                    } else {
                        PlatformError::denied(format!(
                            "файл секрета недоступен: {} ({error})",
                            crate::error::display_path(path)
                        ))
                    }
                })?;
                Ok(Some(text.trim_end_matches(['\r', '\n']).to_string()))
            }
        }
    }

    /// Описание источника для журнала и диагностики (без значения).
    pub fn describe(&self) -> String {
        match self {
            Self::None => "секрет не требуется".to_string(),
            Self::Env { var } => format!("переменная окружения {var}"),
            Self::File { path } => {
                format!("файл {}", crate::error::display_path(path))
            }
        }
    }

    /// Ссылка не содержит секрета открытым текстом по построению.
    pub fn is_reference_only(&self) -> bool {
        true
    }
}

/// Способ подключения к удалённому хосту.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionMethod {
    /// SSH (Linux-серверы).
    Ssh,
    /// Удалённая оболочка PowerShell (Windows-серверы).
    WinRm,
}

impl ConnectionMethod {
    /// Имя способа.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::WinRm => "winrm",
        }
    }
}

/// Состояние соединения с хостом.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    /// Проверка ещё не выполнялась.
    Unknown,
    /// Хост отвечает и вход разрешён.
    Reachable,
    /// Хост недоступен (сеть, служба, тайм-аут).
    Unreachable,
    /// Соединение есть, но вход отклонён.
    AuthFailed,
}

impl ConnectionState {
    /// Имя состояния.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "не проверено",
            Self::Reachable => "доступен",
            Self::Unreachable => "недоступен",
            Self::AuthFailed => "вход отклонён",
        }
    }
}

/// Имя проверяемой службы (аргумент административных операций).
///
/// Набор символов узкий намеренно: имя подставляется в текст команды удалённой
/// оболочки, поэтому всё, что может изменить структуру команды (кавычки,
/// разделители, подстановки), отвергается на входе.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceName(String);

impl ServiceName {
    /// Проверить и принять имя службы.
    pub fn parse(value: &str) -> Result<Self> {
        if value.is_empty() || value.len() > 128 {
            return Err(PlatformError::invalid(format!(
                "недопустимое имя службы: {value:?} (длина)"
            )));
        }
        let allowed = value.chars().all(|symbol| {
            symbol.is_ascii_alphanumeric()
                || matches!(symbol, ' ' | '@' | '.' | '_' | ':' | '+' | '-')
        });
        if !allowed {
            return Err(PlatformError::invalid(format!(
                "недопустимое имя службы: {value:?} (только буквы, цифры, пробел, @ . _ : + -)"
            )));
        }
        Ok(Self(value.to_string()))
    }

    /// Значение имени.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ServiceName {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// Вид предопределённой операции.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteOperationKind {
    /// Проверка соединения (ничего не меняет).
    Probe,
    /// Системная информация.
    SystemInfo,
    /// Перечень процессов.
    ListProcesses,
    /// Занятость накопителей.
    DiskUsage,
    /// Время работы.
    Uptime,
    /// Состояние службы.
    ServiceStatus,
    /// Перезапуск службы (административная операция).
    ServiceRestart,
    /// Последние строки журнала.
    LogTail,
}

impl RemoteOperationKind {
    /// Требует ли операция административного разрешения.
    pub fn requires_admin(self) -> bool {
        matches!(self, Self::ServiceRestart)
    }

    /// Имя вида операции.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Probe => "probe",
            Self::SystemInfo => "system_info",
            Self::ListProcesses => "list_processes",
            Self::DiskUsage => "disk_usage",
            Self::Uptime => "uptime",
            Self::ServiceStatus => "service_status",
            Self::ServiceRestart => "service_restart",
            Self::LogTail => "log_tail",
        }
    }
}

/// Предопределённая операция на удалённом хосте.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteOperation {
    /// Проверка соединения.
    Probe,
    /// Системная информация.
    SystemInfo,
    /// Перечень процессов.
    ListProcesses,
    /// Занятость накопителей.
    DiskUsage,
    /// Время работы.
    Uptime,
    /// Состояние службы.
    ServiceStatus(ServiceName),
    /// Перезапуск службы.
    ServiceRestart(ServiceName),
    /// Последние строки журнала.
    LogTail {
        /// Имя службы (или всего журнала, если не задано).
        unit: Option<ServiceName>,
        /// Сколько строк вернуть.
        lines: u16,
    },
}

impl RemoteOperation {
    /// Вид операции.
    pub fn kind(&self) -> RemoteOperationKind {
        match self {
            Self::Probe => RemoteOperationKind::Probe,
            Self::SystemInfo => RemoteOperationKind::SystemInfo,
            Self::ListProcesses => RemoteOperationKind::ListProcesses,
            Self::DiskUsage => RemoteOperationKind::DiskUsage,
            Self::Uptime => RemoteOperationKind::Uptime,
            Self::ServiceStatus(_) => RemoteOperationKind::ServiceStatus,
            Self::ServiceRestart(_) => RemoteOperationKind::ServiceRestart,
            Self::LogTail { .. } => RemoteOperationKind::LogTail,
        }
    }

    /// Операция требует административного разрешения?
    pub fn requires_admin(&self) -> bool {
        self.kind().requires_admin()
    }

    /// Последние строки журнала с проверкой границ.
    pub fn log_tail(unit: Option<ServiceName>, lines: u16) -> Result<Self> {
        if lines == 0 || lines > 500 {
            return Err(PlatformError::invalid(format!(
                "число строк журнала вне диапазона 1…500: {lines}"
            )));
        }
        Ok(Self::LogTail { unit, lines })
    }
}

/// Запись о удалённом хосте (без секретов).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostRecord {
    /// Короткое имя хоста в реестре.
    pub alias: String,
    /// Адрес (имя или IP).
    pub address: String,
    /// Порт подключения.
    pub port: u16,
    /// Тип операционной системы удалённого хоста.
    pub os: OsKind,
    /// Способ подключения.
    pub method: ConnectionMethod,
    /// Имя пользователя.
    pub user: String,
    /// Ссылка на секрет (не значение!).
    pub secret: SecretRef,
    /// Разрешённые виды операций.
    pub allowed_actions: Vec<RemoteOperationKind>,
    /// Разрешены ли административные действия.
    pub allow_admin: bool,
    /// Дополнительные ограничения словами (для оператора и журнала).
    pub restrictions: Vec<String>,
    /// Время последней проверки (секунды Unix).
    pub last_check: Option<u64>,
    /// Состояние соединения.
    pub state: ConnectionState,
    /// Принимать незнакомый ключ хоста (доверие «при первом подключении»).
    pub accept_new_host_key: bool,
}

impl HostRecord {
    /// Создать запись с безопасными значениями по умолчанию.
    pub fn new(
        alias: impl Into<String>,
        address: impl Into<String>,
        os: OsKind,
        method: ConnectionMethod,
        user: impl Into<String>,
    ) -> Self {
        let port = match method {
            ConnectionMethod::Ssh => 22,
            ConnectionMethod::WinRm => 5985,
        };
        Self {
            alias: alias.into(),
            address: address.into(),
            port,
            os,
            method,
            user: user.into(),
            secret: SecretRef::None,
            allowed_actions: Vec::new(),
            allow_admin: false,
            restrictions: Vec::new(),
            last_check: None,
            state: ConnectionState::Unknown,
            accept_new_host_key: false,
        }
    }

    /// Разрешить вид операции.
    pub fn allow(mut self, kind: RemoteOperationKind) -> Self {
        if !self.allowed_actions.contains(&kind) {
            self.allowed_actions.push(kind);
        }
        self
    }

    /// Разрешить административные действия.
    pub fn with_admin(mut self) -> Self {
        self.allow_admin = true;
        self
    }

    /// Задать секрет ссылкой.
    pub fn with_secret(mut self, secret: SecretRef) -> Self {
        self.secret = secret;
        self
    }

    /// Разрешить незнакомый ключ хоста.
    pub fn trusting_new_host_key(mut self) -> Self {
        self.accept_new_host_key = true;
        self
    }

    /// Проверить запись перед регистрацией.
    pub fn validate(&self) -> Result<()> {
        validate_alias(&self.alias)?;
        if self.address.trim().is_empty() {
            return Err(PlatformError::invalid(format!(
                "у хоста {} пустой адрес",
                self.alias
            )));
        }
        if self.port == 0 {
            return Err(PlatformError::invalid(format!(
                "у хоста {} недопустимый порт",
                self.alias
            )));
        }
        if self.user.trim().is_empty() {
            return Err(PlatformError::invalid(format!(
                "у хоста {} не задан пользователь",
                self.alias
            )));
        }
        if self.method == ConnectionMethod::Ssh && self.os != OsKind::Linux {
            // Не ошибка, но такое сочетание требует явного ограничения.
            if self.restrictions.is_empty() {
                return Err(PlatformError::invalid(format!(
                    "хост {}: SSH с типом ОС {} требует хотя бы одного ограничения",
                    self.alias, self.os
                )));
            }
        }
        Ok(())
    }

    /// Операция разрешена этому хосту?
    pub fn allows(&self, operation: &RemoteOperation) -> bool {
        let kind = operation.kind();
        if kind == RemoteOperationKind::Probe {
            return true;
        }
        if !self.allowed_actions.contains(&kind) {
            return false;
        }
        if kind.requires_admin() && !self.allow_admin {
            return false;
        }
        true
    }
}

/// Результат выполнения операции на удалённом хосте.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteOutput {
    /// Собранный текст команды (для аудита: шаблон фиксирован).
    pub command: String,
    /// Стандартный вывод.
    pub stdout: String,
    /// Стандартный поток ошибок.
    pub stderr: String,
    /// Код возврата.
    pub exit_code: i32,
}

/// Транспорт удалённого управления.
pub trait Transport: Send + Sync {
    /// Имя транспорта.
    fn name(&self) -> &'static str;

    /// Транспорт работоспособен в этой системе?
    fn available(&self) -> Result<()>;

    /// Собрать командную строку клиента (без выполнения).
    fn build_argv(&self, host: &HostRecord, operation: &RemoteOperation) -> Result<Vec<String>>;

    /// Текст команды, исполняемой на удалённой стороне.
    fn remote_command(&self, operation: &RemoteOperation) -> Result<String>;

    /// Выполнить операцию.
    fn run(
        &self,
        host: &HostRecord,
        operation: &RemoteOperation,
        timeout: Duration,
    ) -> Result<RemoteOutput>;
}

/// Общий шаг выполнения удалённой операции.
fn execute(
    program: &str,
    args: &[String],
    envs: &[(String, String)],
    command: String,
    operation: &RemoteOperation,
    transport: &str,
    timeout: Duration,
) -> Result<RemoteOutput> {
    tracing::debug!(
        transport,
        operation = operation.kind().as_str(),
        "выполняется удалённая операция"
    );
    let output = exec::run_with_env(program, args, timeout, envs)?;
    Ok(RemoteOutput {
        command,
        stdout: output.stdout,
        stderr: output.stderr,
        exit_code: output.exit_code,
    })
}

/// Транспорт SSH (Linux-серверы).
#[derive(Clone, Copy, Debug, Default)]
pub struct SshTransport;

impl SshTransport {
    const NAME: &'static str = "ssh";
}

impl Transport for SshTransport {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn available(&self) -> Result<()> {
        if PathCommandProbe.has_command("ssh") {
            Ok(())
        } else {
            Err(PlatformError::unavailable(
                "удалённый доступ по SSH",
                "программа ssh не найдена в PATH",
            ))
        }
    }

    fn remote_command(&self, operation: &RemoteOperation) -> Result<String> {
        let command = match operation {
            RemoteOperation::Probe => "true".to_string(),
            RemoteOperation::SystemInfo => "uname -a".to_string(),
            RemoteOperation::ListProcesses => "ps -eo pid=,comm=".to_string(),
            RemoteOperation::DiskUsage => "df -h".to_string(),
            RemoteOperation::Uptime => "uptime".to_string(),
            RemoteOperation::ServiceStatus(unit) => {
                format!("systemctl is-active {}", quote(unit.as_str()))
            }
            RemoteOperation::ServiceRestart(unit) => {
                format!("systemctl restart {}", quote(unit.as_str()))
            }
            RemoteOperation::LogTail { unit, lines } => match unit {
                Some(unit) => format!(
                    "journalctl -u {} -n {lines} --no-pager",
                    quote(unit.as_str())
                ),
                None => format!("journalctl -n {lines} --no-pager"),
            },
        };
        Ok(command)
    }

    fn build_argv(&self, host: &HostRecord, operation: &RemoteOperation) -> Result<Vec<String>> {
        let remote = self.remote_command(operation)?;
        let seconds = 10u64;
        let mut argv = vec![
            "-o".to_string(),
            "BatchMode=yes".to_string(),
            "-o".to_string(),
            "NumberOfPasswordPrompts=0".to_string(),
            "-o".to_string(),
            format!("ConnectTimeout={seconds}"),
            "-o".to_string(),
            format!(
                "StrictHostKeyChecking={}",
                if host.accept_new_host_key {
                    "accept-new"
                } else {
                    "yes"
                }
            ),
        ];
        if let SecretRef::File { path } = &host.secret {
            argv.push("-i".to_string());
            argv.push(crate::error::display_path(path));
        }
        argv.push("-p".to_string());
        argv.push(host.port.to_string());
        argv.push("-l".to_string());
        argv.push(host.user.clone());
        argv.push("--".to_string());
        argv.push(host.address.clone());
        argv.push(remote);
        Ok(argv)
    }

    fn run(
        &self,
        host: &HostRecord,
        operation: &RemoteOperation,
        timeout: Duration,
    ) -> Result<RemoteOutput> {
        self.available()?;
        let argv = self.build_argv(host, operation)?;
        let command = argv.last().cloned().unwrap_or_default();
        execute("ssh", &argv, &[], command, operation, self.name(), timeout)
    }
}

/// Транспорт удалённой оболочки PowerShell (Windows-серверы).
///
/// Секрет передаётся дочернему процессу через переменную окружения
/// `ALICE_REMOTE_SECRET`, а не через командную строку: значение секрета не
/// попадает ни в список процессов, ни в журнал.
#[derive(Clone, Copy, Debug, Default)]
pub struct WinRmTransport;

impl WinRmTransport {
    /// Имя переменной окружения, через которую передаётся секрет.
    pub const SECRET_ENV: &'static str = "ALICE_REMOTE_SECRET";
    const NAME: &'static str = "winrm";

    /// Тело удалённого скрипта для операции.
    fn script_body(operation: &RemoteOperation) -> Result<String> {
        let body = match operation {
            RemoteOperation::Probe => "$true".to_string(),
            RemoteOperation::SystemInfo => {
                "(Get-CimInstance Win32_OperatingSystem).Caption".to_string()
            }
            RemoteOperation::ListProcesses => {
                "Get-Process | Select-Object -First 100 Id,ProcessName | Format-Table -HideTableHeaders | Out-String".to_string()
            }
            RemoteOperation::DiskUsage => {
                "Get-PSDrive -PSProvider FileSystem | Select-Object Name,Used,Free | Format-Table -HideTableHeaders | Out-String".to_string()
            }
            RemoteOperation::Uptime => {
                "(Get-CimInstance Win32_OperatingSystem).LastBootUpTime".to_string()
            }
            RemoteOperation::ServiceStatus(name) => {
                format!("(Get-Service -Name '{}').Status", name.as_str())
            }
            RemoteOperation::ServiceRestart(name) => {
                format!("Restart-Service -Name '{}' -Force; 'перезапущено'", name.as_str())
            }
            RemoteOperation::LogTail { unit, lines } => {
                let unit = unit.as_ref().map(ServiceName::as_str).unwrap_or_default();
                if unit.is_empty() {
                    format!(
                        "Get-WinEvent -MaxEvents {lines} | Select-Object TimeCreated,ProviderName,Message | Format-List | Out-String"
                    )
                } else {
                    format!(
                        "Get-WinEvent -MaxEvents {lines} -FilterXPath \"*[System[Provider[@Name='{unit}']]]\" | Select-Object TimeCreated,Message | Format-List | Out-String"
                    )
                }
            }
        };
        Ok(body)
    }
}

impl Transport for WinRmTransport {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn available(&self) -> Result<()> {
        if PathCommandProbe.has_command("powershell") || PathCommandProbe.has_command("pwsh") {
            Ok(())
        } else {
            Err(PlatformError::unavailable(
                "удалённое управление Windows-сервером",
                "не найдены powershell/pwsh",
            ))
        }
    }

    fn remote_command(&self, operation: &RemoteOperation) -> Result<String> {
        Self::script_body(operation)
    }

    fn build_argv(&self, _host: &HostRecord, operation: &RemoteOperation) -> Result<Vec<String>> {
        let body = Self::script_body(operation)?;
        let script = format!(
            "$ErrorActionPreference='Stop'\n\
             $sec = ConvertTo-SecureString $env:{secret} -AsPlainText -Force\n\
             $cred = New-Object System.Management.Automation.PSCredential($env:ALICE_REMOTE_USER, $sec)\n\
             Invoke-Command -ComputerName $env:ALICE_REMOTE_HOST -Port $env:ALICE_REMOTE_PORT -Credential $cred -ScriptBlock {{ {body} }}",
            secret = Self::SECRET_ENV
        );
        Ok(vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-Command".to_string(),
            script,
        ])
    }

    fn run(
        &self,
        host: &HostRecord,
        operation: &RemoteOperation,
        timeout: Duration,
    ) -> Result<RemoteOutput> {
        self.available()?;
        let argv = self.build_argv(host, operation)?;
        let command = self.remote_command(operation)?;
        let program = if PathCommandProbe.has_command("powershell") {
            "powershell"
        } else {
            "pwsh"
        };
        let secret = host.secret.resolve()?;
        let mut envs: Vec<(String, String)> = vec![
            ("ALICE_REMOTE_USER".to_string(), host.user.clone()),
            ("ALICE_REMOTE_HOST".to_string(), host.address.clone()),
            ("ALICE_REMOTE_PORT".to_string(), host.port.to_string()),
        ];
        if let Some(value) = secret {
            // Секрет уходит только в окружение дочернего процесса, не в argv.
            envs.push((Self::SECRET_ENV.to_string(), value));
        }
        execute(
            program,
            &argv,
            &envs,
            command,
            operation,
            self.name(),
            timeout,
        )
    }
}

/// Заключить аргумент в одинарные кавычки для удалённой оболочки.
///
/// Допустимый набор символов [`ServiceName`] не содержит одинарной кавычки,
/// поэтому экранирование сводится к обрамлению; проверка всё равно выполняется.
fn quote(value: &str) -> String {
    debug_assert!(!value.contains('\''));
    format!("'{value}'")
}

/// Проверить имя хоста в реестре.
fn validate_alias(alias: &str) -> Result<()> {
    if alias.is_empty() || alias.len() > 64 {
        return Err(PlatformError::invalid(format!(
            "недопустимое имя хоста: {alias:?}"
        )));
    }
    let allowed = alias
        .chars()
        .all(|symbol| symbol.is_ascii_alphanumeric() || matches!(symbol, '.' | '-' | '_'));
    if !allowed {
        return Err(PlatformError::invalid(format!(
            "имя хоста содержит недопустимые символы: {alias:?}"
        )));
    }
    Ok(())
}

/// Текущее время в секундах Unix.
pub fn now_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Сервис удалённых хостов.
pub trait RemoteHostService: Send + Sync {
    /// Записи о хостах (без секретов).
    fn hosts(&self) -> Vec<HostRecord>;

    /// Запись об одном хосте.
    fn host(&self, alias: &str) -> Option<HostRecord>;

    /// Зарегистрировать хост (сохраняется на диск без секретов).
    fn register(&self, record: HostRecord) -> Result<()>;

    /// Забыть хост.
    fn forget(&self, alias: &str) -> Result<()>;

    /// Проверить соединение и обновить состояние.
    fn check(&self, alias: &str, timeout: Duration) -> Result<ConnectionState>;

    /// Выполнить предопределённую операцию.
    fn execute(
        &self,
        alias: &str,
        operation: &RemoteOperation,
        timeout: Duration,
    ) -> Result<RemoteOutput>;
}

/// Формат файла реестра хостов.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct RegistryFile {
    schema: u32,
    hosts: Vec<HostRecord>,
}

/// Реестр удалённых хостов с сохранением в JSON.
pub struct RemoteHostRegistry {
    path: PathBuf,
    hosts: Mutex<BTreeMap<String, HostRecord>>,
    transports: BTreeMap<ConnectionMethod, Arc<dyn Transport>>,
}

impl RemoteHostRegistry {
    /// Текущая версия схемы файла реестра.
    pub const SCHEMA: u32 = 1;

    /// Открыть реестр (файл создаётся при первой записи).
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let hosts = if path.exists() {
            let text = std::fs::read_to_string(&path).map_err(|error| {
                PlatformError::failed(format!(
                    "реестр хостов недоступен: {} ({error})",
                    crate::error::display_path(&path)
                ))
            })?;
            let parsed: RegistryFile = serde_json::from_str(&text).map_err(|error| {
                PlatformError::failed(format!(
                    "реестр хостов повреждён: {} ({error})",
                    crate::error::display_path(&path)
                ))
            })?;
            if parsed.schema != Self::SCHEMA {
                return Err(PlatformError::failed(format!(
                    "неподдерживаемая версия схемы реестра хостов: {}",
                    parsed.schema
                )));
            }
            let mut map = BTreeMap::new();
            for record in parsed.hosts {
                map.insert(record.alias.clone(), record);
            }
            map
        } else {
            BTreeMap::new()
        };

        let mut transports: BTreeMap<ConnectionMethod, Arc<dyn Transport>> = BTreeMap::new();
        transports.insert(ConnectionMethod::Ssh, Arc::new(SshTransport));
        transports.insert(ConnectionMethod::WinRm, Arc::new(WinRmTransport));

        Ok(Self {
            path,
            hosts: Mutex::new(hosts),
            transports,
        })
    }

    /// Путь к файлу реестра.
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Заменить транспорт для способа подключения (например, в тестах).
    pub fn set_transport(&mut self, method: ConnectionMethod, transport: Arc<dyn Transport>) {
        self.transports.insert(method, transport);
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, BTreeMap<String, HostRecord>>> {
        self.hosts
            .lock()
            .map_err(|_| PlatformError::failed("реестр хостов заблокирован после сбоя"))
    }

    fn transport(&self, method: ConnectionMethod) -> Result<Arc<dyn Transport>> {
        self.transports.get(&method).cloned().ok_or_else(|| {
            PlatformError::unsupported(format!("способ подключения {}", method.as_str()))
        })
    }

    fn save_with(&self, hosts: &BTreeMap<String, HostRecord>) -> Result<()> {
        let file = RegistryFile {
            schema: Self::SCHEMA,
            hosts: hosts.values().cloned().collect(),
        };
        let text = serde_json::to_string_pretty(&file)
            .map_err(|error| PlatformError::failed(format!("сериализация реестра: {error}")))?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                PlatformError::failed(format!(
                    "каталог реестра недоступен: {} ({error})",
                    crate::error::display_path(parent)
                ))
            })?;
        }
        std::fs::write(&self.path, text).map_err(|error| {
            PlatformError::failed(format!(
                "реестр хостов не сохранён: {} ({error})",
                crate::error::display_path(&self.path)
            ))
        })
    }

    fn update_state(&self, alias: &str, state: ConnectionState) -> Result<ConnectionState> {
        let mut hosts = self.lock()?;
        let record = hosts
            .get_mut(alias)
            .ok_or_else(|| PlatformError::not_found(format!("хост не зарегистрирован: {alias}")))?;
        record.state = state;
        record.last_check = Some(now_seconds());
        self.save_with(&hosts)?;
        Ok(state)
    }

    /// Соединение с хостом и его тип ОС.
    fn classify(host: &HostRecord, output: &RemoteOutput) -> ConnectionState {
        if output.exit_code == 0 {
            return ConnectionState::Reachable;
        }
        let text = format!("{}{}", output.stderr, output.stdout).to_ascii_lowercase();
        if text.contains("permission denied")
            || text.contains("authentication failed")
            || text.contains("access is denied")
        {
            return ConnectionState::AuthFailed;
        }
        if host.method == ConnectionMethod::Ssh && output.exit_code == 255 {
            // SSH использует 255 для собственных ошибок (сеть, ключ, аутентификация).
            if text.contains("host key verification failed") {
                return ConnectionState::Unreachable;
            }
        }
        ConnectionState::Unreachable
    }
}

impl RemoteHostService for RemoteHostRegistry {
    fn hosts(&self) -> Vec<HostRecord> {
        match self.lock() {
            Ok(hosts) => hosts.values().cloned().collect(),
            Err(_) => Vec::new(),
        }
    }

    fn host(&self, alias: &str) -> Option<HostRecord> {
        self.lock().ok().and_then(|hosts| hosts.get(alias).cloned())
    }

    fn register(&self, record: HostRecord) -> Result<()> {
        record.validate()?;
        let mut hosts = self.lock()?;
        hosts.insert(record.alias.clone(), record);
        self.save_with(&hosts)
    }

    fn forget(&self, alias: &str) -> Result<()> {
        let mut hosts = self.lock()?;
        if hosts.remove(alias).is_none() {
            return Err(PlatformError::not_found(format!(
                "хост не зарегистрирован: {alias}"
            )));
        }
        self.save_with(&hosts)
    }

    fn check(&self, alias: &str, timeout: Duration) -> Result<ConnectionState> {
        let host = self
            .host(alias)
            .ok_or_else(|| PlatformError::not_found(format!("хост не зарегистрирован: {alias}")))?;
        let transport = self.transport(host.method)?;
        transport.available()?;
        let outcome = transport.run(&host, &RemoteOperation::Probe, timeout);
        let state = match outcome {
            Ok(output) => Self::classify(&host, &output),
            Err(error) if error.is_unavailable() => return Err(error),
            Err(PlatformError::Timeout(_)) => ConnectionState::Unreachable,
            Err(_) => ConnectionState::Unreachable,
        };
        self.update_state(alias, state)
    }

    fn execute(
        &self,
        alias: &str,
        operation: &RemoteOperation,
        timeout: Duration,
    ) -> Result<RemoteOutput> {
        let host = self
            .host(alias)
            .ok_or_else(|| PlatformError::not_found(format!("хост не зарегистрирован: {alias}")))?;
        if !host.allows(operation) {
            let reason = if operation.requires_admin() && !host.allow_admin {
                format!(
                    "хост {}: административные действия не разрешены",
                    host.alias
                )
            } else {
                format!(
                    "хост {}: операция {} не разрешена (разрешено: {})",
                    host.alias,
                    operation.kind().as_str(),
                    if host.allowed_actions.is_empty() {
                        "ничего".to_string()
                    } else {
                        host.allowed_actions
                            .iter()
                            .map(|kind| kind.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                )
            };
            return Err(PlatformError::denied(reason));
        }
        let transport = self.transport(host.method)?;
        transport.available()?;
        transport.run(&host, operation, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh_host(alias: &str) -> HostRecord {
        HostRecord::new(
            alias,
            "10.0.0.5",
            OsKind::Linux,
            ConnectionMethod::Ssh,
            "alice",
        )
    }

    #[test]
    fn service_names_reject_shell_metacharacters() {
        for good in [
            "nginx",
            "nginx.service",
            "getty@tty1",
            "My Service",
            "foo+bar-baz",
        ] {
            assert!(
                ServiceName::parse(good).is_ok(),
                "должно быть принято: {good}"
            );
        }
        for bad in [
            "nginx; rm -rf /",
            "nginx'$(id)'",
            "nginx\"quoted\"",
            "nginx`id`",
            "nginx|cat",
            "nginx&&whoami",
            "nginx\nid",
            "",
        ] {
            let error = ServiceName::parse(bad).expect_err("должно быть отвергнуто");
            assert!(
                matches!(error, PlatformError::InvalidArgument(_)),
                "{bad}: {error}"
            );
        }
    }

    #[test]
    fn log_tail_lines_are_bounded() {
        assert!(RemoteOperation::log_tail(None, 0).is_err());
        assert!(RemoteOperation::log_tail(None, 501).is_err());
        assert!(RemoteOperation::log_tail(None, 100).is_ok());
    }

    #[test]
    fn ssh_command_uses_fixed_template_and_quoted_argument() {
        let transport = SshTransport;
        let command = transport
            .remote_command(&RemoteOperation::ServiceStatus(
                ServiceName::parse("nginx").expect("имя"),
            ))
            .expect("шаблон");
        assert_eq!(command, "systemctl is-active 'nginx'");
    }

    #[test]
    fn ssh_arguments_never_contain_the_user_text_as_shell_payload() {
        // Единственный аргумент, порождаемый из пользовательских данных, —
        // имя службы; оно проверено заранее и просто обрамлено кавычками.
        let transport = SshTransport;
        let host = ssh_host("server");
        let argv = transport
            .build_argv(
                &host,
                &RemoteOperation::ServiceRestart(ServiceName::parse("nginx").unwrap()),
            )
            .expect("argv");
        assert_eq!(argv[0], "-o");
        assert!(!argv.iter().any(|item| item.contains("sh -c")));
        assert!(argv.iter().any(|item| item == "systemctl restart 'nginx'"));
        assert!(argv.iter().any(|item| item == "--"));
        assert_eq!(
            argv.last().map(String::as_str),
            Some("systemctl restart 'nginx'")
        );
    }

    #[test]
    fn ssh_keeps_host_key_verification_on_by_default() {
        let transport = SshTransport;
        let host = ssh_host("server");
        let argv = transport
            .build_argv(&host, &RemoteOperation::Probe)
            .expect("argv");
        assert!(argv.iter().any(|item| item == "StrictHostKeyChecking=yes"));
        assert!(argv.iter().any(|item| item == "NumberOfPasswordPrompts=0"));

        let trusting = host.trusting_new_host_key();
        let argv = transport
            .build_argv(&trusting, &RemoteOperation::Probe)
            .expect("argv");
        assert!(argv
            .iter()
            .any(|item| item == "StrictHostKeyChecking=accept-new"));
    }

    #[test]
    fn winrm_script_never_contains_the_secret() {
        let transport = WinRmTransport;
        let host = HostRecord::new(
            "win",
            "10.0.0.6",
            OsKind::Windows,
            ConnectionMethod::WinRm,
            "alice",
        )
        .with_secret(SecretRef::Env {
            var: "ALICE_WIN_PASSWORD".to_string(),
        });
        std::env::set_var("ALICE_WIN_PASSWORD", "секрет-который-не-должен-утечь");
        let argv = transport
            .build_argv(
                &host,
                &RemoteOperation::ServiceStatus(ServiceName::parse("Spooler").unwrap()),
            )
            .expect("argv");
        let joined = argv.join(" ");
        assert!(!joined.contains("секрет-который-не-должен-утечь"));
        assert!(joined.contains(WinRmTransport::SECRET_ENV));
        assert!(joined.contains("Invoke-Command"));
        assert!(joined.contains("Spooler"));
        std::env::remove_var("ALICE_WIN_PASSWORD");
    }

    #[test]
    fn registry_persists_hosts_without_plaintext_secrets() {
        let temporary = tempfile::tempdir().expect("каталог");
        let path = temporary.path().join("hosts.json");
        let registry = RemoteHostRegistry::open(&path).expect("реестр");
        std::env::set_var("ALICE_TEST_SECRET", "значение-секрета-123");

        let host = ssh_host("prod")
            .with_secret(SecretRef::Env {
                var: "ALICE_TEST_SECRET".to_string(),
            })
            .allow(RemoteOperationKind::SystemInfo);
        registry.register(host).expect("регистрация");

        let text = std::fs::read_to_string(&path).expect("файл реестра");
        assert!(!text.contains("значение-секрета-123"));
        assert!(text.contains("ALICE_TEST_SECRET"));
        assert!(text.contains("\"kind\": \"env\""));

        let reopened = RemoteHostRegistry::open(&path).expect("повторное открытие");
        let stored = reopened.host("prod").expect("хост");
        assert_eq!(stored.address, "10.0.0.5");
        assert_eq!(stored.state, ConnectionState::Unknown);
        std::env::remove_var("ALICE_TEST_SECRET");
    }

    #[test]
    fn unregistered_host_is_not_found() {
        let temporary = tempfile::tempdir().expect("каталог");
        let registry =
            RemoteHostRegistry::open(temporary.path().join("hosts.json")).expect("реестр");
        assert!(matches!(
            registry.check("нет-такого", Duration::from_millis(50)),
            Err(PlatformError::NotFound(_))
        ));
    }

    #[test]
    fn disallowed_operation_is_denied() {
        let temporary = tempfile::tempdir().expect("каталог");
        let registry =
            RemoteHostRegistry::open(temporary.path().join("hosts.json")).expect("реестр");
        registry
            .register(ssh_host("prod").allow(RemoteOperationKind::SystemInfo))
            .expect("регистрация");

        let error = registry
            .execute("prod", &RemoteOperation::Uptime, Duration::from_millis(50))
            .expect_err("операция не разрешена");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
    }

    #[test]
    fn administrative_operation_requires_separate_permission() {
        let temporary = tempfile::tempdir().expect("каталог");
        let registry =
            RemoteHostRegistry::open(temporary.path().join("hosts.json")).expect("реестр");
        registry
            .register(ssh_host("prod").allow(RemoteOperationKind::ServiceRestart))
            .expect("регистрация");

        let restart = RemoteOperation::ServiceRestart(ServiceName::parse("nginx").unwrap());
        let error = registry
            .execute("prod", &restart, Duration::from_millis(50))
            .expect_err("нужно отдельное разрешение");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");

        registry
            .register(
                ssh_host("prod")
                    .allow(RemoteOperationKind::ServiceRestart)
                    .with_admin(),
            )
            .expect("регистрация с административными правами");
        assert!(registry.host("prod").expect("хост").allow_admin);
    }

    #[test]
    fn probe_is_always_allowed() {
        let host = ssh_host("prod");
        assert!(host.allows(&RemoteOperation::Probe));
        assert!(!host.allows(&RemoteOperation::SystemInfo));
    }

    #[test]
    fn host_alias_and_record_are_validated() {
        for bad in ["", "with space", "semi;colon", "slash/here"] {
            let error = ssh_host(bad).validate().expect_err("имя отвергнуто");
            assert!(
                matches!(error, PlatformError::InvalidArgument(_)),
                "{error}"
            );
        }
        let missing_user =
            HostRecord::new("ok", "10.0.0.5", OsKind::Linux, ConnectionMethod::Ssh, "");
        assert!(missing_user.validate().is_err());
    }

    #[test]
    fn secret_from_missing_env_var_is_unavailable_not_empty() {
        let reference = SecretRef::Env {
            var: "ALICE_НЕТ_ТАКОЙ_ПЕРЕМЕННОЙ".to_string(),
        };
        let error = reference.resolve().expect_err("секрета нет");
        assert!(error.is_unavailable(), "{error}");
        assert!(reference.is_reference_only());
        assert!(reference.describe().contains("ALICE_НЕТ_ТАКОЙ_ПЕРЕМЕННОЙ"));
    }

    #[test]
    fn connection_state_classification_distinguishes_auth_failures() {
        let host = ssh_host("prod");
        let reachable = RemoteOutput {
            command: "true".to_string(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
        };
        assert_eq!(
            RemoteHostRegistry::classify(&host, &reachable),
            ConnectionState::Reachable
        );

        let denied = RemoteOutput {
            command: "true".to_string(),
            stdout: String::new(),
            stderr: "alice@10.0.0.5: Permission denied (publickey).".to_string(),
            exit_code: 255,
        };
        assert_eq!(
            RemoteHostRegistry::classify(&host, &denied),
            ConnectionState::AuthFailed
        );

        let unreachable = RemoteOutput {
            command: "true".to_string(),
            stdout: String::new(),
            stderr: "ssh: connect to host 10.0.0.5 port 22: Connection timed out".to_string(),
            exit_code: 255,
        };
        assert_eq!(
            RemoteHostRegistry::classify(&host, &unreachable),
            ConnectionState::Unreachable
        );
    }

    #[test]
    fn registry_rejects_unknown_schema_version() {
        let temporary = tempfile::tempdir().expect("каталог");
        let path = temporary.path().join("hosts.json");
        std::fs::write(&path, "{\"schema\": 99, \"hosts\": []}").expect("запись");
        let error = RemoteHostRegistry::open(&path)
            .err()
            .expect("схема не поддерживается");
        assert!(matches!(error, PlatformError::Failed(_)), "{error}");
    }

    #[test]
    fn windows_operations_build_fixed_scripts() {
        let transport = WinRmTransport;
        let command = transport
            .remote_command(&RemoteOperation::SystemInfo)
            .expect("шаблон");
        assert!(command.contains("Win32_OperatingSystem"));
        let log = transport
            .remote_command(&RemoteOperation::LogTail {
                unit: None,
                lines: 20,
            })
            .expect("шаблон");
        assert!(log.contains("Get-WinEvent -MaxEvents 20"));
    }
}
