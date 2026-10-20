// Консольное окно не должно появляться ни в release, ни в debug-сборке.
#![cfg_attr(windows, windows_subsystem = "windows")]

//! Настольная оболочка Command Center.
//!
//! React-интерфейс получает только типизированные снимки и команды. Вся
//! системная работа остаётся в Rust: composition root `alice-runtime`,
//! телеметрия `alice-telemetry`, задачи `alice-tasks`, память `alice-memory`.
//! Второго runtime, второй шины событий и второго сборщика телеметрии нет.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde::Serialize;
use tauri::{Manager, State};

use alice_platform::{Platform, SpeechRequest, SpeechService};
use alice_telemetry::{Metrics, Sampler};

/// Сколько событий держит кольцевой буфер оболочки.
const EVENT_CAPACITY: usize = 256;
/// Версия контрактов интерфейса (docs/architecture/UI_CONTRACTS.md).
const SCHEMA_VERSION: u32 = 1;

// ---------------------------------------------------------------------------
// Контракты (camelCase, см. docs/architecture/UI_CONTRACTS.md)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CoreState {
    status: &'static str,
    degraded: bool,
    diagnostics: Option<String>,
    message: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AiState {
    status: &'static str,
    provider: Option<String>,
    model: Option<String>,
    mode: &'static str,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceState {
    tts: &'static str,
    asr: &'static str,
    speaker: Option<String>,
    /// Озвучивать ответы (значение из общего ui-state.txt).
    auto_speak: bool,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryDomainState {
    domain: String,
    count: i64,
    disabled: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryState {
    status: &'static str,
    domains: Option<usize>,
    entries: Option<i64>,
    size_bytes: Option<u64>,
    breakdown: Vec<MemoryDomainState>,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryEntryState {
    id: i64,
    category: String,
    key: String,
    value: String,
    source: String,
    created_at_ms: i64,
    updated_at_ms: i64,
    disabled: bool,
}

impl From<alice_memory::MemoryEntry> for MemoryEntryState {
    fn from(entry: alice_memory::MemoryEntry) -> Self {
        Self {
            id: entry.id,
            category: entry.category,
            key: entry.key,
            value: entry.value,
            source: entry.source,
            created_at_ms: entry.created_at_ms,
            updated_at_ms: entry.updated_at_ms,
            disabled: entry.disabled,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VisionState {
    status: &'static str,
    uia: bool,
    ocr: bool,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct NetworkState {
    status: &'static str,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct IntegrationState {
    id: String,
    name: String,
    status: &'static str,
    note: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LearningState {
    status: &'static str,
    note: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SystemState {
    schema_version: u32,
    version: String,
    profile: String,
    uptime_secs: u64,
    core: CoreState,
    ai: AiState,
    voice: VoiceState,
    memory: MemoryState,
    planner: &'static str,
    vision: VisionState,
    pc_control: &'static str,
    network: NetworkState,
    integrations: Vec<IntegrationState>,
    learning: LearningState,
    captured_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct NowPlayingState {
    title: String,
    artist: String,
    app: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TelemetryState {
    cpu_ratio: f32,
    cpu_cores: usize,
    ram_used_gib: f64,
    ram_total_gib: f64,
    disk_used_gib: f64,
    disk_total_gib: f64,
    gpu: Option<String>,
    vram_used_gib: Option<f64>,
    vram_gib: Option<f64>,
    gpu_ratio: f32,
    processes: usize,
    windows: usize,
    apps: usize,
    memory_domains: usize,
    memory_entries: i64,
    now_playing: Option<NowPlayingState>,
    captured_at: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AppEvent {
    id: u64,
    kind: String,
    source: String,
    message: String,
    level: &'static str,
    timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskInfo {
    id: String,
    title: String,
    state: String,
    priority: String,
    progress: Option<f32>,
    started_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TasksSnapshot {
    items: Vec<TaskInfo>,
    note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct CommandResult {
    ok: bool,
    text: String,
    actions: Vec<String>,
    error: Option<String>,
    duration_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SpeechAudio {
    /// WAV в base64: frontend проигрывает его и анализирует реальный уровень.
    wav_base64: String,
    /// Движок, который реально синтезировал звук.
    engine: String,
    /// Ответ длиннее лимита озвучки?
    truncated: bool,
    /// Длительность WAV, мс.
    duration_ms: Option<u64>,
}

// ---------------------------------------------------------------------------
// Состояние оболочки
// ---------------------------------------------------------------------------

/// Настройки, которые пользователь уже менял в текущем интерфейсе.
/// Читаем тот же файл, а не заводим второй источник истины.
#[derive(Debug, Clone)]
struct UiSettings {
    profile: String,
    voice: Option<String>,
    voice_enabled: bool,
    voice_speed: u16,
    voice_pitch: i16,
    voice_volume: f32,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            profile: "Balanced".to_string(),
            voice: None,
            voice_enabled: true,
            voice_speed: 95,
            voice_pitch: -5,
            voice_volume: 1.0,
        }
    }
}

/// Реальные движки синтеза из `alice-platform`: Silero → WinRT/SAPI.
/// Второго TTS-контура нет.
struct SpeechEngines {
    primary: Arc<dyn SpeechService>,
    fallback: Arc<dyn SpeechService>,
}

struct EventLog {
    next_id: u64,
    items: Vec<AppEvent>,
}

impl EventLog {
    fn new() -> Self {
        Self {
            next_id: 1,
            items: Vec::new(),
        }
    }

    fn push(&mut self, kind: &str, source: &str, message: String, level: &'static str) {
        let event = AppEvent {
            id: self.next_id,
            kind: kind.to_string(),
            source: source.to_string(),
            message,
            level,
            timestamp_ms: now_ms(),
        };
        self.next_id += 1;
        self.items.insert(0, event);
        self.items.truncate(EVENT_CAPACITY);
    }
}

struct Desktop {
    started: Instant,
    version: String,
    settings: UiSettings,
    sampler: Mutex<Sampler>,
    events: Mutex<EventLog>,
    runtime: Mutex<Option<alice_runtime::Runtime>>,
    runtime_error: Mutex<Option<String>>,
    tasks: alice_tasks::TaskManager,
    memory_path: PathBuf,
    platform_ok: bool,
    speech: Option<SpeechEngines>,
    tts_model: Option<PathBuf>,
    asr_available: bool,
    uia_available: bool,
    ocr_available: bool,
}

impl Desktop {
    fn new() -> Self {
        let settings = read_ui_settings();
        let memory_path = alice_runtime::memory_path();
        let mut events = EventLog::new();
        events.push(
            "application_started",
            "desktop",
            "Command Center запущен".to_string(),
            "info",
        );

        let platform = Platform::current().ok();
        let platform_ok = platform.is_some();
        let speech = platform.as_ref().map(|platform| {
            let (primary, fallback) = platform.speech_owned();
            SpeechEngines { primary, fallback }
        });
        let tts_model = find_silero_model();
        let asr_available = alice_voice::VoskConfig::discover().is_ok();
        let uia_available = platform_ok && cfg!(windows);
        let ocr_available = platform_ok && cfg!(windows);
        drop(platform);

        Self {
            started: Instant::now(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            settings,
            sampler: Mutex::new(Sampler::start(memory_path.clone())),
            events: Mutex::new(events),
            runtime: Mutex::new(None),
            runtime_error: Mutex::new(None),
            tasks: alice_tasks::TaskManager::new(),
            memory_path,
            platform_ok,
            speech,
            tts_model,
            asr_available,
            uia_available,
            ocr_available,
        }
    }

    fn event(&self, kind: &str, source: &str, message: impl Into<String>, level: &'static str) {
        if let Ok(mut log) = self.events.lock() {
            log.push(kind, source, message.into(), level);
        }
    }

    fn uptime_secs(&self) -> u64 {
        self.started.elapsed().as_secs()
    }
}

// ---------------------------------------------------------------------------
// Команды
// ---------------------------------------------------------------------------

#[tauri::command]
fn system_state(state: State<'_, Arc<Desktop>>) -> SystemState {
    let desktop = state.inner();
    let (core, runtime_profile) = {
        let runtime = desktop.runtime.lock().ok();
        let error = desktop.runtime_error.lock().ok();
        match runtime.as_deref().and_then(|slot| slot.as_ref()) {
            Some(runtime) => (
                CoreState {
                    status: if runtime.is_degraded() {
                        "degraded"
                    } else {
                        "ready"
                    },
                    degraded: runtime.is_degraded(),
                    diagnostics: Some(runtime.diagnostics()),
                    message: None,
                },
                Some(runtime.profile().to_string()),
            ),
            None => match error.as_deref().and_then(|slot| slot.as_deref()) {
                Some(message) => (
                    CoreState {
                        status: "failed",
                        degraded: false,
                        diagnostics: None,
                        message: Some(message.to_string()),
                    },
                    None,
                ),
                None => (
                    CoreState {
                        status: "initializing",
                        degraded: false,
                        diagnostics: None,
                        message: Some("Ядро запускается".to_string()),
                    },
                    None,
                ),
            },
        }
    };

    let profile = runtime_profile.unwrap_or_else(|| desktop.settings.profile.clone());
    let core_status = core.status;

    let ai = AiState {
        status: match core_status {
            "ready" | "degraded" => "ready",
            "failed" => "failed",
            _ => "initializing",
        },
        provider: Some("llama.cpp (локальный)".to_string()),
        model: None,
        mode: "local",
        note: Some("Модель запускается при первом запросе".to_string()),
    };

    let voice = VoiceState {
        tts: if desktop.tts_model.is_some() {
            "ready"
        } else {
            "unavailable"
        },
        asr: if desktop.asr_available {
            "ready"
        } else {
            "unavailable"
        },
        speaker: desktop.settings.voice.clone(),
        auto_speak: desktop.settings.voice_enabled,
        note: Some(if desktop.tts_model.is_some() {
            "Silero: модель найдена, синтез проверяется при первом запросе".to_string()
        } else {
            "Модель Silero не найдена в runtime".to_string()
        }),
    };

    let memory = memory_snapshot(&desktop.memory_path);

    let vision = VisionState {
        status: if desktop.platform_ok {
            "ready"
        } else {
            "unavailable"
        },
        uia: desktop.uia_available,
        ocr: desktop.ocr_available,
        note: Some(
            "Адаптеры платформы доступны; UIA и OCR проверяются при первом запросе".to_string(),
        ),
    };

    SystemState {
        schema_version: SCHEMA_VERSION,
        version: desktop.version.clone(),
        profile,
        uptime_secs: desktop.uptime_secs(),
        core,
        ai,
        voice,
        memory,
        planner: if core_status == "ready" || core_status == "degraded" {
            "ready"
        } else {
            "initializing"
        },
        vision,
        pc_control: if desktop.platform_ok {
            "ready"
        } else {
            "unavailable"
        },
        network: NetworkState {
            status: "unavailable",
            note: Some("Проверка сети в ядре пока не реализована".to_string()),
        },
        integrations: vec![
            IntegrationState {
                id: "mail".to_string(),
                name: "Почта".to_string(),
                status: "unavailable",
                note: "Интеграция не реализована".to_string(),
            },
            IntegrationState {
                id: "calendar".to_string(),
                name: "Календарь".to_string(),
                status: "unavailable",
                note: "Интеграция не реализована".to_string(),
            },
            IntegrationState {
                id: "notes".to_string(),
                name: "Заметки".to_string(),
                status: "unavailable",
                note: "Отдельного хранилища нет".to_string(),
            },
        ],
        learning: LearningState {
            status: "unavailable",
            note: "Автономное обучение не реализовано (этап 19)".to_string(),
        },
        captured_at: now_ms(),
    }
}

#[tauri::command]
fn telemetry(state: State<'_, Arc<Desktop>>) -> Option<TelemetryState> {
    let desktop = state.inner();
    let sampler = desktop.sampler.lock().ok()?;
    sampler.latest().map(to_telemetry)
}

#[tauri::command]
fn events(state: State<'_, Arc<Desktop>>, limit: Option<usize>) -> Vec<AppEvent> {
    let desktop = state.inner();
    let limit = limit.unwrap_or(80).clamp(1, EVENT_CAPACITY);
    desktop
        .events
        .lock()
        .map(|log| log.items.iter().take(limit).cloned().collect())
        .unwrap_or_default()
}

#[tauri::command]
async fn tasks(state: State<'_, Arc<Desktop>>) -> Result<TasksSnapshot, String> {
    let desktop = Arc::clone(state.inner());
    let snapshot = desktop.tasks.snapshot().await;
    let items: Vec<TaskInfo> = snapshot
        .into_iter()
        .map(|task| TaskInfo {
            id: task.id,
            title: task.description,
            state: format!("{:?}", task.state),
            priority: task.priority.0.to_string(),
            progress: None,
            started_at: None,
        })
        .collect();
    let note = if items.is_empty() {
        Some("Планировщик не создавал задач в этой сессии".to_string())
    } else {
        None
    };
    Ok(TasksSnapshot { items, note })
}

#[tauri::command]
async fn send_command(
    state: State<'_, Arc<Desktop>>,
    text: String,
) -> Result<CommandResult, String> {
    let clean = text.trim().to_string();
    if clean.is_empty() {
        return Err("Пустая команда".to_string());
    }

    let desktop = Arc::clone(state.inner());
    desktop.event(
        "command_started",
        "chat",
        format!("Запрос: {}", truncate(&clean, 120)),
        "info",
    );

    let worker = Arc::clone(&desktop);
    let began = Instant::now();
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        let runtime = worker
            .runtime
            .lock()
            .map_err(|_| "Состояние ядра заблокировано".to_string())?;
        let Some(runtime) = runtime.as_ref() else {
            return Err(
                "Ядро ещё не готово: дождитесь состояния READY или проверьте журнал".to_string(),
            );
        };
        runtime.ask(&clean).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("Запрос прерван: {error}"))?;

    let duration_ms = began.elapsed().as_millis() as u64;
    match outcome {
        Ok(answer) => {
            desktop.event(
                "command_completed",
                "chat",
                format!(
                    "Ответ за {} мс, шагов: {}",
                    duration_ms,
                    answer.actions.len()
                ),
                "info",
            );
            Ok(CommandResult {
                ok: true,
                text: answer.text,
                actions: answer.actions,
                error: None,
                duration_ms,
            })
        }
        Err(message) => {
            desktop.event(
                "command_failed",
                "chat",
                format!("{message} ({} мс)", duration_ms),
                "error",
            );
            Ok(CommandResult {
                ok: false,
                text: String::new(),
                actions: Vec::new(),
                error: Some(message),
                duration_ms,
            })
        }
    }
}

/// Озвучить ответ существующим движком платформы (Silero → WinRT/SAPI).
///
/// Возвращается настоящий WAV: frontend проигрывает его и строит эквалайзер по
/// реальному уровню звука, а не по таймеру. Если синтез недоступен, команда
/// возвращает ошибку — тишина не выдаётся за успех.
#[tauri::command]
async fn synthesize_speech(
    state: State<'_, Arc<Desktop>>,
    text: String,
    voice: Option<String>,
) -> Result<SpeechAudio, String> {
    let clean = text.trim().to_string();
    if clean.is_empty() {
        return Err("Нет текста для озвучки".to_string());
    }

    let desktop = Arc::clone(state.inner());
    let Some((primary, fallback)) = desktop
        .speech
        .as_ref()
        .map(|engines| (Arc::clone(&engines.primary), Arc::clone(&engines.fallback)))
    else {
        return Err("Синтез речи недоступен: платформа не создала движок".to_string());
    };

    // Настройки читаются на каждый синтез: изменения в текущем интерфейсе
    // применяются без перезапуска Command Center.
    let settings = read_ui_settings();
    let voice = voice.or(settings.voice.clone());
    let speed = settings.voice_speed.clamp(50, 200);
    let pitch = settings.voice_pitch.clamp(-12, 6);
    let volume = settings.voice_volume.clamp(0.0, 1.0);

    let worker = Arc::clone(&desktop);
    let outcome = tauri::async_runtime::spawn_blocking(move || {
        synthesize_chunks(
            &primary,
            &fallback,
            &clean,
            voice.as_deref(),
            speed,
            pitch,
            volume,
        )
    })
    .await
    .map_err(|error| format!("Синтез прерван: {error}"))?;

    match outcome {
        Ok((wav, engine, truncated)) => {
            let duration_ms = alice_voice::duration_ms(&wav);
            worker.event(
                "tts_synthesized",
                "voice",
                format!(
                    "Озвучка через {engine}: {} мс{}",
                    duration_ms.unwrap_or(0),
                    if truncated {
                        ", текст сокращён"
                    } else {
                        ""
                    }
                ),
                "info",
            );
            Ok(SpeechAudio {
                wav_base64: BASE64.encode(wav),
                engine,
                truncated,
                duration_ms,
            })
        }
        Err(message) => {
            worker.event(
                "tts_failed",
                "voice",
                format!("Озвучка не выполнена: {message}"),
                "warn",
            );
            Err(message)
        }
    }
}

/// Предел озвучки одного ответа: длинный ответ не должен надолго занимать
/// движок. Ограничение честно возвращается флагом `truncated`.
const MAX_SPEECH_CHARS: usize = 1600;
const MAX_SPEECH_CHUNKS: usize = 6;

#[allow(clippy::too_many_arguments)]
fn synthesize_chunks(
    primary: &Arc<dyn SpeechService>,
    fallback: &Arc<dyn SpeechService>,
    text: &str,
    voice: Option<&str>,
    speed: u16,
    pitch: i16,
    volume: f32,
) -> Result<(Vec<u8>, String, bool), String> {
    let total_chars = text.chars().count();
    let truncated = total_chars > MAX_SPEECH_CHARS;
    let mut clipped: String = text.chars().take(MAX_SPEECH_CHARS).collect();
    if truncated {
        clipped.push('…');
    }

    let phrases = alice_voice::text::ssml_chunks(&clipped, speed, pitch);
    if phrases.is_empty() {
        return Err("Текст не разбился на фразы для синтеза".to_string());
    }
    let limited = truncated || phrases.len() > MAX_SPEECH_CHUNKS;

    let mut parts = Vec::new();
    let mut engine = String::new();
    for phrase in phrases.into_iter().take(MAX_SPEECH_CHUNKS) {
        let mut request = SpeechRequest::new(phrase.text);
        request.voice = voice.map(str::to_string);
        request.rate = 1.0;
        request.volume = volume;
        request.ssml = true;

        let (wav, used) = match primary.synthesize(&request) {
            Ok(wav) => (wav, primary.name()),
            Err(first) => match fallback.synthesize(&request) {
                Ok(wav) => (wav, fallback.name()),
                Err(second) => return Err(format!("{first}; резервный движок: {second}")),
            },
        };
        if engine.is_empty() {
            engine = used.to_string();
        } else if engine != used {
            engine = format!("{engine}/{used}");
        }

        let trimmed = alice_voice::trim_silence(&wav, alice_voice::pcm::DEFAULT_SILENCE_DBFS);
        parts.push(if trimmed.len() >= 44 { trimmed } else { wav });
    }

    let wav = concat_wav(&parts).ok_or_else(|| "Не удалось склеить WAV-фрагменты".to_string())?;
    Ok((wav, engine, limited))
}

/// Склеить PCM16 WAV-фрагменты одного формата в один WAV.
fn concat_wav(parts: &[Vec<u8>]) -> Option<Vec<u8>> {
    let first = parts.first()?;
    let head = alice_voice::wav_info(first)?;
    let mut output = first[..head.data_offset].to_vec();
    let mut data_len = 0usize;

    for part in parts {
        let info = alice_voice::wav_info(part)?;
        if info.sample_rate != head.sample_rate
            || info.channels != head.channels
            || info.bits != head.bits
        {
            return None;
        }
        let end = info.data_offset.checked_add(info.data_len)?;
        if end > part.len() {
            return None;
        }
        output.extend_from_slice(&part[info.data_offset..end]);
        data_len = data_len.checked_add(info.data_len)?;
    }

    let data_size_pos = head.data_offset.checked_sub(4)?;
    if data_size_pos + 4 > output.len() {
        return None;
    }
    output[data_size_pos..data_size_pos + 4].copy_from_slice(&(data_len as u32).to_le_bytes());
    let riff_size = u32::try_from(output.len().checked_sub(8)?).ok()?;
    output[4..8].copy_from_slice(&riff_size.to_le_bytes());
    Some(output)
}

// ---------------------------------------------------------------------------
// Запуск
// ---------------------------------------------------------------------------

fn main() {
    let result = tauri::Builder::default()
        .setup(|app| {
            let desktop = Arc::new(Desktop::new());
            app.manage(Arc::clone(&desktop));
            boot_runtime(Arc::clone(&desktop));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            system_state,
            telemetry,
            events,
            tasks,
            send_command,
            synthesize_speech,
            memory_entries,
            memory_remember,
            memory_forget,
            memory_set_entry_disabled,
            memory_set_domain,
            memory_export_json
        ])
        .run(tauri::generate_context!());

    if let Err(error) = result {
        // Консольного окна нет, поэтому причину старта пишем в runtime.
        let path = runtime_root().join("desktop-startup-error.log");
        let _ = std::fs::write(path, format!("не удалось запустить окно: {error}\n"));
        std::process::exit(1);
    }
}

fn boot_runtime(desktop: Arc<Desktop>) {
    let config = config_path();
    let profile = desktop.settings.profile.clone();
    let worker = Arc::clone(&desktop);
    let spawned = std::thread::Builder::new()
        .name("alice-runtime-boot".to_string())
        .spawn(
            move || match alice_runtime::Runtime::start(&config, &profile) {
                Ok(runtime) => {
                    let degraded = runtime.is_degraded();
                    worker.event(
                        "core_ready",
                        "runtime",
                        format!(
                            "Ядро готово, профиль {}{}",
                            runtime.profile(),
                            if degraded {
                                " (ограничения)"
                            } else {
                                ""
                            }
                        ),
                        if degraded { "warn" } else { "info" },
                    );
                    if let Ok(mut slot) = worker.runtime.lock() {
                        *slot = Some(runtime);
                    }
                }
                Err(error) => {
                    worker.event(
                        "core_failed",
                        "runtime",
                        format!("Ядро не запустилось: {error}"),
                        "error",
                    );
                    if let Ok(mut slot) = worker.runtime_error.lock() {
                        *slot = Some(error);
                    }
                }
            },
        );

    if let Err(error) = spawned {
        desktop.event(
            "core_failed",
            "runtime",
            format!("Поток ядра не создан: {error}"),
            "error",
        );
        if let Ok(mut slot) = desktop.runtime_error.lock() {
            *slot = Some(format!("Поток ядра не создан: {error}"));
        }
    }
}

// ---------------------------------------------------------------------------
// Вспомогательное
// ---------------------------------------------------------------------------

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{cut}…")
}

/// Конфигурация ядра рядом с исполняемым файлом. Если файла нет,
/// `CoreRuntime` использует встроенные значения — это штатный режим.
fn config_path() -> PathBuf {
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
    {
        return dir.join("config").join("alice.toml");
    }
    PathBuf::from("config/alice.toml")
}

/// Настройки текущего интерфейса: один файл на оба UI.
fn read_ui_settings() -> UiSettings {
    let path = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ALICE")
        .join("ui-state.txt");

    let Ok(text) = std::fs::read_to_string(path) else {
        return UiSettings::default();
    };

    let mut settings = UiSettings::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "profile" if !value.is_empty() => settings.profile = value.to_string(),
            "voice_name" if !value.is_empty() => settings.voice = Some(value.to_string()),
            "voice" => {
                settings.voice_enabled = value == "1" || value.eq_ignore_ascii_case("true");
            }
            "speed" => {
                if let Ok(speed) = value.parse::<u16>() {
                    settings.voice_speed = speed.clamp(50, 200);
                }
            }
            "pitch" => {
                if let Ok(pitch) = value.parse::<i16>() {
                    settings.voice_pitch = pitch.clamp(-12, 6);
                }
            }
            "volume" => {
                if let Ok(volume) = value.parse::<f32>() {
                    if volume.is_finite() {
                        settings.voice_volume = volume.clamp(0.0, 1.0);
                    }
                }
            }
            _ => {}
        }
    }
    settings
}

fn runtime_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ALICE")
        .join("runtime")
}

fn find_silero_model() -> Option<PathBuf> {
    let dir = runtime_root().join("silero");
    ["v5_5_ru.pt", "v5_ru.pt"]
        .iter()
        .map(|name| dir.join(name))
        .find(|path| path.is_file())
}

fn memory_entries_from_db(
    db: &alice_memory::MemoryDb,
    query: Option<&str>,
    category: Option<&str>,
    include_disabled: bool,
    limit: usize,
) -> Result<Vec<MemoryEntryState>, String> {
    let category = category.filter(|value| !value.trim().is_empty());
    let entries = db
        .entries(category, include_disabled)
        .map_err(|error| format!("Записи памяти: {error}"))?;
    let needle = query.unwrap_or_default().trim().to_lowercase();
    let mut items: Vec<MemoryEntryState> = entries
        .into_iter()
        .filter(|entry| {
            needle.is_empty()
                || entry.key.to_lowercase().contains(&needle)
                || entry.value.to_lowercase().contains(&needle)
                || entry.source.to_lowercase().contains(&needle)
        })
        .map(MemoryEntryState::from)
        .collect();
    items.sort_by(|left, right| {
        right
            .updated_at_ms
            .cmp(&left.updated_at_ms)
            .then_with(|| right.id.cmp(&left.id))
    });
    items.truncate(limit.clamp(1, 500));
    Ok(items)
}

#[tauri::command]
fn memory_entries(
    state: State<'_, Arc<Desktop>>,
    query: Option<String>,
    category: Option<String>,
    include_disabled: Option<bool>,
    limit: Option<usize>,
) -> Result<Vec<MemoryEntryState>, String> {
    let desktop = state.inner();
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    memory_entries_from_db(
        &db,
        query.as_deref(),
        category.as_deref(),
        include_disabled.unwrap_or(false),
        limit.unwrap_or(200),
    )
}

#[tauri::command]
fn memory_remember(
    state: State<'_, Arc<Desktop>>,
    category: String,
    key: String,
    value: String,
) -> Result<MemoryEntryState, String> {
    let desktop = state.inner();
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.remember(&category, &key, &value, "command-center")
        .map_err(|error| format!("Не удалось сохранить запись: {error}"))?;
    let entry = db
        .recall(&category, &key)
        .map_err(|error| format!("Запись сохранена, но не прочитана: {error}"))?
        .ok_or_else(|| "Запись исчезла после сохранения".to_string())?;
    desktop.event(
        "memory_entry_saved",
        "memory",
        format!("Сохранена запись {category}/{key}"),
        "info",
    );
    Ok(entry.into())
}

#[tauri::command]
fn memory_forget(state: State<'_, Arc<Desktop>>, id: i64) -> Result<bool, String> {
    let desktop = state.inner();
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let removed = db
        .forget_entry(id)
        .map_err(|error| format!("Не удалось удалить запись: {error}"))?;
    if removed {
        desktop.event(
            "memory_entry_forgotten",
            "memory",
            format!("Удалена запись памяти id={id}"),
            "warn",
        );
    }
    Ok(removed)
}

#[tauri::command]
fn memory_set_entry_disabled(
    state: State<'_, Arc<Desktop>>,
    id: i64,
    disabled: bool,
) -> Result<bool, String> {
    let desktop = state.inner();
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let changed = db
        .set_entry_disabled(id, disabled)
        .map_err(|error| format!("Не удалось изменить запись: {error}"))?;
    if changed {
        desktop.event(
            "memory_entry_toggled",
            "memory",
            format!(
                "Запись памяти id={id} {}",
                if disabled {
                    "отключена"
                } else {
                    "включена"
                }
            ),
            "info",
        );
    }
    Ok(changed)
}

#[tauri::command]
fn memory_set_domain(
    state: State<'_, Arc<Desktop>>,
    domain: String,
    enabled: bool,
) -> Result<bool, String> {
    let domain = alice_memory::Domain::parse(&domain)
        .map_err(|error| format!("Неизвестный домен памяти: {error}"))?;
    if domain == alice_memory::Domain::Settings {
        return Err("Домен settings системный: его нельзя отключать из оболочки".to_string());
    }
    let desktop = state.inner();
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    if enabled {
        db.enable_domain(domain)
            .map_err(|error| format!("Не удалось включить домен: {error}"))?;
    } else {
        db.disable_domain(domain)
            .map_err(|error| format!("Не удалось отключить домен: {error}"))?;
    }
    desktop.event(
        "memory_domain_changed",
        "memory",
        format!(
            "Домен {} {}",
            domain.as_str(),
            if enabled {
                "включён"
            } else {
                "отключён"
            }
        ),
        "info",
    );
    Ok(true)
}

#[tauri::command]
fn memory_export_json(state: State<'_, Arc<Desktop>>) -> Result<String, String> {
    let desktop = state.inner();
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.export_json()
        .map_err(|error| format!("Не удалось экспортировать память: {error}"))
}

fn memory_snapshot(path: &std::path::Path) -> MemoryState {
    let size_bytes = std::fs::metadata(path).ok().map(|metadata| metadata.len());
    match alice_memory::MemoryDb::open(path) {
        Ok(db) => match db.overview() {
            Ok(items) => {
                let entries = items.iter().map(|item| item.count).sum();
                let domains = items.len();
                let breakdown = items
                    .into_iter()
                    .map(|item| MemoryDomainState {
                        domain: item.domain,
                        count: item.count,
                        disabled: item.disabled,
                    })
                    .collect();
                MemoryState {
                    status: "ready",
                    domains: Some(domains),
                    entries: Some(entries),
                    size_bytes,
                    breakdown,
                    note: Some("SQLite alice-memory".to_string()),
                }
            }
            Err(error) => MemoryState {
                status: "degraded",
                domains: None,
                entries: None,
                size_bytes,
                breakdown: Vec::new(),
                note: Some(format!("Обзор памяти: {error}")),
            },
        },
        Err(error) => MemoryState {
            status: "unavailable",
            domains: None,
            entries: None,
            size_bytes,
            breakdown: Vec::new(),
            note: Some(format!("База памяти недоступна: {error}")),
        },
    }
}

fn to_telemetry(metrics: Metrics) -> TelemetryState {
    TelemetryState {
        cpu_ratio: metrics.cpu_ratio,
        cpu_cores: metrics.cpu_cores,
        ram_used_gib: metrics.ram_used_gib,
        ram_total_gib: metrics.ram_total_gib,
        disk_used_gib: metrics.disk_used_gib,
        disk_total_gib: metrics.disk_total_gib,
        gpu: metrics.gpu,
        vram_used_gib: metrics.vram_used_gib,
        vram_gib: metrics.vram_gib,
        gpu_ratio: metrics.gpu_ratio,
        processes: metrics.processes,
        windows: metrics.windows,
        apps: metrics.apps,
        memory_domains: metrics.memory_domains,
        memory_entries: metrics.memory_entries,
        now_playing: metrics
            .now_playing
            .filter(|track| track.playing)
            .map(|track| NowPlayingState {
                title: track.title,
                artist: track.artist,
                app: track.app,
            }),
        captured_at: metrics.captured_at_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    fn wav(samples: &[i16]) -> Vec<u8> {
        let data_len = samples.len() * 2;
        let mut bytes = Vec::with_capacity(44 + data_len);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&48_000u32.to_le_bytes());
        bytes.extend_from_slice(&96_000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn wav_chunks_are_joined_without_losing_samples() {
        let started = Instant::now();
        let first = wav(&[10, 20]);
        let second = wav(&[30, 40, 50]);
        let joined = match concat_wav(&[first, second]) {
            Some(wav) => wav,
            None => panic!("WAV должен склеиться"),
        };
        let Some(info) = alice_voice::wav_info(&joined) else {
            panic!("заголовок WAV должен быть валиден");
        };

        assert_eq!(info.data_offset, 44);
        assert_eq!(info.data_len, 10);
        assert_eq!(info.sample_rate, 48_000);
        assert_eq!(&joined[44..54], &[10, 0, 20, 0, 30, 0, 40, 0, 50, 0]);
        assert!(started.elapsed() < TEST_TIMEOUT);
    }

    #[test]
    fn wav_join_refuses_mixed_formats() {
        let started = Instant::now();
        let mono = wav(&[1]);
        let mut stereo = wav(&[2]);
        stereo[22] = 2; // число каналов в fmt-чанке
        assert!(concat_wav(&[mono, stereo]).is_none());
        assert!(started.elapsed() < TEST_TIMEOUT);
    }

    #[test]
    fn memory_snapshot_reports_real_domain_counts() {
        let started = Instant::now();
        let Ok(dir) = tempfile::tempdir() else {
            panic!("временный каталог");
        };
        let path = dir.path().join("memory.sqlite");
        {
            let Ok(db) = alice_memory::MemoryDb::open(&path) else {
                panic!("база памяти");
            };
            assert!(
                db.remember(alice_memory::CATEGORY_PREFERENCES, "theme", "dark", "test")
                    .is_ok(),
                "предпочтение должно сохраниться"
            );
            assert!(
                db.add_note("Заметка", "Текст", "test").is_ok(),
                "заметка должна сохраниться"
            );
        }

        let snapshot = memory_snapshot(&path);
        assert_eq!(snapshot.status, "ready");
        // Схема памяти добавляет служебную запись в settings, поэтому
        // проверяем реальные домены, а не хрупкое общее число.
        assert!(snapshot.entries.unwrap_or(0) >= 2);
        assert_eq!(snapshot.domains, Some(7));
        assert_eq!(snapshot.breakdown.len(), 7);
        assert!(snapshot.size_bytes.unwrap_or(0) > 0);

        let Some(preferences) = snapshot
            .breakdown
            .iter()
            .find(|item| item.domain == "preferences")
        else {
            panic!("домен предпочтений");
        };
        assert_eq!(preferences.count, 1);
        assert!(!preferences.disabled);

        let Some(notes) = snapshot
            .breakdown
            .iter()
            .find(|item| item.domain == "notes")
        else {
            panic!("домен заметок");
        };
        assert_eq!(notes.count, 1);
        assert!(started.elapsed() < TEST_TIMEOUT);
    }

    #[test]
    fn memory_entries_supports_search_filter_and_limit() {
        let started = Instant::now();
        let Ok(dir) = tempfile::tempdir() else {
            panic!("временный каталог");
        };
        let path = dir.path().join("memory.sqlite");
        let Ok(db) = alice_memory::MemoryDb::open(&path) else {
            panic!("база памяти");
        };
        assert!(db
            .remember(alice_memory::CATEGORY_PREFERENCES, "theme", "dark", "test")
            .is_ok());
        assert!(db
            .remember(
                alice_memory::CATEGORY_PREFERENCES,
                "language",
                "Russian",
                "test"
            )
            .is_ok());
        let Ok(browser_id) = db.remember(alice_memory::CATEGORY_APPS, "browser", "firefox", "test")
        else {
            panic!("запись приложения");
        };
        assert!(db.set_entry_disabled(browser_id, true).is_ok());

        let Ok(visible) = memory_entries_from_db(&db, None, None, false, 10) else {
            panic!("видимые записи");
        };
        assert_eq!(visible.len(), 2);

        let Ok(found) = memory_entries_from_db(&db, Some("RUS"), Some("preferences"), false, 10)
        else {
            panic!("поиск по значению");
        };
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].value, "Russian");

        let Ok(hidden) = memory_entries_from_db(&db, Some("firefox"), Some("apps"), true, 10)
        else {
            panic!("поиск отключённой записи");
        };
        assert_eq!(hidden.len(), 1);
        assert!(hidden[0].disabled);

        let Ok(limited) = memory_entries_from_db(&db, None, None, true, 1) else {
            panic!("лимит записей");
        };
        assert_eq!(limited.len(), 1);
        assert!(started.elapsed() < TEST_TIMEOUT);
    }
}
