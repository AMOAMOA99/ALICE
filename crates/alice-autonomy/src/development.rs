//! Development Manager (Этап 13).
//!
//! Изменение собственного кода — отдельный контролируемый процесс:
//! 1. обнаружение проблемы по диагностике/тестам/повторяющимся сбоям;
//! 2. предложение изменения (проблема, причина, патч, модули, риски,
//!    критерии успеха, план отката);
//! 3. изолированная ветка/рабочая копия;
//! 4. проверки (fmt, clippy, тесты, безопасность, обратная совместимость);
//! 5. развёртывание только после явного подтверждения;
//! 6. откат при неудаче.
//!
//! Модуль не правит работающее ядро: он готовит предложение и проверяет его
//! в отдельной ветке. Фактическое слияние/развёртывание выполняет человек.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use crate::web::WebError;

/// Верхняя граница команды.
/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

const STEP_TIMEOUT: Duration = Duration::from_secs(900);

/// Наблюдение, из которого родилось предложение.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    /// Диагностическая ошибка.
    Diagnostic(String),
    /// Повторяющийся сбой (число повторов).
    RepeatedFailure {
        /// Что сбоит.
        what: String,
        /// Сколько раз.
        count: u32,
    },
    /// Отчёт производительности.
    Performance(String),
    /// Провал теста.
    TestFailure(String),
    /// Сообщение пользователя.
    UserReport(String),
}

impl Signal {
    /// Достаточно ли оснований для архитектурного изменения.
    ///
    /// Единичная ошибка — нет; повторяющийся сбой, провал теста или явный
    /// отчёт пользователя — да.
    pub fn justifies_change(&self) -> bool {
        match self {
            Self::Diagnostic(_) | Self::Performance(_) => false,
            Self::RepeatedFailure { count, .. } => *count >= 2,
            Self::TestFailure(_) | Self::UserReport(_) => true,
        }
    }

    /// Описание.
    pub fn describe(&self) -> String {
        match self {
            Self::Diagnostic(text) => format!("диагностика: {text}"),
            Self::RepeatedFailure { what, count } => {
                format!("повторяющийся сбой «{what}» ×{count}")
            }
            Self::Performance(text) => format!("производительность: {text}"),
            Self::TestFailure(text) => format!("тест: {text}"),
            Self::UserReport(text) => format!("пользователь: {text}"),
        }
    }
}

/// Предложение изменения (Шаг 13.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    /// Проблема.
    pub problem: String,
    /// Причина.
    pub cause: String,
    /// Предлагаемый патч (описание/диff).
    pub patch: String,
    /// Затрагиваемые модули.
    pub modules: Vec<String>,
    /// Риски.
    pub risks: Vec<String>,
    /// Критерии успешности.
    pub success_criteria: Vec<String>,
    /// План отката.
    pub rollback_plan: String,
    /// Ветка.
    pub branch: String,
}

impl Proposal {
    /// Проверить полноту предложения.
    pub fn validate(&self) -> Result<(), String> {
        if self.problem.trim().is_empty() {
            return Err("не указана проблема".into());
        }
        if self.cause.trim().is_empty() {
            return Err("не указана причина".into());
        }
        if self.patch.trim().is_empty() {
            return Err("нет предлагаемого патча".into());
        }
        if self.modules.is_empty() {
            return Err("не указаны затрагиваемые модули".into());
        }
        if self.risks.is_empty() {
            return Err("не указаны риски".into());
        }
        if self.success_criteria.is_empty() {
            return Err("не указаны критерии успешности".into());
        }
        if self.rollback_plan.trim().is_empty() {
            return Err("нет плана отката".into());
        }
        if self.branch.trim().is_empty() {
            return Err("не указана ветка".into());
        }
        Ok(())
    }
}

/// Состояние проверки.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckResult {
    /// Имя проверки.
    pub name: String,
    /// Успех.
    pub success: bool,
    /// Вывод.
    pub output: String,
}

/// Итог подготовленной ветки.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreparedChange {
    /// Ветка.
    pub branch: String,
    /// Проверки.
    pub checks: Vec<CheckResult>,
}

impl PreparedChange {
    /// Все проверки прошли.
    pub fn all_passed(&self) -> bool {
        !self.checks.is_empty() && self.checks.iter().all(|check| check.success)
    }
}

/// Development Manager.
#[derive(Clone, Debug)]
pub struct DevelopmentManager {
    root: PathBuf,
}

