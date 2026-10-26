//! Синтез речи (Шаг 12.5).
//!
//! Два локальных движка, без облака и оплаты:
//!
//! * [`WinRtSpeechService`] — `Windows.Media.SpeechSynthesis` (WinRT), голос
//!   `Microsoft Irina` (ru-RU) по умолчанию;
//! * [`SapiSpeechService`] — резервный движок `System.Speech` (SAPI 5),
//!   запускаемый отдельным процессом PowerShell.
//!
//! Оба движка только синтезируют WAV и воспроизводят его; очередь, остановка,
//! скорость, громкость и текстовый fallback находятся в `alice-voice`. Это
//! позволяет проверять реальный звук без аудиоустройства и честно различать
//! «движка нет» и «движок не смог».
//!
//! FFI WinRT и winmm остаётся в [`super::win32`] (ADR-0008). PowerShell здесь —
//! безопасный запуск фиксированного скрипта с аргументами, без подстановки
//! пользовательского текста в командную строку.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

use crate::error::{PlatformError, Result};
use crate::traits::{SpeechRequest, SpeechService, SpeechVoice};

use super::win32;

/// Верхняя граница работы резервного SAPI-процесса.
const SAPI_TIMEOUT: Duration = Duration::from_secs(30);

/// Движок Windows Media SpeechSynthesis (WinRT).
#[derive(Clone, Debug, Default)]
pub struct WinRtSpeechService {
    stop: Arc<AtomicBool>,
}

impl SpeechService for WinRtSpeechService {
    fn name(&self) -> &'static str {
        "winrt"
    }

    fn voices(&self) -> Result<Vec<SpeechVoice>> {
        win32::speech_voices()
    }

    fn output_devices(&self) -> Result<Vec<crate::traits::OutputDevice>> {
        win32::output_devices()
    }

    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>> {
        request.validate()?;
        win32::synthesize_speech(
            &request.text,
            request.voice.as_deref(),
            request.rate,
            request.volume,
        )
    }

    fn play(&self, wav: &[u8]) -> Result<()> {
        self.stop.store(false, Ordering::SeqCst);
        win32::play_wav(wav, &self.stop)
    }

    fn stop(&self) -> Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        win32::stop_playback()
    }
}

/// Резервный движок SAPI 5 через `System.Speech` (PowerShell).
#[derive(Clone, Debug, Default)]
pub struct SapiSpeechService {
    stop: Arc<AtomicBool>,
}

/// Нейроголос Piper (локальный ONNX, без облака).
///
/// Это основной движок для естественного женского русского голоса. Он не
/// входит в репозиторий: бинарник и модель лежат в
/// `%LOCALAPPDATA%\ALICE\runtime\piper` (или в `ALICE_PIPER`). Если их нет,
/// [`PiperSpeechService::discover`] возвращает `Unavailable`, и платформа
/// честно использует WinRT/SAPI.
#[derive(Clone, Debug)]
pub struct PiperSpeechService {
    executable: PathBuf,
    model: PathBuf,
    stop: Arc<AtomicBool>,
}

impl PiperSpeechService {
    /// Найти Piper и русскую женскую модель.
    pub fn discover() -> Result<Self> {
        let root = piper_root();
        let executable = std::env::var_os("ALICE_PIPER_EXE")
            .map(PathBuf::from)
            .unwrap_or_else(|| find_piper_executable(&root));
        let model = std::env::var_os("ALICE_PIPER_MODEL")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("ru_RU-irina-medium.onnx"));

