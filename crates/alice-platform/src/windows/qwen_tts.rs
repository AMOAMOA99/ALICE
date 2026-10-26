//! Qwen3-TTS Base — локальный нейроголос A.L.I.C.E. (только клон).
//!
//! Модель `Qwen3-TTS-12Hz-1.7B-Base` (Apache-2.0, `tts_model_type="base"`)
//! говорит голосом из записи-референса (zero-shot клонирование). Другого
//! голоса у приложения нет: если референс не задан или модель недоступна,
//! синтез возвращает явную ошибку, а не подменяется другим движком.
//!
//! Клонировать можно только голос, на который у пользователя есть права:
//! свой голос, письменное согласие диктора или свободная лицензия. Движок
//! права не проверяет — это ответственность вызывающего кода.
//!
//! Модель работает в отдельном Python-процессе: Rust владеет таймаутами,
//! очередью, отменой и воспроизведением, а тяжёлые тензоры остаются в воркере.
//!
//! Пути:
//! * модель — `%LOCALAPPDATA%\ALICE\runtime\qwen3tts\Qwen3-TTS-12Hz-1.7B-Base`
//!   (`ALICE_QWEN3_TTS_CLONE`, затем `ALICE_QWEN3_TTS`);
//! * Python с CUDA — `%LOCALAPPDATA%\ALICE\runtime\venvs\qwen3tts` или
//!   `ALICE_QWEN_PYTHON`;
//! * бюджет VRAM — `ALICE_QWEN3_VRAM_GB` (по умолчанию 8 ГБ).

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::{PlatformError, Result};
use crate::traits::{SpeechRequest, SpeechService, SpeechVoice};

use super::win32;

/// Встроенный воркер: не зависит от того, где лежит репозиторий.
const WORKER_SCRIPT: &str = include_str!("../../../../services/voice/qwen_worker.py");
// Быстрый цикл генерации (StaticCache + CUDA Graphs). Воркер импортирует его,
// только если включён `ALICE_QWEN3_FAST`; без флага путь не используется.
const FAST_SCRIPT: &str = include_str!("../../../../services/voice/qwen3tts_fast.py");

/// Идентификатор голоса в контракте.
pub const VOICE_ID: &str = "qwen3:alice";

/// Имя модели для интерфейса.
pub const MODEL_NAME: &str = "Qwen3-TTS-12Hz-1.7B-Base";

/// Таймаут запуска процесса (модель грузится лениво, поэтому это только
/// создание интерпретатора).
const START_TIMEOUT: Duration = Duration::from_secs(120);

/// Первый синтез включает загрузку 1.7B-модели в VRAM.
const SYNTH_TIMEOUT: Duration = Duration::from_secs(300);

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

/// Каталог Base-модели клонирования.
pub fn model_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("ALICE_QWEN3_TTS_CLONE") {
        return PathBuf::from(path);
    }
    if let Some(path) = std::env::var_os("ALICE_QWEN3_TTS") {
        return PathBuf::from(path);
    }
    runtime_root()
        .join("qwen3tts")
        .join("Qwen3-TTS-12Hz-1.7B-Base")
}

/// Python из изолированного окружения (в системном torch обычно CPU-only).
pub fn python_path() -> PathBuf {
    if let Some(path) = std::env::var_os("ALICE_QWEN_PYTHON") {
        return PathBuf::from(path);
    }
    let root = runtime_root().join("venvs").join("qwen3tts");
    #[cfg(windows)]
    let candidate = root.join("Scripts").join("python.exe");
    #[cfg(not(windows))]
    let candidate = root.join("bin").join("python");
    if candidate.is_file() {
        candidate
    } else {
        // Не выдаём системный Python за CUDA-окружение: available() ниже
        // потребует существующий файл.
        PathBuf::from("python")
    }
}

/// Основные файлы модели в каталоге на месте?
fn dir_ready(dir: &std::path::Path) -> bool {
    let main = dir.join("model.safetensors");
    let tokenizer = dir.join("speech_tokenizer").join("model.safetensors");
    main.is_file()
        && tokenizer.is_file()
        && main
            .metadata()
            .map(|m| m.len() > 1_000_000_000)
            .unwrap_or(false)
        && tokenizer
            .metadata()
            .map(|m| m.len() > 100_000_000)
            .unwrap_or(false)
}

