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

#[cfg(windows)]
use alice_platform::windows::{qwen_tts, QwenSpeechService};
use alice_platform::{Platform, SpeechRequest, SpeechService};
use alice_telemetry::{Metrics, Sampler};

/// Профиль A.L.I.C.E.: взрослый чувственный женский голос. Это описание для
/// человека и резервная RU-инструкция, если поле RU-инструкции пустое.
const DEFAULT_VOICE_PROFILE: &str = "Взрослый чувственный женский голос с \
индивидуальным узнаваемым тембром. Мягкий, бархатистый, средне-низкий тембр с тёплыми \
обертонами и естественной глубиной; без искусственной хрипоты, металла и завышенного \
регистра. Спокойная, уверенная, плавная и немного интимная манера, естественные \
интонации, деликатные паузы, мягкие окончания фраз, выразительная артикуляция; лёгкая \
игривость и тонкая кокетливость без театральности. В обычном разговоре тёплая и \
располагающая, при личном общении мягче и кокетливее, при командах собранная и \
профессиональная. Русская речь: естественное произношение, правильные ударения, \
чистая дикция, без монотонности и неестественных пауз. Без постоянного шёпота, \
чрезмерной придыхательности, искусственного скрипучего голоса, слишком медленного \
темпа и одинаковой эмоциональной окраски.";
/// Общая английская инструкция VoiceDesign (для английского текста и fallback).
const DEFAULT_VOICE_INSTRUCT: &str = "A sensual adult female voice: soft, velvety, \
low-to-mid timbre with warm overtones. Speak smoothly, confidently, warmly and slightly \
intimately, with natural pauses and soft sentence endings. No whisper, no breathiness, \
no metallic tone, no theatricality.";
/// Русская инструкция по умолчанию. Это английский style prompt **без**
/// «Speak English»: язык речи задаётся отдельно полем `language="Russian"`.
/// Русская инструкция в прогонах иногда выбирала мужской тембр, а английская
/// low-alto инструкция дала женский F0 и полную русскую речь. Это выбранный
/// кандидат, а не доказанное «чувственное» качество: его нужно слушать.
const DEFAULT_VOICE_INSTRUCT_RU: &str = "A mature adult woman with a low, deep, warm, \
velvety alto voice; feminine, sensual and elegant. Calm, confident and intimate, with \
natural pauses and soft sentence endings. Natural Russian pronunciation. No whisper, no \
breathiness, no metallic tone.";
/// Фиксированный seed VoiceDesign. Один и тот же seed не даёт абсолютно
/// одинаковый тембр на любом тексте, но убирает случайную смену пола/тембра
/// при повторном синтезе. `None` — случайный выбор на каждый запрос.
const DEFAULT_VOICE_SEED: Option<u64> = Some(6);
/// Английская инструкция по умолчанию.
const DEFAULT_VOICE_INSTRUCT_EN: &str = "A sensual adult female voice: soft, velvety, \
low-to-mid timbre with warm overtones. Speak English smoothly, confidently, warmly and \
slightly intimately, with natural pauses and soft sentence endings. No whisper, no \
breathiness, no metallic tone, no theatricality.";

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
    /// Реально выбранный движок: `qwen3-tts`, `silero` или `winrt`.
    engine: String,
    /// Имя модели, если движок её использует.
    model: Option<String>,
    /// Текущее описание голоса.
    profile: Option<String>,
    /// Языковой режим: `auto`, `ru` или `en`.
    language: Option<String>,
    /// Seed VoiceDesign, который применяется к Qwen; `None` — случайный.
    seed: Option<u64>,
    /// Пик VRAM последнего синтеза, МБ.
    vram_mb: Option<f64>,
    /// Время синтеза последнего ответа, мс.
    latency_ms: Option<f64>,
    /// Real-time factor последнего синтеза.
    rtf: Option<f64>,
    /// Последний ответ взят из кэша, а не синтезирован заново.
    cached: bool,
    /// Что будет использовано при отказе основного движка.
    fallback: Option<String>,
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

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryPruneState {
    cutoff_ms: i64,
    task_history: usize,
    tool_results: usize,
    statistics: usize,
    entry_history: usize,
    before_bytes: Option<u64>,
    after_bytes: Option<u64>,
    backup_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryImportState {
    mode: &'static str,
    settings: i64,
    entries: i64,
    notes: i64,
    corrections: i64,
    rules: i64,
    task_history: i64,
    stats: i64,
    before_bytes: Option<u64>,
    after_bytes: Option<u64>,
    backup_path: String,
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

/// Настройки TTS для панели «Голос».
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceSettings {
    profile: String,
    instruct: String,
    instruct_ru: Option<String>,
    instruct_en: Option<String>,
    /// Seed VoiceDesign для воспроизводимого выбора тембра.
    seed: Option<u64>,
    language: String,
    engine: String,
    speed: u16,
    pitch: i16,
    volume: f32,
    auto_speak: bool,
    voice: Option<String>,
    /// Qwen3-TTS реально установлен (модель + CUDA-окружение)?
    qwen_available: bool,
    /// Текущая модель, которую выберет роутер.
    model: Option<String>,
}

fn voice_settings_snapshot(desktop: &Desktop) -> VoiceSettings {
    let settings = read_ui_settings();
    #[cfg(windows)]
    let qwen_available = qwen_tts::available();
    #[cfg(not(windows))]
    let qwen_available = false;
    let engine = settings.tts_engine;
    let model = if engine == "silero" {
        if desktop.tts_model.is_some() {
            "Silero v5".to_string()
        } else {
            "Windows SAPI".to_string()
        }
    } else if qwen_available {
        qwen_tts_model_label().to_string()
    } else if desktop.tts_model.is_some() {
        "Silero v5".to_string()
    } else {
        "Windows SAPI".to_string()
    };
    VoiceSettings {
        profile: settings.voice_profile,
        instruct: settings.voice_instruct,
        instruct_ru: settings.voice_instruct_ru,
        instruct_en: settings.voice_instruct_en,
        seed: settings.voice_seed,
        language: settings.voice_language,
        engine,
        speed: settings.voice_speed,
        pitch: settings.voice_pitch,
        volume: settings.voice_volume,
        auto_speak: settings.voice_enabled,
        voice: settings.voice,
        qwen_available,
        model: Some(model),
    }
}

#[tauri::command]
fn voice_settings(state: State<'_, Arc<Desktop>>) -> VoiceSettings {
    voice_settings_snapshot(state.inner())
}

/// Остановить текущий синтез и воспроизведение.
///
/// Qwen нельзя прервать внутри CUDA, поэтому его воркер убивается: следующий
/// синтез лениво загрузит модель. Silero останавливает свой адаптер; WAV в
/// WebView останавливает интерфейс отдельно.
#[tauri::command]
fn stop_speech(state: State<'_, Arc<Desktop>>) -> Result<(), String> {
    let desktop = state.inner();
    #[cfg(windows)]
    if let Some(qwen) = &desktop.qwen {
        let _ = qwen.stop();
    }
    if let Some(engines) = &desktop.speech {
        let _ = engines.primary.stop();
        let _ = engines.fallback.stop();
    }
    Ok(())
}

#[tauri::command]
fn set_voice_setting(
    state: State<'_, Arc<Desktop>>,
    key: String,
    value: String,
) -> Result<VoiceSettings, String> {
    write_voice_setting(&key, &value)?;
    Ok(voice_settings_snapshot(state.inner()))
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
    /// Русское описание голоса для интерфейса.
    voice_profile: String,
    /// Английская инструкция VoiceDesign по умолчанию.
    voice_instruct: String,
    /// Отдельная инструкция для русского текста.
    voice_instruct_ru: Option<String>,
    /// Отдельная инструкция для английского текста.
    voice_instruct_en: Option<String>,
    /// Seed VoiceDesign; `None` — случайный выбор.
    voice_seed: Option<u64>,
    /// `auto`, `ru` или `en`.
    voice_language: String,
    /// `auto`, `qwen` или `silero`.
    tts_engine: String,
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
            voice_profile: DEFAULT_VOICE_PROFILE.to_string(),
            voice_instruct: DEFAULT_VOICE_INSTRUCT.to_string(),
            voice_instruct_ru: Some(DEFAULT_VOICE_INSTRUCT_RU.to_string()),
            voice_instruct_en: Some(DEFAULT_VOICE_INSTRUCT_EN.to_string()),
            voice_seed: DEFAULT_VOICE_SEED,
            voice_language: "auto".to_string(),
            tts_engine: "auto".to_string(),
        }
    }
}

