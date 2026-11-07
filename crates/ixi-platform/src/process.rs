//! Общие настройки запуска дочерних процессов.
//!
//! Единственное место в проекте, где различается поведение запуска
//! процессов на Windows и остальных системах. Верхние слои вызывают
//! [`hide_console`] и не знают, какая ОС под ними (ADR-0023).

use std::process::Command;

/// Значение Win32 `CREATE_NO_WINDOW`: не создавать окно консоли.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Скрыть окно консоли у дочернего процесса.
///
/// На Windows без этого флага рядом с IXI вспыхивает чёрное окно: для
/// пользователя это выглядит как сбой, хотя программа работает штатно.
/// На остальных системах ничего не делает.
#[cfg(windows)]
pub fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(CREATE_NO_WINDOW);
}

/// Скрыть окно консоли у дочернего процесса (на этой системе не требуется).
#[cfg(not(windows))]
pub fn hide_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_command_still_runs() {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "exit", "0"]);
            c
        } else {
            Command::new("true")
        };
        hide_console(&mut command);
        let status = command.status().expect("команда должна запуститься");
        assert!(status.success());
    }
}
