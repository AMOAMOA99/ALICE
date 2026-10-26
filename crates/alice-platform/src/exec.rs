//! Запуск внешних программ с обязательной верхней границей времени.
//!
//! Платформенные адаптеры и удалённые транспорты запускают внешние программы
//! (`systemctl`, `pactl`, `wmctrl`, `ssh`, `powershell`). Общий код здесь делает
//! это одинаково и предсказуемо: потоки вывода читаются параллельно (чтобы
//! процесс не встал из-за заполненного канала), а при превышении верхней границы
//! времени процесс снимается, и вызывающий получает [`PlatformError::Timeout`].

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt as _;

use crate::error::{PlatformError, Result};

/// Флаг «не создавать окно консоли» (значение Win32 `CREATE_NO_WINDOW`).
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Итог выполнения внешней программы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    /// Стандартный вывод.
    pub stdout: String,
    /// Стандартный поток ошибок.
    pub stderr: String,
    /// Код возврата (`-1`, если система его не сообщила).
    pub exit_code: i32,
}

impl CommandOutput {
    /// Успешное завершение?
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }

    /// Первая непустая строка вывода.
    pub fn first_line(&self) -> Option<&str> {
        self.stdout
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
    }
}

/// Запустить программу с аргументами и верхней границей времени.
pub fn run(program: &str, args: &[String], timeout: Duration) -> Result<CommandOutput> {
    run_with_env(program, args, timeout, &[])
}

/// Запустить программу, добавив переменные окружения.
pub fn run_with_env(
    program: &str,
    args: &[String],
    timeout: Duration,
    envs: &[(String, String)],
) -> Result<CommandOutput> {
    if timeout.is_zero() {
        return Err(PlatformError::invalid(
            "нулевая верхняя граница времени выполнения программы",
        ));
    }
    let mut command = Command::new(program);
    hide_console(&mut command);
    // Дочерний процесс получает только разрешённые переменные: токен
    // GitHub и ключи провайдеров остаются у ALICE. Явно заданные ниже
    // значения (например, секрет удалённого узла) добавляются поверх и
    // не фильтруются — их пишет программист, а не окружение.
    crate::env::apply(&mut command);
    command.args(args);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);

    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            PlatformError::unavailable(format!("программа {program}"), "не найдена в PATH")
        } else {
            PlatformError::failed(format!("запуск {program}: {error}"))
        }
    })?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || read_stream(stdout));
    let stderr_reader = std::thread::spawn(move || read_stream(stderr));

    let status = wait_with_timeout(&mut child, timeout, program)?;
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();

    Ok(CommandOutput {
        stdout,
        stderr,
        exit_code: status.code().unwrap_or(-1),
    })
}

/// Дождаться завершения процесса; при превышении времени — снять его.
fn wait_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
    program: &str,
) -> Result<ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PlatformError::timeout(format!(
                        "{program}: ответа нет за {timeout:?}"
                    )));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => {
                return Err(PlatformError::failed(format!(
                    "ожидание {program}: {error}"
                )));
            }
        }
    }
}

/// Прочитать поток целиком (в отдельном потоке).
fn read_stream(stream: Option<impl Read>) -> String {
    let Some(mut stream) = stream else {
        return String::new();
    };
    let mut buffer = String::new();
    let _ = stream.read_to_string(&mut buffer);
    buffer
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

    #[test]
    fn missing_program_is_unavailable_not_failed() {
        let error = run("программа-которой-нет-12345", &[], Duration::from_secs(2))
            .expect_err("программа отсутствует");
        assert!(error.is_unavailable(), "{error}");
    }

    #[test]
    fn zero_timeout_is_rejected() {
        let error = run("cmd.exe", &[], Duration::ZERO).expect_err("нулевой предел");
        assert!(
            matches!(error, PlatformError::InvalidArgument(_)),
            "{error}"
        );
    }

    #[test]
    fn timeout_kills_the_program() {
        let (program, args) = if cfg!(windows) {
            (
                "cmd.exe".to_string(),
                vec!["/C".to_string(), "ping -n 6 127.0.0.1 > nul".to_string()],
            )
        } else {
            ("sleep".to_string(), vec!["5".to_string()])
        };
        let started = Instant::now();
        let error = run(&program, &args, Duration::from_millis(400))
            .expect_err("верхняя граница должна сработать");
        assert!(matches!(error, PlatformError::Timeout(_)), "{error}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn output_is_captured_and_exit_code_reported() {
        // Текст намеренно латинский: системные утилиты печатают в кодировке
        // консоли, а не в UTF-8, и проверять кодировку здесь неуместно.
        let (program, args) = if cfg!(windows) {
            (
                "cmd.exe".to_string(),
                vec!["/C".to_string(), "echo captured-line".to_string()],
            )
        } else {
            ("echo".to_string(), vec!["captured-line".to_string()])
        };
        let output = run(&program, &args, Duration::from_secs(10)).expect("выполнение");
        assert!(output.success());
        assert!(output.stdout.contains("captured-line"));
        assert_eq!(output.first_line(), Some(output.stdout.trim()));
    }

    #[test]
    fn path_errors_keep_their_kind() {
        let path = std::path::Path::new("нет/такого/файла");
        assert!(matches!(
            crate::error::path_error(path, std::io::ErrorKind::NotFound.into()),
            PlatformError::NotFound(_)
        ));
        assert!(matches!(
            crate::error::path_error(path, std::io::ErrorKind::PermissionDenied.into()),
            PlatformError::Denied(_)
        ));
    }
}
