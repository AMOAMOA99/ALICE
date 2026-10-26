//! Windows UI Automation через локальный Python-воркер (Шаг 12.6.1.2).
//!
//! Дерево интерфейса читается пакетом `uiautomation` (COM UIA). Пакет и
//! Python — внешние зависимости, как Vosk: если их нет, возвращается
//! `Unavailable`, а не пустое дерево. Поля паролей не читаются.
//!
//! Воркер встроен в бинарник (`include_str!`) и пишется во временный каталог
//! при первом запуске; версия скрипта всегда совпадает с ядром.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Скрыть окно консоли у дочернего процесса.
///
/// Приложение оконное, но `python.exe`, `piper.exe` и `tesseract.exe` —
/// консольные: без этого флага каждое открывало чёрное окно, и они
/// появлялись постоянно при перезапуске воркеров.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW = 0x0800_0000
    command.creation_flags(0x0800_0000);
}

use serde_json::Value;

use crate::error::{PlatformError, Result};
use crate::traits::{UiAutomationService, UiNode, UiQuery, UiRect, UiTree};

/// Встроенный воркер.
const WORKER_SCRIPT: &str = include_str!("../../../../services/desktop/uia_worker.py");

/// Верхняя граница одного запроса к воркеру.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Верхняя граница запуска и импорта пакета.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);

/// Нормализовать лимиты дерева.
pub fn normalize_limits(max_depth: u32, max_nodes: usize) -> Result<(u32, usize)> {
    if max_depth == 0 || max_depth > 32 {
        return Err(PlatformError::invalid(
            "глубина дерева UI должна быть в диапазоне 1–32",
        ));
    }
    if max_nodes == 0 || max_nodes > 20_000 {
        return Err(PlatformError::invalid(
            "число узлов UI должно быть в диапазоне 1–20000",
        ));
    }
    Ok((max_depth, max_nodes))
}

