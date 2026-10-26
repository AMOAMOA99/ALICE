//! Установка программ и администрирование (Шаги 12.6.1.8–12.6.1.9).
//!
//! Только официальные источники и штатные механизмы Windows. Установка —
//! значимое действие: без подтверждения не выполняется. UAC не обходится;
//! если нужны права администратора, операция честно сообщает об этом.
//! Защитные механизмы Windows не отключаются.

use std::process::{Command, Output};
use std::time::{Duration, Instant};

use crate::web::WebError;

/// Верхняя граница `winget`.
/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

const WINGET_TIMEOUT: Duration = Duration::from_secs(180);

/// Найденный пакет.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Package {
    /// Идентификатор.
    pub id: String,
    /// Версия.
    pub version: String,
    /// Источник (`winget`/`msstore`).
    pub source: String,
}

/// Менеджер установки на базе `winget`.
#[derive(Clone, Debug)]
pub struct Installer {
    executable: String,
}

impl Installer {
    /// Найти `winget`.
    pub fn discover() -> Result<Self, WebError> {
        let executable = std::env::var("ALICE_WINGET").unwrap_or_else(|_| "winget.exe".to_string());
        let output =
            run(&executable, &["--version"], Duration::from_secs(20)).map_err(|error| {
                WebError::Unavailable {
                    what: "winget".into(),
                    why: format!("{executable}: {error}"),
                }
            })?;
        if !output.status.success() {
            return Err(WebError::Unavailable {
                what: "winget".into(),
                why: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        Ok(Self { executable })
    }

    /// Найти пакет по запросу.
    pub fn search(&self, query: &str) -> Result<Vec<Package>, WebError> {
        if query.trim().is_empty() {
            return Err(WebError::Failed("пустой запрос пакета".into()));
        }
        let output = run(
            &self.executable,
            &[
                "search",
                "--query",
                query,
                "--accept-source-agreements",
                "--disable-interactivity",
            ],
            WINGET_TIMEOUT,
        )?;
        if !output.status.success() {
            return Err(WebError::Failed(format!(
                "winget search: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(parse_search(&String::from_utf8_lossy(&output.stdout)))
    }

    /// Проверить, установлен ли пакет.
    pub fn installed(&self, id: &str) -> Result<bool, WebError> {
        let output = run(
            &self.executable,
            &[
                "list",
                "--id",
                id,
                "--exact",
                "--accept-source-agreements",
                "--disable-interactivity",
            ],
            WINGET_TIMEOUT,
        )?;
        Ok(output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .to_ascii_lowercase()
                .contains(&id.to_ascii_lowercase()))
    }

    /// Установить пакет. Требует явного `confirmed`.
    pub fn install(&self, id: &str, confirmed: bool) -> Result<String, WebError> {
        if !confirmed {
            return Err(WebError::Unavailable {
                what: "установка".into(),
                why: "требуется подтверждение пользователя".into(),
            });
        }
        if id.trim().is_empty() || id.contains([' ', ';', '&', '|', '"']) {
            return Err(WebError::Failed("некорректный идентификатор пакета".into()));
        }
        let output = run(
            &self.executable,
            &[
                "install",
                "--id",
                id,
                "--exact",
                "--source",
                "winget",
                "--silent",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
            ],
            WINGET_TIMEOUT,
        )?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        if !output.status.success() {
            // Код 0x800704C7 / текст UAC — честное ограничение, не «успех».
            if stderr.contains("администратор") || stderr.contains("elevat") {
                return Err(WebError::Unavailable {
                    what: "установка".into(),
                    why: format!("нужны права администратора (UAC): {stderr}"),
                });
            }
            return Err(WebError::Failed(format!(
                "winget install {id}: {}",
                stderr.trim()
            )));
        }
        Ok(stdout)
    }
}

fn run(executable: &str, args: &[&str], timeout: Duration) -> Result<Output, String> {
    let mut process_command = Command::new(executable);
    hide_console(&mut process_command);
    // Установка пакетов запускается с минимальным окружением: токены
    // ALICE установщику winget не нужны.
    alice_platform::env::apply(&mut process_command);
    let mut child = process_command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("запуск: {error}"))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|error| format!("вывод: {error}"));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("ожидание: {error}"));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("тайм-аут".to_string());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Разобрать таблицу `winget search` (строки после заголовка и разделителя).
fn parse_search(text: &str) -> Vec<Package> {
    let mut packages = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('-') || line.starts_with("Name") {
            continue;
        }
        let columns: Vec<&str> = line.split_whitespace().collect();
        if columns.len() < 2 {
            continue;
        }
        let id = columns
            .iter()
            .find(|column| {
                column.contains('.') && !column.starts_with('.') && !column.ends_with('.')
            })
            .copied()
            .unwrap_or(columns[0]);
        let version = columns
            .iter()
            .rev()
            .find(|column| {
                column.chars().next().is_some_and(|ch| ch.is_ascii_digit())
                    && column.chars().any(|ch| ch == '.' || ch.is_ascii_digit())
            })
            .copied()
            .unwrap_or("unknown");
        let source = columns.last().copied().unwrap_or("winget");
        packages.push(Package {
            id: id.to_string(),
            version: version.to_string(),
            source: source.to_string(),
        });
        if packages.len() >= 50 {
            break;
        }
    }
    packages
}

/// Служба Windows (только чтение для диагностики).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceState {
    /// Имя.
    pub name: String,
    /// Состояние (`running`/`stopped`).
    pub state: String,
}

/// Администрирование через штатные средства.
#[derive(Clone, Debug, Default)]
pub struct Admin;

impl Admin {
    /// Состояние службы через `sc query`.
    pub fn service(&self, name: &str) -> Result<ServiceState, WebError> {
        if name.trim().is_empty() {
            return Err(WebError::Failed("пустое имя службы".into()));
        }
        let output =
            run("sc.exe", &["query", name], Duration::from_secs(15)).map_err(WebError::Failed)?;
        if !output.status.success() {
            return Err(WebError::Unavailable {
                what: "служба".into(),
                why: format!("{name}: {}", String::from_utf8_lossy(&output.stderr).trim()),
            });
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let state = if text.contains("RUNNING") {
            "running"
        } else if text.contains("STOPPED") {
            "stopped"
        } else {
            "unknown"
        };
        Ok(ServiceState {
            name: name.to_string(),
            state: state.to_string(),
        })
    }

    /// Чтение последних событий журнала через `wevtutil` (только чтение).
    pub fn recent_events(&self, log: &str, count: u32) -> Result<String, WebError> {
        if log.trim().is_empty() || count == 0 || count > 100 {
            return Err(WebError::Failed(
                "журнал/количество: журнал не пуст, count 1–100".into(),
            ));
        }
        let query = "*[System[TimeCreated[timediff(@SystemTime) <= 86400000]]]";
        let output = run(
            "wevtutil.exe",
            &[
                "qe",
                log,
                &format!("/c:{count}"),
                "/rd:true",
                "/f:text",
                &format!("/q:{query}"),
            ],
            Duration::from_secs(20),
        )
        .map_err(WebError::Failed)?;
        if !output.status.success() {
            return Err(WebError::Unavailable {
                what: "журнал".into(),
                why: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    /// Список автозагрузки (чтение реестра через `reg query`).
    pub fn autostart(&self) -> Result<Vec<String>, WebError> {
        let output = run(
            "reg.exe",
            &[
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
            ],
            Duration::from_secs(15),
        )
        .map_err(WebError::Failed)?;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains("REG_"))
            .map(|line| line.trim().to_string())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;

    #[test]
    fn winget_search_parses_real_output() {
        let text = "Name               Id                       Version      Match   Source\n\
-------------------------------------------------------------------------------\n\
7-Zip              7zip.7zip               24.09                winget\n\
Git                Git.Git                 2.47.0               winget\n";
        let packages = parse_search(text);
        assert_eq!(packages.len(), 2);
        assert_eq!(packages[0].id, "7zip.7zip");
        assert_eq!(packages[1].id, "Git.Git");
        assert!(packages.iter().all(|package| package.source == "winget"));
    }

    #[test]
    fn install_without_confirmation_is_unavailable() {
        let installer = Installer {
            executable: "winget.exe".into(),
        };
        let error = installer.install("7zip.7zip", false).expect_err("отказ");
        assert!(matches!(error, WebError::Unavailable { .. }), "{error:?}");
    }

    #[test]
    fn invalid_package_id_is_rejected() {
        let installer = Installer {
            executable: "winget.exe".into(),
        };
        assert!(installer.install("bad id; rm", true).is_err());
    }

    #[test]
    fn service_query_is_read_only_and_honest() {
        let admin = Admin;
        let result = admin.service("DefinitelyNotARealServiceALICE");
        assert!(
            result.is_err(),
            "несуществующая служба не должна быть успехом"
        );
    }
}
