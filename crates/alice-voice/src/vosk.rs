//! Распознавание речи через Vosk.
//!
//! Vosk — локальный движок без облака и оплаты. Он работает в отдельном
//! Python-процессе (`services/voice/asr_worker.py`): по архитектуре ALICE
//! ИИ-интеграции живут в Python, а ядро не тащит нативные библиотеки.
//!
//! Контракт с процессом — построчный JSON (см. воркер). Звук уходит в stdin
//! как PCM s16le. Частичные результаты приходят по мере обработки; это и есть
//! «частичная транскрипция» из Шага 12.4.
//!
//! Если интерпретатор, библиотека или модель отсутствуют, движок не
//! притворяется работающим: [`VoskEngine::start`] возвращает `Unavailable` с
//! конкретным путём и причиной.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::engine::{AsrEvent, SpeechEngine};
use crate::error::{Result, VoiceError};

/// Встроенный текст воркера: версия скрипта всегда совпадает с ядром.
/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

const WORKER_SCRIPT: &str = include_str!("../../../services/voice/asr_worker.py");

/// Параметры запуска Vosk.
#[derive(Clone, Debug)]
pub struct VoskConfig {
    /// Интерпретатор Python.
    pub python: OsString,
    /// Путь к воркеру.
    pub script: PathBuf,
    /// Каталог с `libvosk`.
    pub library_dir: PathBuf,
    /// Каталог модели Vosk.
    pub model_dir: PathBuf,
    /// Частота дискретизации PCM.
    pub sample_rate: u32,
    /// Ожидание готовности движка.
    pub startup_timeout: Duration,
    /// Ожидание итогового результата после конца фразы.
    pub finish_timeout: Duration,
}

/// Модель Vosk по умолчанию — маленькая.
///
/// Большая `ru-0.42` точнее, но воркер поднимается на каждую реплику, и её
/// загрузка стоит дорого: живой замер 2026-10-24 дал **91,6 с** на 5-секундную
/// фразу (маленькая — 1,4 с). Точность не оправдывает такую задержку в
/// диалоге, поэтому большая модель включается только явно:
/// `ALICE_VOSK_MODEL=<каталог>`.
fn preferred_model_dir(root: &Path) -> PathBuf {
    root.join("vosk-model-small-ru-0.22")
}

impl VoskConfig {
    /// Найти движок и модель в каталоге данных ALICE.
    ///
    /// Переменные окружения: `ALICE_PYTHON`, `ALICE_VOSK_LIB`,
    /// `ALICE_VOSK_MODEL`, `ALICE_ASR_WORKER`, `ALICE_DATA_DIR`.
    pub fn discover() -> Result<Self> {
        let root = vosk_root();
        let library_dir = std::env::var_os("ALICE_VOSK_LIB")
            .map(PathBuf::from)
            .unwrap_or_else(|| default_library_dir(&root));
        let model_dir = std::env::var_os("ALICE_VOSK_MODEL")
            .map(PathBuf::from)
            .unwrap_or_else(|| preferred_model_dir(&root));
        let python =
            std::env::var_os("ALICE_PYTHON").unwrap_or_else(|| OsString::from(default_python()));
        let script = match std::env::var_os("ALICE_ASR_WORKER") {
            Some(path) => PathBuf::from(path),
            None => write_embedded_worker()?,
        };

        let config = Self {
            python,
            script,
            library_dir,
            model_dir,
            sample_rate: 16_000,
            // Большая модель (`ru-0.42`) с rnnlm грузится заметно дольше
            // маленькой: 20 с не хватало, и распознавание «не работало».
            startup_timeout: Duration::from_secs(90),
            finish_timeout: Duration::from_secs(40),
        };
        config.validate()?;
        Ok(config)
    }

    /// Проверить конфигурацию без запуска процесса.
    pub fn validate(&self) -> Result<()> {
        if self.sample_rate != 16_000 {
            return Err(VoiceError::Unsupported(format!(
                "Vosk-воркер ALICE ожидает 16 кГц, получено {} Гц",
                self.sample_rate
            )));
        }
        if self.startup_timeout.is_zero() || self.finish_timeout.is_zero() {
            return Err(VoiceError::Invalid(
                "верхние границы времени должны быть больше нуля".into(),
            ));
        }
        if !self.library_dir.is_dir() {
            return Err(VoiceError::unavailable(
                "библиотека Vosk",
                format!(
                    "каталог не найден: {} (задайте ALICE_VOSK_LIB)",
                    self.library_dir.display()
                ),
            ));
        }
        if !self.library_dir.join(library_file()).is_file() {
            return Err(VoiceError::unavailable(
                "библиотека Vosk",
                format!("в {} нет {}", self.library_dir.display(), library_file()),
            ));
        }
        if !self.model_dir.is_dir() {
            return Err(VoiceError::unavailable(
                "модель Vosk",
                format!(
                    "каталог не найден: {} (задайте ALICE_VOSK_MODEL)",
                    self.model_dir.display()
                ),
            ));
        }
        if !self.script.is_file() {
            return Err(VoiceError::unavailable(
                "ASR-воркер",
                format!("скрипт не найден: {}", self.script.display()),
            ));
        }
        Ok(())
    }

