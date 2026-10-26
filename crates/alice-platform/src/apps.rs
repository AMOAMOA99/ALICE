//! Запуск приложений через реестр зарегистрированных программ.
//!
//! Спека (Шаг 11.2) требует «запуска приложений», но произвольная команда из
//! текста пользователя — это готовый путь для инъекции. Поэтому запуск возможен
//! только для приложения, заранее зарегистрированного в реестре: программа и
//! базовые аргументы заданы кодом, а оболочка (`cmd`, `sh`) не участвует вообще.
//! Дополнительные аргументы передаются программе напрямую как отдельные
//! элементы argv.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use crate::error::{PlatformError, Result};
use crate::traits::{AppInfo, AppService, LaunchOutcome, LaunchRequest};

/// Запись реестра приложений.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    /// Идентификатор приложения.
    pub id: String,
    /// Читаемое имя.
    pub name: String,
    /// Программа.
    pub program: PathBuf,
    /// Аргументы, заданные регистрацией.
    pub args: Vec<String>,
    /// Рабочий каталог по умолчанию.
    pub working_dir: Option<PathBuf>,
}

impl AppEntry {
    /// Запись с программой без дополнительных аргументов.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        program: impl Into<PathBuf>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            program: program.into(),
            args: Vec::new(),
            working_dir: None,
        }
    }

    /// Добавить аргумент регистрации.
    pub fn with_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Задать рабочий каталог.
    pub fn with_working_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }
}

/// Реестр приложений и запуск через прямое создание процесса.
#[derive(Clone, Debug)]
pub struct CommandAppService {
    apps: BTreeMap<String, AppEntry>,
    wait_timeout: Duration,
}

impl Default for CommandAppService {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandAppService {
    /// Верхняя граница ожидания завершения процесса по умолчанию.
    pub const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(15);

    /// Пустой реестр.
    pub fn new() -> Self {
        Self {
            apps: BTreeMap::new(),
            wait_timeout: Self::DEFAULT_WAIT_TIMEOUT,
        }
    }

    /// Изменить верхнюю границу ожидания завершения.
    pub fn with_wait_timeout(mut self, timeout: Duration) -> Self {
        self.wait_timeout = timeout;
        self
    }

    /// Зарегистрировать приложение.
    pub fn register(&mut self, entry: AppEntry) -> Result<()> {
        validate_id(&entry.id)?;
        if entry.program.as_os_str().is_empty() {
            return Err(PlatformError::invalid(format!(
                "у приложения {} не задана программа",
                entry.id
            )));
        }
        for argument in &entry.args {
            reject_nul(argument)?;
        }
        self.apps.insert(entry.id.clone(), entry);
        Ok(())
    }

    /// Сведения о зарегистрированном приложении.
    pub fn get(&self, id: &str) -> Option<&AppEntry> {
        self.apps.get(id)
    }

    /// Построить процесс для запуска (без создания).
    fn build(&self, request: &LaunchRequest) -> Result<(AppEntry, Command)> {
        let entry = self.apps.get(&request.app).cloned().ok_or_else(|| {
            PlatformError::not_found(format!("приложение не зарегистрировано: {}", request.app))
        })?;
        for argument in &request.args {
            reject_nul(argument)?;
        }
        let mut command = Command::new(&entry.program);
        hide_console(&mut command);
        // Запускаемое приложение не наследует окружение ALICE целиком:
        // токен GitHub и ключи провайдеров ему не нужны. Явно заданные
        // ниже значения (рабочий каталог) добавляются поверх.
        crate::env::apply(&mut command);
        command.args(&entry.args).args(&request.args);
        if let Some(dir) = request
            .working_dir
            .clone()
            .or_else(|| entry.working_dir.clone())
        {
            command.current_dir(dir);
        }
        Ok((entry, command))
    }
}

impl AppService for CommandAppService {
    fn list(&self) -> Vec<AppInfo> {
        self.apps
            .values()
            .map(|entry| AppInfo {
                id: entry.id.clone(),
                name: entry.name.clone(),
                program: entry.program.clone(),
            })
            .collect()
    }

    fn launch(&self, request: &LaunchRequest) -> Result<LaunchOutcome> {
        let (entry, mut command) = self.build(request)?;
        // Второй запуск без аргументов не должен открывать второе окно:
        // поднимаем окно уже работающей программы (Windows). С аргументами
        // смысл запуска другой — там дедупликация не применяется.
        if request.args.is_empty() {
            #[cfg(windows)]
            if let Some(pid) = crate::windows::focus_running_app(&entry.program) {
                return Ok(LaunchOutcome {
                    pid,
                    exit_code: None,
                    reused: true,
                });
            }
        }
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                PlatformError::not_found(format!(
                    "программа приложения {} не найдена: {}",
                    entry.id,
                    crate::error::display_path(&entry.program)
                ))
            } else {
                PlatformError::failed(format!(
                    "не удалось запустить {}: {error}",
                    crate::error::display_path(&entry.program)
                ))
            }
        })?;
        let pid = child.id();
        if !request.wait {
            return Ok(LaunchOutcome {
                pid,
                exit_code: None,
                reused: false,
            });
        }
        let code = wait_with_timeout(&mut child, self.wait_timeout)?;
        Ok(LaunchOutcome {
            pid,
            exit_code: Some(code),
            reused: false,
        })
    }
}