/// Все ли локальные файлы модели на месте?
pub fn model_present() -> bool {
    dir_ready(&model_dir())
}

/// Движок можно запускать?
pub fn available() -> bool {
    if std::env::var_os("ALICE_QWEN3_DISABLE").is_some() {
        return false;
    }
    model_present() && python_path().is_file() && worker_path().is_file()
}

/// Файл записи-референса по умолчанию (не проверяет содержимое).
pub fn default_reference() -> PathBuf {
    runtime_root()
        .join("qwen3tts")
        .join("voice-clone")
        .join("reference.wav")
}

/// Голос для контракта. Один тембр на русский и английский; язык задаётся
/// отдельным полем запроса.
pub fn voices() -> Vec<SpeechVoice> {
    vec![SpeechVoice {
        id: VOICE_ID.to_string(),
        name: "A.L.I.C.E. — клон голоса".to_string(),
        language: "ru-RU/en-US".to_string(),
        gender: "Female".to_string(),
        is_default: true,
    }]
}

/// Метрики последнего синтеза — для панели состояния.
#[derive(Clone, Debug, Default)]
pub struct Metrics {
    /// Язык, который выбрал воркер (`Russian`/`English`/`Auto`).
    pub language: Option<String>,
    /// Имя модели, которая реально синтезировала звук.
    pub model: Option<String>,
    /// Время загрузки модели в VRAM, мс.
    pub load_ms: Option<f64>,
    /// Время синтеза без загрузки модели, мс.
    pub synth_ms: Option<f64>,
    /// Длительность готового WAV, мс.
    pub duration_ms: Option<f64>,
    /// Real-time factor: синтез / длительность.
    pub rtf: Option<f64>,
    /// Пик VRAM во время синтеза, МБ.
    pub vram_peak_mb: Option<f64>,
    /// Ответ взят из кэша?
    pub cached: bool,
    /// Последняя ошибка воркера (если была).
    pub last_error: Option<String>,
}