    /// Краткое описание модели.
    pub fn model_name(&self) -> String {
        self.model_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "vosk".to_string())
    }
}

/// Запущенный Vosk-воркер.
pub struct VoskEngine {
    child: Child,
    stdin: Option<ChildStdin>,
    events: Receiver<WorkerEvent>,
    reader: Option<JoinHandle<()>>,
    stderr: Arc<Mutex<String>>,
    model: String,
    finish_timeout: Duration,
    finished: bool,
}

#[derive(Debug)]
enum WorkerEvent {
    Ready(u32),
    Event(AsrEvent),
    Error(String),
    Closed,
}

impl VoskEngine {
    /// Запустить воркер и дождаться готовности.
    pub fn start(config: &VoskConfig) -> Result<Self> {
        config.validate()?;
        let mut process_command = Command::new(&config.python);
        hide_console(&mut process_command);
        // Распознавание речи не получает секретов ALICE (см. `alice_platform::env`).
        alice_platform::env::apply(&mut process_command);
        let mut child = process_command
            .arg("-u")
            .arg(&config.script)
            .arg("--lib")
            .arg(&config.library_dir)
            .arg("--model")
            .arg(&config.model_dir)
            .arg("--sample-rate")
            .arg(config.sample_rate.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                VoiceError::unavailable(
                    "Python для распознавания",
                    format!(
                        "не удалось запустить {:?}: {error} (задайте ALICE_PYTHON)",
                        config.python
                    ),
                )
            })?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| VoiceError::Engine("воркер не отдал stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| VoiceError::Engine("воркер не отдал stdout".into()))?;
        let stderr_pipe = child
            .stderr
            .take()
            .ok_or_else(|| VoiceError::Engine("воркер не отдал stderr".into()))?;

        let stderr = Arc::new(Mutex::new(String::new()));
        let stderr_sink = Arc::clone(&stderr);
        thread::Builder::new()
            .name("alice-asr-stderr".into())
            .spawn(move || {
                let mut reader = BufReader::new(stderr_pipe);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if let Ok(mut sink) = stderr_sink.lock() {
                        sink.push_str(&line);
                        if sink.len() > 8_192 {
                            let keep = sink.len() - 8_192;
                            sink.drain(..keep);
                        }
                    }
                    line.clear();
                }
            })
            .map_err(|error| VoiceError::Engine(format!("поток stderr: {error}")))?;

