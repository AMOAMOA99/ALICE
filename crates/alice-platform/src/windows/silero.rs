//! Silero TTS — голос Kira (xenia/kseniya/baya).
//!
//! Kira использует публичные модели Silero, а не собственный голос. Здесь
//! тот же движок подключён как основной локальный голос: без облака, без
//! оплаты, CPU. Лицензия российских голосов Silero — **CC BY-NC 4.0**
//! (некоммерческое использование); ограничение зафиксировано в ADR-0014.
//!
//! Модель `v5_5_ru.pt` (≈145 МБ, понимает SSML) или `v5_ru.pt` и PyTorch — вне репозитория:
//! `%LOCALAPPDATA%\ALICE\runtime\silero` или `ALICE_SILERO`.
//! FFI нет: только Python-процесс и существующие winmm-обёртки.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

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

use crate::error::{PlatformError, Result};
use crate::traits::{SpeechRequest, SpeechService, SpeechVoice};

use super::win32;

/// Встроенный воркер.
const WORKER_SCRIPT: &str = include_str!("../../../../services/voice/silero_worker.py");

/// Голоса Silero v5_5.
pub const VOICES: [&str; 5] = ["xenia", "kseniya", "baya", "aidar", "eugene"];

/// Основной голос ALICE.
pub const DEFAULT_VOICE: &str = "xenia";

/// Новая модель: понимает SSML (паузы, темп, тон).
const MODEL_V5_5: &str = "v5_5_ru.pt";

/// Старая модель: остаётся запасным вариантом.
const MODEL_V5: &str = "v5_ru.pt";

/// Путь к модели: сначала v5_5, затем v5_ru.
pub fn model_path() -> PathBuf {
    let modern = root().join(MODEL_V5_5);
    if modern.is_file() {
        return modern;
    }
    root().join(MODEL_V5)
}

/// Модель найдена?
pub fn available() -> bool {
    model_path().is_file()
}

/// Голоса для контракта.
pub fn voices() -> Vec<SpeechVoice> {
    VOICES
        .iter()
        .map(|name| SpeechVoice {
            id: format!("silero:{name}"),
            name: format!("Silero {name}"),
            language: "ru-RU".to_string(),
            gender: if matches!(*name, "xenia" | "kseniya" | "baya") {
                "Female"
            } else {
                "Male"
            }
            .to_string(),
            is_default: *name == DEFAULT_VOICE,
        })
        .collect()
}

/// Движок Silero.
pub struct SileroSpeechService {
    python: OsString,
    script: PathBuf,
    worker: Mutex<Option<Worker>>,
    stop: std::sync::Arc<AtomicBool>,
}

struct Worker {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
}

impl SileroSpeechService {
    /// Создать движок.
    pub fn new() -> Self {
        Self {
            python: std::env::var_os("ALICE_PYTHON").unwrap_or_else(|| OsString::from("python")),
            script: std::env::var_os("ALICE_SILERO_WORKER")
                .map(PathBuf::from)
                .unwrap_or_else(write_worker),
            worker: Mutex::new(None),
            stop: std::sync::Arc::new(AtomicBool::new(false)),
        }
    }