/// Реальные движки синтеза из `alice-platform`: Silero → WinRT/SAPI.
/// Второго TTS-контура нет.
struct SpeechEngines {
    primary: Arc<dyn SpeechService>,
    fallback: Arc<dyn SpeechService>,
}

/// Снимок Qwen для панели состояния; на Linux движка нет.
#[derive(Default)]
struct QwenStatus {
    language: Option<String>,
    vram_mb: Option<f64>,
    latency_ms: Option<f64>,
    rtf: Option<f64>,
    cached: bool,
    error: Option<String>,
}

fn qwen_tts_model_label() -> &'static str {
    #[cfg(windows)]
    {
        qwen_tts::MODEL_NAME
    }
    #[cfg(not(windows))]
    {
        "Qwen3-TTS"
    }
}

/// Выбрать основной и резервный движки для текущих настроек.
fn engines_for(
    desktop: &Desktop,
    settings: &UiSettings,
) -> Option<(Arc<dyn SpeechService>, Arc<dyn SpeechService>)> {
    let base = desktop.speech.as_ref()?;
    #[cfg(windows)]
    {
        if settings.tts_engine != "silero" {
            if let Some(qwen) = &desktop.qwen {
                // Резерв — Silero (или WinRT/SAPI, если Silero нет). Это не
                // скрытая подмена: движок виден в состоянии и событии.
                return Some((
                    Arc::clone(qwen) as Arc<dyn SpeechService>,
                    Arc::clone(&base.primary),
                ));
            }
        }
    }
    Some((Arc::clone(&base.primary), Arc::clone(&base.fallback)))
}