        if !executable.is_file() {
            return Err(PlatformError::unavailable(
                "нейроголос Piper",
                format!(
                    "piper.exe не найден: {} (задайте ALICE_PIPER_EXE)",
                    executable.display()
                ),
            ));
        }
        if !model.is_file() {
            return Err(PlatformError::unavailable(
                "нейроголос Piper",
                format!(
                    "модель не найдена: {} (задайте ALICE_PIPER_MODEL)",
                    model.display()
                ),
            ));
        }
        let metadata = std::fs::metadata(&model).map_err(|error| {
            PlatformError::unavailable(
                "нейроголос Piper",
                format!("модель {}: {error}", model.display()),
            )
        })?;
        if metadata.len() < 1_000_000 {
            return Err(PlatformError::unavailable(
                "нейроголос Piper",
                format!(
                    "файл модели {} слишком мал ({} байт), похоже на незавершённую загрузку",
                    model.display(),
                    metadata.len()
                ),
            ));
        }
        let config = model.with_extension("onnx.json");
        let config = if config.is_file() {
            config
        } else {
            PathBuf::from(format!("{}.json", model.display()))
        };
        if !config.is_file() {
            return Err(PlatformError::unavailable(
                "нейроголос Piper",
                format!("конфигурация модели не найдена: {}", config.display()),
            ));
        }
        Ok(Self {
            executable,
            model,
            stop: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Движок доступен?
    pub fn available() -> bool {
        Self::discover().is_ok()
    }
}

impl SpeechService for PiperSpeechService {
    fn name(&self) -> &'static str {
        "piper"
    }

    fn voices(&self) -> Result<Vec<SpeechVoice>> {
        Ok(vec![SpeechVoice {
            id: "piper:ru_RU-irina-medium".to_string(),
            name: "Piper Irina (нейроголос)".to_string(),
            language: "ru-RU".to_string(),
            gender: "Female".to_string(),
            is_default: true,
        }])
    }

    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>> {
        request.validate()?;
        let directory = work_directory()?;
        let id = next_temp_id();
        let wav_path = directory.join(format!("piper-{id}.wav"));
        let config = {
            let candidate = self.model.with_extension("onnx.json");
            if candidate.is_file() {
                candidate
            } else {
                PathBuf::from(format!("{}.json", self.model.display()))
            }
        };
        // Piper: length_scale — длительность, обратная скорости.
        let length_scale = 1.0 / f64::from(request.rate);
        let mut command = Command::new(&self.executable);
        hide_console(&mut command);
        // Piper не нужны секреты ALICE: только системные пути и шрифты.
        crate::env::apply(&mut command);
        let mut child = command
            .arg("-m")
            .arg(&self.model)
            .arg("-c")
            .arg(&config)
            .arg("-f")
            .arg(&wav_path)
            .arg("-q")
            .arg("--length_scale")
            .arg(format!("{length_scale:.4}"))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                PlatformError::unavailable(
                    "нейроголос Piper",
                    format!(
                        "не удалось запустить {}: {error}",
                        self.executable.display()
                    ),
                )
            })?;

        {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| PlatformError::failed("Piper не отдал stdin"))?;
            stdin.write_all(request.text.as_bytes()).map_err(|error| {
                PlatformError::failed(format!("передача текста Piper: {error}"))
            })?;
        }

        let output = wait_child(child, SAPI_TIMEOUT, "синтез Piper")?;
        if !output.status.success() {
            let tail = String::from_utf8_lossy(&output.stderr);
            return Err(PlatformError::failed(format!(
                "Piper завершился с кодом {}: {}",
                output.status,
                tail.trim()
            )));
        }
        let mut bytes = std::fs::read(&wav_path)
            .map_err(|error| PlatformError::failed(format!("чтение WAV Piper: {error}")))?;
        let _ = std::fs::remove_file(&wav_path);
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(PlatformError::failed("Piper вернул не WAV"));
        }
        scale_wav_volume(&mut bytes, request.volume)?;
        Ok(bytes)
    }

    fn play(&self, wav: &[u8]) -> Result<()> {
        self.stop.store(false, Ordering::SeqCst);
        win32::play_wav(wav, &self.stop)
    }

    fn stop(&self) -> Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        win32::stop_playback()
    }
}

fn piper_root() -> PathBuf {
    if let Some(root) = std::env::var_os("ALICE_PIPER") {
        return PathBuf::from(root);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ALICE").join("runtime").join("piper")
}

fn find_piper_executable(root: &Path) -> PathBuf {
    let nested = root.join("piper").join("piper.exe");
    if nested.is_file() {
        nested
    } else {
        root.join("piper.exe")
    }
}

fn wait_child(mut child: std::process::Child, timeout: Duration, what: &str) -> Result<Output> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|error| PlatformError::failed(format!("{what}: вывод: {error}")));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PlatformError::failed(format!("{what}: ожидание: {error}")));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(PlatformError::timeout(what));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Масштабировать PCM s16le в WAV по громкости.
fn scale_wav_volume(bytes: &mut [u8], volume: f32) -> Result<()> {
    if !(0.0..=1.0).contains(&volume) || !volume.is_finite() {
        return Err(PlatformError::invalid("громкость вне 0.0–1.0"));
    }
    if (volume - 1.0).abs() < f32::EPSILON {
        return Ok(());
    }
    let mut position = 12usize;
    while position + 8 <= bytes.len() {
        let id = [
            bytes[position],
            bytes[position + 1],
            bytes[position + 2],
            bytes[position + 3],
        ];
        let size = u32::from_le_bytes([
            bytes[position + 4],
            bytes[position + 5],
            bytes[position + 6],
            bytes[position + 7],
        ]) as usize;
        let body = position + 8;
        let end = body.saturating_add(size);
        if end > bytes.len() {
            break;
        }
        if &id == b"data" {
            let factor = f64::from(volume);
            let mut offset = body;
            while offset + 2 <= end {
                let sample = i16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
                let scaled = (f64::from(sample) * factor)
                    .round()
                    .clamp(-32768.0, 32767.0) as i16;
                let encoded = scaled.to_le_bytes();
                bytes[offset] = encoded[0];
                bytes[offset + 1] = encoded[1];
                offset += 2;
            }
            return Ok(());
        }
        position = end + (size % 2);
    }
    Err(PlatformError::failed("в WAV нет блока data"))
}

