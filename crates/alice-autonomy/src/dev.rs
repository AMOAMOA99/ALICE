//! Development Agent (Шаг 12.6.1.10).
//!
//! Работает только в контролируемом каталоге: `cargo fmt/test/clippy`,
//! `git status/diff`, чтение структуры репозитория. Изменения ядра — по
//! правилам Development Manager (этап 13); здесь нет самоперезаписи и
//! произвольного shell.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use crate::web::WebError;

/// Верхняя граница команды разработки.
/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

const DEV_TIMEOUT: Duration = Duration::from_secs(600);

/// Разрешённая команда.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevCommand {
    /// `cargo fmt --check`.
    FmtCheck,
    /// `cargo test`.
    Test,
    /// `cargo clippy -- -D warnings`.
    Clippy,
    /// `git status --short`.
    GitStatus,
    /// `git diff --stat`.
    GitDiff,
    /// `git log --oneline -n 5`.
    GitLog,
}

impl DevCommand {
    /// Аргументы команды.
    pub fn args(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::FmtCheck => ("cargo", &["fmt", "--all", "--", "--check"]),
            Self::Test => ("cargo", &["test", "--workspace"]),
            Self::Clippy => (
                "cargo",
                &[
                    "clippy",
                    "--workspace",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ],
            ),
            Self::GitStatus => ("git", &["status", "--short"]),
            Self::GitDiff => ("git", &["diff", "--stat"]),
            Self::GitLog => ("git", &["log", "--oneline", "-n", "5"]),
        }
    }
}

/// Итог команды.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevOutcome {
    /// Команда.
    pub command: String,
    /// Успех.
    pub success: bool,
    /// Вывод (ограничен).
    pub output: String,
    /// Длительность.
    pub elapsed_ms: u64,
}

/// Development Agent в контролируемом каталоге.
#[derive(Clone, Debug)]
pub struct DevAgent {
    root: PathBuf,
}

impl DevAgent {
    /// Создать агента; каталог должен существовать.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, WebError> {
        let root = root.into();
        if !root.is_dir() {
            return Err(WebError::Unavailable {
                what: "Development Agent".into(),
                why: format!("каталог не найден: {}", root.display()),
            });
        }
        Ok(Self { root })
    }

    /// Корень.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Выполнить разрешённую команду с тайм-аутом.
    pub fn run(&self, command: DevCommand) -> Result<DevOutcome, WebError> {
        let (program, args) = command.args();
        let started = Instant::now();
        let mut process_command = Command::new(program);
        hide_console(&mut process_command);
        // cargo и git получают только разрешённые переменные: токен GitHub
        // и ключи провайдеров инструментам сборки не нужны.
        alice_platform::env::apply(&mut process_command);
        let mut child = process_command
            .args(args)
            .current_dir(&self.root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| WebError::Unavailable {
                what: command_name(command).into(),
                why: format!("{program}: {error}"),
            })?;
        let deadline = Instant::now() + DEV_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(WebError::Failed(format!("ожидание: {error}")));
                }
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(WebError::Timeout(command_name(command).into()));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let output: Output = child
            .wait_with_output()
            .map_err(|error| WebError::Failed(format!("вывод: {error}")))?;
        let mut text = String::new();
        text.push_str(&String::from_utf8_lossy(&output.stdout));
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        if text.len() > 20_000 {
            text.truncate(20_000);
            text.push_str("\n… вывод обрезан");
        }
        Ok(DevOutcome {
            command: command_name(command).to_string(),
            success: output.status.success(),
            output: text,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Прочитать список файлов (без захода в `.git` и `target`).
    pub fn files(&self) -> Vec<String> {
        let mut result = Vec::new();
        collect_files(&self.root, &self.root, 3, &mut result);
        result
    }
}

fn collect_files(root: &Path, current: &Path, depth: u32, sink: &mut Vec<String>) {
    if depth == 0 || sink.len() >= 2_000 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" || name == "target" || name == "node_modules" {
            continue;
        }
        if path.is_dir() {
            collect_files(root, &path, depth - 1, sink);
        } else {
            sink.push(
                path.strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string(),
            );
        }
    }
}

fn command_name(command: DevCommand) -> &'static str {
    match command {
        DevCommand::FmtCheck => "cargo fmt --check",
        DevCommand::Test => "cargo test",
        DevCommand::Clippy => "cargo clippy",
        DevCommand::GitStatus => "git status",
        DevCommand::GitDiff => "git diff",
        DevCommand::GitLog => "git log",
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    #[test]
    fn missing_root_is_unavailable() {
        let error = DevAgent::new("C:\\A.L.I.C.E\\definitely-missing-root").expect_err("нет");
        assert!(matches!(error, WebError::Unavailable { .. }), "{error:?}");
    }

    #[test]
    fn commands_are_allowlisted_and_fixed() {
        assert_eq!(DevCommand::FmtCheck.args().0, "cargo");
        assert_eq!(DevCommand::GitStatus.args().0, "git");
        assert!(!DevCommand::Test.args().1.contains(&"sh"));
    }

    #[test]
    fn agent_lists_workspace_files_without_git_and_target() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let agent = DevAgent::new(root).expect("агент");
        let files = agent.files();
        assert!(!files.is_empty());
        assert!(files.iter().all(|file| !file.starts_with(".git")));
        assert!(files.iter().all(|file| !file.starts_with("target")));
        assert!(files.iter().any(|file| file.contains("Cargo.toml")));
    }
}