fn qwen_status(_desktop: &Desktop) -> Option<QwenStatus> {
    #[cfg(windows)]
    {
        _desktop.qwen.as_ref().map(|qwen| {
            let metrics = qwen.metrics();
            QwenStatus {
                language: metrics.language,
                vram_mb: metrics.vram_peak_mb,
                latency_ms: metrics.synth_ms,
                rtf: metrics.rtf,
                cached: metrics.cached,
                error: metrics.last_error,
            }
        })
    }
    #[cfg(not(windows))]
    {
        None
    }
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
    /// Qwen3-TTS, если модель и CUDA-окружение найдены. Тот же экземпляр
    /// используется как основной движок, поэтому метрики доступны панели.
    #[cfg(windows)]
    qwen: Option<Arc<QwenSpeechService>>,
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
        // Qwen выбирается только при явно доступных файлах модели и
        // Python-окружении; CUDA проверяется первым синтезом, а не при старте.
        // Пользователь может принудительно вернуть Silero ключом
        // `tts_engine=silero` в ui-state.txt.
        #[cfg(windows)]
        let qwen = (settings.tts_engine != "silero" && qwen_tts::available())
            .then(|| Arc::new(QwenSpeechService::new()));
        // Базовый контракт платформы: Silero → WinRT/SAPI. Qwen хранится
        // отдельно и выбирается на каждый запрос по настройке `tts_engine`,
        // поэтому переключение движка не требует перезапуска окна.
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
            #[cfg(windows)]
            qwen,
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

    // Настройки читаются на каждый снимок: изменения из React применяются
    // без перезапуска окна.
    let settings = read_ui_settings();
    let profile = runtime_profile.unwrap_or_else(|| settings.profile.clone());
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

    let qwen = if settings.tts_engine == "silero" {
        None
    } else {
        qwen_status(desktop)
    };
    let qwen_ready = qwen.is_some();
    let silero_ready = desktop.tts_model.is_some();
    let engine = if qwen_ready {
        "qwen3-tts"
    } else if silero_ready {
        "silero"
    } else {
        "winrt"
    };
    let voice = VoiceState {
        tts: if qwen_ready || silero_ready {
            "ready"
        } else {
            "unavailable"
        },
        asr: if desktop.asr_available {
            "ready"
        } else {
            "unavailable"
        },
        speaker: Some(if qwen_ready {
            "A.L.I.C.E. VoiceDesign".to_string()
        } else {
            settings
                .voice
                .clone()
                .unwrap_or_else(|| "системный голос".to_string())
        }),
        auto_speak: settings.voice_enabled,
        note: Some(match (&qwen, qwen_ready, silero_ready) {
            (Some(status), true, _) => match &status.error {
                Some(error) => format!(
                    "Qwen3-TTS: последний синтез не удался ({error}); \
                     резерв — Silero/WinRT. Модель загрузится при повторе."
                ),
                None => format!(
                    "Qwen3-TTS VoiceDesign · {} · язык {} · профиль задан. \
                     Модель загружается лениво при первом синтезе.",
                    qwen_tts_model_label(),
                    settings.voice_language
                ),
            },
            (None, false, true) => "Silero: модель найдена, Qwen3-TTS недоступен. \
                 Синтез проверяется при первом запросе."
                .to_string(),
            _ => "Локальные TTS-модели не найдены; доступен только WinRT/SAPI.".to_string(),
        }),
        engine: engine.to_string(),
        model: Some(if qwen_ready {
            qwen_tts_model_label().to_string()
        } else if silero_ready {
            "Silero v5".to_string()
        } else {
            "Windows SAPI".to_string()
        }),
        profile: Some(settings.voice_profile.clone()),
        language: Some(
            qwen.as_ref()
                .and_then(|status| status.language.clone())
                .unwrap_or_else(|| settings.voice_language.clone()),
        ),
        seed: if qwen_ready {
            settings.voice_seed
        } else {
            None
        },
        vram_mb: qwen.as_ref().and_then(|status| status.vram_mb),
        latency_ms: qwen.as_ref().and_then(|status| status.latency_ms),
        rtf: qwen.as_ref().and_then(|status| status.rtf),
        cached: qwen.as_ref().map(|status| status.cached).unwrap_or(false),
        fallback: Some(if qwen_ready {
            "Silero → WinRT/SAPI".to_string()
        } else if silero_ready {
            "WinRT/SAPI".to_string()
        } else {
            "нет".to_string()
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

    // Настройки читаются на каждый синтез: изменения в текущем интерфейсе
    // применяются без перезапуска Command Center.
    let settings = read_ui_settings();
    let Some((primary, fallback)) = engines_for(&desktop, &settings) else {
        return Err("Синтез речи недоступен: платформа не создала движок".to_string());
    };
    let voice = voice.or(settings.voice.clone());
    let speed = settings.voice_speed.clamp(50, 200);
    let pitch = settings.voice_pitch.clamp(-12, 6);
    let volume = settings.voice_volume.clamp(0.0, 1.0);

    // Язык выбирается явно, если пользователь задал его в настройках; иначе
    // определяется по тексту. Для Qwen это `Russian`/`English`/`Auto`.
    let language = match settings.voice_language.as_str() {
        "ru" => "Russian".to_string(),
        "en" => "English".to_string(),
        _ => match alice_voice::language::detect_language(&clean).as_str() {
            "rus" => "Russian".to_string(),
            "eng" => "English".to_string(),
            _ => "Auto".to_string(),
        },
    };
    // Раздельные инструкции RU/EN. Пустая RU-инструкция означает «взять
    // описание голоса»: именно оно является основным профилем для русского.
    let instruct = match language.as_str() {
        "Russian" => settings
            .voice_instruct_ru
            .clone()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| {
                let profile = settings.voice_profile.trim();
                if profile.is_empty() {
                    DEFAULT_VOICE_INSTRUCT_RU.to_string()
                } else {
                    profile.to_string()
                }
            }),
        "English" => settings
            .voice_instruct_en
            .clone()
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| settings.voice_instruct.clone()),
        _ => settings.voice_instruct.clone(),
    };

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
            &language,
            &instruct,
            settings.voice_seed,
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
    language: &str,
    instruct: &str,
    seed: Option<u64>,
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

    let primary_is_qwen = primary.name() == "qwen3-tts";
    let mut parts = Vec::new();
    let mut engine = String::new();
    for phrase in phrases.into_iter().take(MAX_SPEECH_CHUNKS) {
        // Qwen не понимает SSML и не знает идентификаторы Silero. Ему нужен
        // обычный текст, явный язык и описание голоса.
        let text = if primary_is_qwen {
            alice_voice::text::plain_from_ssml(&phrase.text)
        } else {
            phrase.text
        };
        let mut request = SpeechRequest::new(text);
        request.voice = if primary_is_qwen {
            None
        } else {
            voice.map(str::to_string)
        };
        request.rate = 1.0;
        request.volume = volume;
        request.ssml = !primary_is_qwen;
        request.language = Some(language.to_string());
        request.instruct = if primary_is_qwen {
            Some(instruct.to_string())
        } else {
            None
        };
        request.seed = if primary_is_qwen { seed } else { None };

        let (wav, used) = match primary.synthesize(&request) {
            Ok(wav) => (wav, primary.name()),
            Err(first) => {
                // Резервный движок не понимает SSML и не знает идентификаторы
                // голосов Silero/Piper: отдаём ему обычный текст. Silero
                // получает свой голос, WinRT — голос по умолчанию.
                let mut fallback_request = request.clone();
                fallback_request.text = alice_voice::text::plain_from_ssml(&request.text);
                fallback_request.voice = if fallback.name() == "silero" {
                    voice.map(str::to_string)
                } else {
                    None
                };
                fallback_request.ssml = false;
                fallback_request.language = None;
                fallback_request.instruct = None;
                match fallback.synthesize(&fallback_request) {
                    Ok(wav) => (wav, fallback.name()),
                    Err(second) => return Err(format!("{first}; резервный движок: {second}")),
                }
            }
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
            stop_speech,
            voice_settings,
            set_voice_setting,
            memory_entries,
            memory_remember,
            memory_forget,
            memory_set_entry_disabled,
            memory_set_domain,
            memory_import_json,
            memory_prune,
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
fn ui_state_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("ALICE")
        .join("ui-state.txt")
}

fn read_ui_settings() -> UiSettings {
    let path = ui_state_path();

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
            "voice_profile" if !value.is_empty() => {
                settings.voice_profile = value.to_string();
            }
            "voice_instruct" if !value.is_empty() => {
                settings.voice_instruct = value.to_string();
            }
            "voice_instruct_ru" => {
                settings.voice_instruct_ru = (!value.is_empty()).then(|| value.to_string());
            }
            "voice_instruct_en" => {
                settings.voice_instruct_en = (!value.is_empty()).then(|| value.to_string());
            }
            "voice_seed" => {
                if value.is_empty() {
                    settings.voice_seed = None;
                } else if let Ok(seed) = value.parse::<u64>() {
                    settings.voice_seed = Some(seed);
                }
            }
            "voice_language" => {
                let value = value.to_ascii_lowercase();
                if matches!(value.as_str(), "auto" | "ru" | "en") {
                    settings.voice_language = value;
                }
            }
            "tts_engine" => {
                let value = value.to_ascii_lowercase();
                if matches!(value.as_str(), "auto" | "qwen" | "silero") {
                    settings.tts_engine = value;
                }
            }
            _ => {}
        }
    }
    settings
}

/// Обновить одну строку `ui-state.txt`, не затирая остальные настройки
/// старого egui-интерфейса.
fn update_ui_state(key: &str, value: &str) -> Result<(), String> {
    let path = ui_state_path();
    let mut lines: Vec<String> = std::fs::read_to_string(&path)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect();
    let mut found = false;
    for line in &mut lines {
        if let Some((existing, _)) = line.split_once('=') {
            if existing.trim() == key {
                *line = format!("{key}={value}");
                found = true;
                break;
            }
        }
    }
    if !found {
        lines.push(format!("{key}={value}"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("Каталог настроек: {error}"))?;
    }
    let temporary = path.with_extension("txt.tmp");
    std::fs::write(&temporary, format!("{}\n", lines.join("\n")))
        .map_err(|error| format!("Запись настроек: {error}"))?;
    // На Windows rename не заменяет существующий файл.
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    std::fs::rename(&temporary, &path).map_err(|error| format!("Замена настроек: {error}"))
}

fn write_voice_setting(key: &str, value: &str) -> Result<(), String> {
    let value = value.trim();
    let stored = match key {
        "voice_profile" => {
            if value.is_empty() {
                return Err("Описание голоса не может быть пустым".to_string());
            }
            if value.chars().count() > 2_000 {
                return Err("Описание голоса длиннее 2000 символов".to_string());
            }
            value.to_string()
        }
        "voice_instruct" | "voice_instruct_ru" | "voice_instruct_en" => {
            if value.chars().count() > 4_000 {
                return Err("Инструкция голоса длиннее 4000 символов".to_string());
            }
            value.to_string()
        }
        "voice_seed" => {
            if value.is_empty() {
                String::new()
            } else {
                value
                    .parse::<u64>()
                    .map_err(|_| "Seed голоса: ожидается целое число ≥ 0".to_string())?
                    .to_string()
            }
        }
        "voice_language" => {
            let value = value.to_ascii_lowercase();
            if !matches!(value.as_str(), "auto" | "ru" | "en") {
                return Err("Язык голоса: ожидается auto, ru или en".to_string());
            }
            value
        }
        "tts_engine" => {
            let value = value.to_ascii_lowercase();
            if !matches!(value.as_str(), "auto" | "qwen" | "silero") {
                return Err("Движок: ожидается auto, qwen или silero".to_string());
            }
            value
        }
        "speed" => {
            let speed = value
                .parse::<u16>()
                .map_err(|_| "Скорость: ожидается число 50–200".to_string())?;
            speed.clamp(50, 200).to_string()
        }
        "pitch" => {
            let pitch = value
                .parse::<i16>()
                .map_err(|_| "Тон: ожидается число -12…6".to_string())?;
            pitch.clamp(-12, 6).to_string()
        }
        "volume" => {
            let volume = value
                .parse::<f32>()
                .map_err(|_| "Громкость: ожидается число 0.0–1.0".to_string())?;
            if !volume.is_finite() {
                return Err("Громкость должна быть конечным числом".to_string());
            }
            format!("{:.2}", volume.clamp(0.0, 1.0))
        }
        "voice" => {
            let enabled = value == "1" || value.eq_ignore_ascii_case("true");
            if enabled { "1" } else { "0" }.to_string()
        }
        "voice_name" => {
            if value.is_empty() {
                return Err("Имя голоса не может быть пустым".to_string());
            }
            if !value
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, ':' | '-' | '_' | '.'))
            {
                return Err("Имя голоса содержит недопустимые символы".to_string());
            }
            value.to_string()
        }
        _ => return Err(format!("Неизвестная настройка голоса: {key}")),
    };
    update_ui_state(key, &stored)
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
fn memory_import_json(
    state: State<'_, Arc<Desktop>>,
    json: String,
    replace: bool,
    confirm_replace: bool,
) -> Result<MemoryImportState, String> {
    if json.trim().is_empty() {
        return Err("JSON памяти пуст".to_string());
    }
    if json.len() > 8 * 1024 * 1024 {
        return Err("JSON памяти больше 8 МиБ: импорт отклонён".to_string());
    }
    if replace && !confirm_replace {
        return Err("Замена памяти требует явного подтверждения".to_string());
    }
    let desktop = state.inner();
    let before_bytes = std::fs::metadata(&desktop.memory_path)
        .ok()
        .map(|metadata| metadata.len());
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    // Резервная копия создаётся и для merge, и для replace: импорт может
    // обновить существующие ключи, поэтому откат должен быть возможен.
    let backup = db
        .backup_now()
        .map_err(|error| format!("Не удалось создать резервную копию: {error}"))?;
    let mode = if replace {
        alice_memory::ImportMode::Replace
    } else {
        alice_memory::ImportMode::Merge
    };
    let report = db
        .import_json(&json, mode)
        .map_err(|error| format!("Импорт памяти отклонён: {error}"))?;
    let after_bytes = std::fs::metadata(&desktop.memory_path)
        .ok()
        .map(|metadata| metadata.len());
    let mode_name = if replace { "replace" } else { "merge" };
    desktop.event(
        "memory_imported",
        "memory",
        format!(
            "Импорт {mode_name}: настройки {}, записи {}, заметки {}, правила {}, история {}, статистика {}",
            report.settings,
            report.entries,
            report.notes,
            report.rules,
            report.task_history,
            report.stats
        ),
        if replace { "warn" } else { "info" },
    );
    Ok(MemoryImportState {
        mode: mode_name,
        settings: report.settings,
        entries: report.entries,
        notes: report.notes,
        corrections: report.corrections,
        rules: report.rules,
        task_history: report.task_history,
        stats: report.stats,
        before_bytes,
        after_bytes,
        backup_path: backup.display().to_string(),
    })
}

#[tauri::command]
fn memory_prune(state: State<'_, Arc<Desktop>>, days: u32) -> Result<MemoryPruneState, String> {
    if !(1..=3650).contains(&days) {
        return Err("Срок хранения должен быть от 1 до 3650 дней".to_string());
    }
    let desktop = state.inner();
    let before_bytes = std::fs::metadata(&desktop.memory_path)
        .ok()
        .map(|metadata| metadata.len());
    let db = alice_memory::MemoryDb::open(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    // Без резервной копии разрушительную очистку не начинаем.
    let backup = db
        .backup_now()
        .map_err(|error| format!("Не удалось создать резервную копию: {error}"))?;
    let cutoff_ms = alice_memory::now_millis() - i64::from(days) * 24 * 60 * 60 * 1000;
    let report = db
        .prune_older_than(cutoff_ms)
        .map_err(|error| format!("Не удалось очистить память: {error}"))?;
    let after_bytes = std::fs::metadata(&desktop.memory_path)
        .ok()
        .map(|metadata| metadata.len());
    desktop.event(
        "memory_pruned",
        "memory",
        format!(
            "Очистка старше {days} дн.: задачи {}, инструменты {}, статистика {}, история {}",
            report.task_history, report.tool_results, report.statistics, report.entry_history
        ),
        "warn",
    );
    Ok(MemoryPruneState {
        cutoff_ms,
        task_history: report.task_history,
        tool_results: report.tool_results,
        statistics: report.statistics,
        entry_history: report.entry_history,
        before_bytes,
        after_bytes,
        backup_path: backup.display().to_string(),
    })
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