impl SpeechService for SapiSpeechService {
    fn name(&self) -> &'static str {
        "sapi"
    }

    fn voices(&self) -> Result<Vec<SpeechVoice>> {
        sapi_voices()
    }

    fn synthesize(&self, request: &SpeechRequest) -> Result<Vec<u8>> {
        request.validate()?;
        sapi_synthesize(request)
    }

    fn play(&self, wav: &[u8]) -> Result<()> {
        self.stop.store(false, Ordering::SeqCst);
        win32::play_wav(wav, &self.stop)
    }

    fn stop(&self) -> Result<()> {
        self.stop.store(true, Ordering::SeqCst);
        win32::stop_playback()
    }
}

fn sapi_voices() -> Result<Vec<SpeechVoice>> {
    let script = r#"Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
"DEFAULT|" + $s.Voice.Name
foreach ($item in $s.GetInstalledVoices()) {
    if ($item.Enabled) {
        $v = $item.VoiceInfo
        "VOICE|" + $v.Name + "|" + $v.Culture.Name + "|" + $v.Gender
    }
}
$s.Dispose()
"#;
    let output = run_powershell_script(script, &[], SAPI_TIMEOUT)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut default_name: Option<String> = None;
    let mut voices = Vec::new();
    for line in stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if let Some(name) = line.strip_prefix("DEFAULT|") {
            default_name = Some(name.to_string());
            continue;
        }
        let fields: Vec<&str> = line.split('|').collect();
        if fields.len() != 4 || fields[0] != "VOICE" {
            continue;
        }
        let name = fields[1].to_string();
        voices.push(SpeechVoice {
            id: name.clone(),
            is_default: default_name.as_deref() == Some(name.as_str()),
            name,
            language: fields[2].to_string(),
            gender: fields[3].to_string(),
        });
    }
    if voices.is_empty() {
        let tail = String::from_utf8_lossy(&output.stderr);
        return Err(PlatformError::unavailable(
            "голоса SAPI",
            format!("System.Speech не вернул ни одного голоса: {tail}"),
        ));
    }
    Ok(voices)
}

fn sapi_synthesize(request: &SpeechRequest) -> Result<Vec<u8>> {
    let directory = work_directory()?;
    let id = next_temp_id();
    let text_path = directory.join(format!("speech-{id}.txt"));
    let wav_path = directory.join(format!("speech-{id}.wav"));
    let script_path = directory.join("synthesize.ps1");

    let script = r#"param(
    [Parameter(Mandatory=$true)][string]$TextFile,
    [Parameter(Mandatory=$true)][string]$WavFile,
    [string]$Voice,
    [int]$Rate,
    [int]$Volume
)
Add-Type -AssemblyName System.Speech
$text = [IO.File]::ReadAllText($TextFile, [Text.Encoding]::UTF8)
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
if ($Voice -ne '') { $s.SelectVoice($Voice) }
$s.Rate = $Rate
$s.Volume = $Volume
$s.SetOutputToWaveFile($WavFile)
$s.Speak($text)
$s.Dispose()
"#;
    std::fs::write(&script_path, script)
        .map_err(|error| PlatformError::failed(format!("скрипт SAPI: {error}")))?;
    std::fs::write(&text_path, request.text.as_bytes())
        .map_err(|error| PlatformError::failed(format!("текст SAPI: {error}")))?;

    let rate = ((request.rate - 1.0) * 10.0).round().clamp(-10.0, 10.0) as i32;
    let volume = (request.volume * 100.0).round().clamp(0.0, 100.0) as i32;
    let arguments = vec![
        "-TextFile".to_string(),
        text_path.display().to_string(),
        "-WavFile".to_string(),
        wav_path.display().to_string(),
        "-Voice".to_string(),
        request.voice.clone().unwrap_or_default(),
        "-Rate".to_string(),
        rate.to_string(),
        "-Volume".to_string(),
        volume.to_string(),
    ];

    let result = (|| {
        let output = run_powershell_file(&script_path, &arguments, SAPI_TIMEOUT)?;
        if !output.status.success() {
            let tail = String::from_utf8_lossy(&output.stderr);
            return Err(PlatformError::failed(format!(
                "SAPI завершился с кодом {}: {tail}",
                output.status
            )));
        }
        let bytes = std::fs::read(&wav_path)
            .map_err(|error| PlatformError::failed(format!("чтение WAV SAPI: {error}")))?;
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return Err(PlatformError::failed(
                "SAPI вернул файл, который не является WAV",
            ));
        }
        Ok(bytes)
    })();

    let _ = std::fs::remove_file(&text_path);
    let _ = std::fs::remove_file(&wav_path);
    result
}