/// Движок Qwen3-TTS.
pub struct QwenSpeechService {
    python: OsString,
    script: PathBuf,
    worker: Mutex<Option<Worker>>,
    pid: AtomicU32,
    stop_playback: AtomicBool,
    /// Модель уже загружена в VRAM текущим воркером.
    loaded: AtomicBool,
    /// Предзагрузка модели ещё выполняется.
    warming: AtomicBool,
    metrics: Mutex<Metrics>,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl QwenSpeechService {
    /// Создать ленивый движок. Модель не загружается до первого синтеза.
    pub fn new() -> Self {
        Self {
            python: python_path().into_os_string(),
            script: worker_path(),
            worker: Mutex::new(None),
            pid: AtomicU32::new(0),
            stop_playback: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            warming: AtomicBool::new(false),
            metrics: Mutex::new(Metrics::default()),
        }
    }

    /// Предзагрузить модель в фоне (этап 6, оптимизация задержки).
    ///
    /// Запускает воркер и отправляет команду `load`, не блокируя вызывающий
    /// поток. Холодная загрузка (~28 с) уходит с критического пути первого
    /// синтеза. Идемпотентно: если воркер уже запущен, ничего не делает.
    pub fn warm_in_background(self: &Arc<Self>) {
        let service = Arc::clone(self);
        std::thread::spawn(move || {
            let _ = service.warm();
        });
    }

    fn warm(&self) -> Result<()> {
        self.warming.store(true, Ordering::SeqCst);
        let outcome = self.warm_inner();
        self.warming.store(false, Ordering::SeqCst);
        outcome
    }

    fn warm_inner(&self) -> Result<()> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| PlatformError::failed("состояние Qwen3-TTS повреждено"))?;
        if guard.is_none() {
            *guard = Some(self.start()?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| PlatformError::failed("Qwen3-TTS не запущен"))?;
        let line = "{\"cmd\":\"load\"}\n";
        worker
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| worker.stdin.flush())
            .map_err(|error| PlatformError::failed(format!("предзагрузка Qwen3-TTS: {error}")))?;
        let deadline = Instant::now() + START_TIMEOUT;
        loop {
            if Instant::now() >= deadline {
                return Err(PlatformError::timeout("предзагрузка Qwen3-TTS"));
            }
            let mut response = String::new();
            let read = worker
                .stdout
                .read_line(&mut response)
                .map_err(|error| PlatformError::failed(format!("чтение Qwen3-TTS: {error}")))?;
            if read == 0 {
                return Err(PlatformError::failed(
                    "Qwen3-TTS закрыл поток при предзагрузке",
                ));
            }
            let trimmed = response.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            match value.get("type").and_then(Value::as_str) {
                Some("loaded") => {
                    self.loaded.store(true, Ordering::SeqCst);
                    return Ok(());
                }
                Some("error") => {
                    return Err(PlatformError::failed(
                        value
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("ошибка предзагрузки Qwen3-TTS"),
                    ));
                }
                _ => continue,
            }
        }
    }

    /// Последние метрики (без запуска модели).
    pub fn metrics(&self) -> Metrics {
        self.metrics
            .lock()
            .map(|metrics| metrics.clone())
            .unwrap_or_default()
    }

    /// Модель реально загружена в VRAM текущим воркером.
    ///
    /// Гейт ресурсов опирается на это: место нужно только под загрузку, а не
    /// под уже загруженную модель.
    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::SeqCst)
    }

    /// Идёт предзагрузка модели (место под неё уже занято или занимается).
    pub fn is_warming(&self) -> bool {
        self.warming.load(Ordering::SeqCst)
    }

    /// Отправить запрос и читать поток фрагментов `audio` до `stream_done`.
    fn call_streaming(&self, request: &Value, on_fragment: &mut dyn FnMut(&[u8])) -> Result<()> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| PlatformError::failed("состояние Qwen3-TTS повреждено"))?;
        if guard.is_none() {
            *guard = Some(self.start()?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| PlatformError::failed("Qwen3-TTS не запущен"))?;
        let line = serde_json::to_string(request)
            .map_err(|error| PlatformError::failed(format!("запрос Qwen3-TTS: {error}")))?;
        if let Err(error) = worker
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| worker.stdin.write_all(b"\n"))
            .and_then(|()| worker.stdin.flush())
        {
            self.reset(&mut guard);
            return Err(PlatformError::failed(format!(
                "передача Qwen3-TTS: {error}"
            )));
        }

        let deadline = Instant::now() + SYNTH_TIMEOUT;
        let mut response = String::new();
        loop {
            if Instant::now() >= deadline {
                self.kill_pid();
                self.reset(&mut guard);
                return Err(PlatformError::timeout("поток Qwen3-TTS"));
            }
            response.clear();
            let read = worker
                .stdout
                .read_line(&mut response)
                .map_err(|error| PlatformError::failed(format!("чтение Qwen3-TTS: {error}")))?;
            if read == 0 {
                self.reset(&mut guard);
                return Err(PlatformError::failed("Qwen3-TTS закрыл поток"));
            }
            let trimmed = response.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(_) => continue,
            };
            match value.get("type").and_then(Value::as_str) {
                Some("audio") => {
                    let encoded = value
                        .get("wav")
                        .and_then(Value::as_str)
                        .ok_or_else(|| PlatformError::failed("Qwen3-TTS фрагмент без WAV"))?;
                    let wav = base64_decode(encoded)
                        .ok_or_else(|| PlatformError::failed("Qwen3-TTS некорректный base64"))?;
                    if wav.len() >= 44 && &wav[0..4] == b"RIFF" && &wav[8..12] == b"WAVE" {
                        on_fragment(&wav);
                    }
                }
                Some("stream_done") => {
                    self.loaded.store(true, Ordering::SeqCst);
                    return Ok(());
                }
                Some("error") => {
                    let message = value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ошибка Qwen3-TTS")
                        .to_string();
                    self.reset(&mut guard);
                    return Err(PlatformError::failed(message));
                }
                Some("cancelled") => {
                    self.reset(&mut guard);
                    return Err(PlatformError::failed("синтез Qwen3-TTS отменён"));
                }
                Some("ready") | Some("loaded") | Some("unloaded") | Some("fast_path") => continue,
                _ => continue,
            }
        }
    }

    fn call(&self, request: &Value) -> Result<Value> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| PlatformError::failed("состояние Qwen3-TTS повреждено"))?;
        if guard.is_none() {
            *guard = Some(self.start()?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| PlatformError::failed("Qwen3-TTS не запущен"))?;
        let line = serde_json::to_string(request)
            .map_err(|error| PlatformError::failed(format!("запрос Qwen3-TTS: {error}")))?;
        if let Err(error) = worker
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| worker.stdin.write_all(b"\n"))
            .and_then(|()| worker.stdin.flush())
        {
            self.reset(&mut guard);
            return Err(PlatformError::failed(format!(
                "передача Qwen3-TTS: {error}"
            )));
        }

        let deadline = Instant::now() + SYNTH_TIMEOUT;
        let mut response = String::new();
        loop {
            if Instant::now() >= deadline {
                // Зависший CUDA-инференс не должен держать очередь вечно.
                self.kill_pid();
                self.reset(&mut guard);
                return Err(PlatformError::timeout("ответ Qwen3-TTS"));
            }
            response.clear();
            let read = worker
                .stdout
                .read_line(&mut response)
                .map_err(|error| PlatformError::failed(format!("чтение Qwen3-TTS: {error}")))?;
            if read == 0 {
                self.reset(&mut guard);
                return Err(PlatformError::failed("Qwen3-TTS закрыл поток"));
            }
            let trimmed = response.trim();
            if trimmed.is_empty() {
                continue;
            }
            // qwen_tts / transformers can print banners to stdout.  They are
            // diagnostics, not protocol lines; skip them just like `start()`
            // does.  A malformed object that starts with `{` is a real error.
            let value: Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(error) => {
                    if trimmed.starts_with('{') {
                        self.reset(&mut guard);
                        return Err(PlatformError::failed(format!("JSON Qwen3-TTS: {error}")));
                    }
                    continue;
                }
            };
            match value.get("type").and_then(Value::as_str) {
                // `loaded` приходит перед первым `audio`; это не ответ на
                // команду, а диагностическое событие.
                Some("ready") | Some("loaded") | Some("unloaded") | Some("fast_path") => continue,
                Some("error") => {
                    let message = value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ошибка Qwen3-TTS")
                        .to_string();
                    if let Ok(mut metrics) = self.metrics.lock() {
                        metrics.last_error = Some(message.clone());
                    }
                    self.reset(&mut guard);
                    return Err(PlatformError::failed(message));
                }
                Some("cancelled") => {
                    self.reset(&mut guard);
                    return Err(PlatformError::failed("синтез Qwen3-TTS отменён"));
                }
                _ => return Ok(value),
            }
        }
    }

    fn start(&self) -> Result<Worker> {
        if !available() {
            return Err(PlatformError::unavailable(
                "Qwen3-TTS",
                format!("файлы модели не найдены: {}", model_dir().display()),
            ));
        }
        let python = PathBuf::from(&self.python);
        if !python.is_file() {
            return Err(PlatformError::unavailable(
                "Qwen3-TTS",
                format!(
                    "Python с CUDA не найден: {} (задайте ALICE_QWEN_PYTHON)",
                    python.display()
                ),
            ));
        }
        if !self.script.is_file() {
            return Err(PlatformError::unavailable(
                "Qwen3-TTS",
                format!("воркер не найден: {}", self.script.display()),
            ));
        }
        let mut command = Command::new(&self.python);
        hide_console(&mut command);
        // Воркер не наследует секреты ALICE; нужные значения задаются ниже.
        crate::env::apply(&mut command);
        let budget = std::env::var("ALICE_QWEN3_VRAM_GB").unwrap_or_else(|_| "8.0".to_string());
        let mut child = command
            .arg("-u")
            .arg(&self.script)
            .env("ALICE_QWEN3_TTS", model_dir())
            .env("ALICE_QWEN3_VRAM_GB", budget)
            .env("PYTHONIOENCODING", "utf-8")
            .env("PYTHONUTF8", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                PlatformError::unavailable("Qwen3-TTS", format!("Python не запущен: {error}"))
            })?;
        let pid = child.id();
        self.pid.store(pid, Ordering::SeqCst);
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlatformError::failed("Qwen3-TTS не отдал stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PlatformError::failed("Qwen3-TTS не отдал stdout"))?;
        let mut worker = Worker {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        let deadline = Instant::now() + START_TIMEOUT;
        let mut line = String::new();
        loop {
            if Instant::now() >= deadline {
                self.kill_pid();
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                self.pid.store(0, Ordering::SeqCst);
                return Err(PlatformError::timeout("запуск Qwen3-TTS"));
            }
            line.clear();
            let read = worker
                .stdout
                .read_line(&mut line)
                .map_err(|error| PlatformError::failed(format!("чтение Qwen3-TTS: {error}")))?;
            if read == 0 {
                self.pid.store(0, Ordering::SeqCst);
                let _ = worker.child.wait();
                return Err(PlatformError::failed(
                    "Qwen3-TTS завершился до готовности (проверьте CUDA/torch)",
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            match value.get("type").and_then(Value::as_str) {
                Some("ready") => return Ok(worker),
                Some("error") => {
                    let message = value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("ошибка запуска Qwen3-TTS");
                    self.kill_pid();
                    let _ = worker.child.kill();
                    let _ = worker.child.wait();
                    self.pid.store(0, Ordering::SeqCst);
                    return Err(PlatformError::unavailable("Qwen3-TTS", message));
                }
                _ => continue,
            }
        }
    }

    fn reset(&self, guard: &mut Option<Worker>) {
        self.loaded.store(false, Ordering::SeqCst);
        if let Some(mut worker) = guard.take() {
            let _ = worker.stdin.write_all(b"{\"cmd\":\"shutdown\"}\n");
            let _ = worker.stdin.flush();
            let _ = worker.child.kill();
            let _ = worker.child.wait();
        }
        self.pid.store(0, Ordering::SeqCst);
    }

    fn kill_pid(&self) {
        let pid = self.pid.swap(0, Ordering::SeqCst);
        if pid == 0 {
            return;
        }
        #[cfg(windows)]
        {
            let mut command = Command::new("taskkill");
            hide_console(&mut command);
            let _ = command
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = Command::new("kill")
                .args(["-9", &pid.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

impl Default for QwenSpeechService {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for QwenSpeechService {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.worker.lock() {
            self.reset(&mut guard);
        }
        self.kill_pid();
    }
}

impl SpeechService for QwenSpeechService {
    fn name(&self) -> &'static str {
        "qwen3-tts"
    }

    fn voices(&self) -> Result<Vec<SpeechVoice>> {
        if !available() {
            return Err(PlatformError::unavailable(
                "Qwen3-TTS",
                format!("файлы модели не найдены: {}", model_dir().display()),
            ));
        }
        Ok(voices())
    }

    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>> {
        request.validate()?;
        if !available() {
            return Err(PlatformError::unavailable(
                "Qwen3-TTS",
                format!(
                    "движок недоступен: модель={}, python={}",
                    model_dir().display(),
                    python_path().display()
                ),
            ));
        }
        let text = if request.ssml {
            plain_from_ssml(&request.text)
        } else {
            request.text.clone()
        };
        let language = request
            .language
            .clone()
            .unwrap_or_else(|| "Auto".to_string());
        // Другого голоса у приложения нет: без референса синтез запрещён, а не
        // подменяется VoiceDesign или Silero.
        let Some(reference) = &request.clone else {
            return Err(PlatformError::invalid(
                "озвучка доступна только клонированным голосом: референс не задан",
            ));
        };
        let mut payload = serde_json::json!({
            "cmd": "say",
            "text": text,
            "language": language,
            "temperature": 0.7,
            "max_new_tokens": if text.chars().count() > 260 { 4096 } else { 2048 },
            "volume": request.volume,
            "ref_audio": reference.audio,
            "x_vector_only": reference.x_vector_only,
        });
        if let Some(reference_text) = reference
            .text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            payload["ref_text"] = serde_json::json!(reference_text);
        }
        let response = self.call(&payload)?;
        let encoded = response
            .get("wav")
            .and_then(Value::as_str)
            .ok_or_else(|| PlatformError::failed("Qwen3-TTS вернул ответ без WAV"))?;
        let wav = base64_decode(encoded)
            .ok_or_else(|| PlatformError::failed("Qwen3-TTS вернул некорректный base64"))?;
        if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return Err(PlatformError::failed("Qwen3-TTS вернул не WAV"));
        }
        if let Ok(mut metrics) = self.metrics.lock() {
            *metrics = Metrics {
                language: response
                    .get("language")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                model: response
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                load_ms: response.get("load_ms").and_then(Value::as_f64),
                synth_ms: response.get("synth_ms").and_then(Value::as_f64),
                duration_ms: response.get("duration_ms").and_then(Value::as_f64),
                rtf: response.get("rtf").and_then(Value::as_f64),
                vram_peak_mb: response.get("vram_peak_mb").and_then(Value::as_f64),
                cached: response
                    .get("cached")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                last_error: None,
            };
        }
        // Успешный синтез означает, что модель уже в VRAM: повторный гейт
        // не должен требовать свободное место под повторную загрузку.
        self.loaded.store(true, Ordering::SeqCst);
        Ok(wav)
    }

    fn play(&self, wav: &[u8]) -> Result<()> {
        self.stop_playback.store(false, Ordering::SeqCst);
        win32::play_wav(wav, &self.stop_playback)
    }

    fn synthesize_streaming(
        &self,
        request: &SpeechRequest,
        on_fragment: &mut dyn FnMut(&[u8]),
    ) -> Result<()> {
        request.validate()?;
        if !available() {
            return Err(PlatformError::unavailable(
                "Qwen3-TTS",
                format!(
                    "движок недоступен: модель={}, python={}",
                    model_dir().display(),
                    python_path().display()
                ),
            ));
        }
        let text = if request.ssml {
            plain_from_ssml(&request.text)
        } else {
            request.text.clone()
        };
        let language = request
            .language
            .clone()
            .unwrap_or_else(|| "Auto".to_string());
        let Some(reference) = &request.clone else {
            return Err(PlatformError::invalid(
                "озвучка доступна только клонированным голосом: референс не задан",
            ));
        };
        let mut payload = serde_json::json!({
            "cmd": "say",
            "text": text,
            "language": language,
            "temperature": 0.7,
            "max_new_tokens": if request.text.chars().count() > 260 { 4096 } else { 2048 },
            "volume": request.volume,
            "ref_audio": reference.audio,
            "x_vector_only": reference.x_vector_only,
            "stream_chunks": true,
        });
        if let Some(reference_text) = reference
            .text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            payload["ref_text"] = serde_json::json!(reference_text);
        }
        self.call_streaming(&payload, on_fragment)
    }

    fn stop(&self) -> Result<()> {
        self.stop_playback.store(true, Ordering::SeqCst);
        // Реальная отмена: убиваем процесс, а не ждём, пока CUDA досчитает
        // отброшенный результат. Следующий синтез лениво загрузит модель.
        self.kill_pid();
        if let Ok(mut guard) = self.worker.lock() {
            self.reset(&mut guard);
        }
        win32::stop_playback()
    }
}

fn runtime_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ALICE")
        .join("runtime")
}

fn worker_path() -> PathBuf {
    let directory = std::env::temp_dir().join("alice-voice");
    if std::fs::create_dir_all(&directory).is_err() {
        return PathBuf::from("");
    }
    // Быстрый цикл лежит рядом с воркером: `import qwen3tts_fast` ищет модуль
    // в каталоге скрипта. Файл пишется так же, как воркер, — по содержимому,
    // чтобы обновление исходника подхватывалось без чисток temp.
    let fast_path = directory.join("qwen3tts_fast.py");
    let fast_current = std::fs::read_to_string(&fast_path).ok();
    if fast_current.as_deref() != Some(FAST_SCRIPT)
        && std::fs::write(&fast_path, FAST_SCRIPT).is_err()
    {
        return PathBuf::from("");
    }
    let path = directory.join("qwen_worker.py");
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(WORKER_SCRIPT) && std::fs::write(&path, WORKER_SCRIPT).is_err() {
        return PathBuf::from("");
    }
    path
}

/// Убрать SSML/HTML-теги из копии текста для акустической модели.
fn plain_from_ssml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    let out = out
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&apos;", "'");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(input.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0u32;
    for byte in input.bytes() {
        let value = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            b'\n' | b'\r' | b' ' => continue,
            _ => return None,
        };
        buffer = (buffer << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
        }
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use crate::traits::VoiceReference;

    #[test]
    fn ssml_is_removed_without_touching_words() {
        let text = plain_from_ssml(
            "<speak><prosody rate=\"95%\" pitch=\"-5%\">Привет, A.L.I.C.E.</prosody></speak>",
        );
        assert_eq!(text, "Привет, A.L.I.C.E.");
    }

    #[test]
    fn voice_is_female_and_default() {
        let voices = voices();
        assert_eq!(voices.len(), 1);
        assert_eq!(voices[0].id, VOICE_ID);
        assert_eq!(voices[0].gender, "Female");
        assert!(voices[0].is_default);
    }

    #[test]
    fn missing_model_is_not_reported_as_available() {
        // В тестовом окружении модель может быть установлена; проверяем
        // только согласованность: available() не бывает true без файлов.
        if !model_present() {
            assert!(!available());
        }
    }

    #[test]
    fn base64_decode_accepts_wav_header() {
        let encoded = "UklGRgAAAABXQVZFZm10IBAAAAABAAEAQB8AAIA+AAACABAAZGF0YQAAAAA=";
        let bytes = base64_decode(encoded).expect("base64");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
    }

    #[test]
    fn base64_decode_rejects_garbage() {
        assert!(base64_decode("!!!!").is_none());
    }

    /// Реальный прогон клонирования. Не входит в обычный `cargo test`:
    /// загрузка 1.7B-модели занимает десятки секунд и требует CUDA/venv.
    /// Верхняя граница времени — 300 с на фразу, чтобы зависший CUDA не
    /// блокировал проверку навсегда.
    #[test]
    #[ignore = "нужны CUDA, venv qwen3tts, веса Base и reference.wav; запускать вручную"]
    fn qwen_clones_russian_and_english() {
        if !available() {
            eprintln!(
                "Qwen3-TTS недоступен: model={}, python={}",
                model_dir().display(),
                python_path().display()
            );
            return;
        }
        let reference_wav = default_reference();
        if !reference_wav.is_file() {
            eprintln!("нет референса: {}", reference_wav.display());
            return;
        }
        let reference_text = std::fs::read_to_string(reference_wav.with_file_name("reference.txt"))
            .ok()
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let engine = QwenSpeechService::new();
        for (text, language) in [
            (
                "Привет. Это проверка естественного голоса A.L.I.C.E.",
                "Russian",
            ),
            (
                "Hello. This is a check of the A.L.I.C.E. natural voice.",
                "English",
            ),
        ] {
            let mut request = SpeechRequest::new(text);
            request.language = Some(language.to_string());
            request.clone = Some(VoiceReference {
                audio: reference_wav.to_string_lossy().to_string(),
                text: reference_text.clone(),
                x_vector_only: reference_text.is_none(),
            });
            let started = Instant::now();
            let wav = engine.synthesize(&request).expect("синтез Qwen3-TTS");
            let elapsed = started.elapsed();
            assert!(
                elapsed < Duration::from_secs(300),
                "синтез {language} занял {elapsed:?}"
            );
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert!(wav.len() > 10_000, "WAV слишком короткий: {}", wav.len());
        }
        let metrics = engine.metrics();
        eprintln!(
            "Qwen3-TTS: language={:?}, load={:?} ms, synth={:?} ms, duration={:?} ms, RTF={:?}, VRAM={:?} MB",
            metrics.language,
            metrics.load_ms,
            metrics.synth_ms,
            metrics.duration_ms,
            metrics.rtf,
            metrics.vram_peak_mb
        );
    }
}
