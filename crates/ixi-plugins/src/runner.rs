//! Исполнители плагинов: в процессе ядра и в отдельном процессе (Шаг 10.4).
//!
//! Изоляция недоверенного кода реализована двумя способами:
//! - [`InProcessRunner`] — плагин исполняется в процессе ядра, но вызовы
//!   обёрнуты в `catch_unwind`: паника плагина превращается в ошибку вызова
//!   и не ломает ядро;
//! - [`ProcessRunner`] — плагин исполняется отдельным процессом с очищенным
//!   окружением (без унаследованных секретов); аварийное завершение процесса
//!   определяется и не ломает ядро.
//!
//! Обмен с процессом — построчный JSON: запрос `{"op":..}`, ответ
//! `{"ok":bool,"result":..,"error":..}`.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::capability::Capability;
use crate::error::PluginError;
use crate::plugin::{Diagnostics, Plugin, PluginContext};

/// Способ исполнения плагина.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunKind {
    /// В процессе ядра (с защитой от паники).
    InProcess,
    /// Отдельным процессом.
    Process,
}

/// Параметры запуска внешнего процесса плагина.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessSpec {
    /// Команда запуска (путь к исполняемому файлу).
    pub command: String,
    /// Аргументы.
    pub args: Vec<String>,
    /// Верхняя граница ожидания ответа.
    pub timeout: Duration,
}

/// Исполнитель плагина.
pub trait Runner: Send {
    /// Способ исполнения.
    fn kind(&self) -> RunKind;

    /// Запустить плагин (процедура запуска).
    ///
    /// # Errors
    /// Ошибка инициализации; ядро при этом остаётся работоспособным.
    fn start(&mut self) -> Result<(), PluginError>;

    /// Вызвать инструмент.
    ///
    /// # Errors
    /// Ошибка плагина, отказ в возможности, паника или авария процесса.
    fn invoke(&mut self, tool: &str, args: &str) -> Result<String, PluginError>;

    /// Диагностика.
    ///
    /// # Errors
    /// Ошибка обмена с плагином.
    fn diagnostics(&mut self) -> Result<Diagnostics, PluginError>;

    /// Остановить плагин.
    ///
    /// # Errors
    /// Ошибка остановки.
    fn stop(&mut self) -> Result<(), PluginError>;
}

/// Исполнитель в процессе ядра с защитой от паники.
pub struct InProcessRunner {
    plugin: Box<dyn Plugin>,
    ctx: PluginContext,
    started: bool,
}

impl InProcessRunner {
    /// Создать исполнитель.
    pub fn new(plugin: Box<dyn Plugin>, ctx: PluginContext) -> Self {
        Self {
            plugin,
            ctx,
            started: false,
        }
    }
}

impl Runner for InProcessRunner {
    fn kind(&self) -> RunKind {
        RunKind::InProcess
    }

    fn start(&mut self) -> Result<(), PluginError> {
        let ctx = self.ctx.clone();
        let plugin = &mut self.plugin;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| plugin.init(&ctx)));
        match result {
            Ok(Ok(())) => {
                self.started = true;
                Ok(())
            }
            Ok(Err(e)) => Err(PluginError::InitFailed(e.to_string())),
            Err(_) => Err(PluginError::Panicked(format!(
                "{}: паника при инициализации",
                self.ctx.plugin_id
            ))),
        }
    }

    fn invoke(&mut self, tool: &str, args: &str) -> Result<String, PluginError> {
        if !self.started {
            return Err(PluginError::State("плагин не запущен".to_string()));
        }
        let ctx = self.ctx.clone();
        let plugin = &mut self.plugin;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            plugin.invoke(tool, args, &ctx)
        }));
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(PluginError::Panicked(format!(
                "{}: паника при вызове {tool}",
                self.ctx.plugin_id
            ))),
        }
    }

    fn diagnostics(&mut self) -> Result<Diagnostics, PluginError> {
        let plugin = &self.plugin;
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| plugin.diagnostics()));
        match result {
            Ok(d) => Ok(d),
            Err(_) => Ok(Diagnostics::new(
                &self.ctx.plugin_id,
                false,
                "паника при диагностике",
            )),
        }
    }

    fn stop(&mut self) -> Result<(), PluginError> {
        let plugin = &mut self.plugin;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| plugin.stop()));
        self.started = false;
        match result {
            Ok(Ok(())) => Ok(()),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(PluginError::Panicked(format!(
                "{}: паника при остановке",
                self.ctx.plugin_id
            ))),
        }
    }
}