fn work_directory() -> Result<PathBuf> {
    let directory = std::env::temp_dir().join("alice-tts");
    std::fs::create_dir_all(&directory).map_err(|error| {
        PlatformError::failed(format!("каталог синтеза {}: {error}", directory.display()))
    })?;
    Ok(directory)
}

fn next_temp_id() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    (u64::from(std::process::id()) << 20) | (sequence & 0xF_FFFF)
}

fn run_powershell_script(script: &str, arguments: &[String], timeout: Duration) -> Result<Output> {
    let directory = work_directory()?;
    let path = directory.join(format!("script-{}.ps1", next_temp_id()));
    std::fs::write(&path, script)
        .map_err(|error| PlatformError::failed(format!("временный скрипт: {error}")))?;
    let result = run_powershell_file(&path, arguments, timeout);
    let _ = std::fs::remove_file(&path);
    result
}

fn run_powershell_file(path: &Path, arguments: &[String], timeout: Duration) -> Result<Output> {
    let mut command = Command::new("powershell.exe");
    hide_console(&mut command);
    // Скрипт синтеза не должен видеть токены и ключи из окружения ALICE.
    crate::env::apply(&mut command);
    command
        .arg("-NoProfile")
        .arg("-NonInteractive")
        .arg("-ExecutionPolicy")
        .arg("Bypass")
        .arg("-File")
        .arg(path)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    run_with_timeout(command, timeout)
}

fn run_with_timeout(mut command: Command, timeout: Duration) -> Result<Output> {
    let mut child = command
        .spawn()
        .map_err(|error| PlatformError::failed(format!("запуск PowerShell: {error}")))?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                return child
                    .wait_with_output()
                    .map_err(|error| PlatformError::failed(format!("вывод PowerShell: {error}")));
            }
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PlatformError::failed(format!(
                    "ожидание PowerShell: {error}"
                )));
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(PlatformError::timeout("синтез SAPI"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn winrt_reports_a_female_russian_voice() {
        bounded("голоса WinRT", Duration::from_secs(15), || {
            let service = WinRtSpeechService::default();
            let voices = service.voices().expect("голоса WinRT");
            assert!(!voices.is_empty(), "WinRT не вернул голосов");
            let irina = voices
                .iter()
                .find(|voice| voice.name.contains("Irina"))
                .expect("голос Microsoft Irina");
            assert_eq!(irina.gender, "Female");
            assert_eq!(irina.language, "ru-RU");
        });
    }

    #[test]
    fn winrt_synthesizes_real_wav() {
        bounded("синтез WinRT", Duration::from_secs(20), || {
            let service = WinRtSpeechService::default();
            let request = SpeechRequest::new("Привет, это Алиса.");
            let wav = service.synthesize(&request).expect("WAV WinRT");
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert!(
                wav.len() > 8_000,
                "WAV слишком короткий: {} байт",
                wav.len()
            );
        });
    }

    #[test]
    fn sapi_fallback_synthesizes_real_wav() {
        bounded("синтез SAPI", Duration::from_secs(25), || {
            let service = SapiSpeechService::default();
            let voices = service.voices().expect("голоса SAPI");
            assert!(voices.iter().any(|voice| voice.name.contains("Irina")));
            let request = SpeechRequest::new("Резервный движок готов.");
            let wav = service.synthesize(&request).expect("WAV SAPI");
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert!(
                wav.len() > 8_000,
                "WAV слишком короткий: {} байт",
                wav.len()
            );
        });
    }

    #[test]
    fn piper_natural_voice_is_optional_but_real_when_present() {
        bounded("Piper", Duration::from_secs(30), || {
            let service = match PiperSpeechService::discover() {
                Ok(service) => service,
                Err(error) => {
                    assert!(error.is_unavailable(), "{error:?}");
                    return;
                }
            };
            let voices = service.voices().expect("голос Piper");
            assert_eq!(voices[0].language, "ru-RU");
            assert_eq!(voices[0].gender, "Female");
            let request = SpeechRequest::new("Привет. Я Алиса.");
            let wav = service.synthesize(&request).expect("WAV Piper");
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert!(wav.len() > 20_000, "WAV слишком короткий: {}", wav.len());
        });
    }

    #[test]
    fn invalid_requests_are_rejected_before_the_engine() {
        bounded(
            "валидация синтеза",
            Duration::from_secs(2),
            || {
                let service = WinRtSpeechService::default();
                let mut request = SpeechRequest::new("текст");
                request.volume = 2.0;
                assert!(service.synthesize(&request).is_err());
                let mut request = SpeechRequest::new("текст");
                request.rate = 0.0;
                assert!(service.synthesize(&request).is_err());
            },
        );
    }
}