impl DevelopmentManager {
    /// Менеджер для репозитория.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, WebError> {
        let root = root.into();
        if !root.join(".git").exists() {
            return Err(WebError::Unavailable {
                what: "Development Manager".into(),
                why: format!("не git-репозиторий: {}", root.display()),
            });
        }
        Ok(Self { root })
    }

    /// Корень.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Подготовить изолированную ветку (Шаг 13.3).
    pub fn prepare(&self, proposal: &Proposal) -> Result<PreparedChange, WebError> {
        proposal.validate().map_err(WebError::Failed)?;
        if !proposal.branch.starts_with("alice/") {
            return Err(WebError::Failed(
                "ветка изменения должна начинаться с alice/".into(),
            ));
        }
        // Не трогаем грязное дерево: сначала нужно закоммитить/убрать.
        let status = self.git(&["status", "--porcelain"])?;
        if !status.trim().is_empty() {
            return Err(WebError::Unavailable {
                what: "изолированная разработка".into(),
                why: "рабочее дерево не чистое; изменение не начинается".into(),
            });
        }
        self.git(&["checkout", "-b", &proposal.branch])?;
        Ok(PreparedChange {
            branch: proposal.branch.clone(),
            checks: Vec::new(),
        })
    }

    /// Проверки (Шаг 13.4).
    pub fn verify(&self) -> Result<Vec<CheckResult>, WebError> {
        let mut checks = Vec::new();
        for (name, program, args) in [
            ("fmt", "cargo", vec!["fmt", "--all", "--", "--check"]),
            (
                "clippy",
                "cargo",
                vec![
                    "clippy",
                    "--workspace",
                    "--all-targets",
                    "--",
                    "-D",
                    "warnings",
                ],
            ),
            ("tests", "cargo", vec!["test", "--workspace"]),
        ] {
            let output = self.run(program, &args)?;
            checks.push(CheckResult {
                name: name.to_string(),
                success: output.status.success(),
                output: tail(&output),
            });
            if !checks.last().is_some_and(|check| check.success) {
                break;
            }
        }
        Ok(checks)
    }

    /// Вернуть ветку и рабочее дерево в исходное состояние (Шаг 13.6).
    pub fn rollback(&self) -> Result<(), WebError> {
        // Возврат на main без потери коммитов: ветка остаётся, но рабочая
        // копия — на проверенной версии.
        self.git(&["checkout", "main"])?;
        Ok(())
    }

    /// Развернуть ветку в main (Шаг 13.5).
    ///
    /// Только после явного подтверждения пользователя. Без него — отказ,
    /// а не «тихое» слияние.
    pub fn deploy(&self, branch: &str, confirmed: bool) -> Result<(), WebError> {
        if !confirmed {
            return Err(WebError::Unavailable {
                what: "развёртывание".into(),
                why: "требуется явное подтверждение пользователя".into(),
            });
        }
        if !branch.starts_with("alice/") {
            return Err(WebError::Failed(
                "разворачивать можно только ветку alice/*".into(),
            ));
        }
        self.git(&["checkout", "main"])?;
        self.git(&[
            "merge",
            "--no-ff",
            branch,
            "-m",
            "ALICE: принятое изменение",
        ])?;
        Ok(())
    }

    /// Вернуться к предыдущему коммиту main (аварийный откат).
    pub fn rollback_to(&self, commit: &str) -> Result<(), WebError> {
        if commit.trim().is_empty() || commit.contains([' ', ';', '&', '|']) {
            return Err(WebError::Failed("некорректный коммит отката".into()));
        }
        self.git(&["checkout", "main"])?;
        self.git(&["reset", "--hard", commit])?;
        Ok(())
    }

    fn git(&self, args: &[&str]) -> Result<String, WebError> {
        let output = self.run("git", args)?;
        if !output.status.success() {
            return Err(WebError::Failed(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<Output, WebError> {
        let mut process_command = Command::new(program);
        hide_console(&mut process_command);
        // Git получает минимальное окружение: токен ALICE ему не нужен.
        alice_platform::env::apply(&mut process_command);
        let mut child = process_command
            .args(args)
            .current_dir(&self.root)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|error| WebError::Unavailable {
                what: program.into(),
                why: error.to_string(),
            })?;
        let deadline = Instant::now() + STEP_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    return child
                        .wait_with_output()
                        .map_err(|error| WebError::Failed(format!("вывод: {error}")));
                }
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
                return Err(WebError::Timeout(format!("{program} {}", args.join(" "))));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn tail(output: &Output) -> String {
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    if text.len() > 4_000 {
        let start = text.len() - 4_000;
        text = format!("…{}", &text[start..]);
    }
    text
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    fn proposal() -> Proposal {
        Proposal {
            problem: "тест падает".into(),
            cause: "неверный ожидаемый результат".into(),
            patch: "исправить ожидание".into(),
            modules: vec!["alice-core".into()],
            risks: vec!["низкий".into()],
            success_criteria: vec!["тест зелёный".into()],
            rollback_plan: "git checkout main".into(),
            branch: "alice/fix-test".into(),
        }
    }

    #[test]
    fn complete_proposal_is_valid() {
        assert!(proposal().validate().is_ok());
    }

    #[test]
    fn incomplete_proposal_is_rejected() {
        let mut value = proposal();
        value.rollback_plan.clear();
        assert!(value.validate().is_err());
        let mut value = proposal();
        value.modules.clear();
        assert!(value.validate().is_err());
    }

    #[test]
    fn single_error_does_not_justify_architecture_change() {
        assert!(!Signal::Diagnostic("одна ошибка".into()).justifies_change());
        assert!(!Signal::RepeatedFailure {
            what: "x".into(),
            count: 1
        }
        .justifies_change());
        assert!(Signal::RepeatedFailure {
            what: "x".into(),
            count: 3
        }
        .justifies_change());
        assert!(Signal::TestFailure("падение".into()).justifies_change());
    }

    #[test]
    fn non_git_root_is_unavailable() {
        let error = DevelopmentManager::new(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../nope"),
        )
        .expect_err("нет репозитория");
        assert!(matches!(error, WebError::Unavailable { .. }), "{error:?}");
    }

    #[test]
    fn branch_must_be_namespaced() {
        let manager =
            DevelopmentManager::new(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                .expect("репозиторий");
        let mut value = proposal();
        value.branch = "main".into();
        let error = manager.prepare(&value).expect_err("ветка");
        assert!(error.to_string().contains("alice/"), "{error:?}");
    }
}