        let (sender, events) = mpsc::channel();
        let reader = thread::Builder::new()
            .name("alice-asr-out".into())
            .spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let Ok(line) = line else {
                        break;
                    };
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    match parse_worker_line(trimmed) {
                        Ok(Some(event)) => {
                            if sender.send(event).is_err() {
                                break;
                            }
                        }
                        Ok(None) => {}
                        Err(message) => {
                            let _ = sender.send(WorkerEvent::Error(message));
                            break;
                        }
                    }
                }
                let _ = sender.send(WorkerEvent::Closed);
            })
            .map_err(|error| VoiceError::Engine(format!("поток чтения: {error}")))?;

        let mut engine = Self {
            child,
            stdin: Some(stdin),
            events,
            reader: Some(reader),
            stderr,
            model: config.model_name(),
            finish_timeout: config.finish_timeout,
            finished: false,
        };

        match engine.events.recv_timeout(config.startup_timeout) {
            Ok(WorkerEvent::Ready(rate)) => {
                if rate != config.sample_rate {
                    let reason = format!(
                        "воркер сообщил частоту {rate} Гц, ожидалась {}",
                        config.sample_rate
                    );
                    engine.cancel();
                    return Err(VoiceError::Engine(reason));
                }
                Ok(engine)
            }
            Ok(WorkerEvent::Error(message)) => {
                engine.cancel();
                Err(VoiceError::Engine(message))
            }
            Ok(WorkerEvent::Event(_)) | Ok(WorkerEvent::Closed) => {
                let tail = engine.stderr_tail();
                engine.cancel();
                Err(VoiceError::Engine(format!(
                    "воркер завершился до готовности: {tail}"
                )))
            }
            Err(RecvTimeoutError::Timeout) => {
                engine.cancel();
                Err(VoiceError::Timeout {
                    what: "запуск распознавания".into(),
                    after: config.startup_timeout,
                })
            }
            Err(RecvTimeoutError::Disconnected) => {
                let tail = engine.stderr_tail();
                engine.cancel();
                Err(VoiceError::Engine(format!(
                    "поток воркера завершился: {tail}"
                )))
            }
        }
    }

    fn stderr_tail(&self) -> String {
        self.stderr
            .lock()
            .map(|sink| sink.trim().to_string())
            .unwrap_or_default()
    }

    fn drain(&mut self, wait: Duration) -> Result<Vec<AsrEvent>> {
        let deadline = Instant::now() + wait;
        let mut events = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.events.recv_timeout(remaining) {
                Ok(WorkerEvent::Event(event)) => events.push(event),
                Ok(WorkerEvent::Ready(_)) => {}
                Ok(WorkerEvent::Error(message)) => {
                    return Err(VoiceError::Engine(message));
                }
                Ok(WorkerEvent::Closed) => break,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(events)
    }

    fn write_pcm(&mut self, samples: &[i16]) -> Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(VoiceError::Engine("поток воркера уже закрыт".into()));
        };
        let mut bytes = Vec::with_capacity(4 + samples.len() * 2);
        bytes.extend_from_slice(&(samples.len() as u32 * 2).to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        stdin.write_all(&bytes).map_err(|error| {
            let tail = self.stderr_tail();
            VoiceError::Engine(format!("передача звука воркеру: {error} ({tail})"))
        })
    }

    /// Отправить маркер конца реплики (кадр длины 0) и собрать итог.
    /// Завершаем при первом же Final — иначе ждали бы весь `finish_timeout`
    /// даже при мгновенном ответе воркера.
    fn end_utterance(&mut self) -> Result<Vec<AsrEvent>> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Ok(Vec::new());
        };
        stdin.write_all(&0u32.to_le_bytes()).map_err(|error| {
            let tail = self.stderr_tail();
            VoiceError::Engine(format!("маркер конца реплики: {error} ({tail})"))
        })?;
        let deadline = Instant::now() + self.finish_timeout;
        let mut events = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match self.events.recv_timeout(remaining) {
                Ok(WorkerEvent::Event(event)) => {
                    events.push(event);
                    if matches!(events.last(), Some(AsrEvent::Final(_))) {
                        break;
                    }
                }
                Ok(WorkerEvent::Ready(_)) => {}
                Ok(WorkerEvent::Error(message)) => {
                    return Err(VoiceError::Engine(message));
                }
                Ok(WorkerEvent::Closed) => break,
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        Ok(events)
    }

    /// Завершить текущую реплику и оставить воркер живым для следующей.
    pub fn reset(&mut self) -> Result<Vec<AsrEvent>> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.end_utterance()
    }

    fn cancel(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.finished = true;
    }
}

impl SpeechEngine for VoskEngine {
    fn describe(&self) -> String {
        format!("vosk:{}", self.model)
    }

    fn feed(&mut self, samples: &[i16]) -> Result<Vec<AsrEvent>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        self.write_pcm(samples)?;
        // Ждать события долго нельзя: кадр приходит каждые 20 мс, и блок на
        // 50 мс означает, что распознавание не успевает за микрофоном —
        // часть речи теряется, а индикатор уровня при этом двигается.
        // Частичные результаты забираем коротко, остальное — в `finish`.
        self.drain(Duration::from_millis(2))
    }

    fn finish(&mut self) -> Result<Vec<AsrEvent>> {
        if self.finished {
            return Ok(Vec::new());
        }
        self.finished = true;
        let mut events = self.end_utterance()?;
        drop(self.stdin.take());
        if let Ok(status) = self.child.wait() {
            if !status.success() {
                let tail = self.stderr_tail();
                if events.is_empty() {
                    return Err(VoiceError::Engine(format!(
                        "воркер завершился с кодом {status}: {tail}"
                    )));
                }
            }
        }
        if !events
            .iter()
            .any(|event| matches!(event, AsrEvent::Final(_)))
        {
            events.push(AsrEvent::Final(String::new()));
        }
        Ok(events)
    }

    fn cancel(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
        self.finished = true;
    }
}