/// Исполнитель в отдельном процессе.
pub struct ProcessRunner {
    id: String,
    spec: ProcessSpec,
    ctx: PluginContext,
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    rx: Option<Receiver<String>>,
    started: bool,
}

impl ProcessRunner {
    /// Создать исполнитель.
    pub fn new(id: impl Into<String>, spec: ProcessSpec, ctx: PluginContext) -> Self {
        Self {
            id: id.into(),
            spec,
            ctx,
            child: None,
            stdin: None,
            rx: None,
            started: false,
        }
    }

    /// Действующие разрешения, переданные процессу плагина.
    pub fn grants(&self) -> &[Capability] {
        self.ctx.grants()
    }

    fn spawn(&mut self) -> Result<(), PluginError> {
        let grants: Vec<&str> = self.ctx.grants().iter().map(|c| c.as_str()).collect();
        let mut command = Command::new(&self.spec.command);
        hide_console(&mut command);
        command
            .args(&self.spec.args)
            // Окружение очищено: секреты и переменные ядра не наследуются.
            // Действующие разрешения передаются явно.
            .env_clear()
            .env("IXI_PLUGIN_ID", &self.id)
            .env("IXI_PLUGIN_ISOLATED", "1")
            .env("IXI_PLUGIN_GRANTS", grants.join(","))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| PluginError::InitFailed(format!("не удалось запустить процесс: {e}")))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PluginError::Protocol("нет stdin плагина".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PluginError::Protocol("нет stdout плагина".to_string()))?;

        // stderr вычитывается в отдельном потоке, чтобы процесс не блокировался.
        if let Some(stderr) = child.stderr.take() {
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    tracing::debug!(target: "ixi_plugins", "plugin stderr: {line}");
                }
            });
        }

        let (tx, rx) = mpsc::channel::<String>();
        thread::spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                match line {
                    Ok(line) => {
                        if tx.send(line).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        self.child = Some(child);
        self.stdin = Some(stdin);
        self.rx = Some(rx);
        Ok(())
    }

    fn request(&mut self, value: Value) -> Result<Value, PluginError> {
        let timeout = self.spec.timeout;
        let line = serde_json::to_string(&value)
            .map_err(|e| PluginError::Protocol(format!("сериализация запроса: {e}")))?;
        {
            let stdin = self
                .stdin
                .as_mut()
                .ok_or_else(|| PluginError::State("процесс плагина не запущен".to_string()))?;
            writeln!(stdin, "{line}")
                .map_err(|e| PluginError::Crashed(format!("{}: {e}", self.id)))?;
            stdin
                .flush()
                .map_err(|e| PluginError::Crashed(format!("{}: {e}", self.id)))?;
        }

        let received = match self.rx.as_ref() {
            Some(rx) => rx.recv_timeout(timeout),
            None => return Err(PluginError::State("канал плагина закрыт".to_string())),
        };

        let raw = match received {
            Ok(raw) => raw,
            Err(RecvTimeoutError::Timeout) => {
                self.kill();
                return Err(PluginError::Timeout(self.id.clone()));
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(PluginError::Crashed(format!(
                    "{}: процесс завершился",
                    self.id
                )));
            }
        };

        serde_json::from_str(&raw)
            .map_err(|e| PluginError::Protocol(format!("{}: некорректный ответ: {e}", self.id)))
    }

    fn kill(&mut self) {
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.rx = None;
        self.started = false;
    }
}

impl Runner for ProcessRunner {
    fn kind(&self) -> RunKind {
        RunKind::Process
    }

    fn start(&mut self) -> Result<(), PluginError> {
        if self.started {
            return Ok(());
        }
        self.spawn()?;
        let response = match self.request(json!({ "op": "init" })) {
            Ok(response) => response,
            Err(e) => {
                self.kill();
                return Err(e);
            }
        };
        if response.get("ok").and_then(Value::as_bool) == Some(true) {
            self.started = true;
            Ok(())
        } else {
            let detail = response
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("неизвестная ошибка инициализации")
                .to_string();
            self.kill();
            Err(PluginError::InitFailed(detail))
        }
    }