/// UIA-воркер.
pub struct PythonUiAutomation {
    python: OsString,
    script: PathBuf,
    worker: Mutex<Option<Worker>>,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl PythonUiAutomation {
    /// Создать адаптер. Проверка запуска — в [`UiAutomationService::probe`].
    pub fn new() -> Self {
        let python =
            std::env::var_os("ALICE_PYTHON").unwrap_or_else(|| OsString::from(default_python()));
        let script = std::env::var_os("ALICE_UIA_WORKER")
            .map(PathBuf::from)
            .unwrap_or_else(|| write_embedded_worker().unwrap_or_else(|_| PathBuf::from("")));
        Self {
            python,
            script,
            worker: Mutex::new(None),
        }
    }

    /// Создать с явными путями (для тестов и диагностики).
    pub fn with_paths(python: OsString, script: PathBuf) -> Self {
        Self {
            python,
            script,
            worker: Mutex::new(None),
        }
    }

    fn send(&self, request: &Value) -> Result<Value> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| PlatformError::failed("состояние UIA-воркера повреждено"))?;
        if guard.is_none() {
            *guard = Some(self.start_worker()?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| PlatformError::failed("UIA-воркер не запущен"))?;
        let line = serde_json::to_string(request)
            .map_err(|error| PlatformError::failed(format!("запрос UIA: {error}")))?;
        if let Err(error) = worker
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| worker.stdin.write_all(b"\n"))
            .and_then(|()| worker.stdin.flush())
        {
            *guard = None;
            return Err(PlatformError::failed(format!(
                "передача запроса UIA: {error}"
            )));
        }

        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut response = String::new();
        loop {
            if Instant::now() >= deadline {
                *guard = None;
                return Err(PlatformError::timeout("ответ UIA-воркера"));
            }
            response.clear();
            let read = worker
                .stdout
                .read_line(&mut response)
                .map_err(|error| PlatformError::failed(format!("чтение ответа UIA: {error}")))?;
            if read == 0 {
                *guard = None;
                return Err(PlatformError::failed("UIA-воркер закрыл поток"));
            }
            let trimmed = response.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(trimmed).map_err(|error| {
                PlatformError::failed(format!("некорректный JSON UIA-воркера: {error}"))
            })?;
            if value.get("type").and_then(Value::as_str) == Some("ready") {
                continue;
            }
            if value.get("type").and_then(Value::as_str) == Some("error") {
                let message = value
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("неизвестная ошибка UIA");
                return Err(PlatformError::failed(message.to_string()));
            }
            return Ok(value);
        }
    }

    fn start_worker(&self) -> Result<Worker> {
        if self.script.as_os_str().is_empty() || !self.script.is_file() {
            return Err(PlatformError::unavailable(
                "UI Automation",
                format!(
                    "воркер не найден: {} (задайте ALICE_UIA_WORKER)",
                    self.script.display()
                ),
            ));
        }
        let mut command = Command::new(&self.python);
        hide_console(&mut command);
        // Воркер получает только системные переменные (см. `crate::env`).
        crate::env::apply(&mut command);
        let mut child = command
            .arg("-u")
            .arg(&self.script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                PlatformError::unavailable(
                    "UI Automation",
                    format!(
                        "Python не запущен ({:?}): {error} (задайте ALICE_PYTHON)",
                        self.python
                    ),
                )
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlatformError::failed("воркер не отдал stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PlatformError::failed("воркер не отдал stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| PlatformError::failed("воркер не отдал stderr"))?;
        std::thread::Builder::new()
            .name("alice-uia-stderr".into())
            .spawn(move || {
                let reader = BufReader::new(stderr);
                for _ in reader.lines() {}
            })
            .map_err(|error| PlatformError::failed(format!("поток stderr UIA: {error}")))?;
        let mut worker = Worker {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let mut line = String::new();
        loop {
            if Instant::now() >= deadline {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return Err(PlatformError::timeout("запуск UI Automation"));
            }
            line.clear();
            let read = worker.stdout.read_line(&mut line).map_err(|error| {
                PlatformError::failed(format!("чтение готовности UIA: {error}"))
            })?;
            if read == 0 {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return Err(PlatformError::unavailable(
                    "UI Automation",
                    "воркер завершился до готовности (проверьте uiautomation/comtypes)",
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(_) => continue,
            };
            match value.get("type").and_then(Value::as_str) {
                Some("ready") => return Ok(worker),
                Some("error") => {
                    let message = value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ошибка запуска UIA");
                    let _ = worker.child.kill();
                    let _ = worker.child.wait();
                    return Err(PlatformError::unavailable("UI Automation", message));
                }
                _ => continue,
            }
        }
    }
}

impl Default for PythonUiAutomation {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PythonUiAutomation {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(mut worker) = guard.take() {
                let _ = worker.stdin.write_all(b"{\"cmd\":\"shutdown\"}\n");
                let _ = worker.stdin.flush();
                let _ = worker.child.kill();
                let _ = worker.child.wait();
            }
        }
    }
}

impl UiAutomationService for PythonUiAutomation {
    fn probe(&self) -> Result<String> {
        let response = self.send(&serde_json::json!({"cmd": "probe"}))?;
        let version = response
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("uiautomation");
        Ok(version.to_string())
    }

    fn tree(&self, max_depth: u32, max_nodes: usize) -> Result<UiTree> {
        let (max_depth, max_nodes) = normalize_limits(max_depth, max_nodes)?;
        let response = self.send(&serde_json::json!({
            "cmd": "tree",
            "max_depth": max_depth,
            "max_nodes": max_nodes,
        }))?;
        parse_tree(&response)
    }

    fn find(&self, query: &UiQuery) -> Result<Vec<UiNode>> {
        query.validate()?;
        let response = self.send(&serde_json::json!({
            "cmd": "find",
            "name": query.name,
            "role": query.role,
            "automation_id": query.automation_id,
            "max_results": query.max_results,
        }))?;
        let nodes = response
            .get("nodes")
            .and_then(Value::as_array)
            .ok_or_else(|| PlatformError::failed("ответ UIA без nodes"))?;
        nodes.iter().map(parse_node).collect()
    }
}

fn parse_tree(value: &Value) -> Result<UiTree> {
    let nodes = value
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| PlatformError::failed("ответ UIA без дерева"))?;
    let parsed = nodes.iter().map(parse_node).collect::<Result<Vec<_>>>()?;
    Ok(UiTree {
        window_title: string_of(value, "window_title"),
        process_id: value.get("process_id").and_then(Value::as_u64).unwrap_or(0) as u32,
        nodes: parsed,
        truncated: value
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn parse_node(value: &Value) -> Result<UiNode> {
    let bounds = value.get("bounds").cloned().unwrap_or(Value::Null);
    let rect = if bounds.is_null() {
        UiRect::default()
    } else {
        UiRect {
            x: bounds.get("x").and_then(Value::as_i64).unwrap_or(0) as i32,
            y: bounds.get("y").and_then(Value::as_i64).unwrap_or(0) as i32,
            width: bounds.get("width").and_then(Value::as_i64).unwrap_or(0) as i32,
            height: bounds.get("height").and_then(Value::as_i64).unwrap_or(0) as i32,
        }
    };
    let path = value
        .get("path")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_u64)
                .map(|item| item as u32)
                .collect()
        })
        .unwrap_or_default();
    let patterns = value
        .get("patterns")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Ok(UiNode {
        path,
        depth: value.get("depth").and_then(Value::as_u64).unwrap_or(0) as u32,
        role: string_of(value, "role"),
        name: string_of(value, "name"),
        automation_id: string_of(value, "automation_id"),
        class_name: string_of(value, "class_name"),
        bounds: rect,
        enabled: value
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        offscreen: {
            // Узел без размеров не видно на экране, даже если сам UI Automation
            // не выставил IsOffscreen. Это защита от ложного «успеха».
            let reported = value
                .get("offscreen")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            reported || rect.width <= 0 || rect.height <= 0
        },
        is_password: value
            .get("is_password")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        patterns,
        child_count: value
            .get("child_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

fn string_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn write_embedded_worker() -> Result<PathBuf> {
    let directory = std::env::temp_dir().join("alice-uia");
    std::fs::create_dir_all(&directory).map_err(|error| {
        PlatformError::failed(format!("каталог воркера {}: {error}", directory.display()))
    })?;
    let script = directory.join("uia_worker.py");
    let current = std::fs::read_to_string(&script).ok();
    if current.as_deref() != Some(WORKER_SCRIPT) {
        std::fs::write(&script, WORKER_SCRIPT)
            .map_err(|error| PlatformError::failed(format!("запись воркера UIA: {error}")))?;
    }
    Ok(script)
}

#[cfg(windows)]
fn default_python() -> &'static str {
    "python"
}

#[cfg(not(windows))]
fn default_python() -> &'static str {
    "python3"
}