impl Drop for VoskEngine {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Разобрать строку воркера. `Ok(None)` — служебная строка (готовность).
fn parse_worker_line(line: &str) -> std::result::Result<Option<WorkerEvent>, String> {
    let value: Value = serde_json::from_str(line)
        .map_err(|error| format!("некорректный JSON воркера: {error}: {line}"))?;
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("в строке воркера нет type: {line}"))?;
    match kind {
        "ready" => {
            let rate = value
                .get("sample_rate")
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            Ok(Some(WorkerEvent::Ready(rate)))
        }
        "partial" => Ok(Some(WorkerEvent::Event(AsrEvent::Partial(text_of(
            &value, "text",
        ))))),
        "final" => Ok(Some(WorkerEvent::Event(AsrEvent::Final(text_of(
            &value, "text",
        ))))),
        "error" => Err(value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("неизвестная ошибка воркера")
            .to_string()),
        other => Err(format!("неизвестный тип сообщения воркера: {other}")),
    }
}

fn text_of(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn write_embedded_worker() -> Result<PathBuf> {
    let directory = std::env::temp_dir().join("alice-voice");
    std::fs::create_dir_all(&directory).map_err(|error| {
        VoiceError::Io(format!("каталог воркера {}: {error}", directory.display()))
    })?;
    let script = directory.join("asr_worker.py");
    let current = std::fs::read_to_string(&script).ok();
    if current.as_deref() != Some(WORKER_SCRIPT) {
        std::fs::write(&script, WORKER_SCRIPT).map_err(|error| {
            VoiceError::Io(format!("запись воркера {}: {error}", script.display()))
        })?;
    }
    Ok(script)
}

fn vosk_root() -> PathBuf {
    if let Some(root) = std::env::var_os("ALICE_DATA_DIR") {
        return PathBuf::from(root).join("vosk");
    }
    #[cfg(windows)]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("ALICE").join("runtime").join("vosk")
    }
    #[cfg(not(windows))]
    {
        let base = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
            .unwrap_or_else(std::env::temp_dir);
        base.join("ALICE").join("runtime").join("vosk")
    }
}

#[cfg(windows)]
fn default_library_dir(root: &Path) -> PathBuf {
    root.join("wheel").join("vosk")
}

#[cfg(not(windows))]
fn default_library_dir(root: &Path) -> PathBuf {
    root.join("lib")
}

#[cfg(windows)]
fn library_file() -> &'static str {
    "libvosk.dll"
}

#[cfg(not(windows))]
fn library_file() -> &'static str {
    "libvosk.so"
}

#[cfg(windows)]
fn default_python() -> &'static str {
    "python"
}

#[cfg(not(windows))]
fn default_python() -> &'static str {
    "python3"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_paths_are_unavailable_with_the_exact_path() {
        let mut config = VoskConfig {
            python: OsString::from("python"),
            script: PathBuf::from("asr_worker.py"),
            library_dir: std::env::temp_dir().join("alice-voice-нет-библиотеки"),
            model_dir: std::env::temp_dir().join("alice-voice-нет-модели"),
            sample_rate: 16_000,
            startup_timeout: Duration::from_secs(1),
            finish_timeout: Duration::from_secs(1),
        };
        let error = match VoskEngine::start(&config) {
            Ok(_) => panic!("без библиотеки запуск должен завершиться ошибкой"),
            Err(error) => error,
        };
        assert!(error.is_unavailable(), "{error:?}");

        config.library_dir = std::env::temp_dir();
        let error = match VoskEngine::start(&config) {
            Ok(_) => panic!("без libvosk запуск должен завершиться ошибкой"),
            Err(error) => error,
        };
        assert!(error.is_unavailable(), "{error:?}");
    }

    #[test]
    fn worker_lines_are_parsed_without_guessing() {
        let ready = parse_worker_line(r#"{"type":"ready","sample_rate":16000}"#)
            .expect("разбор")
            .expect("событие");
        assert!(matches!(ready, WorkerEvent::Ready(16_000)));

        let partial = parse_worker_line(r#"{"type":"partial","text":"алиса"}"#)
            .expect("разбор")
            .expect("событие");
        assert!(
            matches!(partial, WorkerEvent::Event(AsrEvent::Partial(ref text)) if text == "алиса")
        );

        let error =
            parse_worker_line(r#"{"type":"error","message":"нет модели"}"#).expect_err("ошибка");
        assert_eq!(error, "нет модели");

        assert!(parse_worker_line("не json").is_err());
        assert!(parse_worker_line(r#"{"type":"неизвестно"}"#).is_err());
    }

    #[test]
    fn sample_rate_other_than_16k_is_rejected() {
        let config = VoskConfig {
            python: OsString::from("python"),
            script: PathBuf::from("worker.py"),
            library_dir: PathBuf::from("lib"),
            model_dir: PathBuf::from("model"),
            sample_rate: 8_000,
            startup_timeout: Duration::from_secs(1),
            finish_timeout: Duration::from_secs(1),
        };
        assert!(matches!(config.validate(), Err(VoiceError::Unsupported(_))));
    }
}