    fn call(&self, request: &Value) -> Result<Value> {
        let mut guard = self
            .worker
            .lock()
            .map_err(|_| PlatformError::failed("состояние Silero повреждено"))?;
        if guard.is_none() {
            *guard = Some(self.start()?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| PlatformError::failed("Silero не запущен"))?;
        let line = serde_json::to_string(request)
            .map_err(|error| PlatformError::failed(format!("запрос Silero: {error}")))?;
        if let Err(error) = worker
            .stdin
            .write_all(line.as_bytes())
            .and_then(|()| worker.stdin.write_all(b"\n"))
            .and_then(|()| worker.stdin.flush())
        {
            *guard = None;
            return Err(PlatformError::failed(format!("передача Silero: {error}")));
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut response = String::new();
        loop {
            if Instant::now() >= deadline {
                *guard = None;
                return Err(PlatformError::timeout("ответ Silero"));
            }
            response.clear();
            let read = worker
                .stdout
                .read_line(&mut response)
                .map_err(|error| PlatformError::failed(format!("чтение Silero: {error}")))?;
            if read == 0 {
                *guard = None;
                return Err(PlatformError::failed("Silero закрыл поток"));
            }
            let trimmed = response.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(trimmed)
                .map_err(|error| PlatformError::failed(format!("JSON Silero: {error}")))?;
            if value.get("type").and_then(Value::as_str) == Some("error") {
                let message = value
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ошибка Silero");
                return Err(PlatformError::failed(message.to_string()));
            }
            return Ok(value);
        }
    }

    fn start(&self) -> Result<Worker> {
        let model = model_path();
        if !model.is_file() {
            return Err(PlatformError::unavailable(
                "Silero TTS",
                format!("модель не найдена: {}", model.display()),
            ));
        }
        if self.script.as_os_str().is_empty() || !self.script.is_file() {
            return Err(PlatformError::unavailable(
                "Silero TTS",
                format!("воркер не найден: {}", self.script.display()),
            ));
        }
        let mut command = Command::new(&self.python);
        hide_console(&mut command);
        // Воркер не наследует секреты ALICE (см. `crate::env`).
        crate::env::apply(&mut command);
        let mut child = command
            .arg("-u")
            .arg(&self.script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| {
                PlatformError::unavailable("Silero TTS", format!("Python не запущен: {error}"))
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlatformError::failed("Silero не отдал stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PlatformError::failed("Silero не отдал stdout"))?;
        let mut worker = Worker {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        };
        // Загрузка модели занимает несколько секунд.
        let deadline = Instant::now() + Duration::from_secs(120);
        let mut line = String::new();
        loop {
            if Instant::now() >= deadline {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return Err(PlatformError::timeout("запуск Silero"));
            }
            line.clear();
            let read = worker
                .stdout
                .read_line(&mut line)
                .map_err(|error| PlatformError::failed(format!("чтение Silero: {error}")))?;
            if read == 0 {
                let _ = worker.child.kill();
                let _ = worker.child.wait();
                return Err(PlatformError::failed(
                    "Silero завершился до готовности (проверьте torch/scipy)",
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
                        .unwrap_or("ошибка запуска Silero");
                    let _ = worker.child.kill();
                    let _ = worker.child.wait();
                    return Err(PlatformError::unavailable("Silero TTS", message));
                }
                _ => continue,
            }
        }
    }
}

impl Default for SileroSpeechService {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SileroSpeechService {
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

impl SpeechService for SileroSpeechService {
    fn name(&self) -> &'static str {
        "silero"
    }

    fn voices(&self) -> Result<Vec<SpeechVoice>> {
        if !available() {
            return Err(PlatformError::unavailable(
                "Silero TTS",
                format!("модель не найдена: {}", model_path().display()),
            ));
        }
        Ok(voices())
    }

    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>> {
        request.validate()?;
        if !available() {
            return Err(PlatformError::unavailable(
                "Silero TTS",
                format!("модель не найдена: {}", model_path().display()),
            ));
        }
        let speaker = request
            .voice
            .as_deref()
            .map(|voice| voice.strip_prefix("silero:").unwrap_or(voice))
            .filter(|voice| VOICES.contains(voice))
            .unwrap_or(DEFAULT_VOICE);
        let response = self.call(&serde_json::json!({
            "cmd": "say",
            "text": request.text,
            "speaker": speaker,
            "sample_rate": 48000,
            "rate": request.rate,
            "volume": request.volume,
            "ssml": request.ssml,
        }))?;
        let encoded = response
            .get("wav")
            .and_then(Value::as_str)
            .ok_or_else(|| PlatformError::failed("Silero вернул ответ без WAV"))?;
        let wav = base64_decode(encoded)
            .ok_or_else(|| PlatformError::failed("Silero вернул некорректный base64"))?;
        if wav.len() < 44 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
            return Err(PlatformError::failed("Silero вернул не WAV"));
        }
        Ok(wav)
    }

    fn play(&self, wav: &[u8]) -> Result<()> {
        self.stop.store(false, std::sync::atomic::Ordering::SeqCst);
        win32::play_wav(wav, &self.stop)
    }

    fn stop(&self) -> Result<()> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        win32::stop_playback()
    }
}

fn root() -> PathBuf {
    if let Some(root) = std::env::var_os("ALICE_SILERO") {
        return PathBuf::from(root);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ALICE").join("runtime").join("silero")
}

fn write_worker() -> PathBuf {
    let directory = std::env::temp_dir().join("alice-voice");
    if std::fs::create_dir_all(&directory).is_err() {
        return PathBuf::from("");
    }
    let path = directory.join("silero_worker.py");
    let current = std::fs::read_to_string(&path).ok();
    if current.as_deref() != Some(WORKER_SCRIPT) && std::fs::write(&path, WORKER_SCRIPT).is_err() {
        return PathBuf::from("");
    }
    path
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

    use std::time::{Duration, Instant};

    fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
        let start = Instant::now();
        body();
        let elapsed = start.elapsed();
        assert!(
            elapsed < limit,
            "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
        );
    }

    #[test]
    fn base64_roundtrip() {
        let decoded = base64_decode("UklGRi4uLi5XQVZF").expect("декод");
        assert_eq!(&decoded[0..4], b"RIFF");
        assert_eq!(&decoded[8..12], b"WAVE");
    }

    #[test]
    fn voices_include_xenia_and_female_markers() {
        let voices = voices();
        assert_eq!(voices.len(), VOICES.len());
        assert!(voices.iter().any(|voice| voice.id == "silero:xenia"));
        assert!(voices
            .iter()
            .filter(|voice| voice.is_default)
            .all(|voice| voice.gender == "Female"));
    }

    #[test]
    fn real_silero_synthesis_is_a_wav() {
        if !available() {
            return;
        }
        bounded("Silero", Duration::from_secs(120), || {
            let engine = SileroSpeechService::new();
            let wav = engine
                .synthesize(&SpeechRequest::new("Привет. Я Алиса."))
                .expect("синтез");
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert!(wav.len() > 40_000, "WAV слишком короткий: {}", wav.len());
        });
    }

    #[test]
    fn real_silero_synthesis_falls_back_to_plain_text_for_latin() {
        if !available() {
            return;
        }
        bounded(
            "Silero с латиницей",
            Duration::from_secs(120),
            || {
                let engine = SileroSpeechService::new();
                let request = SpeechRequest {
                text: "<speak><prosody rate=\"95%\" pitch=\"-5%\">OpenCode готова.</prosody></speak>"
                    .to_string(),
                voice: Some("silero:kseniya".to_string()),
                rate: 1.0,
                volume: 1.0,
                ssml: true,
                language: None,
                clone: None,
            };
                let wav = engine.synthesize(&request).expect("синтез с латиницей");
                assert_eq!(&wav[0..4], b"RIFF");
                assert_eq!(&wav[8..12], b"WAVE");
                assert!(wav.len() > 40_000, "WAV слишком короткий: {}", wav.len());
            },
        );
    }
}