    fn invoke(&mut self, tool: &str, args: &str) -> Result<String, PluginError> {
        if !self.started {
            return Err(PluginError::State("плагин не запущен".to_string()));
        }
        let response = self.request(json!({ "op": "invoke", "tool": tool, "args": args }))?;
        if response.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(response
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string())
        } else {
            Err(PluginError::Protocol(
                response
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("ошибка вызова")
                    .to_string(),
            ))
        }
    }

    fn diagnostics(&mut self) -> Result<Diagnostics, PluginError> {
        if !self.started {
            return Ok(Diagnostics::new(&self.id, false, "плагин не запущен"));
        }
        match self.request(json!({ "op": "diagnostics" })) {
            Ok(response) if response.get("ok").and_then(Value::as_bool) == Some(true) => {
                Ok(Diagnostics::new(
                    &self.id,
                    true,
                    response
                        .get("result")
                        .and_then(Value::as_str)
                        .unwrap_or("ok"),
                ))
            }
            Ok(response) => Ok(Diagnostics::new(
                &self.id,
                false,
                response
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("ошибка диагностики"),
            )),
            Err(e) => Ok(Diagnostics::new(&self.id, false, e.to_string())),
        }
    }

    fn stop(&mut self) -> Result<(), PluginError> {
        if self.child.is_none() {
            return Ok(());
        }
        let _ = self.request(json!({ "op": "stop" }));
        self.stdin = None;
        let timeout = self.spec.timeout;
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + timeout;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        }
        self.rx = None;
        self.started = false;
        Ok(())
    }
}

impl Drop for ProcessRunner {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Скрыть окно консоли у дочернего процесса.
///
/// Копия намеренно локальная: `ixi-plugins` стоит на слое 0 рядом с
/// `ixi-platform`, и зависимость между ними запрещена тестом слоёв
/// (`ixi-contract/tests/invariants.rs`).
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use crate::capability::{CapabilityGuard, IsolationPolicy};
    use crate::demo::UnitConverterPlugin;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    fn context() -> PluginContext {
        let guard = Arc::new(CapabilityGuard::new(
            "demo.unit-converter",
            IsolationPolicy::deny_all(),
            [],
        ));
        PluginContext::new("demo.unit-converter", BTreeMap::new(), guard)
    }

    #[test]
    fn in_process_runner_converts_and_reports() {
        let mut runner = InProcessRunner::new(Box::new(UnitConverterPlugin::new()), context());
        runner.start().unwrap();
        assert_eq!(runner.kind(), RunKind::InProcess);
        assert_eq!(runner.invoke("unit.convert", "1 km mi").unwrap(), "0.621");
        assert!(runner.diagnostics().unwrap().healthy);
        runner.stop().unwrap();
        assert!(runner.invoke("unit.convert", "1 km mi").is_err());
    }

    #[test]
    fn in_process_runner_survives_plugin_panic() {
        struct Panicky;
        impl Plugin for Panicky {
            fn init(&mut self, _ctx: &PluginContext) -> Result<(), PluginError> {
                Ok(())
            }
            fn invoke(
                &mut self,
                _tool: &str,
                _args: &str,
                _ctx: &PluginContext,
            ) -> Result<String, PluginError> {
                panic!("плагин упал");
            }
            fn diagnostics(&self) -> Diagnostics {
                Diagnostics::new("panicky", true, "ok")
            }
            fn stop(&mut self) -> Result<(), PluginError> {
                Ok(())
            }
        }
        // Подавляем вывод паники в тестах.
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
        let mut runner = InProcessRunner::new(Box::new(Panicky), context());
        runner.start().unwrap();
        let err = runner.invoke("boom", "").unwrap_err();
        std::panic::set_hook(previous);
        assert!(matches!(err, PluginError::Panicked(_)));
        // Ядро/исполнитель живы: остановка проходит.
        runner.stop().unwrap();
    }
}