/// Дождаться завершения процесса не дольше `timeout`.
fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<i32> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status.code().unwrap_or(-1)),
            Ok(None) => {
                if Instant::now() >= deadline {
                    return Err(PlatformError::timeout(format!(
                        "процесс {} не завершился за {:?}; он продолжает работу",
                        child.id(),
                        timeout
                    )));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                return Err(PlatformError::failed(format!(
                    "не удалось дождаться процесса {}: {error}",
                    child.id()
                )))
            }
        }
    }
}

/// Идентификатор приложения: узкий набор символов, без разделителей путей.
fn validate_id(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 64 {
        return Err(PlatformError::invalid(format!(
            "недопустимый идентификатор приложения: {id:?}"
        )));
    }
    let allowed = id
        .chars()
        .all(|symbol| symbol.is_ascii_alphanumeric() || matches!(symbol, '.' | '-' | '_'));
    if !allowed {
        return Err(PlatformError::invalid(format!(
            "идентификатор приложения содержит недопустимые символы: {id:?}"
        )));
    }
    Ok(())
}

/// Отвергнуть нулевой байт: он обрывает argv в системных вызовах.
fn reject_nul(argument: &str) -> Result<()> {
    if argument.contains('\0') {
        return Err(PlatformError::invalid(
            "аргумент содержит нулевой байт".to_string(),
        ));
    }
    Ok(())
}

/// Программа, которая завершается сразу с кодом 0 (для самопроверки).
pub fn immediate_exit_program() -> (PathBuf, Vec<String>) {
    if cfg!(windows) {
        (
            PathBuf::from("cmd.exe"),
            vec!["/C".to_string(), "exit 0".to_string()],
        )
    } else {
        (PathBuf::from("/bin/true"), Vec::new())
    }
}

/// Программа, которая работает дольше секунды (для проверки верхней границы).
pub fn slow_program() -> (PathBuf, Vec<String>) {
    if cfg!(windows) {
        (
            PathBuf::from("cmd.exe"),
            vec!["/C".to_string(), "ping -n 4 127.0.0.1 > nul".to_string()],
        )
    } else {
        (PathBuf::from("/bin/sleep"), vec!["3".to_string()])
    }
}

/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> CommandAppService {
        let mut service = CommandAppService::new();
        let (program, args) = immediate_exit_program();
        let mut entry = AppEntry::new("test.exit", "Завершение", program);
        for argument in args {
            entry = entry.with_arg(argument);
        }
        service.register(entry).expect("регистрация");
        service
    }

    #[test]
    fn registry_rejects_unsafe_identifiers() {
        let mut service = CommandAppService::new();
        for bad in ["", "with space", "slash/here", "semi;colon", "back\\slash"] {
            let error = service
                .register(AppEntry::new(bad, "Плохое", "cmd.exe"))
                .expect_err("идентификатор отклонён");
            assert!(
                matches!(error, PlatformError::InvalidArgument(_)),
                "{error}"
            );
        }
        assert!(service
            .register(AppEntry::new("good.id-1", "Хорошее", "cmd.exe"))
            .is_ok());
    }

    #[test]
    fn registry_rejects_empty_program() {
        let mut service = CommandAppService::new();
        let error = service
            .register(AppEntry::new("empty", "Пустое", ""))
            .expect_err("программа обязана быть");
        assert!(
            matches!(error, PlatformError::InvalidArgument(_)),
            "{error}"
        );
    }

    #[test]
    fn launching_unknown_application_is_not_found() {
        let service = service();
        let error = service
            .launch(&LaunchRequest::new("not.registered"))
            .expect_err("неизвестное приложение");
        assert!(matches!(error, PlatformError::NotFound(_)), "{error}");
    }

    #[test]
    fn nul_byte_in_arguments_is_rejected() {
        let service = service();
        let error = service
            .launch(&LaunchRequest::new("test.exit").with_arg("a\0b"))
            .expect_err("нулевой байт");
        assert!(
            matches!(error, PlatformError::InvalidArgument(_)),
            "{error}"
        );
    }

    #[test]
    fn real_program_runs_and_reports_exit_code() {
        let service = service();
        let outcome = service
            .launch(&LaunchRequest::new("test.exit").waiting())
            .expect("запуск");
        assert_eq!(outcome.exit_code, Some(0));
        assert!(outcome.pid > 0);
    }

    #[test]
    fn detached_launch_returns_process_id_without_waiting() {
        let service = service();
        let outcome = service
            .launch(&LaunchRequest::new("test.exit"))
            .expect("запуск");
        assert!(outcome.pid > 0);
        assert_eq!(outcome.exit_code, None);
    }

    #[test]
    fn waiting_has_an_upper_time_bound() {
        let mut service = CommandAppService::new().with_wait_timeout(Duration::from_millis(300));
        let (program, args) = slow_program();
        let mut entry = AppEntry::new("test.slow", "Долгое", program);
        for argument in args {
            entry = entry.with_arg(argument);
        }
        service.register(entry).expect("регистрация");
        let error = service
            .launch(&LaunchRequest::new("test.slow").waiting())
            .expect_err("верхняя граница должна сработать");
        assert!(matches!(error, PlatformError::Timeout(_)), "{error}");
    }

    #[test]
    fn listing_is_sorted_and_contains_registered_apps() {
        let service = service();
        let listed = service.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "test.exit");
    }
}
