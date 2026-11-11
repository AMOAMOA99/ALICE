//! Клиент ядра: запуск `ixi-core-daemon` и запросы JSON-RPC 2.0 по stdio.
//!
//! Протокол тот же, что у Electron: построчный JSON, ответы по `id`,
//! уведомления без `id` (`core_ready`) пропускаются. Запросы сериализуются:
//! ответ ищется по `id`, поэтому два одновременных вызова могли бы забрать
//! чужие строки. Один мост, один ядерный процесс, никакого второго источника
//! истины: TUI не ходит в память, файлы и разрешения напрямую.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};

/// Сколько ждать ответа на команду. Модель может загружаться, а `send_command`
/// на холодном старте ждёт READY; обрывать такой ответ по короткому тайм-ауту
/// значило бы терять уже начатую работу.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// Сколько ждать уведомление `core_ready` от только что запущенного ядра.
const READY_TIMEOUT: Duration = Duration::from_secs(120);

/// Запущенный процесс ядра и его stdio-канал.
pub(crate) struct Daemon {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    lines: Mutex<Receiver<String>>,
    call_lock: Mutex<()>,
    next_id: AtomicI64,
    version: String,
    commands: usize,
}

impl Daemon {
    /// Запустить ядро и дождаться `core_ready`.
    ///
    /// Путь берётся из `--daemon`, затем из `IXI_CORE_DAEMON`, затем ищется
    /// рядом с самим `ixi-tui`. Молчаливой подмены нет: если процесса нет,
    /// возвращается ошибка с подсказкой, как указать путь.
    pub(crate) fn start(explicit: Option<&str>) -> Result<Self, String> {
        let program = daemon_path(explicit)?;
        let mut child = Command::new(&program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("не удалось запустить {}: {error}", program.display()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ядро не отдало stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ядро не отдало stdout".to_string())?;
        // Журнал ядра идёт в stderr. Его нельзя показывать поверх экрана, но и
        // оставлять невычитанным нельзя: заполненный канал остановит процесс.
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                let mut sink = std::io::sink();
                let _ = std::io::copy(&mut BufReader::new(stderr), &mut sink);
            });
        }
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });

        let mut daemon = Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            lines: Mutex::new(lines),
            call_lock: Mutex::new(()),
            next_id: AtomicI64::new(1),
            version: String::new(),
            commands: 0,
        };
        let ready = daemon.first_message()?;
        daemon.version = ready
            .pointer("/params/version")
            .and_then(Value::as_str)
            .ok_or_else(|| format!("ядро не сообщило версию: {ready}"))?
            .to_string();
        daemon.commands = ready
            .pointer("/params/commands")
            .and_then(Value::as_u64)
            .map_or(0, |commands| commands as usize);
        Ok(daemon)
    }

    /// Версия ядра из `core_ready`.
    pub(crate) fn version(&self) -> &str {
        &self.version
    }

    /// Сколько команд в реестре ядра (из `core_ready`).
    pub(crate) fn commands(&self) -> usize {
        self.commands
    }

    /// Выполнить команду реестра и вернуть её `result`.
    pub(crate) fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        let _serial = self
            .call_lock
            .lock()
            .map_err(|_| "канал ядра занят".to_string())?;
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        {
            let mut stdin = self
                .stdin
                .lock()
                .map_err(|_| "stdin ядра занят".to_string())?;
            writeln!(stdin, "{request}")
                .map_err(|error| format!("запрос не отправлен: {error}"))?;
            stdin
                .flush()
                .map_err(|error| format!("запрос не отправлен: {error}"))?;
        }
        let lines = self
            .lines
            .lock()
            .map_err(|_| "канал ядра занят".to_string())?;
        loop {
            let line = match lines.recv_timeout(RESPONSE_TIMEOUT) {
                Ok(line) => line,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "ядро не ответило за {} с",
                        RESPONSE_TIMEOUT.as_secs()
                    ))
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err("ядро закрыло канал: процесс завершился".to_string())
                }
            };
            let reply: Value = match serde_json::from_str(&line) {
                Ok(reply) => reply,
                Err(error) => return Err(format!("ядро ответило не JSON: {error}")),
            };
            if reply.get("id").and_then(Value::as_i64) != Some(id) {
                continue;
            }
            if let Some(error) = reply.get("error") {
                let message = error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ошибка без текста");
                return Err(message.to_string());
            }
            return Ok(reply.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// Попросить ядро завершиться, не дожидаясь ответа.
    ///
    /// Ответа может не быть: обработчик `core_shutdown` завершает процесс сразу.
    pub(crate) fn request_shutdown(&self) {
        if let Ok(mut stdin) = self.stdin.lock() {
            let _ = writeln!(
                stdin,
                "{}",
                json!({"jsonrpc": "2.0", "id": 0, "method": "core_shutdown"})
            );
            let _ = stdin.flush();
        }
    }

    /// Прочитать первое сообщение ядра и проверить, что это `core_ready`.
    fn first_message(&self) -> Result<Value, String> {
        let lines = self
            .lines
            .lock()
            .map_err(|_| "канал ядра занят".to_string())?;
        let line = lines
            .recv_timeout(READY_TIMEOUT)
            .map_err(|error| format!("ядро не сообщило о готовности: {error}"))?;
        let ready: Value = serde_json::from_str(&line)
            .map_err(|error| format!("ядро ответило не JSON: {error}"))?;
        if ready.get("method").and_then(Value::as_str) != Some("core_ready") {
            return Err(format!("ядро не сообщило о готовности: {line}"));
        }
        Ok(ready)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        // Ядро запущено этим процессом: терминал не должен оставлять его висеть.
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Найти `ixi-core-daemon`.
fn daemon_path(explicit: Option<&str>) -> Result<PathBuf, String> {
    if let Some(path) = explicit.map(str::trim).filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    if let Ok(path) = std::env::var("IXI_CORE_DAEMON") {
        let path = path.trim();
        if !path.is_empty() {
            return Ok(PathBuf::from(path));
        }
    }
    let exe =
        std::env::current_exe().map_err(|error| format!("не найден путь ixi-tui: {error}"))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "у ixi-tui нет каталога".to_string())?;
    for name in ["ixi-core-daemon.exe", "ixi-core-daemon"] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "не найден ixi-core-daemon рядом с {}: укажите --daemon <путь> или IXI_CORE_DAEMON",
        dir.display()
    ))
}

/// Каталог данных IXI так, как его видит ядро (для шапки экрана).
pub(crate) fn data_dir() -> String {
    if let Ok(dir) = std::env::var("IXI_DATA_DIR") {
        if !dir.trim().is_empty() {
            return dir;
        }
    }
    match std::env::var("LOCALAPPDATA") {
        Ok(base) => Path::new(&base).join("IXI").display().to_string(),
        Err(_) => "каталог данных неизвестен".to_string(),
    }
}
