//! Ядро оболочки Command Center без привязки к UI (этап 13, ADR-0023).
//!
//! Здесь живёт всё, что раньше было в Tauri-командах: состояние `Desktop`,
//! снимки (система, телеметрия, память, Sentinel, обучение), голос, медиа и
//! погода. Tauri-оболочка и Electron вызывают один и тот же `dispatch`, поэтому
//! расхождение поведения исключено по построению.
//!
//! Крейт не зависит от Tauri и Electron: это обычная Rust-библиотека. Процесс
//! ядра (`ixi-core-daemon`) и Electron-оболочка общаются по JSON-RPC.

// Тесты проверяют поведение и паникуют намеренно: `unwrap` в тесте — это
// утверждение «здесь ошибки быть не может», а не обработка сбоя.
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ixi_fault::health::HealthVerdict;
use serde::Serialize;

mod components;
mod confirm;
mod dispatch;
mod errors;
mod feed;
mod install;
mod macros;
mod onboarding;
mod reading;
mod scheduler;
mod updates;

pub use components::{
    components_report, models_update, ComponentModel, ComponentOrphan, ComponentsReport,
    ModelUpdate, ModelUpdatesReport,
};
pub use confirm::{ConfirmationAnswer, Confirmations, PendingConfirmation};
pub use dispatch::{dispatch, COMMANDS};
pub use errors::{
    error_apply, error_confirm, error_fix, error_help, errors_recent, ApplyOutcome, ConfirmOutcome,
    ErrorHelp, FixProposal, HelpHit, RequestError,
};
pub use feed::{knowledge_feed, FeedPage, FeedReport};
pub use install::DownloadView;
pub use onboarding::{
    onboarding, onboarding_models, onboarding_profile, OnboardingResult, OnboardingState,
};
pub use reading::{reading_state, set_reading, ReadingState};
pub use updates::{UpdateCheck, UpdateInstall};

use ixi_platform::{Platform, SpeechRequest, SpeechService, VoiceReference};
use ixi_telemetry::{Metrics, Sampler};

/// Транскрипт референса по умолчанию (ICL-режим клонирования). Референс и
/// его текст совпадают, иначе клон перенимает чужую интонацию.
const DEFAULT_CLONE_TEXT: &str = "Привет. Меня зовут Икси. Я говорю спокойно, мягко и тепло. \
Это моя запись для настройки голоса. Сегодня хороший день, и я рада помочь. Когда я говорю, \
я делаю небольшие паузы и мягко заканчиваю фразы.";
/// По умолчанию используется ICL (тембр и манера речи), а не только x-vector.
const DEFAULT_CLONE_X_VECTOR: bool = false;

/// Сколько событий держит кольцевой буфер оболочки.
const EVENT_CAPACITY: usize = 256;
/// Сколько ждём ответа пользователя на запрос подтверждения.
///
/// Граница обязательна: без неё запрос висит вечно, и пользователь не
/// понимает, что IXI ждёт. Не ответил за это время — действие не
/// выполняется.
const CONFIRM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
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
    /// Состояние лизы VRAM языковой модели: `cold`, `warming` или `loaded`.
    vram_state: &'static str,
    /// Сколько VRAM записано за моделью, МиБ.
    vram_mb: Option<u64>,
}

/// Держатель VRAM в снимке `system_state`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LeaseState {
    /// Имя компонента: `llm:<id>`, `tts:qwen3`.
    owner: String,
    /// `background`, `voice` или `interactive`.
    priority: &'static str,
    /// `cold`, `warming` или `loaded`.
    state: &'static str,
    /// Сколько VRAM записано, МиБ.
    mib: u64,
}

/// Журнал VRAM целиком: ёмкость карты, чужие процессы и лизи IXI.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VramState {
    capacity_mib: u64,
    external_mib: u64,
    reserved_mib: u64,
    available_mib: u64,
    holders: Vec<LeaseState>,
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
    /// Языковой режим: `auto`, `ru` или `en`.
    language: Option<String>,
    /// Пик VRAM последнего синтеза, МБ.
    vram_mb: Option<f64>,
    /// Время синтеза последнего ответа, мс.
    latency_ms: Option<f64>,
    /// Real-time factor последнего синтеза.
    rtf: Option<f64>,
    /// Последний ответ взят из кэша, а не синтезирован заново.
    cached: bool,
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

/// Одно решение по разрешению из журнала ToolBridge.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PermissionDecisionState {
    action: String,
    risk: String,
    decision: String,
    reason: Option<String>,
    source: String,
    /// Происхождение инструкции: `trusted`, `untrusted`, `user_confirmed`.
    ///
    /// Интерфейс показывает это явно: пользователь должен видеть, что
    /// действие выросло из содержимого страницы, а не из его просьбы.
    provenance: String,
    at_ms: i64,
}

/// Ожидающий запрос подтверждения: что человек должен решить.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingConfirmationState {
    id: u64,
    action: String,
    risk: String,
    /// Происхождение инструкции: `trusted` или `untrusted`.
    provenance: String,
    description: String,
    reason: String,
    at_ms: i64,
}

/// Сводка журнала срабатываний защитного контура.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GuardMetricsState {
    total: u64,
    confirmed: u64,
    false_positive: u64,
    pending: u64,
    false_positive_rate: f64,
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

impl From<ixi_memory::MemoryEntry> for MemoryEntryState {
    fn from(entry: ixi_memory::MemoryEntry) -> Self {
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
    /// Журнал VRAM: без него интерфейс не видит, кто держит память.
    vram: VramState,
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
    /// Цепочка журнала: по ней интерфейс оценивает ответ и открывает историю
    /// просьбы. Без неё отзыв было бы не к чему привязать.
    chain_id: String,
    /// Страницы, на которые ответ опирается: интерфейс показывает их
    /// отдельными элементами нити, а не ищет адрес в тексте.
    sources: Vec<ixi_ai::tools::Source>,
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
    language: String,
    volume: f32,
    auto_speak: bool,
    /// Qwen3-TTS реально установлен (Base-модель + CUDA-окружение)?
    qwen_available: bool,
    /// Текущая модель.
    model: Option<String>,
    /// Путь к записи-референсу.
    clone_reference: String,
    /// Транскрипт референса (ICL).
    clone_text: String,
    /// Клон использует только x-vector (тембр без манеры речи)?
    clone_x_vector: bool,
    /// Файл референса существует?
    clone_reference_present: bool,
    /// Профиль ресурсов (Eco/Balanced/Performance/Adaptive).
    resource_profile: String,
    /// Результат последнего гейта управления ресурсами для TTS.
    last_resource_gate: Option<String>,
}

fn voice_settings_snapshot(desktop: &Desktop) -> VoiceSettings {
    let settings = read_ui_settings();
    let qwen_available = ixi_platform::neural_voice_available();
    let reference = settings.voice_clone_reference.trim();
    let clone_reference_present =
        !reference.is_empty() && std::path::Path::new(reference).is_file();
    let resource_profile = desktop
        .resources
        .lock()
        .map(|resources| profile_name(resources.profile()).to_string())
        .unwrap_or_else(|_| "balanced".to_string());
    let last_resource_gate = desktop
        .last_resource_gate
        .lock()
        .ok()
        .and_then(|gate| gate.clone());
    VoiceSettings {
        language: settings.voice_language,
        volume: settings.voice_volume,
        auto_speak: settings.voice_enabled,
        qwen_available,
        model: qwen_available.then(|| qwen_tts_model_label().to_string()),
        clone_reference: settings.voice_clone_reference,
        clone_text: settings.voice_clone_text,
        clone_x_vector: settings.voice_clone_x_vector,
        clone_reference_present,
        resource_profile,
        last_resource_gate,
    }
}

fn voice_settings(desktop: &Arc<Desktop>) -> VoiceSettings {
    voice_settings_snapshot(desktop)
}

/// Остановить текущий синтез и воспроизведение.
///
/// Qwen нельзя прервать внутри CUDA, поэтому его воркер убивается: следующий
/// синтез лениво загрузит модель. Silero останавливает свой адаптер; WAV в
/// WebView останавливает интерфейс отдельно.
fn stop_speech(desktop: &Arc<Desktop>) -> Result<(), String> {
    // Через обёртку: `stop` останавливает воркер **и** возвращает лизу VRAM.
    // Голый воркер вернул бы только процесс, а память осталась бы записанной
    // за мёртвым движком.
    if let Some(tts) = &desktop.tts {
        let _ = tts.stop();
    }
    if let Some(engines) = &desktop.speech {
        let _ = engines.primary.stop();
        let _ = engines.fallback.stop();
    }
    Ok(())
}

/// Подогреть нейроголос в фоне: модель займёт VRAM, но первый ответ
/// перестанет ждать холодную загрузку (8–28 с).
///
/// Возвращает `true`, если загрузка действительно запущена. Если движок
/// недоступен, это честный отказ, а не «прогрето» на пустом месте.
fn warm_voice(desktop: &Arc<Desktop>) -> Result<bool, String> {
    if let Some(qwen) = &desktop.qwen {
        if qwen.is_loaded() {
            return Ok(false);
        }
        // Лиза — до предзагрузки: модель займёт VRAM сразу, а не «когда-то
        // потом, при первом синтезе».
        if let Some(tts) = &desktop.tts {
            tts.reserve()
                .map_err(|error| format!("Предзагрузка голоса отклонена: {error}"))?;
        }
        qwen.warm_in_background();
        return Ok(true);
    }
    Err("Нейроголос недоступен: Qwen3-TTS не установлен".to_string())
}

/// Состояние потокового распознавания одной реплики.
///
/// Живёт между вызовами `voice_stream`: звук приходит кусками, и гипотеза
/// должна накапливаться, а не начинаться заново. Сбрасывается по `reset` или
/// по завершении реплики (`final`).
struct VoiceStream {
    /// Решение «гипотеза созрела».
    early: ixi_voice::EarlyStart,
    /// Итоговые куски, которые движок отдал сам (Vosk режет по паузам).
    parts: Vec<String>,
    /// Последняя частичная гипотеза.
    partial: String,
    /// Сколько отсчётов уже прошло через движок (16 кГц → 16 отсчётов в мс).
    samples: u64,
}

impl VoiceStream {
    fn new() -> Self {
        Self {
            early: ixi_voice::EarlyStart::new(ixi_voice::EarlyStartConfig::default()),
            parts: Vec::new(),
            partial: String::new(),
            samples: 0,
        }
    }

    /// Забрать события движка.
    fn absorb(&mut self, events: Vec<ixi_voice::AsrEvent>) {
        for event in events {
            match event {
                ixi_voice::AsrEvent::Partial(text) => {
                    self.partial = text.trim().to_string();
                }
                ixi_voice::AsrEvent::Final(text) => {
                    let text = text.trim();
                    if !text.is_empty() {
                        self.parts.push(text.to_string());
                    }
                }
            }
        }
    }

    /// Сколько звука прошло через движок.
    fn elapsed(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.samples / 16)
    }

    /// Итоговый текст реплики.
    fn text(&self) -> String {
        self.parts.join(" ").trim().to_string()
    }
}

/// Ответ потокового распознавания на один кусок звука.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct VoiceStreamState {
    /// Текущая частичная гипотеза.
    partial: String,
    /// Сколько в ней слов.
    words: usize,
    /// Сколько звука прошло через распознавание, мс.
    elapsed_ms: u64,
    /// Гипотеза созрела (по устойчивости или по дедлайну).
    ready: bool,
    /// Гипотеза перестала меняться — по ней можно отвечать.
    settled: bool,
    /// Готовый ответ без модели, если правило матчера совпало. `None` —
    /// отвечать пока нечем, нужно ждать итог или модель.
    early_answer: Option<String>,
    /// Итоговый текст реплики. Только при `final`.
    text: Option<String>,
    /// Итог совпал с гипотезой, по которой стартовали. `false` — ответ по
    /// раннему старту был не на тот вопрос.
    agrees_with_ready: bool,
}

/// Подать звук в потоковое распознавание.
///
/// Один вызов — один кусок (≈250 мс). Первый кусок открывает реплику,
/// `final` её закрывает. Команда с опросом, а не события: интерфейсу нужен
/// ответ на отправленный кусок, и запрос-ответ здесь проще любого канала.
///
/// # Почему ранний ответ только без инструментов
///
/// Гипотеза может ещё измениться. Ответ по ней безопасен, только если он
/// ничего не делает с машиной: правило матчера без инструмента (часы, дата)
/// отвечает текстом, а текст можно и переспросить. Действие выполняется
/// только по итоговому тексту — там уже видно всю фразу.
fn voice_stream(
    desktop: &Arc<Desktop>,
    pcm_base64: String,
    final_flag: bool,
    reset: bool,
) -> Result<VoiceStreamState, String> {
    if !desktop.asr_available {
        return Err(
            "Распознавание речи недоступно: Vosk или модель не найдены. \
             Потоковый ввод без входной стороны невозможен."
                .to_string(),
        );
    }
    let samples = decode_pcm16(&pcm_base64)?;
    if samples.is_empty() && !final_flag && !reset {
        return Err("Поток не принимает пустой аудиоблок".to_string());
    }
    if samples.len() > 16_000 * 10 {
        return Err("Один блок voice_stream не должен превышать 10 секунд".to_string());
    }
    let config = ixi_voice::VoskConfig::discover()
        .map_err(|error| format!("Распознавание речи недоступно: {error}"))?;

    let mut guard = desktop
        .asr
        .lock()
        .map_err(|_| "состояние распознавателя заблокировано".to_string())?;
    if guard.is_none() {
        *guard = Some(start_asr(&config)?);
    }
    let engine = guard
        .as_mut()
        .ok_or_else(|| "распознаватель недоступен".to_string())?;

    let mut state = desktop
        .voice_stream
        .lock()
        .map_err(|_| "состояние потока заблокировано".to_string())?;
    if reset || state.is_none() {
        *state = Some(VoiceStream::new());
    }

    use ixi_voice::SpeechEngine as _;
    // Кормим кадрами по 100 мс, как и разовый разбор: воркер отдаёт гипотезы
    // по мере поступления, а не одним куском в конце.
    let outcome = (|| -> Result<VoiceStreamState, String> {
        let stream = state
            .as_mut()
            .ok_or_else(|| "состояние потока недоступно".to_string())?;
        for frame in samples.chunks(1_600) {
            let events = engine
                .feed(frame)
                .map_err(|error| format!("Ошибка распознавания: {error}"))?;
            stream.absorb(events);
        }
        stream.samples = stream
            .samples
            .saturating_add(u64::try_from(samples.len()).unwrap_or(u64::MAX));
        if final_flag {
            let events = engine
                .reset()
                .map_err(|error| format!("Ошибка завершения распознавания: {error}"))?;
            stream.absorb(events);
        }

        let elapsed = stream.elapsed();
        let words = ixi_voice::streaming::word_count(&stream.partial);
        let ready = stream.early.observe(&stream.partial, elapsed);
        // Отвечаем только по созревшей гипотезе и только текстом: см. «Почему
        // ранний ответ только без инструментов».
        let early_answer = ready
            .as_ref()
            .filter(|ready| ready.answerable())
            .and_then(|ready| ixi_runtime::fastpath::spoken_answer(&ready.hypothesis));
        let text = final_flag.then(|| stream.text());
        let agrees_with_ready = text
            .as_deref()
            .map_or(true, |text| stream.early.agrees_with_ready(text));
        Ok(VoiceStreamState {
            partial: stream.partial.clone(),
            words,
            elapsed_ms: elapsed.as_millis() as u64,
            ready: ready.is_some(),
            settled: ready.as_ref().is_some_and(|ready| ready.settled),
            early_answer,
            text,
            agrees_with_ready,
        })
    })();
    // Реплика закрыта или распознаватель умер: следующая начнётся с чистого
    // состояния, даже если интерфейс забудет прислать `reset`.
    if final_flag {
        *state = None;
    }
    match outcome {
        Ok(state) => Ok(state),
        Err(error) => {
            // Распознаватель умер — снимаем вместе с потоком, чтобы следующий
            // вызов поднял новый.
            *guard = None;
            *state = None;
            Err(error)
        }
    }
}

/// Раскодировать PCM16 в base64.
fn decode_pcm16(pcm_base64: &str) -> Result<Vec<i16>, String> {
    let pcm = BASE64
        .decode(pcm_base64.as_bytes())
        .map_err(|error| format!("Звук не декодирован из base64: {error}"))?;
    if pcm.len() % 2 != 0 {
        return Err("Ожидался PCM16: нечётное число байт".to_string());
    }
    Ok(pcm
        .chunks_exact(2)
        .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
        .collect())
}

/// Результат распознавания реплики пользователя (вход голосового диалога).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Transcription {
    /// Распознанный текст. Пустая строка — речи не было, а не «тишина вместо ответа».
    text: String,
    /// Движок и модель, которые реально распознали.
    engine: String,
    /// Сколько длился разбор, мс.
    duration_ms: u64,
    /// Длительность присланного звука, мс.
    audio_ms: u64,
}

/// Распознать PCM16 моно 16 кГц (вход голосового диалога).
///
/// Vosk-воркер живёт один разговор: `finish` закрывает stdin, поэтому на
/// каждую реплику поднимается новый процесс. Модель при этом остаётся в кэше
/// ОС, поэтому повторные запуски заметно быстрее первого.
fn transcribe_audio(desktop: &Arc<Desktop>, pcm_base64: String) -> Result<Transcription, String> {
    if !desktop.asr_available {
        return Err(
            "Распознавание речи недоступно: Vosk или модель не найдены. \
             Голосовой диалог без входной стороны невозможен."
                .to_string(),
        );
    }
    let samples = decode_pcm16(&pcm_base64)?;
    if samples.is_empty() {
        return Err("Пустой звук: нечего распознавать".to_string());
    }
    let audio_ms = (samples.len() as u64) * 1000 / 16_000;

    let config = ixi_voice::VoskConfig::discover()
        .map_err(|error| format!("Распознавание речи недоступно: {error}"))?;
    let engine_name = format!("vosk:{}", config.model_name());

    // Резидентный распознаватель: процесс Vosk живёт между репликами, а не
    // поднимается на каждую (большая модель грузилась бы по 90 с на фразу).
    let mut guard = desktop
        .asr
        .lock()
        .map_err(|_| "состояние распознавателя заблокировано".to_string())?;
    if guard.is_none() {
        *guard = Some(start_asr(&config)?);
    }
    let engine = guard
        .as_mut()
        .ok_or_else(|| "распознаватель недоступен".to_string())?;

    let started = Instant::now();
    let mut parts: Vec<String> = Vec::new();
    use ixi_voice::SpeechEngine as _;

    // Кормим кадрами по 100 мс: так воркер отдаёт частичные результаты и
    // успевает разгрузить stdout, пока мы пишем следующий кадр.
    let feed_outcome = (|| -> Result<(), String> {
        for frame in samples.chunks(1_600) {
            let events = engine
                .feed(frame)
                .map_err(|error| format!("Ошибка распознавания: {error}"))?;
            for event in events {
                if let ixi_voice::AsrEvent::Final(text) = event {
                    let text = text.trim();
                    if !text.is_empty() {
                        parts.push(text.to_string());
                    }
                }
            }
        }
        // Маркер конца реплики: финализируем, но процесс оставляем живым.
        let events = engine
            .reset()
            .map_err(|error| format!("Ошибка завершения распознавания: {error}"))?;
        for event in events {
            if let ixi_voice::AsrEvent::Final(text) = event {
                let text = text.trim();
                if !text.is_empty() {
                    parts.push(text.to_string());
                }
            }
        }
        Ok(())
    })();

    if let Err(error) = feed_outcome {
        // Распознаватель умер — снимаем, чтобы следующий вызов поднял новый.
        *guard = None;
        return Err(error);
    }

    Ok(Transcription {
        text: parts.join(" ").trim().to_string(),
        engine: engine_name,
        duration_ms: started.elapsed().as_millis() as u64,
        audio_ms,
    })
}

/// Создать распознаватель с честным откатом на маленькую модель, если большая
/// не поднялась (мало памяти / повреждённый каталог).
fn start_asr(config: &ixi_voice::VoskConfig) -> Result<ixi_voice::VoskEngine, String> {
    match ixi_voice::VoskEngine::start(config) {
        Ok(engine) => Ok(engine),
        Err(error) => {
            let small = config
                .model_dir
                .parent()
                .map(|root| root.join("vosk-model-small-ru-0.22"))
                .filter(|dir| dir.is_dir() && *dir != config.model_dir);
            match small {
                Some(dir) => {
                    let mut fallback = config.clone();
                    fallback.model_dir = dir;
                    ixi_voice::VoskEngine::start(&fallback)
                        .map_err(|_| format!("Vosk не запустился: {error}"))
                }
                None => Err(format!("Vosk не запустился: {error}")),
            }
        }
    }
}

fn set_voice_setting(
    desktop: &Arc<Desktop>,
    key: String,
    value: String,
) -> Result<VoiceSettings, String> {
    write_voice_setting(&key, &value)?;
    Ok(voice_settings_snapshot(desktop))
}

// ---------------------------------------------------------------------------
// Состояние оболочки
// ---------------------------------------------------------------------------

/// Настройки, которые пользователь уже менял в текущем интерфейсе.
/// Читаем тот же файл, а не заводим второй источник истины.
#[derive(Debug, Clone)]
struct UiSettings {
    profile: String,
    voice_enabled: bool,
    /// Темп и тон Silero больше не используются: они остаются только как
    /// границы разбиения фраз для выбранного голоса.
    voice_speed: u16,
    voice_pitch: i16,
    voice_volume: f32,
    /// `auto`, `ru` или `en`.
    voice_language: String,
    /// Путь к записи-референсу клонирования.
    voice_clone_reference: String,
    /// Транскрипт референса (ICL). Пусто — только тембр (x-vector).
    voice_clone_text: String,
    /// Использовать только эмбеддинг говорящего.
    voice_clone_x_vector: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            profile: "Balanced".to_string(),
            voice_enabled: true,
            voice_speed: 95,
            voice_pitch: -5,
            voice_volume: 1.0,
            voice_language: "auto".to_string(),
            voice_clone_reference: default_clone_reference(),
            voice_clone_text: DEFAULT_CLONE_TEXT.to_string(),
            voice_clone_x_vector: DEFAULT_CLONE_X_VECTOR,
        }
    }
}

/// Реальные движки синтеза из `ixi-platform`: Silero → WinRT/SAPI.
/// Второго TTS-контура нет.
struct SpeechEngines {
    primary: Arc<dyn SpeechService>,
    fallback: Arc<dyn SpeechService>,
}

/// Снимок Qwen для панели состояния; на Linux движка нет.
#[derive(Default)]
struct QwenStatus {
    language: Option<String>,
    model: Option<String>,
    vram_mb: Option<f64>,
    latency_ms: Option<f64>,
    rtf: Option<f64>,
    cached: bool,
    error: Option<String>,
}

fn qwen_tts_model_label() -> &'static str {
    ixi_platform::neural_voice_model()
}

/// Единственный голосовой движок — Qwen3-TTS с клонированным голосом.
/// Резервного TTS нет: если он недоступен, синтез возвращает явную ошибку.
/// Движок синтеза для вызовов: обёрнутый в учёт VRAM, а не голый воркер.
///
/// Лиза VRAM — часть контракта синтеза, а не отдельная проверка перед ним:
/// забыть её так же невозможно, как забыть освободить память вручную.
fn qwen_engine(desktop: &Desktop) -> Option<Arc<dyn SpeechService>> {
    desktop
        .tts
        .as_ref()
        .map(|tts| Arc::clone(tts) as Arc<dyn SpeechService>)
}

/// Референс клонирования для текущих настроек. Файл обязателен: без него
/// синтез не выполняется и не подменяется другим голосом.
fn clone_reference_for(settings: &UiSettings) -> Option<VoiceReference> {
    let audio = settings.voice_clone_reference.trim();
    if audio.is_empty() || !std::path::Path::new(audio).is_file() {
        return None;
    }
    let text = settings.voice_clone_text.trim();
    Some(VoiceReference {
        audio: audio.to_string(),
        text: (!text.is_empty()).then(|| text.to_string()),
        x_vector_only: settings.voice_clone_x_vector,
    })
}

fn qwen_status(desktop: &Desktop) -> Option<QwenStatus> {
    desktop.qwen.as_ref().map(|qwen| {
        let metrics = qwen.metrics();
        QwenStatus {
            language: metrics.language,
            model: metrics.model,
            vram_mb: metrics.vram_peak_mb,
            latency_ms: metrics.synth_ms,
            rtf: metrics.rtf,
            cached: metrics.cached,
            error: metrics.last_error,
        }
    })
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

/// Состояние оболочки: единый экземпляр на процесс.
pub struct Desktop {
    started: Instant,
    version: String,
    settings: UiSettings,
    sampler: Mutex<Sampler>,
    events: Mutex<EventLog>,
    runtime: Mutex<Option<ixi_runtime::Runtime>>,
    runtime_error: Mutex<Option<String>>,
    /// Область отмены текущего запроса модели: оболочка держит её у себя и
    /// может прервать генерацию, не дожидаясь конца ответа. `None` — запроса
    /// нет. Область одна: запросы диалога не идут параллельно.
    active_cancel: Mutex<Option<ixi_core::cancel::CancelScope>>,
    /// Резидентный распознаватель Vosk: живёт между репликами диалога.
    asr: Mutex<Option<ixi_voice::VoskEngine>>,
    /// Состояние потоковой реплики: гипотеза, её зрелость, итоговые куски.
    voice_stream: Mutex<Option<VoiceStream>>,
    tasks: ixi_tasks::TaskManager,
    memory_path: PathBuf,
    platform_ok: bool,
    platform: Option<ixi_platform::Platform>,
    speech: Option<SpeechEngines>,
    /// Qwen3-TTS, если модель и CUDA-окружение найдены. Тот же экземпляр
    /// используется как единственный голосовой движок, поэтому метрики
    /// доступны панели.
    qwen: Option<Arc<dyn ixi_platform::NeuralVoice>>,
    /// Тот же движок, но с записью в журнале VRAM (Фаза 2).
    ///
    /// `qwen` — сам воркер (предзагрузка, метрики), `tts` — он же в обёртке,
    /// которая берёт лизу до загрузки модели и убивает воркер при вытеснении.
    /// Две ссылки на один движок намеренно: учёт памяти не должен протекать в
    /// метрики, а метрики — в учёт.
    tts: Option<Arc<ixi_voice::MeteredSpeech>>,
    /// Единый диспетчер ресурсов (профиль, тяжёлые задачи, бюджеты).
    resources: Mutex<ixi_resources::ResourceManager>,
    /// Результат последнего гейта ресурсов для TTS.
    last_resource_gate: Mutex<Option<String>>,
    metrics: ixi_resources::MetricsLedger,
    asr_available: bool,
    uia_available: bool,
    ocr_available: bool,
    /// Движок Sentinel (история + корреляция + integrity). `None`, если не
    /// удалось открыть хранилище — Sentinel тогда просто неактивен.
    sentinel: Mutex<Option<ixi_events::SentinelEngine>>,
    /// Защитный контур: журнал исходов срабатываний (метрика ложных).
    guard: Mutex<ixi_events::Guard>,
    /// Очередь подтверждений: ядро просит, интерфейс отвечает (Фаза 0).
    confirmations: Arc<Confirmations>,
    /// Снимок машины с коротким сроком жизни.
    ///
    /// Видеокарта определяется запуском `nvidia-smi` — это десятки
    /// миллисекунд и лишний процесс. Машина меняется медленно, поэтому
    /// снимок переиспользуется минуту: и мастер, и панель состояния видят
    /// одно и то же. Снимается лениво, чтобы не тормозить запуск.
    snapshot: Mutex<Option<MachineSnapshot>>,
    clipboard_watcher_started: std::sync::atomic::AtomicBool,
    schedule_worker_started: std::sync::atomic::AtomicBool,
}

/// Снимок машины вместе с временем, когда он снят.
struct MachineSnapshot {
    taken: Instant,
    value: ixi_resources::SystemSnapshot,
}

/// Сколько живёт снимок машины.
const SNAPSHOT_TTL: std::time::Duration = std::time::Duration::from_secs(60);

impl Desktop {
    /// Записать событие в Sentinel-историю (best-effort). Обнаруженные
    /// сценарии засчитываются как детекции защитного контура: оператор потом
    /// классифицирует их как ложные или подтверждённые.
    fn record_sentinel_event(&self, event: &ixi_events::Event) {
        if let Ok(mut sentinel) = self.sentinel.lock() {
            if let Some(engine) = sentinel.as_mut() {
                if let Ok(findings) = engine.ingest(event) {
                    if !findings.is_empty() {
                        let mut guard = self.guard.lock().unwrap_or_else(|e| e.into_inner());
                        guard.record_detections(findings.len());
                    }
                }
            }
        }
    }

    fn new() -> Self {
        let settings = read_ui_settings();
        let memory_path = ixi_runtime::memory_path();
        let mut events = EventLog::new();
        events.push(
            "application_started",
            "desktop",
            "Command Center запущен".to_string(),
            "info",
        );

        let mut platform = Platform::current().ok();
        if let Some(platform) = platform.as_mut() {
            platform.register_system_handlers();
        }
        let platform_ok = platform.is_some();
        // Qwen выбирается только при явно доступных файлах модели и
        // Python-окружении; CUDA проверяется первым синтезом, а не при старте.
        // Другого голосового движка нет: резервный Silero не подставляется.
        let qwen = ixi_platform::open_neural_voice();
        // Учёт VRAM вокруг того же движка: лиза берётся до загрузки модели, а
        // вытеснение останавливает воркер. Без этого «свободно» считалось по
        // драйверу, и загруженный синтез не был записан нигде.
        let tts: Option<Arc<ixi_voice::MeteredSpeech>> = qwen.as_ref().map(|qwen| {
            Arc::new(ixi_voice::MeteredSpeech::new(
                qwen.as_speech(),
                "tts:qwen3",
                ixi_resources::ComponentBudget::tts().vram_bytes,
            ))
        });
        // Предзагрузка модели Qwen3-TTS в фоне (этап 6): убирает ~28 с
        // холодной загрузки с критического пути первого синтеза. Включается
        // переменной IXI_QWEN3_PRELOAD=1; по умолчанию выключена, чтобы не
        // увеличивать время запуска всей системы.
        if let Some(qwen) = &qwen {
            if std::env::var("IXI_QWEN3_PRELOAD")
                .map(|v| v == "1")
                .unwrap_or(false)
            {
                // Лиза — до предзагрузки: иначе модель займёт VRAM, о которой
                // журнал не знает.
                if let Some(tts) = &tts {
                    let _ = tts.reserve();
                }
                qwen.warm_in_background();
            }
        }
        // Базовый контракт платформы (Silero → WinRT/SAPI) остаётся для
        // остановки и истории, но в синтезе голоса не используется.
        let speech = platform.as_ref().map(|platform| {
            let (primary, fallback) = platform.speech_owned();
            SpeechEngines { primary, fallback }
        });
        let asr_available = ixi_voice::VoskConfig::discover().is_ok();
        let uia_available = platform_ok && cfg!(windows);
        let ocr_available = platform_ok && cfg!(windows);
        let resource_profile = profile_for(&settings.profile);

        let desktop = Self {
            started: Instant::now(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            settings,
            sampler: Mutex::new(Sampler::start(memory_path.clone())),
            events: Mutex::new(events),
            runtime: Mutex::new(None),
            runtime_error: Mutex::new(None),
            active_cancel: Mutex::new(None),
            tasks: ixi_tasks::TaskManager::new(),
            memory_path,
            platform_ok,
            platform,
            speech,
            qwen,
            tts,
            resources: Mutex::new(ixi_resources::ResourceManager::with_profile(
                resource_profile,
            )),
            last_resource_gate: Mutex::new(None),
            metrics: ixi_resources::MetricsLedger::new(),
            asr_available,
            uia_available,
            ocr_available,
            asr: Mutex::new(None),
            voice_stream: Mutex::new(None),
            sentinel: Mutex::new(open_sentinel()),
            guard: Mutex::new(ixi_events::Guard::new()),
            confirmations: Arc::new(Confirmations::new()),
            snapshot: Mutex::new(None),
            clipboard_watcher_started: std::sync::atomic::AtomicBool::new(false),
            schedule_worker_started: std::sync::atomic::AtomicBool::new(false),
        };
        desktop.report_startup_integrity();
        desktop
            .metrics
            .record(ixi_resources::MeasurePointKind::Startup);
        desktop
    }

    /// Опубликовать стартовое событие integrity-проверки (если есть нарушения).
    fn report_startup_integrity(&self) {
        let violations = self.sentinel.lock().ok().and_then(|sentinel| {
            sentinel
                .as_ref()
                .map(|engine| engine.integrity_violations())
        });
        if let Some(violations) = violations {
            if !violations.is_empty() {
                let payload = serde_json::json!({
                    "violations": violations.iter().map(|v| v.describe()).collect::<Vec<_>>(),
                })
                .to_string();
                self.record_sentinel_event(&ixi_events::Event {
                    id: 0,
                    kind: ixi_events::EventKind::ConfigurationChanged,
                    timestamp_ms: now_ms(),
                    source: "sentinel".to_string(),
                    schema_version: ixi_events::EVENT_SCHEMA_VERSION,
                    task_id: None,
                    payload: Some(payload),
                });
            }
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

/// Мебибайт: журнал считает байтами, интерфейс — МиБ.
const MIB: u64 = 1024 * 1024;

/// Снимок журнала VRAM для `system_state`.
///
/// Единицы — МиБ, а не байты: интерфейсу незачем видеть восемь цифр, а
/// округление до мебибайта меньше погрешности самих оценок VRAM.
fn journal_state(snapshot: &ixi_resources::VramSnapshot) -> VramState {
    VramState {
        capacity_mib: snapshot.capacity / MIB,
        external_mib: snapshot.external_used / MIB,
        reserved_mib: snapshot.reserved / MIB,
        available_mib: snapshot.available / MIB,
        holders: snapshot
            .holders
            .iter()
            .map(|holder| LeaseState {
                owner: holder.owner.clone(),
                priority: holder.priority.as_str(),
                state: holder.state.as_str(),
                mib: holder.vram_bytes / MIB,
            })
            .collect(),
    }
}

/// Держатель языковой модели: загруженный важнее прогревающегося.
///
/// Один слот модели означает одного держателя, но журнал этого не гарантирует
/// (прежняя лиза может быть ещё не снята при остановке процесса). Выбирается
/// самое позднее состояние — то же правило, что у `VramArbiter::state`.
fn language_model(
    snapshot: &ixi_resources::VramSnapshot,
) -> Option<&ixi_resources::HolderSnapshot> {
    snapshot
        .holders
        .iter()
        .filter(|holder| ixi_ai::llm_model_id(&holder.owner).is_some())
        .max_by_key(|holder| match holder.state {
            ixi_resources::ComponentState::Loaded => 2,
            ixi_resources::ComponentState::Warming => 1,
            ixi_resources::ComponentState::Cold => 0,
        })
}

fn system_state(desktop: &Arc<Desktop>) -> SystemState {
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

    // Журнал VRAM читается напрямую у арбитра, а не у runtime: runtime держит
    // мьютекс модели на всё время ответа, и снимок состояния ждал бы конца
    // генерации. Журнал — единственный источник, который отвечает сразу и
    // знает и про модель, и про синтез речи.
    let journal = ixi_resources::arbiter::shared().snapshot();
    let llm = language_model(&journal);
    let vram = journal_state(&journal);
    let llm_model = llm.and_then(|holder| ixi_ai::llm_model_id(&holder.owner));
    let llm_vram_state = llm.map(|holder| holder.state.as_str()).unwrap_or("cold");

    let ai = AiState {
        status: match core_status {
            "ready" | "degraded" => "ready",
            "failed" => "failed",
            _ => "initializing",
        },
        provider: Some("llama.cpp (локальный)".to_string()),
        model: llm_model.map(str::to_string),
        mode: "local",
        note: Some(match (llm, llm_vram_state) {
            (Some(holder), "loaded") => format!(
                "Модель загружена и держит {} МиБ VRAM.",
                holder.vram_bytes / MIB
            ),
            (Some(holder), _) => format!(
                "Модель загружается: лиза {} МиБ выдана, ответа ещё нет.",
                holder.vram_bytes / MIB
            ),
            _ => "Модель запускается при первом запросе".to_string(),
        }),
        vram_state: llm_vram_state,
        vram_mb: llm.map(|holder| holder.vram_bytes / MIB),
    };

    let qwen = qwen_status(desktop);
    let qwen_ready = qwen.is_some();
    let reference_present = clone_reference_for(&settings).is_some();
    let voice = VoiceState {
        tts: if qwen_ready { "ready" } else { "unavailable" },
        asr: if desktop.asr_available {
            "ready"
        } else {
            "unavailable"
        },
        speaker: Some(if qwen_ready {
            qwen.as_ref()
                .and_then(|status| status.model.clone())
                .unwrap_or_else(|| qwen_tts_model_label().to_string())
        } else {
            "клон не настроен".to_string()
        }),
        auto_speak: settings.voice_enabled,
        note: Some(match (&qwen, qwen_ready) {
            (Some(status), true) => match &status.error {
                Some(error) => format!(
                    "Qwen3-TTS Base: последний синтез не удался ({error}). \
                     Модель загрузится при повторе."
                ),
                None => format!(
                    "{} · клонированный голос · язык {}{}. \
                     Модель загружается лениво при первом синтезе.",
                    status
                        .model
                        .clone()
                        .unwrap_or_else(|| qwen_tts_model_label().to_string()),
                    settings.voice_language,
                    if reference_present {
                        ""
                    } else {
                        " · референс не найден: озвучка недоступна"
                    }
                ),
            },
            _ => "Qwen3-TTS Base не найден: озвучка недоступна, другого голоса нет.".to_string(),
        }),
        engine: "qwen3-tts".to_string(),
        model: qwen_ready.then(|| {
            qwen.as_ref()
                .and_then(|status| status.model.clone())
                .unwrap_or_else(|| qwen_tts_model_label().to_string())
        }),
        language: Some(
            qwen.as_ref()
                .and_then(|status| status.language.clone())
                .unwrap_or_else(|| settings.voice_language.clone()),
        ),
        vram_mb: qwen.as_ref().and_then(|status| status.vram_mb),
        latency_ms: qwen.as_ref().and_then(|status| status.latency_ms),
        rtf: qwen.as_ref().and_then(|status| status.rtf),
        cached: qwen.as_ref().map(|status| status.cached).unwrap_or(false),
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
            note: "Реестр источников и ручная индексация есть; планировщик и обучение не реализованы (этап 19)"
                .to_string(),
        },
        vram,
        captured_at: now_ms(),
    }
}

fn telemetry(desktop: &Arc<Desktop>) -> Option<TelemetryState> {
    let sampler = desktop.sampler.lock().ok()?;
    sampler.latest().map(to_telemetry)
}

// ---------------------------------------------------------------------------
// Состояние компонентов (health dashboard)
// ---------------------------------------------------------------------------

/// Действие «скачать компоненты ИИ»: то же, что ярлык «Загрузить компоненты
/// ИИ» в меню «Пуск», — скрипт из поставки.
const ACTION_INSTALL_AI: &str = "install_ai";
/// Действие «снять паузу после неудачных запусков модели».
const ACTION_RETRY_MODEL: &str = "retry_model";

/// Куда человеку смотреть, если компонентов ИИ нет на диске.
const FIX_INSTALL_AI: &str =
    "меню «Пуск» → IXI → «Загрузить компоненты ИИ» (около 4 ГБ, докачивается с места обрыва)";

/// Ответ на вопрос «что работает, что отвалилось, чего не хватает».
///
/// Отличается от [`SystemState`] не подробностями, а точкой зрения: там —
/// показания (модель, VRAM, задержка), здесь — вердикт по каждому компоненту и
/// что с ним делать. Без этого «Qwen3-TTS не найден» говорилось в четырёх
/// местах по-разному, и человек не понимал, почему молчит голос.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthState {
    /// Худший вердикт по всем компонентам.
    verdict: &'static str,
    /// Сколько компонентов в порядке.
    ok: usize,
    /// Сколько всего проверено.
    total: usize,
    components: Vec<ComponentHealth>,
}

/// Одна строка панели состояния.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ComponentHealth {
    id: &'static str,
    name: &'static str,
    verdict: &'static str,
    /// Что именно видно: модель, число записей, текст ошибки.
    detail: String,
    /// Что сделать руками. `None` — делать ничего не нужно.
    fix: Option<String>,
    /// Действие, которое ядро выполнит по кнопке ([`health_fix`]).
    action: Option<&'static str>,
}

impl ComponentHealth {
    fn new(id: &'static str, name: &'static str, verdict: HealthVerdict, detail: String) -> Self {
        Self {
            id,
            name,
            verdict: verdict.as_str(),
            detail,
            fix: None,
            action: None,
        }
    }

    fn with_fix(mut self, fix: &str) -> Self {
        self.fix = Some(fix.to_string());
        self
    }

    fn with_action(mut self, action: &'static str) -> Self {
        self.action = Some(action);
        self
    }
}

/// Собрать состояние компонентов.
///
/// Замок ядра берётся `try_lock`, а не `lock`: во время ответа он занят на всё
/// время генерации, и панель замирала бы ровно тогда, когда человек на неё
/// смотрит. Занятый замок — это не «неизвестно», а «ядро работает прямо
/// сейчас».
fn health(desktop: &Arc<Desktop>) -> HealthState {
    let slot = desktop.runtime.try_lock();
    let busy = matches!(
        slot.as_ref().err(),
        Some(std::sync::TryLockError::WouldBlock)
    );
    let runtime = match &slot {
        Ok(guard) => guard.as_ref(),
        Err(_) => None,
    };
    let runtime_error = desktop
        .runtime_error
        .lock()
        .ok()
        .and_then(|slot| slot.clone());

    let components = vec![
        core_health(runtime, busy, runtime_error.as_deref()),
        model_health(runtime, busy, runtime_error.as_deref()),
        asr_health(desktop),
        tts_health(desktop),
        memory_health(desktop),
    ];

    let verdict = ixi_fault::health::worst(
        components
            .iter()
            .filter_map(|component| parse_verdict(component.verdict)),
    );
    let ok = components
        .iter()
        .filter(|component| component.verdict == HealthVerdict::Healthy.as_str())
        .count();
    HealthState {
        verdict: verdict.as_str(),
        ok,
        total: components.len(),
        components,
    }
}

/// Вердикт обратно из имени: строки живут в одном месте (`as_str`), а не
/// дублируются по веткам сборки.
fn parse_verdict(name: &str) -> Option<HealthVerdict> {
    [
        HealthVerdict::Healthy,
        HealthVerdict::AliveButNotServing,
        HealthVerdict::Dead,
        HealthVerdict::Missing,
    ]
    .into_iter()
    .find(|verdict| verdict.as_str() == name)
}

fn core_health(
    runtime: Option<&ixi_runtime::Runtime>,
    busy: bool,
    error: Option<&str>,
) -> ComponentHealth {
    match (runtime, busy) {
        (Some(runtime), _) if runtime.is_degraded() => ComponentHealth::new(
            "core",
            "Ядро",
            HealthVerdict::AliveButNotServing,
            "Работает с ограничениями: часть возможностей недоступна".to_string(),
        ),
        (Some(_), _) => {
            ComponentHealth::new("core", "Ядро", HealthVerdict::Healthy, "Готово".to_string())
        }
        (None, true) => ComponentHealth::new(
            "core",
            "Ядро",
            HealthVerdict::Healthy,
            "Отвечает на запрос прямо сейчас".to_string(),
        ),
        (None, false) => match error {
            Some(error) => ComponentHealth::new(
                "core",
                "Ядро",
                HealthVerdict::Dead,
                format!("Не запустилось: {error}"),
            ),
            None => ComponentHealth::new(
                "core",
                "Ядро",
                HealthVerdict::AliveButNotServing,
                "Запускается".to_string(),
            ),
        },
    }
}

/// Модель диалога: есть ли что запускать, не падает ли запуск.
fn model_health(
    runtime: Option<&ixi_runtime::Runtime>,
    busy: bool,
    error: Option<&str>,
) -> ComponentHealth {
    // Ядро не поднялось — модель проверить нечем: честнее сказать об этом,
    // чем показывать «в порядке» по наличию файла.
    if runtime.is_none() && !busy {
        if let Some(error) = error {
            return ComponentHealth::new(
                "model",
                "Модель ИИ",
                HealthVerdict::Dead,
                format!("Ядро не запустилось: {error}"),
            );
        }
        return ComponentHealth::new(
            "model",
            "Модель ИИ",
            HealthVerdict::AliveButNotServing,
            "Ждёт запуска ядра".to_string(),
        );
    }

    match ixi_runtime::ai_readiness() {
        ixi_runtime::AiReadiness::NoEngine => ComponentHealth::new(
            "model",
            "Модель ИИ",
            HealthVerdict::Missing,
            "llama-server не найден: запускать модель нечем".to_string(),
        )
        .with_fix(FIX_INSTALL_AI)
        .with_action(ACTION_INSTALL_AI),
        ixi_runtime::AiReadiness::NoModel => ComponentHealth::new(
            "model",
            "Модель ИИ",
            HealthVerdict::Missing,
            "Модели нет на диске".to_string(),
        )
        .with_fix(FIX_INSTALL_AI)
        .with_action(ACTION_INSTALL_AI),
        ixi_runtime::AiReadiness::Ready { installed } => {
            let retry = runtime.and_then(ixi_runtime::Runtime::model_retry);
            match retry {
                Some(retry) => ComponentHealth::new(
                    "model",
                    "Модель ИИ",
                    HealthVerdict::Dead,
                    format!(
                        "Не поднимается: {} неудач подряд, следующая попытка через {} с",
                        retry.attempts,
                        retry.wait.as_secs().max(1)
                    ),
                )
                .with_fix("освободить видеопамять или повторить попытку")
                .with_action(ACTION_RETRY_MODEL),
                None if busy => ComponentHealth::new(
                    "model",
                    "Модель ИИ",
                    HealthVerdict::Healthy,
                    "Отвечает на запрос прямо сейчас".to_string(),
                ),
                None => ComponentHealth::new(
                    "model",
                    "Модель ИИ",
                    HealthVerdict::Healthy,
                    format!("Установлено моделей: {installed}; поднимется при первом запросе"),
                ),
            }
        }
    }
}

fn asr_health(desktop: &Arc<Desktop>) -> ComponentHealth {
    if desktop.asr_available {
        ComponentHealth::new(
            "asr",
            "Распознавание речи",
            HealthVerdict::Healthy,
            "Vosk найден".to_string(),
        )
    } else {
        ComponentHealth::new(
            "asr",
            "Распознавание речи",
            HealthVerdict::Missing,
            "Модель Vosk не найдена: микрофон не распознаётся".to_string(),
        )
        .with_fix(FIX_INSTALL_AI)
        .with_action(ACTION_INSTALL_AI)
    }
}

fn tts_health(desktop: &Arc<Desktop>) -> ComponentHealth {
    match qwen_status(desktop) {
        Some(status) => match status.error {
            Some(error) => ComponentHealth::new(
                "tts",
                "Синтез речи",
                HealthVerdict::Dead,
                format!("Последний синтез не удался: {error}"),
            ),
            None => ComponentHealth::new(
                "tts",
                "Синтез речи",
                HealthVerdict::Healthy,
                format!(
                    "{} · язык {}",
                    status
                        .model
                        .clone()
                        .unwrap_or_else(|| qwen_tts_model_label().to_string()),
                    desktop.settings.voice_language
                ),
            ),
        },
        None => ComponentHealth::new(
            "tts",
            "Синтез речи",
            HealthVerdict::Missing,
            "Qwen3-TTS не найден: голос не звучит".to_string(),
        )
        .with_fix(FIX_INSTALL_AI)
        .with_action(ACTION_INSTALL_AI),
    }
}

fn memory_health(desktop: &Arc<Desktop>) -> ComponentHealth {
    let snapshot = memory_snapshot(&desktop.memory_path);
    let detail = match (snapshot.entries, &snapshot.note) {
        (Some(entries), _) => format!("{entries} записей · {}", snapshot.note.unwrap_or_default()),
        (None, note) => note.clone().unwrap_or_default(),
    };
    let verdict = match snapshot.status {
        "ready" => HealthVerdict::Healthy,
        "degraded" => HealthVerdict::AliveButNotServing,
        _ => HealthVerdict::Dead,
    };
    ComponentHealth::new("memory", "Память", verdict, detail)
}

/// Что ядро выполнило по кнопке «исправить».
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthFixResult {
    id: String,
    /// Что произошло — человеку, а не в журнал.
    note: String,
}

/// Что ядро умеет по кнопке «исправить».
///
/// Список закрытый: кнопка, которая молча ничего не делает, хуже отсутствия
/// кнопки, поэтому неизвестное действие — ошибка, а не «ладно, пропустим».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HealthAction {
    /// Скачать компоненты ИИ тем же скриптом, что и ярлык в «Пуске».
    InstallAi,
    /// Снять паузу после неудачных запусков модели.
    RetryModel,
}

impl HealthAction {
    /// Разобрать имя действия из строки состояния.
    fn parse(id: &str) -> Option<Self> {
        match id {
            ACTION_INSTALL_AI => Some(Self::InstallAi),
            ACTION_RETRY_MODEL => Some(Self::RetryModel),
            _ => None,
        }
    }
}

/// Выполнить действие строки панели состояния.
fn health_fix(desktop: &Arc<Desktop>, id: String) -> Result<HealthFixResult, String> {
    match HealthAction::parse(&id) {
        Some(HealthAction::InstallAi) => {
            start_ai_install(None, None)?;
            Ok(HealthFixResult {
                id,
                // Окна у загрузки нет — она идёт отдельным процессом без
                // консоли. Обещать окно значило бы обещать то, чего человек
                // не увидит.
                note: "Загрузка компонентов ИИ началась (около 4 ГБ). Ход виден в мастере \
                       первого запуска; обрыв связи не теряет скачанное."
                    .to_string(),
            })
        }
        Some(HealthAction::RetryModel) => {
            let slot = desktop
                .runtime
                .lock()
                .map_err(|_| "Состояние ядра заблокировано".to_string())?;
            let Some(runtime) = slot.as_ref() else {
                return Err(
                    "Ядро ещё не готово: повторить запуск модели нечем. Дождитесь состояния READY"
                        .to_string(),
                );
            };
            runtime.retry_model();
            Ok(HealthFixResult {
                id,
                note: "Пауза снята: следующий запрос попробует поднять модель снова".to_string(),
            })
        }
        None => Err(format!(
            "Неизвестное действие: {id}. Кнопка не должна присылать то, чего ядро не умеет"
        )),
    }
}

/// Путь к скрипту загрузки компонентов в поставке.
fn installer_script_in(dir: &std::path::Path) -> PathBuf {
    dir.join("scripts").join("fetch_runtime.ps1")
}

/// Найти скрипт и рядом с daemon, и в корне поставки.
///
/// В dev daemon лежит в `target/{debug,release}`, а в установленной версии —
/// в `resources/core`; в обоих случаях скрипт устанавливается в корень проекта/
/// приложения. Сначала оставляем совместимость с раскладкой, где `scripts`
/// соседний с исполняемым файлом.
fn find_installer_script(dir: &std::path::Path) -> Result<PathBuf, String> {
    let adjacent = installer_script_in(dir);
    if adjacent.is_file() {
        return Ok(adjacent);
    }

    let from_root = dir
        .parent()
        .and_then(std::path::Path::parent)
        .map(installer_script_in);
    if let Some(path) = from_root.filter(|path| path.is_file()) {
        return Ok(path);
    }

    Err(format!(
        "Скрипт загрузки не найден: {}. Он ставится вместе с IXI в подкаталог scripts",
        adjacent.display()
    ))
}

/// Запустить загрузку компонентов ИИ тем же скриптом, что и ярлык в «Пуске».
///
/// `model` и `voice` — имена моделей для установщика (`scripts/fetch_runtime.ps1`).
/// `None` — установщик возьмёт свои значения по умолчанию.
fn start_ai_install(model: Option<&str>, voice: Option<&str>) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|error| format!("Не удалось определить путь к программе: {error}"))?;
    let dir = exe
        .parent()
        .ok_or_else(|| "У программы нет каталога: скрипт загрузки не найти".to_string())?;
    let script = find_installer_script(dir)?;

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        let mut command = std::process::Command::new("powershell.exe");
        command
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script);
        // Имена моделей — после пути к скрипту: PowerShell отдаёт всё, что
        // следует за `-File <путь>`, самому скрипту.
        if let Some(model) = model {
            command.arg("-Model").arg(model);
        }
        if let Some(voice) = voice {
            command.arg("-VoiceModel").arg(voice);
        }
        command
            .current_dir(dir)
            // Отдельный процесс: загрузка на 4 ГБ не должна умирать вместе с
            // ответом на команду, а окно ядра не должно её ждать.
            .creation_flags(DETACHED_PROCESS);
        // Окружение загрузчика — по allowlist, как у любого дочернего
        // процесса IXI: секреты (токен GitHub, ключи провайдеров) загрузке
        // компонентов не нужны, а наследование раздало бы их каждому.
        ixi_platform::env::apply(&mut command);
        command
            .spawn()
            .map_err(|error| format!("Не удалось запустить загрузку: {error}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (script, model, voice);
        Err("Загрузка компонентов ИИ есть только в сборке для Windows".to_string())
    }
}

fn events(desktop: &Arc<Desktop>, limit: Option<usize>) -> Vec<AppEvent> {
    let limit = limit.unwrap_or(80).clamp(1, EVENT_CAPACITY);
    desktop
        .events
        .lock()
        .map(|log| log.items.iter().take(limit).cloned().collect())
        .unwrap_or_default()
}

/// Цепочка журнала как JSON: шаги в порядке записи.
///
/// Детали шага (`payload`) отдаются только при разборе одной цепочки:
/// в списке они не нужны, а план запроса бывает объёмным. Скрывать их
/// молча нельзя — поэтому это параметр, а не догадка вызывающего.
fn chain_json(chain: &ixi_memory::JournalChain, with_payload: bool) -> serde_json::Value {
    let steps: Vec<serde_json::Value> = chain
        .entries
        .iter()
        .map(|entry| {
            let mut step = serde_json::json!({
                "seq": entry.seq,
                "kind": entry.kind.as_str(),
                "atMs": entry.at_ms,
                "actor": entry.actor,
                "subject": entry.subject,
                "status": entry.status,
                "provenance": entry.provenance,
            });
            if with_payload {
                step["payload"] = entry.payload.clone();
            }
            step
        })
        .collect();
    serde_json::json!({
        "id": chain.correlation_id,
        "steps": steps,
        // Итог цепочки считается проекцией, а не пересчитывается в интерфейсе:
        // «доведено до конца» и «был отказ» — разные вопросы, и ответ на них
        // один на весь продукт.
        "verified": chain.verified(),
        "denied": chain.was_denied(),
    })
}

/// Последние цепочки журнала: одна просьба — одна цепочка.
fn journal_recent(
    desktop: &Arc<Desktop>,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let chains = db
        .journal_recent_chains(limit.unwrap_or(20))
        .map_err(|e| e.to_string())?;
    Ok(chains
        .iter()
        .map(|chain| chain_json(chain, false))
        .collect())
}

/// Одна цепочка журнала целиком, с деталями шагов.
fn journal_chain(desktop: &Arc<Desktop>, id: String) -> Result<serde_json::Value, String> {
    if id.trim().is_empty() {
        return Err("нужен идентификатор цепочки".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let chain = db.journal_chain(&id).map_err(|e| e.to_string())?;
    // Пустая цепочка означает «такой просьбы не было», а не «просьба без
    // шагов»: цепочка появляется вместе с первым событием. Пустой ответ
    // интерфейс показал бы как существующую пустую историю.
    if chain.entries.is_empty() {
        return Err(format!("цепочки нет: {id}"));
    }
    Ok(chain_json(&chain, true))
}

async fn tasks(desktop: &Arc<Desktop>) -> Result<TasksSnapshot, String> {
    let desktop = Arc::clone(desktop);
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
        Some("Задач в этой сессии ещё не было".to_string())
    } else {
        None
    };
    Ok(TasksSnapshot { items, note })
}

/// Сколько ждём подъёма ядра, прежде чем отказать.
///
/// Модель на CPU поднимается десятками секунд; ждать дольше — значит держать
/// человека без ответа там, где он уже должен знать, что что-то не так.
pub(crate) const READY_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Дождаться, пока ядро появится в слоте.
pub(crate) fn wait_for_runtime(
    slot: &std::sync::Mutex<Option<ixi_runtime::Runtime>>,
    limit: std::time::Duration,
) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        let ready = slot.lock().map(|guard| guard.is_some()).unwrap_or(false);
        if ready {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

async fn send_command(
    desktop: &Arc<Desktop>,
    text: String,
    voice: bool,
    history_source: &'static str,
) -> Result<CommandResult, String> {
    let history_source = if voice { "voice" } else { history_source };
    let clean = text.trim().to_string();
    if clean.is_empty() {
        return Err("Пустая команда".to_string());
    }

    let desktop = Arc::clone(desktop);
    desktop.event(
        "command_started",
        "chat",
        format!("Запрос: {}", truncate(&clean, 120)),
        "info",
    );
    // Панель «Задачи» показывает настоящие просьбы: задача заводится здесь и
    // закрывается итогом. Раньше `TaskManager::submit` вызывался только в
    // тестах, и панель всегда была пуста. Сбой записи не мешает выполнить
    // просьбу — это отображение, а не разрешение.
    let task_id = desktop
        .tasks
        .record_started(ixi_tasks::Task::new(
            history_source,
            truncate(&clean, 120).to_string(),
            ixi_tasks::Priority(5),
        ))
        .await
        .ok();

    let worker = Arc::clone(&desktop);
    let worker_text = clean.clone();
    // Связность диалога: последние целые обмены из зашифрованной памяти
    // уходят в системную инструкцию как справка. Текст просьбы остаётся
    // чистым — маршрутизация («открой…», «найди…») работает на актуальной
    // фразе, а не на воспоминаниях. Ошибка чтения — не повод отказывать:
    // ответ просто без контекста.
    let dialogue_context = if voice {
        String::new()
    } else {
        recent_dialogue_context(&desktop, 4)
    };
    let began = Instant::now();
    // Область отмены создаётся до запуска: если человек передумал, ядро
    // прерывает генерацию между фрагментами, а не ждёт конца ответа.
    let cancel = ixi_core::cancel::CancelScope::new();
    if let Ok(mut slot) = desktop.active_cancel.lock() {
        *slot = Some(cancel.clone());
    }
    let outcome = tokio::task::spawn_blocking(move || {
        // Команда, пришедшая во время загрузки модели, — нормальный случай, а
        // не ошибка: интерфейс уже на экране, а модель ещё поднимается. Ждём
        // готовности ограниченное время и только потом честно отказываем.
        if !wait_for_runtime(&worker.runtime, READY_WAIT) {
            return Err(format!(
                "Ядро не поднялось за {} с: дождитесь состояния READY или проверьте журнал",
                READY_WAIT.as_secs()
            ));
        }
        let runtime = worker
            .runtime
            .lock()
            .map_err(|_| "Состояние ядра заблокировано".to_string())?;
        let Some(runtime) = runtime.as_ref() else {
            return Err(
                "Ядро ещё не готово: дождитесь состояния READY или проверьте журнал".to_string(),
            );
        };
        // Рискованные действия спрашивают человека: подтверждение приходит
        // из интерфейса, а не подставляется молча (Фаза 0, PDP).
        let confirmer = Arc::new(UiConfirmer {
            queue: Arc::clone(&worker.confirmations),
            timeout: CONFIRM_TIMEOUT,
        });
        let answer = if voice {
            runtime.ask_voice_with_cancel(&worker_text, Some(confirmer), &cancel)
        } else {
            runtime.ask_confirming_with_context_cancel(
                &worker_text,
                confirmer,
                &dialogue_context,
                &cancel,
            )
        };
        answer.map_err(|error| error.to_string())
    })
    .await;
    // Область живёт ровно столько, сколько запрос: следующий запрос получит
    // свою, а отмена «в пустоту» честно вернёт false.
    if let Ok(mut slot) = desktop.active_cancel.lock() {
        *slot = None;
    }
    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(error) => {
            // Прерванный запрос — не «выполняется вечно»: задача закрывается
            // ошибкой, иначе панель показывала бы вечную работу.
            let message = format!("Запрос прерван: {error}");
            if let Some(id) = &task_id {
                let _ = desktop
                    .tasks
                    .record_finished(
                        id,
                        ixi_core::result::OperationResult::failure(
                            message.clone(),
                            message.clone(),
                        ),
                    )
                    .await;
            }
            return Err(message);
        }
    };

    let duration_ms = began.elapsed().as_millis() as u64;
    match outcome {
        Ok(answer) => {
            // Сбор истории включён по умолчанию (локальная шифрованная база,
            // секреты фильтруются) и выключается из интерфейса: без записи
            // не было бы и чтения, а модель без чтения — амнезиак.
            if let Ok(db) = ixi_memory::MemoryDb::open_secure(&desktop.memory_path) {
                let _ = db.record_conversation_turn(
                    &clean,
                    &answer.text,
                    history_source,
                    &answer.chain_id,
                );
            }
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
            if let Some(id) = &task_id {
                let _ = desktop
                    .tasks
                    .record_finished(
                        id,
                        ixi_core::result::OperationResult::success(format!(
                            "ответ за {} мс, шагов: {}",
                            duration_ms,
                            answer.actions.len()
                        )),
                    )
                    .await;
            }
            // Не считать выполненный вызов подтверждением качества: действие
            // могло быть понято неверно. Паттерны попадут в опыт только после
            // явной положительной оценки пользователем.
            Ok(CommandResult {
                ok: true,
                text: answer.text,
                actions: answer.actions,
                chain_id: answer.chain_id,
                sources: answer.sources,
                error: None,
                duration_ms,
            })
        }
        Err(message) => {
            // Ошибка запоминается как опыт: повторяемость видно, и по ней
            // можно спросить решение (поиск — только по явной просьбе).
            errors::record_request_error(&desktop, &message);
            desktop.event(
                "command_failed",
                "chat",
                format!("{message} ({} мс)", duration_ms),
                "error",
            );
            if let Some(id) = &task_id {
                let _ = desktop
                    .tasks
                    .record_finished(
                        id,
                        ixi_core::result::OperationResult::failure(
                            message.clone(),
                            message.clone(),
                        ),
                    )
                    .await;
            }
            Ok(CommandResult {
                ok: false,
                text: String::new(),
                actions: Vec::new(),
                sources: Vec::new(),
                // Runtime не отдаёт идентификатор цепочки вместе с ошибкой,
                // а выдумывать его нельзя: отзыв привязался бы к просьбе,
                // которой не было.
                chain_id: String::new(),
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
async fn synthesize_speech(
    desktop: &Arc<Desktop>,
    text: String,
    voice: Option<String>,
) -> Result<SpeechAudio, String> {
    let clean = text.trim().to_string();
    if clean.is_empty() {
        return Err("Нет текста для озвучки".to_string());
    }

    let desktop = Arc::clone(desktop);

    // Настройки читаются на каждый синтез: изменения в текущем интерфейсе
    // применяются без перезапуска Command Center.
    let settings = read_ui_settings();
    // Единственный голос — клонированный. Нет движка или референса — явная
    // ошибка; Silero/WinRT не подставляются.
    let Some(primary) = qwen_engine(&desktop) else {
        return Err(
            "Нейроголос недоступен: Qwen3-TTS Base не установлен. Другого голоса нет.".to_string(),
        );
    };
    // Единое управление ресурсами. VRAM проверяет журнал (`VramArbiter`), а не
    // диспетчер: `decide_launch` смотрит на драйвер, то есть не различает нашу
    // загруженную модель и чужой процесс. Поэтому бюджет для диспетчера
    // объявляет только RAM и CPU, а память под модель берётся лизой.
    //
    // Если модель уже загружена (предзагрузка или прошлый синтез), место под
    // неё занято — лиза уже выдана, и требовать его повторно нельзя.
    let tts_loaded = desktop
        .tts
        .as_ref()
        .map(|tts| tts.vram_state() != ixi_resources::ComponentState::Cold)
        .unwrap_or(false);
    if !tts_loaded {
        let mut budget = ixi_resources::ComponentBudget::tts();
        budget.vram_bytes = 0;
        let mut manager = desktop
            .resources
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let snapshot = ixi_resources::SystemSnapshot::capture();
        match manager.decide_launch(&budget, &snapshot, &[]) {
            ixi_resources::LaunchPlan::Approved { .. } => {
                manager.mark_running();
                *desktop
                    .last_resource_gate
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(format!(
                    "одобрено; профиль {}",
                    profile_name(manager.profile())
                ));
            }
            ixi_resources::LaunchPlan::Denied { reason } => {
                *desktop
                    .last_resource_gate
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(reason.clone());
                return Err(format!(
                    "Синтез речи отклонён управлением ресурсами: {reason}"
                ));
            }
        }
    } else {
        *desktop
            .last_resource_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) =
            Some("модель уже загружена или загружается: гейт загрузки не требуется".to_string());
    }
    // Лиза VRAM: берётся до загрузки модели. Отказ означает, что память занята
    // более важным компонентом (идёт ответ модели) — это не сбой синтеза, а
    // честное «сейчас не помещается».
    if let Some(tts) = &desktop.tts {
        if let Err(error) = tts.reserve() {
            *desktop
                .last_resource_gate
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(error.to_string());
            return Err(format!("Озвучка не начата: {error}"));
        }
        *desktop
            .last_resource_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(format!(
            "лиза VRAM выдана: {} МБ",
            tts.vram_bytes() / (1024 * 1024)
        ));
    }
    // Точка «голосовой ввод»: гейт пройден, синтез будет запущен. Пишем
    // фактическую RAM процесса и системы — не оценку.
    desktop
        .metrics
        .record(ixi_resources::MeasurePointKind::VoiceInput);
    let _ = voice;
    let speed = settings.voice_speed.clamp(50, 200);
    let pitch = settings.voice_pitch.clamp(-12, 6);
    let volume = settings.voice_volume.clamp(0.0, 1.0);

    // Язык выбирается явно, если пользователь задал его в настройках; иначе
    // определяется по тексту. Для Qwen это `Russian`/`English`/`Auto`.
    let language = match settings.voice_language.as_str() {
        "ru" => "Russian".to_string(),
        "en" => "English".to_string(),
        _ => match ixi_voice::language::detect_language(&clean).as_str() {
            "rus" => "Russian".to_string(),
            "eng" => "English".to_string(),
            _ => "Auto".to_string(),
        },
    };
    let Some(clone) = clone_reference_for(&settings) else {
        return Err(format!(
            "Клонированный голос не настроен: файл референса не найден ({}). \
             Другого голоса нет.",
            settings.voice_clone_reference
        ));
    };
    let worker = Arc::clone(&desktop);
    let outcome = tokio::task::spawn_blocking(move || {
        synthesize_chunks(&primary, &clean, speed, pitch, volume, &language, clone)
    })
    .await;
    // Освободить слот тяжёлой задачи независимо от исхода (успех, ошибка,
    // прерывание). Иначе счётчик «тяжёлых задач» навсегда завышен.
    if let Ok(mut manager) = worker.resources.lock() {
        manager.mark_stopped();
    }
    let outcome = outcome.map_err(|error| format!("Синтез прерван: {error}"))?;

    match outcome {
        Ok((wav, engine, truncated)) => {
            let duration_ms = ixi_voice::duration_ms(&wav);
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
            // Адаптер живых источников: сбой синтеза уходит в Sentinel-историю
            // как сбой модуля Qwen-TTS.
            worker.record_sentinel_event(&ixi_events::Event {
                id: 0,
                kind: ixi_events::EventKind::ModuleFailed,
                timestamp_ms: now_ms(),
                source: "qwen-tts".to_string(),
                schema_version: ixi_events::EVENT_SCHEMA_VERSION,
                task_id: None,
                payload: Some(message.clone()),
            });
            Err(message)
        }
    }
}

/// Предел озвучки одного ответа: длинный ответ не должен надолго занимать
/// движок. Ограничение честно возвращается флагом `truncated`.
const MAX_SPEECH_CHARS: usize = 1600;

/// Последние события Sentinel-истории (для будущей панели «События»).
///
/// Возвращает факты из хранилища: тип, время, источник, id задачи, payload.
/// Пустой список — движок Sentinel неактивен или история пуста.
fn sentinel_history(desktop: &Arc<Desktop>, limit: Option<usize>) -> Vec<serde_json::Value> {
    let limit = limit.unwrap_or(50).clamp(1, 500);
    let Ok(sentinel) = desktop.sentinel.lock() else {
        return Vec::new();
    };
    let Some(engine) = sentinel.as_ref() else {
        return Vec::new();
    };
    match engine.history_recent(limit) {
        Ok(events) => events
            .into_iter()
            .map(|event| {
                serde_json::json!({
                    "id": event.id,
                    "kind": event.kind_str(),
                    "timestampMs": event.timestamp_ms,
                    "source": event.source,
                    "taskId": event.task_id,
                    "payload": event.payload,
                })
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// Политика защитного контура: число детекторов и соответствие риск → реакция.
fn sentinel_policy() -> serde_json::Value {
    use ixi_events::{policy_for, RiskLevel};
    let guard = ixi_events::Guard::new();
    let policy = [RiskLevel::Info, RiskLevel::Suspicious, RiskLevel::High]
        .into_iter()
        .map(|risk| {
            let level = policy_for(risk);
            serde_json::json!({
                "risk": risk.as_str(),
                "level": level.number(),
                "action": level.description(),
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "detectors": guard.len(),
        "policy": policy,
    })
}

/// Статус Microsoft Defender (только чтение, без изменения настроек).
///
/// Читается через официальный командлет `Get-MpComputerStatus`. Это не
/// детектор Guard и не замена антивирусу: события в Sentinel не передаются.
#[cfg(windows)]
fn defender_status() -> serde_json::Value {
    use std::process::Command;

    let script = "$s = Get-MpComputerStatus; \
                  @{available=$true; \
                    antivirusEnabled=$s.AntivirusEnabled; \
                    realTimeProtectionEnabled=$s.RealTimeProtectionEnabled; \
                    signatureAgeDays=$s.AntivirusSignatureAge; \
                    serviceEnabled=$s.AMServiceEnabled} | ConvertTo-Json -Compress";
    let mut command = Command::new("powershell");
    command.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        script,
    ]);
    // PowerShell получает только разрешённые переменные: секреты IXI
    // проверке Defender не нужны.
    ixi_platform::env::apply(&mut command);
    match command.output() {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            match serde_json::from_str::<serde_json::Value>(text.trim()) {
                Ok(value) => value,
                Err(error) => serde_json::json!({
                    "available": false,
                    "note": format!("не удалось разобрать ответ PowerShell: {error}"),
                }),
            }
        }
        Ok(output) => serde_json::json!({
            "available": false,
            "note": format!("PowerShell завершился с {}", output.status),
        }),
        Err(error) => serde_json::json!({
            "available": false,
            "note": format!("PowerShell недоступен: {error}"),
        }),
    }
}

#[cfg(not(windows))]
fn defender_status() -> serde_json::Value {
    serde_json::json!({
        "available": false,
        "note": "статус Defender доступен только на Windows",
    })
}

/// Прочитать статус Defender, не блокируя поток IPC.
async fn sentinel_defender() -> serde_json::Value {
    match tokio::task::spawn_blocking(defender_status).await {
        Ok(value) => value,
        Err(error) => serde_json::json!({
            "available": false,
            "note": format!("проверка прервана: {error}"),
        }),
    }
}

/// Состояние целостности ключевых файлов (проверка выполняется сейчас).
fn sentinel_integrity(desktop: &Arc<Desktop>) -> Vec<serde_json::Value> {
    let Ok(sentinel) = desktop.sentinel.lock() else {
        return Vec::new();
    };
    let Some(engine) = sentinel.as_ref() else {
        return Vec::new();
    };
    engine
        .integrity_status()
        .into_iter()
        .map(|finding| {
            let state = match finding.state {
                ixi_events::FileState::Ok => "ok",
                ixi_events::FileState::Changed => "changed",
                ixi_events::FileState::Missing => "missing",
            };
            serde_json::json!({
                "path": finding.path.to_string_lossy(),
                "state": state,
                "actualHash": finding.actual_hash,
            })
        })
        .collect()
}

/// JSON одного навыка (для списка и после изменения статуса).
fn skill_json(skill: &ixi_learning::Skill, has_history: bool) -> serde_json::Value {
    serde_json::json!({
        "id": skill.id,
        "purpose": skill.purpose,
        "steps": skill.steps,
        "permissions": skill.permissions,
        "verification": skill.verification,
        "version": skill.version,
        "status": skill.status.as_str(),
        "publishable": skill.can_publish(),
        "hasHistory": has_history,
    })
}

/// JSON одного эксперимента.
fn experiment_json(experiment: &ixi_learning::Experiment) -> serde_json::Value {
    serde_json::json!({
        "id": experiment.id,
        "hypothesis": experiment.hypothesis,
        "metric": experiment.metric,
        "baseline": experiment.baseline,
        "candidate": experiment.candidate,
        "higherIsBetter": experiment.higher_is_better,
        "minGain": experiment.min_gain,
        "gain": experiment.gain(),
        "decision": experiment.decision.as_str(),
    })
}

/// Правила с версиями и активной версией (для оценки).
fn learning_rules(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let names = db.rule_names().map_err(|e| e.to_string())?;
    let mut rules = Vec::new();
    for name in names {
        let versions = db.rule_versions(&name).map_err(|e| e.to_string())?;
        let active = db.active_rule(&name).map_err(|e| e.to_string())?;
        rules.push(serde_json::json!({
            "name": name,
            "versions": versions.len(),
            "activeVersion": active.as_ref().map(|rule| rule.version),
            "scope": versions.last().map(|rule| rule.scope.clone()).unwrap_or_default(),
        }));
    }
    Ok(rules)
}

/// Оценить активную версию правила на исправлениях и записать эксперимент.
fn learning_evaluate_rule(
    desktop: &Arc<Desktop>,
    name: String,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let (outcome, experiment) = db
        .evaluate_rule_from_corrections(&name)
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "rolledBack": outcome.rolled_back,
        "activeVersion": outcome.active_version,
        "worse": outcome.comparison.worse,
        "accuracy": outcome.comparison.new.accuracy,
        "correct": outcome.comparison.new.correct,
        "total": outcome.comparison.new.total,
        "experiment": experiment_json(&experiment),
    }))
}

/// Измерения производительности текущей сессии (реальные значения).
fn performance_metrics(desktop: &Arc<Desktop>) -> serde_json::Value {
    let points = desktop.metrics.snapshot();
    let peak = points.iter().map(|point| point.process_ram_bytes).max();
    let total = points.last().map(|point| point.system_total_ram_bytes);
    let rendered: Vec<_> = points
        .iter()
        .map(|point| {
            serde_json::json!({
                "kind": point.kind.as_str(),
                "at": point.at_millis,
                "processRam": point.process_ram_bytes,
                "availableRam": point.system_available_ram_bytes,
            })
        })
        .collect();
    serde_json::json!({
        "points": rendered,
        "peakProcessRam": peak,
        "averageAvailableRam": desktop.metrics.average_available_ram(),
        "systemTotalRam": total,
    })
}

/// Навыки Learning Core из памяти (только факты, без выдуманных метрик).
fn learning_skills(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let skills = db.list_skills().map_err(|e| e.to_string())?;
    Ok(skills
        .iter()
        .map(|skill| {
            let has_history = db.skill_history_count(&skill.id).unwrap_or(0) > 0;
            skill_json(skill, has_history)
        })
        .collect())
}

/// Эксперименты Learning Core: гипотеза, база, кандидат, решение.
fn learning_experiments(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let experiments = db.list_experiments().map_err(|e| e.to_string())?;
    Ok(experiments.iter().map(experiment_json).collect())
}

/// Вид опыта: подтверждённое улучшение.
///
/// Именно этот вид опыта приносит очки за надёжность: человек подтвердил,
/// что исправление помогло. Поиск решения и факт попытки очков не дают.
pub(crate) const RELIABILITY_KIND: &str = "reliability_confirmed";

/// Снимок Evolution Engine для панели (профиль, навыки, квесты).
fn evolution_snapshot(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let snap = ixi_memory::evolution_query::snapshot(&db).map_err(|e| e.to_string())?;

    // RPG-экономика (addendum §16): очки начисляются только за подтверждённые
    // результаты и считаются честно из реальных данных, а не выдумываются.
    let acquired_skills = snap.acquired_skills();
    let experiments = db.list_experiments().map_err(|e| e.to_string())?;
    let accepted_experiments = experiments
        .iter()
        .filter(|e| e.decision == ixi_learning::ExperimentDecision::Accepted)
        .count();
    let stats = db.experience_stats().map_err(|e| e.to_string())?;
    // Подтверждённые улучшения считаются отдельно от наблюдений опыта: иначе
    // одно и то же начисление получило бы и очко за след, и очки за
    // достижение. Наблюдений опыта — минус подтверждённые.
    let reliability: u64 = stats
        .by_kind
        .iter()
        .filter(|kind| kind.kind == RELIABILITY_KIND)
        .map(|kind| kind.observations.max(0) as u64)
        .sum();
    let observations = stats
        .total_observations
        .saturating_sub(reliability as i64)
        .max(0) as u64;
    // Очки и уровень — по методике: числа наград не повторяются здесь,
    // иначе они разошлись бы с начислением.
    let tally = ixi_learning::XpModel::CURRENT.tally(
        acquired_skills as u64,
        accepted_experiments as u64,
        observations,
        reliability,
    );

    Ok(serde_json::json!({
        "overall": snap.overall,
        "acquiredSkills": acquired_skills,
        // Версия методики: по ней видно, чем посчитаны оценки, и что база
        // пересчитана с другой версии.
        "xpModel": snap.xp_model,
        "migratedFrom": snap.migrated_from,
        "economy": {
            "xp": tally.xp,
            // Подтверждённые улучшения — сколько раз человек сказал «помогло».
            "reliabilityConfirmed": reliability,
            "researchPoints": tally.research_points,
            "developmentPoints": tally.development_points,
            "level": tally.level,
            "xpToNext": tally.xp_to_next,
            "observations": observations,
        },
        "dimensions": snap.dimensions.iter().map(|d| serde_json::json!({
            "dimension": d.dimension.as_str(),
            "value": d.value,
            "trials": d.trials,
        })).collect::<Vec<_>>(),
        "skills": snap.skills.iter().map(|s| serde_json::json!({
            "id": s.id,
            "mastery": match s.mastery {
                ixi_learning::evolution::Mastery::Unseen => "unseen",
                ixi_learning::evolution::Mastery::Attempted => "attempted",
                ixi_learning::evolution::Mastery::Novice => "novice",
                ixi_learning::evolution::Mastery::Practiced => "practiced",
                ixi_learning::evolution::Mastery::Proficient => "proficient",
            },
            "successfulTrials": s.successful_trials,
            "totalTrials": s.total_trials,
            "missingDependencies": s.missing_dependencies,
        })).collect::<Vec<_>>(),
        "quests": snap.quests.iter().map(|q| serde_json::json!({
            "id": q.id,
            "goal": q.goal,
            "status": q.status,
            "missingSkills": q.missing_skills,
        })).collect::<Vec<_>>(),
    }))
}

/// Кандидаты в обучение: только метаданные, без значений памяти.
fn learning_candidates(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let candidates = db.training_candidates().map_err(|e| e.to_string())?;
    Ok(candidates
        .into_iter()
        .map(|candidate| {
            let verdict = candidate.verdict().err();
            serde_json::json!({
                "id": candidate.id,
                "category": candidate.category,
                "key": candidate.key,
                "source": candidate.source,
                "trust": match candidate.trust {
                    ixi_learning::Trust::Fact => "fact",
                    ixi_learning::Trust::Hypothesis => "hypothesis",
                    ixi_learning::Trust::Inference => "inference",
                },
                "sensitive": candidate.sensitive,
                "ready": verdict.is_none(),
                "reason": verdict,
            })
        })
        .collect())
}

/// Готовый датасет (JSONL-строки собирает UI). Только по явному запросу.
fn learning_dataset(
    desktop: &Arc<Desktop>,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let limit = limit.unwrap_or(500).clamp(1, 5000);
    let samples = db
        .training_dataset(limit)
        .map_err(|error| error.to_string())?;
    Ok(samples
        .into_iter()
        .map(|sample| {
            serde_json::json!({
                "category": sample.category,
                "key": sample.key,
                "value": sample.value,
                "source": sample.source,
            })
        })
        .collect())
}

/// Сводка источника автономного обучения: происхождение и статус обработки.
fn source_json(source: &ixi_learning::LearningSource) -> serde_json::Value {
    serde_json::json!({
        "id": source.id,
        "uri": source.uri,
        "kind": source.kind,
        "title": source.title,
        "license": source.license,
        "trust": source.trust.as_str(),
        "checksum": source.checksum,
        "status": source.status,
        "addedAtMs": source.added_at_ms,
        "lastIndexedAtMs": source.last_indexed_at_ms,
        "chunks": source.chunks,
    })
}

/// Реестр источников автономного обучения.
fn learning_sources(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let sources = db.list_sources().map_err(|e| e.to_string())?;
    Ok(sources.iter().map(source_json).collect())
}

/// Добавить источник в реестр.
fn learning_source_add(
    desktop: &Arc<Desktop>,
    uri: String,
    kind: String,
    title: String,
    license: String,
    trust: String,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let trust = match trust.as_str() {
        "fact" => ixi_learning::Trust::Fact,
        "hypothesis" => ixi_learning::Trust::Hypothesis,
        "inference" => ixi_learning::Trust::Inference,
        other => return Err(format!("неизвестный уровень доверия: {other}")),
    };
    let source = db
        .add_source(&uri, &kind, &title, &license, trust)
        .map_err(|e| e.to_string())?;
    desktop.event(
        "learning_source_added",
        "learning",
        format!("Добавлен источник: {uri}"),
        "info",
    );
    Ok(source_json(&source))
}

/// Удалить источник из реестра.
fn learning_source_remove(desktop: &Arc<Desktop>, id: i64) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.remove_source(id).map_err(|e| e.to_string())
}

/// Обновить статус обработки источника.
fn learning_source_set_status(
    desktop: &Arc<Desktop>,
    id: i64,
    status: String,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let source = db
        .set_source_status(id, &status)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Источник id={id} не найден"))?;
    Ok(source_json(&source))
}

/// Проиндексировать локальный текстовый источник (только по действию оператора).
fn learning_index_source(
    desktop: &Arc<Desktop>,
    id: i64,
    max_bytes: Option<usize>,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let report = match db.index_source(id, max_bytes.unwrap_or(2 * 1024 * 1024)) {
        Ok(report) => report,
        Err(error) => {
            // Ошибка индексации фиксируется в статусе, а не скрывается.
            let _ = db.set_source_status(id, "error");
            return Err(error.to_string());
        }
    };
    desktop.event(
        "learning_source_indexed",
        "learning",
        format!(
            "Источник проиндексирован: {} фрагментов, {} символов",
            report.chunks, report.characters
        ),
        "info",
    );
    Ok(serde_json::json!({
        "source": source_json(&report.source),
        "chunks": report.chunks,
        "characters": report.characters,
    }))
}

/// Поиск по проиндексированным источникам обучения.
///
/// Возвращает фрагменты источников, в тексте которых встречается запрос.
/// Это поиск по внешнему знанию, а не по заметкам пользователя (для них
/// есть `memory_similar`).
fn learning_search(
    desktop: &Arc<Desktop>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let chunks = db
        .search_chunks(&query, limit.unwrap_or(20))
        .map_err(|e| e.to_string())?;
    Ok(chunks
        .iter()
        .map(|chunk| {
            serde_json::json!({
                "id": chunk.id,
                "sourceId": chunk.source_id,
                "ordinal": chunk.ordinal,
                "text": chunk.text,
                "checksum": chunk.checksum,
                "createdAtMs": chunk.created_at_ms,
            })
        })
        .collect())
}

/// Сводка по накопленному опыту (этап 19).
///
/// Возвращает самые частые паттерны и общую статистику (итого, разбивка по
/// классам). Данные собираются через `record_experience` и хранятся в таблице
/// `learning_experience`.
fn learning_experience(
    desktop: &Arc<Desktop>,
    limit: Option<usize>,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let summary = db
        .experience_summary(limit.unwrap_or(50))
        .map_err(|e| e.to_string())?;
    let stats = db.experience_stats().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "patterns": summary,
        "stats": stats,
    }))
}

/// Граф знаний: сущности и связи между ними.
///
/// Отдаётся только то, что лежит в хранилище: узлы-инструменты из
/// выполненных действий и связи «одно шло следом за другим». Догадок здесь
/// нет — уровень добычи (`tier`) у каждой связи говорит, откуда она взялась.
fn knowledge_graph(
    desktop: &Arc<Desktop>,
    limit: Option<usize>,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let limit = limit.unwrap_or(50).clamp(1, 200);
    let entities = db.knowledge_entities(limit).map_err(|e| e.to_string())?;
    // Связей читается больше, чем узлов: у одного инструмента их несколько, и
    // при равном лимите граф выглядел бы обрубленным.
    let relations = db
        .knowledge_relations(limit.saturating_mul(4))
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "entities": entities
            .iter()
            .map(|entity| serde_json::json!({
                "id": entity.id,
                "kind": entity.kind.prefix(),
                "name": entity.name,
                "mentions": entity.mentions,
                "lastSeenMs": entity.last_seen_ms,
            }))
            .collect::<Vec<_>>(),
        "relations": relations
            .iter()
            .map(|relation| serde_json::json!({
                "from": relation.from,
                "to": relation.to,
                "kind": relation.kind.as_str(),
                "weight": relation.weight,
                "tier": relation.tier.as_str(),
            }))
            .collect::<Vec<_>>(),
    }))
}

/// Как связаны две сущности: кратчайший путь и отказ, если его нет.
///
/// Отказ честный: «не нашлось за столько шагов» — это не «не связано
/// вовсе», поэтому глубина входит в ответ, а не остаётся тайной вызывающего.
fn knowledge_path(
    desktop: &Arc<Desktop>,
    from: String,
    to: String,
    depth: Option<usize>,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let depth = depth.unwrap_or(3).clamp(1, 6);
    let graph = db.knowledge_graph(2000, 20000).map_err(|e| e.to_string())?;
    let path = graph.path(&from, &to, depth);
    Ok(serde_json::json!({
        "from": from,
        "to": to,
        "depth": depth,
        "found": path.is_some(),
        "path": path.unwrap_or_default(),
        // Соседи начала — чтобы отказ был полезен: видно, куда вообще можно
        // дойти, а не только «нет».
        "neighbours": graph
            .multi_hop(&from, 1)
            .into_iter()
            .map(|hop| serde_json::json!({"entity": hop.entity, "kind": hop.kind.as_str()}))
            .collect::<Vec<_>>(),
    }))
}

/// Ответы из графа фактов личной памяти. Не угадывает: если граф пуст, caller
/// получает пустой список и может явно перейти к FTS-поиску.
fn memory_graph_query(
    desktop: &Arc<Desktop>,
    subject: String,
    predicate: Option<String>,
    depth: Option<usize>,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let facts = db
        .query_personal_facts(&subject, predicate.as_deref(), depth.unwrap_or(1), 100)
        .map_err(|error| format!("Запрос графа фактов не выполнен: {error}"))?;
    let fallback = if facts.is_empty() {
        db.search(&subject, 20)
            .map_err(|error| format!("Граф пуст, локальный поиск памяти не выполнен: {error}"))?
            .into_iter()
            .map(|entry| {
                serde_json::json!({
                    "id": entry.id,
                    "category": entry.category,
                    "key": entry.key,
                    "value": entry.value,
                    "source": entry.source,
                    "createdAtMs": entry.created_at_ms,
                })
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let used_fallback = facts.is_empty();
    Ok(serde_json::json!({
        "facts": facts,
        "fallback": fallback,
        "usedFallback": used_fallback,
    }))
}

/// Явно запомнить точную связь; никакого извлечения догадкой по тексту.
fn memory_graph_remember(
    desktop: &Arc<Desktop>,
    subject: String,
    predicate: String,
    object: String,
    object_is_entity: Option<bool>,
) -> Result<serde_json::Value, String> {
    if subject.trim().is_empty() || predicate.trim().is_empty() || object.trim().is_empty() {
        return Err("Субъект, отношение и объект факта обязательны".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let category = ixi_memory::CATEGORY_PREFERENCES;
    let key = format!(
        "graph:{}:{}{}",
        subject.trim(),
        predicate.trim(),
        if object_is_entity.unwrap_or(false) {
            ":entity"
        } else {
            ""
        }
    );
    let entry_id = db
        .remember(category, &key, &object, "user-explicit")
        .map_err(|error| format!("Не удалось сохранить исходную запись: {error}"))?;
    let source = ixi_memory::facts::FactSource {
        entry_id,
        domain: category.to_string(),
        key,
    };
    let object_is_entity = object_is_entity.unwrap_or(false);
    let relation_id = if object_is_entity {
        let previous = db
            .query_personal_facts(&subject, Some(&predicate), 1, 200)
            .map_err(|error| error.to_string())?;
        for fact in previous
            .into_iter()
            .filter(|fact| fact.source_entry_id == Some(entry_id))
        {
            db.forget_personal_fact(fact.id)
                .map_err(|error| error.to_string())?;
        }
        db.record_personal_fact(
            &subject,
            "other",
            &predicate,
            Some(&object),
            None,
            Some(&source),
            "explicit-user",
            1.0,
        )
        .map_err(|error| format!("Исходная запись сохранена, но граф не обновлён: {error}"))?
    } else {
        db.upsert_indexed_personal_fact(
            &subject,
            "other",
            &predicate,
            &object,
            &source,
            "explicit-user",
            1.0,
        )
        .map_err(|error| format!("Исходная запись сохранена, но граф не обновлён: {error}"))?;
        let stale: Vec<i64> = db
            .query_personal_facts(&subject, Some(&predicate), 1, 200)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|fact| {
                fact.source_entry_id == Some(entry_id)
                    && fact.object_value.as_deref() != Some(object.as_str())
            })
            .map(|fact| fact.id)
            .collect();
        for relation_id in stale {
            db.forget_personal_fact(relation_id)
                .map_err(|e| e.to_string())?;
        }
        let facts = db
            .query_personal_facts(&subject, Some(&predicate), 1, 200)
            .map_err(|e| e.to_string())?;
        facts
            .into_iter()
            .find(|fact| fact.source_entry_id == Some(entry_id))
            .map(|fact| fact.id)
            .ok_or_else(|| "Факт сохранён, но не найден после записи".to_string())?
    };
    desktop.event(
        "personal_fact_saved",
        "memory",
        "Пользователь явно добавил факт в граф знаний".to_string(),
        "info",
    );
    Ok(serde_json::json!({
        "relationId": relation_id,
        "source": source,
        "provenance": "explicit-user",
    }))
}

fn memory_graph_alias(
    desktop: &Arc<Desktop>,
    canonical_name: String,
    alias: String,
    kind: Option<String>,
) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.add_personal_fact_alias(&canonical_name, &alias, kind.as_deref().unwrap_or("other"))
        .map_err(|e| format!("Не удалось добавить алиас: {e}"))
}

fn memory_graph_coverage(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let (total, empty) = db
        .knowledge_feed_empty_entity_coverage()
        .map_err(|e| e.to_string())?;
    let ratio = if total == 0 {
        0.0
    } else {
        empty as f64 / total as f64
    };
    Ok(
        serde_json::json!({"webSources": total, "sourcesWithoutEntities": empty, "emptyRatio": ratio,
        "tier2Recommended": total >= 20 && ratio >= 0.5,
        "note": "Рекомендация по метрике, не включает модель автоматически."}),
    )
}

fn memory_graph_forget(desktop: &Arc<Desktop>, relation_id: i64) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.forget_personal_fact(relation_id)
        .map_err(|error| format!("Не удалось удалить факт: {error}"))
}

fn memory_graph_reindex(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let entries = db
        .entries(None, false)
        .map_err(|error| format!("Записи памяти не прочитаны: {error}"))?;
    let mut indexed = 0usize;
    let mut skipped = 0usize;
    let mut stale_relation_ids = Vec::new();
    for entry in entries {
        if !entry.key.starts_with("graph:") {
            skipped += 1;
            continue;
        }
        let Some((subject, raw_predicate)) = entry.key[6..].split_once(':') else {
            skipped += 1;
            continue;
        };
        let (predicate, object_is_entity) = raw_predicate
            .strip_suffix(":entity")
            .map_or((raw_predicate, false), |predicate| (predicate, true));
        if subject.trim().is_empty() || predicate.trim().is_empty() || entry.value.trim().is_empty()
        {
            skipped += 1;
            continue;
        }
        let source = ixi_memory::facts::FactSource {
            entry_id: entry.id,
            domain: entry.category.clone(),
            key: entry.key.clone(),
        };
        if object_is_entity {
            let previous = db
                .query_personal_facts(subject, Some(predicate), 1, 200)
                .map_err(|error| error.to_string())?;
            for fact in previous
                .into_iter()
                .filter(|fact| fact.source_entry_id == Some(entry.id))
            {
                db.forget_personal_fact(fact.id)
                    .map_err(|error| error.to_string())?;
            }
            db.record_personal_fact(
                subject,
                "other",
                predicate,
                Some(&entry.value),
                None,
                Some(&source),
                "explicit-user",
                1.0,
            )
            .map_err(|error| format!("Переиндексация записи #{}: {error}", entry.id))?;
            indexed += 1;
        } else if !db
            .upsert_indexed_personal_fact(
                subject,
                "other",
                predicate,
                &entry.value,
                &source,
                "explicit-user",
                1.0,
            )
            .map_err(|error| format!("Переиндексация записи #{}: {error}", entry.id))?
        {
            skipped += 1;
        } else {
            indexed += 1;
        }
        stale_relation_ids.extend(
            db.query_personal_facts(subject, Some(predicate), 1, 200)
                .map_err(|error| error.to_string())?
                .into_iter()
                .filter(|fact| {
                    fact.source_entry_id == Some(entry.id)
                        && fact.object_value.as_deref() != Some(entry.value.as_str())
                })
                .map(|fact| fact.id),
        );
    }
    stale_relation_ids.sort_unstable();
    stale_relation_ids.dedup();
    for relation_id in stale_relation_ids {
        db.forget_personal_fact(relation_id)
            .map_err(|error| error.to_string())?;
    }
    Ok(serde_json::json!({"indexed": indexed, "skipped": skipped,
        "note": "Переиндексация обновляет только факты с тем же source entry; другие источники не затрагиваются."}))
}

fn memory_history_search(
    desktop: &Arc<Desktop>,
    query: String,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    limit: Option<usize>,
) -> Result<Vec<ixi_memory::conversation_history::ConversationHit>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.search_conversation(&query, since_ms, until_ms, limit.unwrap_or(30))
        .map_err(|error| format!("Поиск по истории не выполнен: {error}"))
}

fn memory_history_forget(desktop: &Arc<Desktop>, id: i64) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.forget_conversation(id)
        .map_err(|error| format!("Не удалось удалить реплику из истории: {error}"))
}

fn memory_history_settings(
    desktop: &Arc<Desktop>,
    enabled: bool,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.set_conversation_history_enabled(enabled)
        .map_err(|error| format!("Не удалось изменить настройку истории: {error}"))?;
    let current = db
        .conversation_history_enabled()
        .map_err(|error| format!("Не удалось прочитать настройку истории: {error}"))?;
    let count = db
        .conversation_history_count()
        .map_err(|error| format!("Не удалось прочитать число записей: {error}"))?;
    Ok(serde_json::json!({"enabled": current, "count": count}))
}

fn memory_history_status(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let enabled = db
        .conversation_history_enabled()
        .map_err(|error| format!("Не удалось прочитать настройку истории: {error}"))?;
    let count = db
        .conversation_history_count()
        .map_err(|error| format!("Не удалось прочитать число реплик: {error}"))?;
    let retention_days = db
        .conversation_history_retention_days()
        .map_err(|error| format!("Не удалось прочитать срок хранения: {error}"))?;
    Ok(serde_json::json!({"enabled": enabled, "count": count, "retentionDays": retention_days}))
}

fn memory_history_clear(desktop: &Arc<Desktop>) -> Result<usize, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.clear_conversation_history()
        .map_err(|error| format!("Не удалось очистить историю: {error}"))
}

fn memory_history_retention(desktop: &Arc<Desktop>, days: u32) -> Result<usize, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.set_conversation_history_retention(days)
        .map_err(|e| e.to_string())
}

fn memory_wiki_search(
    desktop: &Arc<Desktop>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<ixi_memory::wiki::WikiPage>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    db.search_wiki_pages(&query, limit.unwrap_or(30))
        .map_err(|error| error.to_string())
}

fn memory_wiki_page(
    desktop: &Arc<Desktop>,
    slug: String,
) -> Result<Option<ixi_memory::wiki::WikiPage>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    db.wiki_page(&slug).map_err(|error| error.to_string())
}

fn memory_wiki_save(
    desktop: &Arc<Desktop>,
    title: String,
    body: String,
    source: Option<String>,
) -> Result<ixi_memory::wiki::WikiPage, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    db.save_wiki_page(&title, &body, source.as_deref().unwrap_or("user-explicit"))
        .map_err(|error| error.to_string())
}

fn memory_wiki_delete(desktop: &Arc<Desktop>, slug: String) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    db.delete_wiki_page(&slug)
        .map_err(|error| error.to_string())
}

fn clipboard_history_status(
    desktop: &Arc<Desktop>,
) -> Result<ixi_memory::clipboard_history::ClipboardSettings, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.clipboard_settings()
        .map_err(|error| format!("Не удалось прочитать настройки буфера: {error}"))
}

fn clipboard_history_auto_capture(
    desktop: &Arc<Desktop>,
    enabled: bool,
    poll_ms: Option<u32>,
) -> Result<serde_json::Value, String> {
    if enabled && desktop.platform.is_none() {
        return Err(
            "Автоматический сбор буфера недоступен: платформенный clipboard service не запущен"
                .to_string(),
        );
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let history = db.clipboard_settings().map_err(|e| e.to_string())?;
    if enabled && !history.enabled {
        return Err("Сначала включите основную opt-in историю буфера".to_string());
    }
    let (current, current_poll) = db.clipboard_auto_capture().map_err(|e| e.to_string())?;
    let poll_ms = poll_ms.unwrap_or(current_poll);
    if !(500..=10_000).contains(&poll_ms) {
        return Err("Интервал автоопроса должен быть от 500 до 10000 мс".to_string());
    }
    let poll = db
        .set_clipboard_auto_capture(enabled, poll_ms)
        .map_err(|e| e.to_string())?;
    if enabled {
        spawn_clipboard_watcher(Arc::clone(desktop));
    }
    Ok(serde_json::json!({"enabled": enabled, "pollMs": poll, "previouslyEnabled": current}))
}

fn clipboard_history_auto_status(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let (enabled, poll_ms) = db.clipboard_auto_capture().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({"enabled": enabled, "pollMs": poll_ms,
        "note": if enabled { "Фоновый автоопрос включён; содержимое фильтруется правилами privacy." } else { "Автоопрос выключен." }}))
}

fn spawn_clipboard_watcher(desktop: Arc<Desktop>) {
    if desktop
        .clipboard_watcher_started
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    std::thread::spawn(move || {
        let mut previous = None::<String>;
        loop {
            let db = match ixi_memory::MemoryDb::open_secure(&desktop.memory_path) {
                Ok(db) => db,
                Err(_) => {
                    desktop
                        .clipboard_watcher_started
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
            };
            let (enabled, poll_ms) = match db.clipboard_auto_capture() {
                Ok(settings) => settings,
                Err(_) => {
                    desktop
                        .clipboard_watcher_started
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
            };
            let settings = match db.clipboard_settings() {
                Ok(settings) => settings,
                Err(_) => {
                    desktop
                        .clipboard_watcher_started
                        .store(false, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
            };
            if !enabled || !settings.enabled {
                previous = None;
                std::thread::sleep(std::time::Duration::from_millis(u64::from(
                    poll_ms.clamp(500, 10_000),
                )));
                continue;
            }
            if let Some(platform) = desktop.platform.as_ref() {
                let active = platform.windows().active().ok().flatten();
                if active.as_ref().is_some_and(|window| {
                    window.title.to_lowercase().contains("password")
                        || window.title.to_lowercase().contains("парол")
                        || window.title.to_lowercase().contains("credential")
                }) {
                    previous = None;
                    std::thread::sleep(std::time::Duration::from_millis(u64::from(
                        poll_ms.clamp(500, 10_000),
                    )));
                    continue;
                }
                if let Ok(content) = platform.clipboard().get_text() {
                    if previous.as_deref() != Some(content.as_str()) {
                        let source_app = active
                            .and_then(|window| window.process_id)
                            .and_then(|pid| platform.processes().get(pid).ok())
                            .and_then(|process| process.executable)
                            .and_then(|path| {
                                path.file_name()
                                    .map(|name| name.to_string_lossy().to_string())
                            })
                            .unwrap_or_else(|| "unknown".to_string());
                        let _ = db.capture_clipboard(&content, &source_app);
                        previous = Some(content);
                    }
                }
            } else {
                desktop
                    .clipboard_watcher_started
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(u64::from(
                poll_ms.clamp(500, 10_000),
            )));
        }
    });
}

fn clipboard_history_settings(
    desktop: &Arc<Desktop>,
    enabled: bool,
    retention_days: Option<u32>,
    max_items: Option<u32>,
) -> Result<ixi_memory::clipboard_history::ClipboardSettings, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    if let (Some(retention), Some(max_items)) = (retention_days, max_items) {
        if !(1..=90).contains(&retention) || !(10..=5000).contains(&max_items) {
            return Err("Срок буфера должен быть 1–90 дней, лимит — 10–5000 записей".to_string());
        }
        db.set_clipboard_limits(retention, max_items)
            .map_err(|error| format!("Не удалось изменить лимиты буфера: {error}"))?;
    } else if retention_days.is_some() || max_items.is_some() {
        return Err("лимиты срока и числа записей нужно задавать вместе".to_string());
    }
    db.set_clipboard_enabled(enabled)
        .map_err(|error| format!("Не удалось изменить настройку буфера: {error}"))?;
    db.clipboard_settings()
        .map_err(|error| format!("Не удалось прочитать настройки буфера: {error}"))
}

fn clipboard_history_capture(desktop: &Arc<Desktop>) -> Result<Option<i64>, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Буфер обмена недоступен на этой платформе".to_string())?;
    let active = platform.windows().active().ok().flatten();
    if active.as_ref().is_some_and(|window| {
        window.title.to_lowercase().contains("password")
            || window.title.to_lowercase().contains("парол")
            || window.title.to_lowercase().contains("credential")
    }) {
        return Ok(None);
    }
    let content = platform
        .clipboard()
        .get_text()
        .map_err(|error| format!("Не удалось прочитать буфер обмена: {error}"))?;
    let source_app = active
        .and_then(|window| window.process_id)
        .and_then(|pid| platform.processes().get(pid).ok())
        .and_then(|process| process.executable)
        .and_then(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.capture_clipboard(&content, &source_app)
        .map_err(|error| format!("Не удалось записать фрагмент: {error}"))
}

fn clipboard_history_search(
    desktop: &Arc<Desktop>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<ixi_memory::clipboard_history::ClipboardItem>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.search_clipboard(&query, limit.unwrap_or(50))
        .map_err(|error| format!("Поиск буфера не выполнен: {error}"))
}

fn clipboard_history_pin(desktop: &Arc<Desktop>, id: i64, pinned: bool) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.set_clipboard_pinned(id, pinned)
        .map_err(|error| format!("Не удалось изменить закрепление: {error}"))
}

fn clipboard_history_forget(desktop: &Arc<Desktop>, id: i64) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.forget_clipboard_item(id)
        .map_err(|error| format!("Не удалось удалить фрагмент: {error}"))
}

fn clipboard_history_clear(desktop: &Arc<Desktop>) -> Result<usize, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.clear_clipboard_history()
        .map_err(|error| format!("Не удалось очистить историю буфера: {error}"))
}

fn clipboard_history_exclude(
    desktop: &Arc<Desktop>,
    executable: String,
    excluded: bool,
) -> Result<Vec<String>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.set_clipboard_exclusion(&executable, excluded)
        .map_err(|error| format!("Не удалось изменить исключение приложения: {error}"))?;
    db.clipboard_exclusions()
        .map_err(|error| format!("Не удалось прочитать исключения: {error}"))
}

fn clipboard_history_exclusions(desktop: &Arc<Desktop>) -> Result<Vec<String>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.clipboard_exclusions()
        .map_err(|error| format!("Не удалось прочитать исключения: {error}"))
}

fn system_processes(
    desktop: &Arc<Desktop>,
    query: Option<String>,
) -> Result<Vec<ixi_platform::ProcessInfo>, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Список процессов недоступен на этой платформе".to_string())?;
    let needle = query.unwrap_or_default().to_lowercase();
    platform
        .processes()
        .list()
        .map(|items| {
            items
                .into_iter()
                .filter(|item| needle.is_empty() || item.name.to_lowercase().contains(&needle))
                .take(1000)
                .collect()
        })
        .map_err(|error| format!("Не удалось прочитать процессы: {error}"))
}

fn system_windows(desktop: &Arc<Desktop>) -> Result<Vec<ixi_platform::WindowInfo>, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Список окон недоступен на этой платформе".to_string())?;
    platform
        .windows()
        .list()
        .map_err(|error| format!("Не удалось прочитать окна: {error}"))
}

fn system_services(desktop: &Arc<Desktop>) -> Result<Vec<ixi_platform::UnitStatus>, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Список служб недоступен на этой платформе".to_string())?;
    platform
        .services()
        .units()
        .map_err(|error| format!("Не удалось прочитать службы: {error}"))
}

fn system_process_terminate(
    desktop: &Arc<Desktop>,
    pid: u32,
    confirm: bool,
    force: Option<bool>,
) -> Result<(), String> {
    if !confirm {
        return Err("Завершение процесса отменено: требуется явное подтверждение".to_string());
    }
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Управление процессами недоступно на этой платформе".to_string())?;
    let process = platform
        .processes()
        .get(pid)
        .map_err(|error| format!("Процесс {pid} не найден: {error}"))?;
    if process.name.eq_ignore_ascii_case("system") || pid == std::process::id() {
        return Err("Завершение системного процесса или самого IXI запрещено".to_string());
    }
    if process.executable.as_ref().is_some_and(|path| {
        let value = path.to_string_lossy().to_lowercase();
        value.starts_with("c:\\windows\\system32\\") || value.starts_with("c:\\windows\\syswow64\\")
    }) {
        return Err(
            "Завершение процесса из Windows system directory запрещено этой версией".to_string(),
        );
    }
    platform
        .processes()
        .terminate(pid, force.unwrap_or(false))
        .map_err(|error| format!("Процесс {} ({pid}) не завершён: {error}", process.name))
}

fn filesystem_roots(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.filesystem_roots_including_disabled()
        .map(|items| {
            items
                .into_iter()
                .map(|(path, enabled)| serde_json::json!({"path": path, "enabled": enabled}))
                .collect()
        })
        .map_err(|e| e.to_string())
}

fn filesystem_root_set(
    desktop: &Arc<Desktop>,
    path: String,
    enabled: bool,
) -> Result<Vec<String>, String> {
    let canonical = std::path::Path::new(path.trim())
        .canonicalize()
        .map_err(|e| format!("Каталог не найден или недоступен: {e}"))?;
    if !canonical.is_dir() {
        return Err("Разрешённый корень должен быть каталогом".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let root = canonical.to_string_lossy().to_string();
    db.set_filesystem_root(&root, enabled)
        .map_err(|e| e.to_string())?;
    if !enabled {
        db.remove_filesystem_root_index(&root)
            .map_err(|e| e.to_string())?;
    }
    db.filesystem_roots().map_err(|e| e.to_string())
}

fn filesystem_index(
    desktop: &Arc<Desktop>,
    root: String,
    max_files: Option<usize>,
) -> Result<serde_json::Value, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Файловый сервис недоступен".to_string())?;
    let canonical = std::path::Path::new(&root)
        .canonicalize()
        .map_err(|e| format!("Корень не найден: {e}"))?;
    if !canonical.is_dir() {
        return Err("Путь должен быть каталогом".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let approved = db.filesystem_roots().map_err(|e| e.to_string())?;
    let approved = approved
        .iter()
        .any(|path| std::path::Path::new(path) == canonical);
    if !approved {
        return Err("Сначала явно добавьте каталог в разрешённые корни".to_string());
    }
    let limit = max_files.unwrap_or(20_000).clamp(1, 100_000);
    let mut stack = vec![canonical.clone()];
    let mut batch = Vec::new();
    let mut seen_paths = Vec::new();
    let mut skipped = 0usize;
    while let Some(dir) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry
                .file_type()
                .map(|kind| kind.is_symlink())
                .unwrap_or(true)
            {
                skipped += 1;
                continue;
            }
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            if !path.starts_with(&canonical) {
                skipped += 1;
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(value) if value.is_file() => value,
                _ => {
                    skipped += 1;
                    continue;
                }
            };
            let name = entry.file_name().to_string_lossy().to_string();
            let extension = path
                .extension()
                .map(|v| v.to_string_lossy().to_string())
                .unwrap_or_default();
            let modified_ms = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|value| value.as_millis() as i64)
                .unwrap_or(0);
            batch.push(ixi_memory::filesystem::IndexedFile {
                path: path.to_string_lossy().to_string(),
                name,
                extension,
                size_bytes: metadata.len(),
                modified_ms,
            });
            seen_paths.push(path.to_string_lossy().to_string());
            if batch.len() >= limit {
                break;
            }
        }
        if batch.len() >= limit {
            break;
        }
    }
    // Повторная platform-path проверка каждого результата перед записью.
    let safe = batch
        .into_iter()
        .filter(|file| std::path::Path::new(&file.path).starts_with(&canonical))
        .collect::<Vec<_>>();
    let indexed = db
        .index_filesystem_batch(&safe)
        .map_err(|e| e.to_string())?;
    let removed = db
        .prune_filesystem_index(&canonical.to_string_lossy(), &seen_paths)
        .map_err(|e| e.to_string())?;
    let _ = platform;
    Ok(
        serde_json::json!({"root": canonical, "indexed": indexed, "removedStale": removed, "skipped": skipped, "truncated": indexed >= limit}),
    )
}

fn filesystem_search(
    desktop: &Arc<Desktop>,
    query: String,
    extension: Option<String>,
    modified_after_ms: Option<i64>,
    limit: Option<usize>,
) -> Result<Vec<ixi_memory::filesystem::IndexedFile>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let roots = db
        .filesystem_roots()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    db.search_filesystem(
        &query,
        extension.as_deref(),
        modified_after_ms,
        limit.unwrap_or(100),
    )
    .map(|files| {
        files
            .into_iter()
            .filter(|file| {
                let path = std::path::Path::new(&file.path);
                path.is_file() && roots.iter().any(|root| path.starts_with(root))
            })
            .collect()
    })
    .map_err(|e| e.to_string())
}

fn filesystem_move_preview(
    desktop: &Arc<Desktop>,
    paths_json: String,
    target: String,
) -> Result<ixi_memory::filesystem::FileMovePreview, String> {
    let paths: Vec<String> = serde_json::from_str(&paths_json)
        .map_err(|error| format!("Список путей не JSON: {error}"))?;
    if paths.is_empty() || paths.len() > 500 {
        return Err("Разрешено от 1 до 500 файлов в одном preview".to_string());
    }
    let unique = paths.iter().collect::<std::collections::HashSet<_>>();
    if unique.len() != paths.len() {
        return Err("Список источников содержит повторяющиеся пути".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let roots = db
        .filesystem_roots()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    let target = std::path::Path::new(&target)
        .canonicalize()
        .map_err(|e| format!("Каталог назначения недоступен: {e}"))?;
    let root = roots
        .iter()
        .find(|root| target.starts_with(root))
        .ok_or_else(|| "Назначение должно находиться внутри разрешённого корня".to_string())?;
    let mut safe_paths = Vec::new();
    for path in paths {
        let raw = std::path::Path::new(&path);
        if std::fs::symlink_metadata(raw)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(true)
        {
            return Err(format!(
                "Символические ссылки не разрешены в файловых операциях: {}",
                raw.display()
            ));
        }
        let canonical = raw
            .canonicalize()
            .map_err(|e| format!("Путь недоступен: {e}"))?;
        if !canonical.is_file() || !canonical.starts_with(root) || canonical == target {
            return Err(format!(
                "Источник должен быть обычным файлом внутри разрешённого корня: {}",
                canonical.display()
            ));
        }
        safe_paths.push(canonical.to_string_lossy().to_string());
    }
    let filenames = safe_paths
        .iter()
        .filter_map(|path| std::path::Path::new(path).file_name())
        .collect::<std::collections::HashSet<_>>();
    if filenames.len() != safe_paths.len() {
        return Err("В выбранном наборе есть одинаковые имена файлов; перемещение столкнётся по имени назначения".to_string());
    }
    let token = ixi_memory::new_correlation_id();
    db.create_filesystem_preview(
        &token,
        &root.to_string_lossy(),
        &target.to_string_lossy(),
        &safe_paths,
    )
    .map_err(|e| e.to_string())
}

fn filesystem_move_commit(
    desktop: &Arc<Desktop>,
    token: String,
    confirm: bool,
) -> Result<serde_json::Value, String> {
    if !confirm {
        if let Ok(db) = ixi_memory::MemoryDb::open_secure(&desktop.memory_path) {
            let _ = db.discard_filesystem_preview(&token);
        }
        return Err("Перемещение отменено: требуется явное подтверждение".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let preview = db
        .claim_filesystem_preview(&token)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            "Preview истёк, уже использован или не найден; создайте его заново".to_string()
        })?;
    let roots = db
        .filesystem_roots()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    let source_root = std::path::PathBuf::from(&preview.source_root)
        .canonicalize()
        .map_err(|e| {
            let _ = db.discard_filesystem_preview(&token);
            e.to_string()
        })?;
    let target_root = std::path::PathBuf::from(&preview.target_root)
        .canonicalize()
        .map_err(|e| {
            let _ = db.discard_filesystem_preview(&token);
            e.to_string()
        })?;
    if !roots.contains(&source_root) || !target_root.starts_with(&source_root) {
        let _ = db.discard_filesystem_preview(&token);
        return Err("Разрешённый корень изменился; повторите preview".to_string());
    }
    db.begin_file_move(&token)
        .map_err(|error| format!("Не удалось создать журнал операции: {error}"))?;
    let mut moved = Vec::new();
    for source_path in &preview.files {
        let operation = (|| -> Result<serde_json::Value, String> {
            let raw = std::path::PathBuf::from(source_path);
            if std::fs::symlink_metadata(&raw)
                .map(|metadata| metadata.file_type().is_symlink())
                .unwrap_or(true)
            {
                return Err(format!(
                    "Источник стал символической ссылкой: {}",
                    raw.display()
                ));
            }
            let source = raw.canonicalize().map_err(|e| e.to_string())?;
            if !source.starts_with(&source_root) || !source.is_file() {
                return Err("Источник изменился после preview".to_string());
            }
            if source.starts_with(&target_root) {
                return Err("Источник находится внутри каталога назначения".to_string());
            }
            let name = source
                .file_name()
                .ok_or_else(|| "Некорректное имя файла".to_string())?;
            let destination = target_root.join(name);
            if destination.exists() {
                return Err(format!(
                    "Назначение уже существует: {}",
                    destination.display()
                ));
            }
            let target_meta = std::fs::symlink_metadata(&target_root)
                .map_err(|error| format!("Каталог назначения недоступен: {error}"))?;
            if target_meta.file_type().is_symlink() || !target_meta.is_dir() {
                return Err("Каталог назначения изменён или является ссылкой".to_string());
            }
            let intent = serde_json::json!({"from": source, "to": destination});
            db.append_file_move_intent(&token, &intent)
                .map_err(|error| format!("Не удалось записать intent перемещения: {error}"))?;
            std::fs::rename(&source, &destination)
                .map_err(|e| format!("Перемещение остановлено: {e}"))?;
            Ok(intent)
        })();
        match operation {
            Ok(operation) => moved.push(operation),
            Err(error) => {
                let recovery_plan = db
                    .file_move_operations(&token)
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let completed = recovery_plan
                    .iter()
                    .filter(|operation| {
                        operation
                            .get("from")
                            .and_then(serde_json::Value::as_str)
                            .zip(operation.get("to").and_then(serde_json::Value::as_str))
                            .is_some_and(|(from, to)| {
                                !std::path::Path::new(from).exists()
                                    && std::path::Path::new(to).is_file()
                            })
                    })
                    .cloned()
                    .collect::<Vec<_>>();
                let rollback_errors = rollback_file_moves(&completed);
                if rollback_errors.is_empty() {
                    let _ = db.mark_file_move_recovered(&token);
                }
                if !rollback_errors.is_empty() {
                    let journal = serde_json::json!({"token": token, "moved": completed, "rollbackErrors": rollback_errors});
                    let _ = std::fs::write(
                        desktop
                            .memory_path
                            .with_file_name(format!("move-recovery-{token}.json")),
                        journal.to_string(),
                    );
                }
                return if rollback_errors.is_empty() {
                    Err(error)
                } else {
                    Err(format!(
                        "{error}; частичный откат не завершён: {}",
                        rollback_errors.join("; ")
                    ))
                };
            }
        }
    }
    match db.complete_file_move(&token) {
        Ok(true) => {}
        Ok(false) => return Err(
            "Перемещение выполнено, но статус журнала не изменён; восстановление доступно по token"
                .to_string(),
        ),
        Err(error) => {
            return Err(format!(
            "Перемещение выполнено, но журнал не закрыт: {error}; используйте file_recover с token"
        ))
        }
    }
    Ok(serde_json::json!({"token": token, "moved": moved}))
}

fn rollback_file_moves(operations: &[serde_json::Value]) -> Vec<String> {
    let mut errors = Vec::new();
    for operation in operations.iter().rev() {
        let from = operation.get("from").and_then(serde_json::Value::as_str);
        let to = operation.get("to").and_then(serde_json::Value::as_str);
        let (Some(from), Some(to)) = (from, to) else {
            errors.push("повреждена запись пути".to_string());
            continue;
        };
        let from = std::path::Path::new(from);
        let to = std::path::Path::new(to);
        if from.exists() || !to.is_file() {
            errors.push(format!(
                "источник или целевой файл изменился: {}",
                to.display()
            ));
            continue;
        }
        if std::fs::symlink_metadata(to)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(true)
        {
            errors.push(format!(
                "символическая ссылка вместо файла: {}",
                to.display()
            ));
            continue;
        }
        if let Err(error) = std::fs::rename(to, from) {
            errors.push(format!("{}: {error}", to.display()));
        }
    }
    errors
}

fn file_recover(desktop: &Arc<Desktop>, token: String) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let operations = match db.file_move_operations(&token).map_err(|e| e.to_string())? {
        Some(operations) => operations,
        None => {
            let journal_path = desktop
                .memory_path
                .with_file_name(format!("move-recovery-{token}.json"));
            let text = std::fs::read_to_string(&journal_path)
                .map_err(|_| "Операция перемещения не найдена или уже восстановлена".to_string())?;
            let journal: serde_json::Value = serde_json::from_str(&text)
                .map_err(|error| format!("Журнал восстановления повреждён: {error}"))?;
            journal
                .get("moved")
                .and_then(serde_json::Value::as_array)
                .cloned()
                .ok_or_else(|| "В журнале восстановления нет списка перемещений".to_string())?
        }
    };
    let operation_status = db
        .file_move_status(&token)
        .map_err(|error| error.to_string())?;
    if operation_status.as_deref() == Some("recovered") {
        return Err("Операция уже восстановлена".to_string());
    }
    if operations.is_empty() {
        let _ = db.mark_file_move_recovered(&token);
        return Ok(serde_json::json!({"token": token, "recovered": 0}));
    }
    let roots = db
        .filesystem_roots()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    let mut completed_operations = Vec::new();
    for operation in &operations {
        let from = operation
            .get("from")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "В журнале отсутствует исходный путь".to_string())?;
        let to = operation
            .get("to")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| "В журнале отсутствует целевой путь".to_string())?;
        let from = std::path::Path::new(from);
        let to = std::path::Path::new(to);
        if std::fs::symlink_metadata(to)
            .map(|metadata| metadata.file_type().is_symlink())
            .unwrap_or(true)
        {
            return Err(format!(
                "Символическая ссылка блокирует восстановление: {}",
                to.display()
            ));
        }
        let from_parent = from
            .parent()
            .and_then(|path| path.canonicalize().ok())
            .ok_or_else(|| "Исходный каталог больше недоступен".to_string())?;
        let to_parent = to
            .parent()
            .and_then(|path| path.canonicalize().ok())
            .ok_or_else(|| "Каталог перенесённого файла больше недоступен".to_string())?;
        if !roots
            .iter()
            .any(|root| from_parent.starts_with(root) && to_parent.starts_with(root))
        {
            return Err(
                "Восстановление возможно только внутри текущего разрешённого корня".to_string(),
            );
        }
        match (from.exists(), to.exists()) {
            (true, false) => continue, // durable intent записан, rename не состоялся
            (false, true) if to.is_file() => completed_operations.push(operation.clone()),
            _ => {
                return Err(format!(
                    "Безопасный откат невозможен: {} или {} изменён",
                    from.display(),
                    to.display()
                ))
            }
        }
    }
    if completed_operations.is_empty() {
        let _ = db.mark_file_move_recovered(&token);
        return Ok(serde_json::json!({"token": token, "recovered": 0}));
    }
    let errors = rollback_file_moves(&completed_operations);
    if !errors.is_empty() {
        return Err(format!(
            "Восстановление выполнено не полностью: {}",
            errors.join("; ")
        ));
    }
    let _ = db.mark_file_move_recovered(&token);
    let journal_path = desktop
        .memory_path
        .with_file_name(format!("move-recovery-{token}.json"));
    let _ = std::fs::remove_file(journal_path);
    Ok(serde_json::json!({"token": token, "recovered": completed_operations.len()}))
}

fn window_layouts(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.window_layouts()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(name, json)| {
            let windows: serde_json::Value =
                serde_json::from_str(&json).map_err(|e| e.to_string())?;
            Ok(serde_json::json!({"name": name, "windows": windows}))
        })
        .collect()
}

fn window_layout_save(desktop: &Arc<Desktop>, name: String) -> Result<usize, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Окна недоступны на этой платформе".to_string())?;
    let windows = platform
        .windows()
        .list()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|window| window.visible && !window.title.trim().is_empty())
        .take(64)
        .map(|window| serde_json::json!({"title": window.title, "processId": window.process_id}))
        .collect::<Vec<_>>();
    if windows.is_empty() {
        return Err("Нет видимых окон для сохранения".to_string());
    }
    let json = serde_json::to_string(&windows).map_err(|e| e.to_string())?;
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.save_window_layout(&name, &json)
        .map_err(|e| e.to_string())?;
    Ok(windows.len())
}

fn window_layout_apply(desktop: &Arc<Desktop>, name: String) -> Result<serde_json::Value, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Окна недоступны на этой платформе".to_string())?;
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let (json_name, layout) = db
        .window_layouts()
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|(layout_name, _)| layout_name == &name)
        .ok_or_else(|| "Раскладка не найдена".to_string())?;
    let expected: Vec<serde_json::Value> =
        serde_json::from_str(&layout).map_err(|e| e.to_string())?;
    let current = platform.windows().list().map_err(|e| e.to_string())?;
    let mut focused = 0usize;
    let mut missing = Vec::new();
    for entry in expected {
        let title = entry
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let pid = entry
            .get("processId")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok());
        match current
            .iter()
            .find(|window| window.title == title && window.process_id == pid)
        {
            Some(window) => {
                platform
                    .windows()
                    .focus(window.id)
                    .map_err(|e| e.to_string())?;
                focused += 1;
            }
            None => missing.push(title.to_string()),
        }
    }
    Ok(
        serde_json::json!({"name": json_name, "focused": focused, "missing": missing,
        "note": "Windows-only focus restoration; precise tiling/virtual desktops are not available in the platform contract."}),
    )
}

fn power_schedule_list(_desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    // Старые строки БД не являются действующими расписаниями: возвращать их
    // как активные означало бы обещать выполнение, которого больше нет.
    Ok(serde_json::json!([]))
}

fn power_schedule_add(_desktop: &Arc<Desktop>, action: String, at_ms: i64) -> Result<i64, String> {
    if !matches!(action.as_str(), "sleep" | "hibernate") {
        return Err(
            "Поддерживаются только sleep и hibernate; действие не запланировано".to_string(),
        );
    }
    if at_ms <= ixi_memory::now_millis() {
        return Err("Время расписания должно быть в будущем".to_string());
    }
    Err("Выполнение сна/гибернации этим ядром не поддержано: расписание не создано и действие не будет выполнено автоматически".to_string())
}

fn power_schedule_remove(_desktop: &Arc<Desktop>, _id: i64) -> Result<bool, String> {
    Err("Расписания сна/гибернации не создаются этой версией; удалять нечего".to_string())
}

fn system_temperature(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let Some(platform) = desktop.platform.as_ref() else {
        return Ok(
            serde_json::json!({"available": false, "sensors": [], "note": "Платформенные датчики недоступны"}),
        );
    };
    let sensors = platform.temperatures();
    Ok(temperature_report(sensors))
}

fn temperature_report(sensors: Vec<ixi_platform::TemperatureReading>) -> serde_json::Value {
    serde_json::json!({
        "available": !sensors.is_empty(),
        "sensors": sensors,
        "note": if sensors.is_empty() {
            "Реальные температурные датчики не обнаружены; значения не симулируются."
        } else {
            "Температуры получены от платформенных датчиков."
        },
    })
}

fn macro_save(
    desktop: &Arc<Desktop>,
    name: String,
    steps_json: String,
) -> Result<ixi_memory::feature_store::UserMacro, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    if db
        .user_macro_by_name(name.trim())
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Err(
            "Макрос с таким названием уже существует; удалите его явно перед повторной записью"
                .to_string(),
        );
    }
    db.save_user_macro(&name, &steps_json)
        .map_err(|e| e.to_string())
}

fn macro_list(desktop: &Arc<Desktop>) -> Result<Vec<ixi_memory::feature_store::UserMacro>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.user_macros().map_err(|e| e.to_string())
}

fn macro_set_enabled(desktop: &Arc<Desktop>, id: String, enabled: bool) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.set_user_macro_enabled_checked(&id, enabled)
        .map_err(|e| e.to_string())
}

fn macro_preview(desktop: &Arc<Desktop>, id: String) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let item = db
        .user_macro(&id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Макрос не найден".to_string())?;
    Ok(
        serde_json::json!({"macro": item, "executable": item.enabled,
        "note": "Показан сохранённый план. Макрос выполняется шаг за шагом через мост инструментов: каждый шаг проходит проверку разрешений, первый сбой останавливает запуск. Файловые шаги отменяются командой file.undo."}),
    )
}

fn macro_run(
    desktop: &Arc<Desktop>,
    id: String,
    confirm: bool,
) -> Result<serde_json::Value, String> {
    if !confirm {
        return Err("Запуск отменён: требуется явное подтверждение".to_string());
    }
    let db = Arc::new(
        ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?,
    );
    macros::run_macro(&db, &id).map(|report| report.to_json())
}

fn macro_delete(desktop: &Arc<Desktop>, id: String) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.delete_user_macro(&id).map_err(|e| e.to_string())
}

fn prompt_eval_runs(
    desktop: &Arc<Desktop>,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.prompt_eval_runs(limit.unwrap_or(50))
        .map_err(|e| e.to_string())
}

fn prompt_eval_save(
    desktop: &Arc<Desktop>,
    dataset_id: String,
    candidate_a: String,
    candidate_b: String,
    metrics_json: String,
    seed: i64,
) -> Result<String, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.save_prompt_eval(&dataset_id, &candidate_a, &candidate_b, &metrics_json, seed)
        .map_err(|e| e.to_string())
}

fn evolution_schedule(
    desktop: &Arc<Desktop>,
    name: String,
    specification: String,
) -> Result<String, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.save_schedule_draft(&name, &specification)
        .map_err(|e| e.to_string())
}

fn evolution_schedule_list(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.schedule_drafts().map_err(|e| e.to_string())
}

fn evolution_schedule_set(
    desktop: &Arc<Desktop>,
    id: String,
    enabled: bool,
) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.set_schedule_enabled(&id, enabled)
        .map_err(|e| e.to_string())
}

fn evolution_schedule_delete(desktop: &Arc<Desktop>, id: String) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.delete_schedule_draft(&id).map_err(|e| e.to_string())
}

fn smarthome_devices(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT id, label, capabilities_json, allowed FROM smart_home_devices ORDER BY label")?;
        let rows = stmt.query_map([], |row| {
            let capabilities: String = row.get(2)?;
            Ok(serde_json::json!({"id": row.get::<_, String>(0)?, "label": row.get::<_, String>(1)?,
                "capabilities": serde_json::from_str::<serde_json::Value>(&capabilities).unwrap_or(serde_json::Value::Null),
                "allowed": row.get::<_, i64>(3)? != 0, "connected": false}))
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(ixi_memory::DbError::from)
    }).map_err(|e| e.to_string())
}

fn smarthome_state(
    _desktop: &Arc<Desktop>,
    _device_id: String,
) -> Result<serde_json::Value, String> {
    Err(
        "Локальный MQTT/Home Assistant адаптер не подключён; состояние устройства не симулируется"
            .to_string(),
    )
}

fn smarthome_command(
    _desktop: &Arc<Desktop>,
    _device_id: String,
    _action: String,
    confirm: bool,
) -> Result<serde_json::Value, String> {
    if !confirm {
        return Err("Команда устройству отменена без явного подтверждения".to_string());
    }
    Err("Команда не отправлена: адаптер умного дома не подключён".to_string())
}

fn mobile_pairing_status(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.with_conn(|conn| {
        conn.execute("INSERT OR IGNORE INTO mobile_pairing_settings(singleton, enabled, port) VALUES (1, 0, 0)", [])?;
        let (_enabled, port): (i64, u16) = conn.query_row("SELECT enabled, port FROM mobile_pairing_settings WHERE singleton = 1", [], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut stmt = conn.prepare("SELECT id, label, created_ms, last_seen_ms, revoked FROM mobile_pairings ORDER BY created_ms DESC")?;
        let pairings = stmt.query_map([], |row| Ok(serde_json::json!({
            "id": row.get::<_, String>(0)?, "label": row.get::<_, String>(1)?,
            "createdMs": row.get::<_, i64>(2)?, "lastSeenMs": row.get::<_, Option<i64>>(3)?,
            "revoked": row.get::<_, i64>(4)? != 0,
        })))?.collect::<Result<Vec<_>, _>>()?;
        Ok(serde_json::json!({"enabled": false, "configuredPort": port,
            "listenerRunning": false, "pairings": pairings,
            "note": "Pairing listener не реализован и всегда выключен."}))
    }).map_err(|e| e.to_string())
}

fn mobile_pairing_revoke(desktop: &Arc<Desktop>, id: String) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE mobile_pairings SET revoked = 1 WHERE id = ?1",
            [&id],
        )
        .map(|count| count > 0)
        .map_err(ixi_memory::DbError::from)
    })
    .map_err(|e| e.to_string())
}

fn mobile_pairing_enable(_desktop: &Arc<Desktop>, _port: u16) -> Result<serde_json::Value, String> {
    Err("Локальный pairing listener не реализован; сетевой порт не открывался".to_string())
}

fn mobile_pairing_disable(desktop: &Arc<Desktop>) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE mobile_pairing_settings SET enabled = 0, port = 0 WHERE singleton = 1",
            [],
        )
        .map(|count| count > 0)
        .map_err(ixi_memory::DbError::from)
    })
    .map_err(|e| e.to_string())
}

fn calendar_events(
    _desktop: &Arc<Desktop>,
    _from_ms: i64,
    _to_ms: i64,
) -> Result<Vec<serde_json::Value>, String> {
    if _from_ms >= _to_ms {
        return Err("Период календаря должен иметь fromMs < toMs".to_string());
    }
    if _to_ms.saturating_sub(_from_ms) > 366 * 86_400_000 {
        return Err("Период календаря ограничен одним годом".to_string());
    }
    Err("CalDAV клиент не подключён; события календаря недоступны".to_string())
}

fn mail_search(_desktop: &Arc<Desktop>, _query: String) -> Result<Vec<serde_json::Value>, String> {
    Err("IMAP клиент не подключён; поиск писем недоступен".to_string())
}

fn mail_draft(desktop: &Arc<Desktop>, message_id: String, body: String) -> Result<String, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.create_mail_draft(&message_id, &body)
        .map_err(|e| e.to_string())
}

fn mail_draft_list(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.mail_drafts().map_err(|e| e.to_string())
}

fn media_playlist(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    media_queue_list(desktop)
}

fn media_library_add(
    desktop: &Arc<Desktop>,
    uri: String,
    title: String,
    kind: String,
) -> Result<String, String> {
    let path = std::path::Path::new(uri.trim())
        .canonicalize()
        .map_err(|e| format!("Медиафайл недоступен: {e}"))?;
    if !path.is_file() {
        return Err("Медиа URI должен указывать на обычный локальный файл".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let roots = db.filesystem_roots().map_err(|e| e.to_string())?;
    let allowed_root = roots
        .iter()
        .map(|root| {
            std::path::PathBuf::from(root)
                .canonicalize()
                .unwrap_or_else(|_| std::path::PathBuf::from(root))
        })
        .find(|root| path.starts_with(root))
        .ok_or_else(|| {
            "Добавление разрешено только внутри явно одобренного корня файлов".to_string()
        })?;
    let _ = allowed_root;
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(path.to_string_lossy().as_bytes());
    let id = format!("local:{digest:x}");
    db.add_media_item(&id, &title, &path.to_string_lossy(), &kind)
        .map_err(|e| e.to_string())?;
    Ok(id)
}

fn media_queue_add(desktop: &Arc<Desktop>, item_id: String) -> Result<i64, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.enqueue_media(&item_id).map_err(|e| e.to_string())
}

fn media_queue_remove(desktop: &Arc<Desktop>, position: i64) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    db.remove_media_queue_item(position)
        .map_err(|error| error.to_string())
}

fn media_queue_play_next(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let platform = desktop
        .platform
        .as_ref()
        .ok_or_else(|| "Платформенный запуск приложений недоступен".to_string())?;
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    let Some((position, id, title, uri, kind)) =
        db.peek_next_media().map_err(|error| error.to_string())?
    else {
        return Err("Очередь воспроизведения пуста".to_string());
    };
    let path = std::path::Path::new(&uri)
        .canonicalize()
        .map_err(|error| format!("Медиафайл отсутствует: {error}"))?;
    if !path.is_file() {
        return Err("Медиа URI больше не указывает на файл".to_string());
    }
    let roots = db.filesystem_roots().map_err(|error| error.to_string())?;
    let allowed = roots
        .into_iter()
        .filter_map(|root| std::path::PathBuf::from(root).canonicalize().ok())
        .any(|root| path.starts_with(root));
    if !allowed {
        return Err("Медиафайл больше не входит в разрешённый файловый корень".to_string());
    }
    let path_string = path.to_string_lossy().to_string();
    let outcome = platform
        .apps()
        .launch(&ixi_platform::traits::LaunchRequest {
            app: "media.default-player".to_string(),
            args: vec![path_string.clone()],
            working_dir: None,
            wait: false,
        })
        .map_err(|error| format!("Не удалось открыть медиафайл системным приложением: {error}"))?;
    db.remove_media_queue_item(position).map_err(|error| {
        format!(
            "Медиа открыто (PID {}), но элемент очереди не удалён: {error}",
            outcome.pid
        )
    })?;
    desktop.event(
        "media_opened",
        "media",
        format!("Открыт {} ({kind})", title),
        "info",
    );
    Ok(
        serde_json::json!({"position": position, "id": id, "title": title, "uri": path_string,
        "kind": kind, "pid": outcome.pid,
        "note": "Файл передан зарегистрированному системному обработчику; состояние проигрывателя не симулируется."}),
    )
}

fn media_queue_list(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT q.position, m.id, m.title, m.uri, m.kind FROM media_queue q JOIN media_library m ON m.id = q.media_id ORDER BY q.position")?;
        let rows = stmt.query_map([], |row| Ok(serde_json::json!({"position": row.get::<_, i64>(0)?,
            "id": row.get::<_, String>(1)?, "title": row.get::<_, String>(2)?,
            "uri": row.get::<_, String>(3)?, "kind": row.get::<_, String>(4)?})))?;
        rows.collect::<Result<Vec<_>, _>>().map_err(ixi_memory::DbError::from)
    }).map_err(|e| e.to_string())
}

fn integration_list(desktop: &Arc<Desktop>) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.integrations().map_err(|e| e.to_string())
}

fn integration_configure(
    desktop: &Arc<Desktop>,
    kind: String,
    endpoint: String,
    enabled: Option<bool>,
) -> Result<String, String> {
    if enabled.unwrap_or(false) {
        return Err("Интеграцию нельзя включить: сетевой transport и credential vault не реализованы. Адрес не сохранён включённым.".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.configure_integration(&kind, &endpoint, false)
        .map_err(|e| e.to_string())
}

fn integration_test(desktop: &Arc<Desktop>, id: String) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let Some((kind, _, enabled)) = db.integration_endpoint(&id).map_err(|e| e.to_string())? else {
        return Err("Интеграция не найдена".to_string());
    };
    if !enabled {
        return Err("Интеграция выключена; соединение не проверялось".to_string());
    }
    Err(format!("Подключение {} не проверено: транспортный клиент/credential flow ещё не подключён. Никаких сетевых запросов не выполнялось.",
        kind))
}

fn integration_remove(desktop: &Arc<Desktop>, id: String) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    db.remove_integration(&id).map_err(|e| e.to_string())
}

/// Планировщик простоя: перенести повторяющиеся задачи из истории в опыт и
/// вывести черновики навыков из устойчивых последовательностей.
///
/// Запускается вручную или по таймеру в простое; возвращает число записанных
/// паттернов, выведенные навыки и текущую сводку опыта.
fn learning_idle_maintenance(desktop: &Arc<Desktop>) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let written = db.learn_from_task_history(500).map_err(|e| e.to_string())?;
    let derived = derive_skills(&db).map_err(|e| e.to_string())?;
    let stats = db.experience_stats().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "writtenPatterns": written,
        "derivedSkills": derived.len(),
        "skills": derived,
        "stats": stats,
    }))
}

/// Вывести черновики навыков из повторённых последовательностей.
///
/// Берутся только `task_sequence` (порядок шагов — часть навыка) и только те,
/// что повторены не меньше [`ixi_learning::MIN_SEQUENCE_REPEATS`] раз: решение
/// принимает домен, здесь только чтение и запись.
///
/// **Существующие навыки не переписываются.** Навык с тем же набором шагов
/// уже мог быть протестирован или одобрен человеком, а `save_skill` пишет
/// поверх: повторный вывод молча вернул бы его в `draft` — то есть отменил бы
/// решение человека, приняв это за обслуживание.
///
/// Каждый выведенный навык оставляет шаг `skill` в журнале — одной цепочкой на
/// весь проход: просьба одна («обслуживание в простое»), а навыков из неё
/// может выйти несколько.
///
/// # Errors
/// Ошибка SQLite при чтении опыта или записи навыка.
fn derive_skills(db: &ixi_memory::MemoryDb) -> Result<Vec<String>, ixi_memory::DbError> {
    let patterns = db.experience_summary(200)?;
    let existing: std::collections::HashSet<String> = db
        .list_skills()?
        .into_iter()
        .map(|skill| skill.id)
        .collect();
    // Сначала решение, потом запись: цепочка должна читаться как «попросили →
    // получилось», а не «получилось → попросили». Порядок задаёт `seq`, и
    // записать просьбу последней значило бы соврать о причине.
    let planned: Vec<(ixi_learning::Skill, i64)> = patterns
        .iter()
        .filter(|pattern| pattern.kind == "task_sequence")
        .filter_map(|pattern| {
            let steps: Vec<String> = pattern.key.split('>').map(str::to_string).collect();
            let skill = ixi_learning::Skill::from_sequence(&steps, pattern.count)?;
            if existing.contains(&skill.id) {
                return None;
            }
            Some((skill, pattern.count))
        })
        .collect();
    if planned.is_empty() {
        return Ok(Vec::new());
    }
    let chain_id = ixi_memory::new_correlation_id();
    let ids: Vec<String> = planned.iter().map(|(skill, _)| skill.id.clone()).collect();
    let _ = db.journal_record(
        &chain_id,
        &ixi_memory::JournalNote::new(
            ixi_memory::JournalKind::Request,
            "system",
            "обслуживание в простое",
            "ok",
            "trusted",
        )
        .with_payload(serde_json::json!({"derived": ids})),
    );
    let mut created = Vec::new();
    for (skill, repeats) in planned {
        db.save_skill(&skill)?;
        let at_ms = ixi_memory::now_millis();
        let (entity, relations) = ixi_learning::knowledge::requires_of_skill(&skill, at_ms);
        let _ = db.ingest_knowledge(&[entity], &relations, &format!("skill:{}", skill.id));
        let _ = db.journal_record(
            &chain_id,
            &ixi_memory::JournalNote::new(
                ixi_memory::JournalKind::Skill,
                "system",
                &skill.id,
                "ok",
                "trusted",
            )
            .with_payload(serde_json::json!({
                "action": "derive",
                "steps": skill.steps.len(),
                "repeats": repeats,
                "status": skill.status.as_str(),
                // Публикуемость — не то же, что статус: черновик из
                // наблюдений не публикуется, пока человек не проверит его.
                "publishable": skill.can_publish(),
            })),
        );
        created.push(skill.id);
    }
    Ok(created)
}

/// Оценить ответ: явный отзыв человека на цепочку запроса.
///
/// Отзыв пишется дважды и это не дублирование: в хранилище — чтобы его можно
/// было посчитать и отобрать, в цепочку — чтобы рядом с оценкой лежало то,
/// что оценили (решение, действия, проверку). Одна таблица без истории не
/// отвечает на вопрос «за что», одна история без оценки не отвечает «верно ли».
///
/// Цепочка обязана существовать: отзыв без истории повис бы в таблице, и
/// понять, что именно человек счёл неверным, стало бы нельзя.
fn feedback_record(
    desktop: &Arc<Desktop>,
    chain_id: String,
    verdict: String,
    comment: Option<String>,
) -> Result<serde_json::Value, String> {
    let verdict = ixi_learning::Verdict::parse(&verdict)
        .ok_or_else(|| format!("неизвестная оценка «{verdict}»: ожидается up или down"))?;
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let saved = store_feedback(&db, &chain_id, verdict, comment.as_deref().unwrap_or(""))?;
    Ok(feedback_json(&saved))
}

/// Записать отзыв в хранилище и шагом в саму цепочку.
///
/// Обе записи нужны вместе: в таблице отзыв считается и отбирается, в цепочке
/// он лежит рядом с тем, что оценили. Ни одна из двух не заменяет другую.
fn store_feedback(
    db: &ixi_memory::MemoryDb,
    chain_id: &str,
    verdict: ixi_learning::Verdict,
    comment: &str,
) -> Result<ixi_learning::Feedback, String> {
    if db
        .journal_chain(chain_id)
        .map_err(|e| e.to_string())?
        .entries
        .is_empty()
    {
        return Err(format!("цепочки нет: {chain_id}"));
    }
    let saved = db
        .record_feedback(chain_id, verdict, comment)
        .map_err(|e| e.to_string())?;
    if verdict.confirms() {
        let chain = db
            .journal_chain(chain_id)
            .map_err(|error| error.to_string())?;
        let actions: Vec<String> = chain
            .entries
            .iter()
            .filter(|entry| {
                entry.kind == ixi_memory::JournalKind::Verify
                    && entry.status == "ok"
                    && entry
                        .payload
                        .get("status")
                        .and_then(serde_json::Value::as_str)
                        == Some("Ok")
            })
            .map(|entry| format!("{}: подтверждено", entry.subject))
            .collect();
        if !actions.is_empty() {
            record_experience_for_actions_db(db, &actions, chain_id)?;
        }
    }
    let _ = db.journal_record(
        chain_id,
        &ixi_memory::JournalNote::new(
            ixi_memory::JournalKind::Feedback,
            "user",
            "отзыв",
            "ok",
            "trusted",
        )
        .with_payload(serde_json::json!({
            "verdict": verdict.as_str(),
            "comment": saved.comment,
            // «Не так» — не подтверждение: по этому полю видно, можно ли
            // считать ответ образцом, не сверяясь со словарём оценок.
            "confirms": verdict.confirms(),
        })),
    );
    Ok(saved)
}

/// Последние отзывы, свежие сверху.
fn feedback_recent(
    desktop: &Arc<Desktop>,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let items = db
        .feedback_recent(limit.unwrap_or(20))
        .map_err(|e| e.to_string())?;
    Ok(items.iter().map(feedback_json).collect())
}

/// JSON одного отзыва.
fn feedback_json(feedback: &ixi_learning::Feedback) -> serde_json::Value {
    serde_json::json!({
        "chainId": feedback.chain_id,
        "verdict": feedback.verdict.as_str(),
        "comment": feedback.comment,
        "atMs": feedback.at_ms,
    })
}

/// Перевести навык: `test` → Tested, `approve` → Approved, `disable` → Disabled.
///
/// Одобрение возможно только из `Tested` и только для полного навыка.
fn learning_skill_transition(
    desktop: &Arc<Desktop>,
    id: String,
    action: String,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let skill = db.skill(&id).map_err(|e| e.to_string())?;
    // Состояние до перевода нужно журналу: после сохранения в базе останется
    // только новое, и «из чего перевели» пропадёт.
    let before = skill.clone();
    let updated = match action.as_str() {
        "test" => skill.mark_tested(),
        "approve" => skill.approve()?,
        "disable" => skill.disable(),
        other => return Err(format!("неизвестное действие: {other}")),
    };
    db.save_skill(&updated).map_err(|e| e.to_string())?;
    // Шаг пишется после сохранения: журнал свидетельствует о том, что уже
    // произошло, а не о том, что собирались сделать.
    let _ = record_skill_transition(&db, &before, &updated, &action);
    let has_history = db.skill_history_count(&updated.id).unwrap_or(0) > 0;
    Ok(skill_json(&updated, has_history))
}

/// Записать перевод навыка отдельной цепочкой журнала.
///
/// Перевод — команда пользователя, а не продолжение диалога: `correlation_id`
/// из запроса сюда не доходит, поэтому цепочка заводится здесь. Без неё
/// событие «навык одобрен» не оставило бы следа, и на вопрос «когда и из
/// какого состояния навык стал публикуемым» ответить было бы нечем: в
/// `learning_skills` видно только текущее состояние, а предыдущее стирается.
///
/// Цепочка короткая и честная: `request` — что попросили (`test`/`approve`/
/// `disable`/`rollback` и состояние до), `skill` — что получилось (состояние
/// после, версия, публикуемость). Придумывать промежуточные шаги (план,
/// решение) не нужно: их не было — проверку навыка человек запускает кнопкой,
/// а не агент планирует.
///
/// Возвращает идентификатор цепочки; `None`, если записать не удалось —
/// журнал не должен мешать переводу навыка.
fn record_skill_transition(
    db: &ixi_memory::MemoryDb,
    before: &ixi_learning::Skill,
    after: &ixi_learning::Skill,
    action: &str,
) -> Option<String> {
    let chain_id = ixi_memory::new_correlation_id();
    let request = ixi_memory::JournalNote::new(
        ixi_memory::JournalKind::Request,
        "user",
        &after.id,
        "ok",
        "trusted",
    )
    .with_payload(serde_json::json!({
        "action": action,
        "status": before.status.as_str(),
        "version": before.version,
    }));
    db.journal_record(&chain_id, &request).ok()?;
    let outcome = ixi_memory::JournalNote::new(
        ixi_memory::JournalKind::Skill,
        "system",
        &after.id,
        "ok",
        "trusted",
    )
    .with_payload(serde_json::json!({
        "action": action,
        "from": before.status.as_str(),
        "to": after.status.as_str(),
        "version": after.version,
        // Публикуемость — не то же, что статус: `tested` у неполного навыка
        // остаётся `tested`, но одобрить его всё равно нельзя.
        "publishable": after.can_publish(),
    }));
    db.journal_record(&chain_id, &outcome).ok()?;
    Some(chain_id)
}

/// Откатить навык к предыдущей версии (текущая уходит в историю).
fn learning_skill_rollback(
    desktop: &Arc<Desktop>,
    id: String,
) -> Result<serde_json::Value, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let before = db.skill(&id).map_err(|e| e.to_string())?;
    let restored = db.rollback_skill(&id).map_err(|e| e.to_string())?;
    let _ = record_skill_transition(&db, &before, &restored, "rollback");
    let has_history = db.skill_history_count(&restored.id).unwrap_or(0) > 0;
    Ok(skill_json(&restored, has_history))
}

/// Записать эксперимент и сразу принять решение по порогу выигрыша.
fn learning_record_experiment(
    desktop: &Arc<Desktop>,
    hypothesis: String,
    metric: String,
    baseline: f64,
    candidate: f64,
    higher_is_better: Option<bool>,
    min_gain: Option<f64>,
) -> Result<serde_json::Value, String> {
    if hypothesis.trim().is_empty() || metric.trim().is_empty() {
        return Err("нужны гипотеза и метрика".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let id = format!("exp-{}", ixi_memory::now_millis());
    let mut experiment = ixi_learning::Experiment::new(
        id,
        hypothesis,
        metric,
        baseline,
        candidate,
        higher_is_better.unwrap_or(true),
        min_gain.unwrap_or(0.0),
    );
    experiment.evaluate();
    db.save_experiment(&experiment).map_err(|e| e.to_string())?;
    Ok(experiment_json(&experiment))
}

const MAX_SPEECH_CHUNKS: usize = 6;
fn synthesize_chunks(
    primary: &Arc<dyn SpeechService>,
    text: &str,
    speed: u16,
    pitch: i16,
    volume: f32,
    language: &str,
    clone: VoiceReference,
) -> Result<(Vec<u8>, String, bool), String> {
    let total_chars = text.chars().count();
    let truncated = total_chars > MAX_SPEECH_CHARS;
    let mut clipped: String = text.chars().take(MAX_SPEECH_CHARS).collect();
    if truncated {
        clipped.push('…');
    }

    let phrases = ixi_voice::text::ssml_chunks(&clipped, speed, pitch);
    if phrases.is_empty() {
        return Err("Текст не разбился на фразы для синтеза".to_string());
    }
    let limited = truncated || phrases.len() > MAX_SPEECH_CHUNKS;

    let mut parts = Vec::new();
    let mut engine = String::new();
    for phrase in phrases.into_iter().take(MAX_SPEECH_CHUNKS) {
        // Qwen не понимает SSML: акустической модели нужен обычный текст.
        let text = ixi_voice::text::plain_from_ssml(&phrase.text);
        let mut request = SpeechRequest::new(text);
        request.rate = 1.0;
        request.volume = volume;
        request.ssml = false;
        request.language = Some(language.to_string());
        request.clone = Some(clone.clone());

        let wav = primary
            .synthesize(&request)
            .map_err(|error| format!("Озвучка не выполнена: {error}"))?;
        if engine.is_empty() {
            engine = primary.name().to_string();
        }

        let trimmed = ixi_voice::trim_silence(&wav, ixi_voice::pcm::DEFAULT_SILENCE_DBFS);
        parts.push(if trimmed.len() >= 44 { trimmed } else { wav });
    }

    let wav = concat_wav(&parts).ok_or_else(|| "Не удалось склеить WAV-фрагменты".to_string())?;
    Ok((wav, engine, limited))
}

/// Склеить PCM16 WAV-фрагменты одного формата в один WAV.
fn concat_wav(parts: &[Vec<u8>]) -> Option<Vec<u8>> {
    let first = parts.first()?;
    let head = ixi_voice::wav_info(first)?;
    let mut output = first[..head.data_offset].to_vec();
    let mut data_len = 0usize;

    for part in parts {
        let info = ixi_voice::wav_info(part)?;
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
// Медиа-сеанс и погода (панели Командного центра)
// ---------------------------------------------------------------------------

/// Текущий медиасеанс системы (SMTC): музыка/видео/браузер.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MediaNowPlaying {
    /// Название трека или видео.
    title: String,
    /// Исполнитель / канал.
    artist: String,
    /// Приложение-источник (например, `chrome.exe`).
    app: String,
    /// Идёт ли воспроизведение прямо сейчас.
    playing: bool,
}

fn read_now_playing() -> Option<MediaNowPlaying> {
    ixi_platform::now_playing().map(|np| MediaNowPlaying {
        title: np.title,
        artist: np.artist,
        app: np.app,
        playing: np.playing,
    })
}

/// Текущий медиасеанс. `None` — честное «ничего не играет»/недоступно.
fn media_now_playing() -> Option<MediaNowPlaying> {
    read_now_playing()
}

/// Состояние погоды.
///
/// Сетевой источник погоды не подключён (нужен API-ключ; офлайн-принцип без
/// фиктивных данных). Всегда возвращает `unavailable` с объяснением; как только
/// источник будет подключён, панель начнёт показывать реальные данные.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WeatherState {
    /// `unavailable` (источник не подключён) или `ready`.
    status: &'static str,
    /// Город, если известен.
    city: Option<String>,
    /// Температура, °C.
    temperature_c: Option<f32>,
    /// Условие (ясно, облачно, …).
    condition: Option<String>,
    /// Причина, если недоступно.
    note: Option<String>,
}

fn weather() -> WeatherState {
    WeatherState {
        status: "unavailable",
        city: None,
        temperature_c: None,
        condition: None,
        note: Some(
            "Погода не подключена: нужен сетевой источник с ключом. Офлайн — без фиктивных данных."
                .to_string(),
        ),
    }
}

// ---------------------------------------------------------------------------
// Запуск
// ---------------------------------------------------------------------------

fn boot_runtime(desktop: Arc<Desktop>) {
    let config = config_path();
    let profile = desktop.settings.profile.clone();
    let worker = Arc::clone(&desktop);
    let spawned = std::thread::Builder::new()
        .name("ixi-runtime-boot".to_string())
        .spawn(
            move || match ixi_runtime::Runtime::start(&config, &profile) {
                Ok(runtime) => {
                    let degraded = runtime.is_degraded();
                    let message = format!(
                        "Ядро готово, профиль {}{}",
                        runtime.profile(),
                        if degraded {
                            " (ограничения)"
                        } else {
                            ""
                        }
                    );
                    // Слот заполняется ДО события: клиент, который ждёт
                    // `core_ready` и сразу шлёт команду, получал «ядро ещё не
                    // готово» — событие опережало состояние, о котором оно
                    // сообщало.
                    if let Ok(mut slot) = worker.runtime.lock() {
                        *slot = Some(runtime);
                    }
                    worker.event(
                        "core_ready",
                        "runtime",
                        message,
                        if degraded { "warn" } else { "info" },
                    );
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

/// Недавний диалог для связности: целые пары реплик из зашифрованной памяти.
///
/// Каждая реплика обрезана: справка не должна вытеснять инструкцию. Пустая
/// строка — истории нет, сбор выключен или память не открылась.
fn recent_dialogue_context(desktop: &Desktop, turns: usize) -> String {
    let Ok(db) = ixi_memory::MemoryDb::open_secure(&desktop.memory_path) else {
        return String::new();
    };
    let Ok(turns) = db.recent_conversation_turns(turns) else {
        return String::new();
    };
    turns
        .iter()
        .map(|(user, assistant)| {
            format!(
                "— пользователь: {}\n— ты: {}",
                truncate(user, 400),
                truncate(assistant, 400)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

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
        return dir.join("config").join("ixi.toml");
    }
    PathBuf::from("config/ixi.toml")
}

/// Настройки текущего интерфейса: один файл на оба UI.
fn ui_state_path() -> PathBuf {
    ixi_platform::data_dir::data_dir().join("ui-state.txt")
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
            "voice_language" => {
                let value = value.to_ascii_lowercase();
                if matches!(value.as_str(), "auto" | "ru" | "en") {
                    settings.voice_language = value;
                }
            }
            "voice_clone_reference" => {
                settings.voice_clone_reference = value.to_string();
            }
            "voice_clone_text" => {
                settings.voice_clone_text = value.to_string();
            }
            "voice_clone_x_vector" => {
                settings.voice_clone_x_vector = value == "1" || value.eq_ignore_ascii_case("true");
            }
            // Старые ключи VoiceDesign/Silero (`voice_profile`, `voice_instruct*`,
            // `voice_seed`, `voice_mode`, `tts_engine`, `voice_name`) больше не
            // применяются: голос только клонированный. Файл не переписывается.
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
        "voice_language" => {
            let value = value.to_ascii_lowercase();
            if !matches!(value.as_str(), "auto" | "ru" | "en") {
                return Err("Язык голоса: ожидается auto, ru или en".to_string());
            }
            value
        }
        "voice_clone_reference" => {
            if value.chars().count() > 1_000 {
                return Err("Путь к референсу длиннее 1000 символов".to_string());
            }
            value.to_string()
        }
        "voice_clone_text" => {
            if value.chars().count() > 2_000 {
                return Err("Транскрипт референса длиннее 2000 символов".to_string());
            }
            value.to_string()
        }
        "voice_clone_x_vector" => {
            let enabled = value == "1" || value.eq_ignore_ascii_case("true");
            if enabled { "1" } else { "0" }.to_string()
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
        _ => return Err(format!("Неизвестная настройка голоса: {key}")),
    };
    update_ui_state(key, &stored)
}

fn runtime_root() -> PathBuf {
    ixi_platform::data_dir::data_dir().join("runtime")
}

/// Путь к записи-референсу клонирования по умолчанию. Файл кладёт сам
/// пользователь; если его нет, синтез возвращает ошибку, а не другой голос.
fn default_clone_reference() -> String {
    runtime_root()
        .join("qwen3tts")
        .join("voice-clone")
        .join("reference.wav")
        .to_string_lossy()
        .to_string()
}

/// Профиль ресурсов из строки настроек ядра.
fn profile_for(profile: &str) -> ixi_resources::Profile {
    ixi_resources::Profile::parse(profile).unwrap_or(ixi_resources::Profile::Balanced)
}

/// Снимок машины: снимается не чаще раза в минуту.
///
/// Определение видеокарты — это запуск `nvidia-smi`, десятки миллисекунд и
/// лишний процесс. Машина меняется медленно, а снимок нужен мастеру первого
/// запуска на каждом опросе, поэтому он кэшируется.
fn machine_snapshot(desktop: &Arc<Desktop>) -> ixi_resources::SystemSnapshot {
    let mut cache = desktop
        .snapshot
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(snapshot) = cache.as_ref() {
        if snapshot.taken.elapsed() < SNAPSHOT_TTL {
            return snapshot.value.clone();
        }
    }
    let value = ixi_resources::SystemSnapshot::capture();
    *cache = Some(MachineSnapshot {
        taken: Instant::now(),
        value: value.clone(),
    });
    value
}

/// Человекочитаемое имя профиля ресурсов.
fn profile_name(profile: ixi_resources::Profile) -> &'static str {
    match profile {
        ixi_resources::Profile::Eco => "eco",
        ixi_resources::Profile::Balanced => "balanced",
        ixi_resources::Profile::Performance => "performance",
        ixi_resources::Profile::Adaptive => "adaptive",
    }
}

/// Открыть движок Sentinel с манифестом целостности для ключевых файлов.
///
/// Хранилище — `%LOCALAPPDATA%\IXI\runtime\sentinel\sentinel.db`.
/// Манифест эталонов — `integrity.json` рядом с базой: первый запуск
/// записывает контрольные суммы `ui-state.txt` и `config/ixi.toml`,
/// последующие — сравнивают файлы с эталонами. Так эталон появляется один раз
/// и не перезаписывается каждым запуском.
fn open_sentinel() -> Option<ixi_events::SentinelEngine> {
    use ixi_events::{IntegrityManifest, SentinelConfig, SentinelEngine};
    use std::collections::BTreeMap;

    let dir = runtime_root().join("sentinel");
    if std::fs::create_dir_all(&dir).is_err() {
        return None;
    }
    let db_path = dir.join("sentinel.db");
    let manifest_path = dir.join("integrity.json");

    let mut stored: BTreeMap<String, String> = std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();

    let mut manifest = IntegrityManifest::new();
    let mut baseline_changed = false;
    for path in [ui_state_path(), config_path()] {
        if !path.is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let hash = {
            let mut state = 0xcbf2_9ce4_8422_2325_u64;
            for byte in &bytes {
                state ^= u64::from(*byte);
                state = state.wrapping_mul(0x0000_0100_0000_01b3);
            }
            format!("{:016x}", state)
        };
        let key = path.to_string_lossy().to_string();
        match stored.get(&key) {
            Some(expected) => {
                manifest.add(&path, expected.clone());
            }
            None => {
                stored.insert(key, hash);
                baseline_changed = true;
            }
        }
    }
    if baseline_changed {
        let _ = std::fs::write(&manifest_path, serde_json::to_string_pretty(&stored).ok()?);
    }

    let config = SentinelConfig::default();
    SentinelEngine::open(&db_path, &config, manifest).ok()
}

fn memory_entries_from_db(
    db: &ixi_memory::MemoryDb,
    query: Option<&str>,
    category: Option<&str>,
    include_disabled: bool,
    limit: usize,
) -> Result<Vec<MemoryEntryState>, String> {
    let category = category.filter(|value| !value.trim().is_empty());
    let needle = query.unwrap_or_default().trim().to_lowercase();
    // С непустым запросом работает FTS5 (префиксы слов). Отключённые записи
    // остаются доступны только явным переключателем и ищутся подстрокой.
    let (entries, prefiltered) = if needle.is_empty() || include_disabled {
        (
            db.entries(category, include_disabled)
                .map_err(|error| format!("Записи памяти: {error}"))?,
            false,
        )
    } else {
        (
            db.search(&needle, 500)
                .map_err(|error| format!("Поиск по памяти: {error}"))?,
            true,
        )
    };
    let mut items: Vec<MemoryEntryState> = entries
        .into_iter()
        .filter(|entry| match category {
            Some(value) => entry.category == value,
            None => true,
        })
        .filter(|entry| {
            prefiltered
                || needle.is_empty()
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

fn memory_entries(
    desktop: &Arc<Desktop>,
    query: Option<String>,
    category: Option<String>,
    include_disabled: Option<bool>,
    limit: Option<usize>,
) -> Result<Vec<MemoryEntryState>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    memory_entries_from_db(
        &db,
        query.as_deref(),
        category.as_deref(),
        include_disabled.unwrap_or(false),
        limit.unwrap_or(200),
    )
}

/// Похожие записи по локальному hashing-эмбеддингу (без нейромодели).
fn memory_similar(
    desktop: &Arc<Desktop>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<serde_json::Value>, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let hits = db
        .semantic_search(&query, limit.unwrap_or(50))
        .map_err(|error| format!("Поиск похожих: {error}"))?;
    Ok(hits
        .into_iter()
        .map(|hit| {
            serde_json::json!({
                "entry": MemoryEntryState::from(hit.entry),
                "score": hit.score,
            })
        })
        .collect())
}

fn memory_remember(
    desktop: &Arc<Desktop>,
    category: String,
    key: String,
    value: String,
) -> Result<MemoryEntryState, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let id = db
        .remember(&category, &key, &value, "command-center")
        .map_err(|error| format!("Не удалось сохранить запись: {error}"))?;
    // Automatic personal fact extraction is deliberately limited to explicit
    // owner-directed saves in the preferences domain and deterministic Tier 1
    // patterns. Chat history, files, screens and web content are never sources.
    if category == ixi_memory::CATEGORY_PREFERENCES {
        let source = ixi_memory::facts::FactSource {
            entry_id: id,
            domain: category.clone(),
            key: key.clone(),
        };
        for (subject, predicate, object, confidence) in ixi_memory::facts::extract_tier1(&value) {
            db.upsert_indexed_personal_fact(
                &subject,
                "person",
                &predicate,
                &object,
                &source,
                "tier1-explicit-memory",
                confidence,
            )
            .map_err(|error| {
                format!("Запись сохранена, но явный факт не проиндексирован: {error}")
            })?;
        }
    }
    if let Some(spec) = key.strip_prefix("graph:") {
        if let Some((subject, predicate)) = spec.split_once(':') {
            let source = ixi_memory::facts::FactSource {
                entry_id: db
                    .recall(&category, &key)
                    .map_err(|error| error.to_string())?
                    .ok_or_else(|| "исходная запись факта не найдена".to_string())?
                    .id,
                domain: category.clone(),
                key: key.clone(),
            };
            let changed = db
                .upsert_indexed_personal_fact(
                    subject,
                    "other",
                    predicate,
                    &value,
                    &source,
                    "explicit-user",
                    1.0,
                )
                .map_err(|error| {
                    format!("Запись сохранена, но личный граф не обновлён: {error}")
                })?;
            if changed {
                let stale: Vec<i64> = db
                    .query_personal_facts(subject, Some(predicate), 1, 200)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .filter(|fact| {
                        fact.source_entry_id == Some(source.entry_id)
                            && fact.object_value.as_deref() != Some(value.as_str())
                    })
                    .map(|fact| fact.id)
                    .collect();
                for relation_id in stale {
                    db.forget_personal_fact(relation_id)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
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

fn memory_forget(desktop: &Arc<Desktop>, id: i64) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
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

fn memory_entry_update(
    desktop: &Arc<Desktop>,
    id: i64,
    value: String,
) -> Result<MemoryEntryState, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path).map_err(|e| e.to_string())?;
    let old = db
        .entries(None, true)
        .map_err(|e| e.to_string())?
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| format!("Запись памяти #{id} не найдена"))?;
    let entry = db
        .update_entry(id, &value, "user-edit")
        .map_err(|e| e.to_string())?;
    if let Some(spec) = old.key.strip_prefix("graph:") {
        if let Some((subject, predicate)) = spec.split_once(':') {
            let source = ixi_memory::facts::FactSource {
                entry_id: id,
                domain: old.category.clone(),
                key: old.key.clone(),
            };
            db.upsert_indexed_personal_fact(
                subject,
                "other",
                predicate,
                &entry.value,
                &source,
                "explicit-user",
                1.0,
            )
            .map_err(|e| format!("Запись обновлена, но граф не переиндексирован: {e}"))?;
            let stale: Vec<i64> = db
                .query_personal_facts(subject, Some(predicate), 1, 200)
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|fact| {
                    fact.source_entry_id == Some(id)
                        && fact.object_value.as_deref() != Some(entry.value.as_str())
                })
                .map(|fact| fact.id)
                .collect();
            for relation_id in stale {
                db.forget_personal_fact(relation_id)
                    .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(entry.into())
}

fn memory_set_entry_disabled(
    desktop: &Arc<Desktop>,
    id: i64,
    disabled: bool,
) -> Result<bool, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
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

fn memory_set_domain(
    desktop: &Arc<Desktop>,
    domain: String,
    enabled: bool,
) -> Result<bool, String> {
    let domain = ixi_memory::Domain::parse(&domain)
        .map_err(|error| format!("Неизвестный домен памяти: {error}"))?;
    if domain == ixi_memory::Domain::Settings {
        return Err("Домен settings системный: его нельзя отключать из оболочки".to_string());
    }
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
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

fn memory_import_json(
    desktop: &Arc<Desktop>,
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
    let before_bytes = std::fs::metadata(&desktop.memory_path)
        .ok()
        .map(|metadata| metadata.len());
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    // Резервная копия создаётся и для merge, и для replace: импорт может
    // обновить существующие ключи, поэтому откат должен быть возможен.
    let backup = db
        .backup_now()
        .map_err(|error| format!("Не удалось создать резервную копию: {error}"))?;
    let mode = if replace {
        ixi_memory::ImportMode::Replace
    } else {
        ixi_memory::ImportMode::Merge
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

fn memory_prune(desktop: &Arc<Desktop>, days: u32) -> Result<MemoryPruneState, String> {
    if !(1..=3650).contains(&days) {
        return Err("Срок хранения должен быть от 1 до 3650 дней".to_string());
    }
    let before_bytes = std::fs::metadata(&desktop.memory_path)
        .ok()
        .map(|metadata| metadata.len());
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    // Без резервной копии разрушительную очистку не начинаем.
    let backup = db
        .backup_now()
        .map_err(|error| format!("Не удалось создать резервную копию: {error}"))?;
    let cutoff_ms = ixi_memory::now_millis() - i64::from(days) * 24 * 60 * 60 * 1000;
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

fn memory_export_json(desktop: &Arc<Desktop>) -> Result<String, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    db.export_json()
        .map_err(|error| format!("Не удалось экспортировать память: {error}"))
}

/// Журнал решений о разрешениях (последние решения ToolBridge).
fn permission_history(desktop: &Arc<Desktop>) -> Vec<PermissionDecisionState> {
    let Some(guard) = desktop.runtime.lock().ok() else {
        return Vec::new();
    };
    let Some(runtime) = guard.as_ref() else {
        return Vec::new();
    };
    runtime
        .bridge()
        .permission_ledger()
        .into_iter()
        .map(|record| {
            let (decision, reason) = match record.decision {
                ixi_security::Decision::Allow => ("allow".to_string(), None),
                ixi_security::Decision::Confirm { reason } => {
                    (format!("confirm:{reason}"), Some(reason))
                }
                ixi_security::Decision::Deny { reason } => (format!("deny:{reason}"), Some(reason)),
            };
            PermissionDecisionState {
                action: record.action,
                risk: record.risk.as_str().to_string(),
                decision,
                reason,
                source: record.source,
                provenance: record.provenance.as_str().to_string(),
                at_ms: record.at_ms,
            }
        })
        .collect()
}

/// Очистить журнал разрешений (только журнал, не политику).
fn permission_clear(desktop: &Arc<Desktop>) {
    if let Ok(guard) = desktop.runtime.lock() {
        if let Some(runtime) = guard.as_ref() {
            runtime.bridge().clear_permission_ledger();
        }
    }
}

/// Ожидающие подтверждения: интерфейс спрашивает, что человек должен решить.
fn permission_pending(desktop: &Arc<Desktop>) -> Vec<PendingConfirmationState> {
    desktop
        .confirmations
        .pending()
        .into_iter()
        .map(|pending| PendingConfirmationState {
            id: pending.id,
            action: pending.action,
            risk: pending.risk,
            provenance: pending.provenance,
            description: pending.description,
            reason: pending.reason,
            at_ms: pending.at_ms,
        })
        .collect()
}

/// Ответ пользователя на запрос подтверждения.
///
/// Неизвестный идентификатор — честная ошибка: подтверждать то, чего не
/// было запрошено, нельзя.
fn permission_answer(desktop: &Arc<Desktop>, id: u64, allow: bool) -> Result<(), String> {
    let answer = if allow {
        ConfirmationAnswer::Allow
    } else {
        ConfirmationAnswer::Deny
    };
    if desktop.confirmations.answer(id, answer) {
        desktop.event(
            "permission_answered",
            "security",
            format!(
                "Подтверждение #{id}: {}",
                if allow {
                    "разрешено"
                } else {
                    "отклонено"
                }
            ),
            "info",
        );
        Ok(())
    } else {
        Err(format!(
            "Запрос подтверждения #{id} не найден или уже отвечен"
        ))
    }
}

/// Метрика ложных срабатываний Guard (честно: доля среди классифицированных).
fn guard_metrics(desktop: &Arc<Desktop>) -> GuardMetricsState {
    let ledger = desktop
        .guard
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .ledger();
    GuardMetricsState {
        total: ledger.total,
        confirmed: ledger.confirmed,
        false_positive: ledger.false_positive,
        pending: ledger.pending,
        false_positive_rate: ledger.false_positive_rate(),
    }
}

/// Классифицировать одно срабатывание оператором: подтверждено или ложно.
fn guard_classify(desktop: &Arc<Desktop>, verdict: &str) -> Result<(), String> {
    let mut guard = desktop.guard.lock().unwrap_or_else(|e| e.into_inner());
    match verdict {
        "false_positive" => guard.mark_false_positive(),
        "confirmed" => guard.confirm_detection(),
        _ => return Err("Вердикт должен быть «false_positive» или «confirmed»".to_string()),
    }
    Ok(())
}

/// Группа кандидатов-дубликатов (домен/значение и повторяющиеся id).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryDedupGroupState {
    domain: String,
    value: String,
    duplicates: Vec<i64>,
}

/// Отчёт о дубликатах: только показ, автоматического удаления нет.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct MemoryDedupState {
    entry_groups: Vec<MemoryDedupGroupState>,
    note_groups: Vec<MemoryDedupGroupState>,
    total_duplicates: usize,
}

/// Найти кандидатов на дубликаты (без удаления — решение за пользователем).
fn memory_duplicates(desktop: &Arc<Desktop>) -> Result<MemoryDedupState, String> {
    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| format!("База памяти недоступна: {error}"))?;
    let report = db
        .find_duplicates()
        .map_err(|error| format!("Не удалось построить отчёт о дубликатах: {error}"))?;
    Ok(MemoryDedupState {
        entry_groups: report
            .entry_groups
            .into_iter()
            .map(|group| MemoryDedupGroupState {
                domain: group.domain,
                value: group.value,
                duplicates: group.duplicates,
            })
            .collect(),
        note_groups: report
            .note_groups
            .into_iter()
            .map(|group| MemoryDedupGroupState {
                domain: group.domain,
                value: group.value,
                duplicates: group.duplicates,
            })
            .collect(),
        total_duplicates: report.total_duplicates,
    })
}

fn memory_snapshot(path: &std::path::Path) -> MemoryState {
    let size_bytes = std::fs::metadata(path).ok().map(|metadata| metadata.len());
    match ixi_memory::MemoryDb::open_secure(path) {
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
                    note: Some("SQLite ixi-memory".to_string()),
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

/// Подтверждение через интерфейс: спрашиваем человека и ждём ответа.
///
/// Мост не решает, можно ли выполнять действие, — это делает политика. Здесь
/// только канал: запрос уходит в очередь, ответ возвращается тем же
/// действием. Нет ответа за отведённое время — действия не будет.
struct UiConfirmer {
    queue: Arc<Confirmations>,
    timeout: std::time::Duration,
}

impl ixi_ai::tools::Confirmer for UiConfirmer {
    fn confirm(&self, request: &ixi_security::PermissionRequest, description: &str) -> bool {
        let answer = self.queue.await_answer(
            &request.action,
            request.risk.as_str(),
            request.provenance,
            &request.provenance_reason(),
            description,
            self.timeout,
        );
        matches!(answer, Some(ConfirmationAnswer::Allow))
    }
}

/// Прервать текущий запрос модели, если он выполняется.
///
/// Возвращает `true`, только когда отменять было что: честный `false` лучше
/// выдуманного «отменила». Область живёт от старта запроса до его конца;
/// генератор проверяет её между фрагментами, поэтому уже начатый ответ может
/// успеть дойти — интерфейс обязан показать это как отмену, а не как успех.
pub fn cancel_active(desktop: &Arc<Desktop>) -> bool {
    let Ok(slot) = desktop.active_cancel.lock() else {
        return false;
    };
    match slot.as_ref() {
        Some(scope) => {
            scope.cancel();
            true
        }
        None => false,
    }
}

/// Запустить ядро оболочки: состояние, сэмплер, Sentinel и фоновый runtime.
///
/// Runtime поднимается в отдельном потоке: ошибка запуска не убивает оболочку,
/// а попадает в снимок `system_state` как честный `failed`.
pub fn start() -> Arc<Desktop> {
    let desktop = Arc::new(Desktop::new());
    boot_runtime(Arc::clone(&desktop));
    // Фоновое чтение: цикл живёт всегда, а ходит в сеть только если человек
    // включил его сам. Выключенное по умолчанию — это и есть согласие.
    reading::spawn_loop(Arc::clone(&desktop));
    if let Ok(db) = ixi_memory::MemoryDb::open_secure(&desktop.memory_path) {
        if db
            .clipboard_settings()
            .is_ok_and(|settings| settings.enabled)
            && db
                .clipboard_auto_capture()
                .is_ok_and(|(enabled, _)| enabled)
        {
            spawn_clipboard_watcher(Arc::clone(&desktop));
        }
    }
    spawn_schedule_worker(Arc::clone(&desktop));
    desktop
}

fn spawn_schedule_worker(desktop: Arc<Desktop>) {
    if desktop
        .schedule_worker_started
        .swap(true, std::sync::atomic::Ordering::SeqCst)
    {
        return;
    }
    std::thread::spawn(move || {
        let mut watch = scheduler::FileWatch::default();
        // Одно соединение на поток: открытие базы делает полный
        // `PRAGMA integrity_check`, и платить за это на каждом тике незачем.
        let mut state = scheduler::WorkerState::new();
        loop {
            if state.connection().is_none() {
                match ixi_memory::MemoryDb::open_secure(&desktop.memory_path) {
                    Ok(opened) => {
                        let opened = Arc::new(opened);
                        // Задания «при запуске IXI» ставятся в очередь на первом
                        // успешном открытии — до первого прохода.
                        if state.connected(Arc::clone(&opened)) {
                            scheduler::fire_startup(&opened);
                        }
                    }
                    Err(error) => {
                        scheduler::report_failure(
                            &desktop,
                            &format!("база расписаний не открыта: {error}"),
                        );
                        std::thread::sleep(std::time::Duration::from_millis(state.failed()));
                        continue;
                    }
                }
            }
            let Some(handle) = state.connection().cloned() else {
                continue;
            };
            match scheduler::run_due(&desktop, &mut watch, &handle) {
                Ok(_) => {
                    std::thread::sleep(std::time::Duration::from_millis(state.succeeded()));
                }
                Err(error) => {
                    // Отказ базы: соединение закрываем и пробуем снова с растущей
                    // паузой. Поток не умирает — иначе расписания замолчали бы до
                    // перезапуска приложения.
                    scheduler::report_failure(&desktop, &error);
                    std::thread::sleep(std::time::Duration::from_millis(state.failed()));
                }
            }
        }
    });
}

/// Версия ядра (та же, что у workspace).
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Запись опыта разрешена только вызывающему коду после явной оценки «верно».
fn record_experience_for_actions_db(
    db: &ixi_memory::MemoryDb,
    actions: &[String],
    chain_id: &str,
) -> Result<(), String> {
    let patterns = experience_patterns_from_actions(actions);
    for (kind, key, summary) in &patterns {
        let _ = db.record_experience(kind, key, summary);
    }
    if !chain_id.is_empty() {
        // Граф знаний: узлы-инструменты и связи «следом за». Имена берутся из
        // действий как есть — это идентификаторы реестра, а не догадка, —
        // поэтому уровень `exact`. Упоминание привязано к цепочке: по нему
        // видно, из какой просьбы вырос узел.
        let at_ms = ixi_memory::now_millis();
        let (entities, relations) = ixi_learning::knowledge::from_actions(actions, at_ms);
        let _ = db.ingest_knowledge(&entities, &relations, &format!("chain:{chain_id}"));
        let _ = db.journal_record(
            chain_id,
            &ixi_memory::JournalNote::new(
                ixi_memory::JournalKind::Experience,
                "agent",
                "опыт",
                "ok",
                "trusted",
            )
            .with_payload(serde_json::json!({"patterns": patterns})),
        );
    }
    Ok(())
}

/// Нормализовать выполненные действия в паттерны опыта.
///
/// Возвращает список `(kind, key, summary)`: одна запись `task_sequence` для
/// последовательности из ≥ 2 инструментов и по одной `tool` на каждый
/// инструмент. Чистая функция без побочных эффектов — легко тестируется.
///
/// Имена инструментов берутся правилом домена (`action_tools`), а не своим:
/// раньше здесь стоял `split(':')`, и `ui.click по (12, 34)` попадал в ключ
/// вместе с координатами — то есть каждый клик давал свой «паттерн», и
/// повторяемость не набиралась никогда.
///
/// Порядок шагов сохраняется: `task_sequence` — это последовательность, и
/// сортировка делала бы из неё набор инструментов, потеряв разницу между
/// «сначала нашли, потом нажали» и наоборот.
fn experience_patterns_from_actions(actions: &[String]) -> Vec<(String, String, String)> {
    let tools = ixi_learning::knowledge::action_tools(actions);
    let mut patterns = Vec::new();
    if tools.len() >= 2 {
        patterns.push((
            "task_sequence".to_string(),
            tools.join(">"),
            format!("последовательность: {}", tools.join(" → ")),
        ));
    }
    // По одной записи `tool` на инструмент, а не на шаг: `tool` считает, в
    // скольких просьбах инструмент участвовал, и вызов дважды в одной просьбе
    // — это одна просьба, а не две.
    let mut seen = std::collections::HashSet::new();
    for tool in &tools {
        if !seen.insert(tool.as_str()) {
            continue;
        }
        patterns.push(("tool".to_string(), tool.clone(), tool.clone()));
    }
    patterns
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const TEST_TIMEOUT: Duration = Duration::from_secs(5);

    /// Реплика накапливает куски и считает прошедший звук по отсчётам.
    ///
    /// Время берётся из звука, а не из настенных часов: 250 мс речи остаются
    /// 250 мс, даже если IPC задержался на полсекунды. Иначе дедлайн раннего
    /// старта срабатывал бы от задержки, а не от речи.
    #[test]
    fn a_stream_counts_the_audio_it_has_seen() {
        let mut stream = VoiceStream::new();
        assert_eq!(stream.elapsed(), Duration::ZERO);
        assert!(stream.text().is_empty());

        // 1 секунда: 16 000 отсчётов.
        stream.samples = 16_000;
        assert_eq!(stream.elapsed(), Duration::from_millis(1_000));
    }

    #[test]
    fn enabling_a_stream_then_sending_final_only_is_accepted_by_engine_state() {
        let mut stream = VoiceStream::new();
        stream.absorb(vec![ixi_voice::AsrEvent::Partial("короткий запрос".into())]);
        assert_eq!(stream.partial, "короткий запрос");
        assert!(
            !stream.early.agrees_with_ready("короткий запрос плюс хвост")
                || stream.early.ready_hypothesis().is_none()
        );
    }

    #[test]
    fn changing_hypothesis_does_not_get_an_early_answer_from_matcher() {
        let mut stream = VoiceStream::new();
        stream.absorb(vec![ixi_voice::AsrEvent::Partial("икси который".into())]);
        assert!(stream
            .early
            .observe(&stream.partial, Duration::from_millis(250))
            .is_none());
        stream.absorb(vec![ixi_voice::AsrEvent::Partial(
            "икси который час".into(),
        )]);
        assert!(stream
            .early
            .observe(&stream.partial, Duration::from_millis(500))
            .is_none());
        assert!(
            ixi_runtime::fastpath::spoken_answer(&stream.partial).is_none(),
            "unstable speculative text must not directly produce an answer"
        );
    }

    /// Итоговые куски склеиваются, частичная гипотеза — нет.
    ///
    /// Vosk сам режет реплику по паузам и отдаёт несколько `Final`. Это не
    /// ошибка движка, а его работа: склеивать нужно итоги, а гипотеза — это
    /// последнее, что он услышал, и она заменяет предыдущую.
    #[test]
    fn finals_are_joined_and_the_hypothesis_is_replaced() {
        let mut stream = VoiceStream::new();
        stream.absorb(vec![
            ixi_voice::AsrEvent::Partial("икси".into()),
            ixi_voice::AsrEvent::Partial("икси открой".into()),
        ]);
        assert_eq!(stream.partial, "икси открой");
        assert!(stream.text().is_empty(), "гипотеза ещё не итог");

        stream.absorb(vec![ixi_voice::AsrEvent::Final("икси открой".into())]);
        stream.absorb(vec![ixi_voice::AsrEvent::Final("  браузер ".into())]);
        stream.absorb(vec![ixi_voice::AsrEvent::Final("   ".into())]);
        assert_eq!(stream.text(), "икси открой браузер");
    }

    /// Снимок журнала переводит байты в МиБ и отдаёт держателей как есть.
    ///
    /// Это единственное место, где `system_state` узнаёт о лизах: если бы
    /// перевод единиц жил в UI, интерфейс и ядро разошлись бы в трактовке
    /// «МБ» (десятичные против мебибайт) — так уже было с бюджетом TTS.
    #[test]
    fn the_journal_snapshot_names_the_model_and_its_state() {
        let snapshot = ixi_resources::VramSnapshot {
            capacity: 12 * 1024 * MIB,
            external_used: 1600 * MIB,
            reserved: 7800 * MIB,
            available: 3888 * MIB,
            holders: vec![
                ixi_resources::HolderSnapshot {
                    owner: "tts:qwen3".to_string(),
                    priority: ixi_resources::Priority::Background,
                    vram_bytes: 4800 * MIB,
                    state: ixi_resources::ComponentState::Loaded,
                },
                ixi_resources::HolderSnapshot {
                    owner: ixi_ai::llm_owner("qwen3-4b-abliterated-q4"),
                    priority: ixi_resources::Priority::Interactive,
                    vram_bytes: 3000 * MIB,
                    state: ixi_resources::ComponentState::Warming,
                },
            ],
        };

        let vram = journal_state(&snapshot);
        assert_eq!(vram.capacity_mib, 12 * 1024);
        assert_eq!(vram.holders.len(), 2);
        assert_eq!(vram.holders[0].priority, "background");
        assert_eq!(vram.holders[1].state, "warming");
        assert_eq!(vram.holders[1].mib, 3000);

        let llm = language_model(&snapshot).expect("модель в журнале");
        assert_eq!(
            ixi_ai::llm_model_id(&llm.owner),
            Some("qwen3-4b-abliterated-q4")
        );
        assert_eq!(llm.state.as_str(), "warming");
    }

    /// Загруженная лиза важнее прогревающейся: интерфейс не должен называть
    /// готовую модель «загружается» из-за старой записи в журнале.
    #[test]
    fn a_loaded_model_lease_wins_over_a_stale_warming_one() {
        let snapshot = ixi_resources::VramSnapshot {
            capacity: 12 * 1024 * MIB,
            external_used: 0,
            reserved: 6000 * MIB,
            available: 6 * 1024 * MIB,
            holders: vec![
                ixi_resources::HolderSnapshot {
                    owner: ixi_ai::llm_owner("qwen3-4b-abliterated-q4"),
                    priority: ixi_resources::Priority::Background,
                    vram_bytes: 3000 * MIB,
                    state: ixi_resources::ComponentState::Loaded,
                },
                ixi_resources::HolderSnapshot {
                    owner: ixi_ai::llm_owner("qwen3.5-9b-abliterated-q4"),
                    priority: ixi_resources::Priority::Background,
                    vram_bytes: 3000 * MIB,
                    state: ixi_resources::ComponentState::Warming,
                },
            ],
        };

        let llm = language_model(&snapshot).expect("модель в журнале");
        assert_eq!(
            ixi_ai::llm_model_id(&llm.owner),
            Some("qwen3-4b-abliterated-q4")
        );
        assert_eq!(llm.state.as_str(), "loaded");
    }

    /// Пустой журнал — это `cold`, а не отсутствие снимка: интерфейс должен
    /// показать «не загружена», а не ждать данных.
    #[test]
    fn an_empty_journal_is_cold_but_still_reported() {
        let snapshot = ixi_resources::VramSnapshot {
            capacity: 12 * 1024 * MIB,
            external_used: 1600 * MIB,
            reserved: 0,
            available: 10 * 1024 * MIB,
            holders: Vec::new(),
        };

        assert!(language_model(&snapshot).is_none());
        let vram = journal_state(&snapshot);
        assert_eq!(vram.external_mib, 1600);
        assert!(vram.holders.is_empty());
    }

    #[test]
    fn temperature_report_never_invents_a_reading() {
        let empty = temperature_report(Vec::new());
        assert_eq!(empty["available"], false);
        assert_eq!(empty["sensors"], serde_json::json!([]));
        assert!(empty["note"]
            .as_str()
            .is_some_and(|note| note.contains("не обнаружены")));

        let populated = temperature_report(vec![ixi_platform::TemperatureReading {
            sensor: "GPU".to_string(),
            celsius: 62.5,
            source: "nvidia-smi".to_string(),
        }]);
        assert_eq!(populated["available"], true);
        assert_eq!(populated["sensors"][0]["celsius"], 62.5);
    }

    /// Регрессия: успешно выполненные действия нормализуются в паттерны
    /// опыта (последовательность + инструменты), а пустой список пуст.
    #[test]
    fn actions_are_normalized_into_experience_patterns() {
        assert!(experience_patterns_from_actions(&[]).is_empty());

        let patterns = experience_patterns_from_actions(&[
            "window.focus: ok".to_string(),
            "ui.type: ok".to_string(),
            "window.focus: ok".to_string(),
        ]);
        assert_eq!(
            patterns.len(),
            3,
            "последовательность + 2 уникальных инструмента"
        );
        assert!(patterns.iter().any(|(kind, _, _)| kind == "task_sequence"));
        assert!(patterns
            .iter()
            .any(|(kind, key, _)| kind == "tool" && key == "ui.type"));
        assert!(patterns
            .iter()
            .any(|(kind, key, _)| kind == "tool" && key == "window.focus"));
    }

    /// Повторённая последовательность становится черновиком навыка — один раз.
    ///
    /// Обслуживание простоя запускается повторно, и без проверки «такой навык
    /// уже есть» один и тот же черновик заводился бы каждый проход, а
    /// `save_skill` каждый раз писал бы поверх — в том числе поверх решения
    /// человека.
    #[test]
    fn a_repeated_sequence_becomes_a_draft_skill() {
        let db = ixi_memory::MemoryDb::open_in_memory().unwrap();
        for _ in 0..ixi_learning::MIN_SEQUENCE_REPEATS {
            db.record_experience("task_sequence", "ui.find>ui.click", "последовательность")
                .unwrap();
        }

        let created = derive_skills(&db).unwrap();
        assert_eq!(created, vec!["seq:ui.find>ui.click".to_string()]);

        let skills = db.list_skills().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].status, ixi_learning::SkillStatus::Draft);
        assert!(
            !skills[0].can_publish(),
            "наблюдение не делает навык публикуемым"
        );

        // В графе появилось, чем связать навык с инструментами: без этого
        // вопрос «чем навык связан с инструментом» снова читал бы три таблицы.
        let relations = db.knowledge_relations(50).unwrap();
        assert!(relations.iter().any(|relation| {
            relation.kind == ixi_learning::RelationKind::Requires && relation.to == "tool:ui.find"
        }));

        assert!(
            derive_skills(&db).unwrap().is_empty(),
            "второй проход не заводит второй навык"
        );
        assert_eq!(db.list_skills().unwrap().len(), 1);
    }

    /// Обслуживание не отменяет решение человека.
    #[test]
    fn maintenance_does_not_reset_an_approved_skill() {
        let db = ixi_memory::MemoryDb::open_in_memory().unwrap();
        for _ in 0..ixi_learning::MIN_SEQUENCE_REPEATS {
            db.record_experience("task_sequence", "ui.find>ui.click", "последовательность")
                .unwrap();
        }
        let steps = vec!["ui.find".to_string(), "ui.click".to_string()];
        let approved = ixi_learning::Skill::from_sequence(&steps, 3)
            .unwrap()
            .mark_tested()
            .approve()
            .unwrap();
        db.save_skill(&approved).unwrap();

        assert!(derive_skills(&db).unwrap().is_empty());
        let stored = db.skill("seq:ui.find>ui.click").unwrap();
        assert_eq!(stored.status, ixi_learning::SkillStatus::Approved);
    }

    /// Отзыв ложится в цепочку шагом и в таблицу строкой.
    ///
    /// Одно без другого бесполезно: по таблице считают, по цепочке понимают
    /// «за что». Поэтому проверяются обе записи сразу.
    #[test]
    fn a_verdict_is_written_into_the_chain_it_judges() {
        let db = ixi_memory::MemoryDb::open_in_memory().unwrap();
        let chain_id = ixi_memory::new_correlation_id();
        db.journal_record(
            &chain_id,
            &ixi_memory::JournalNote::new(
                ixi_memory::JournalKind::Request,
                "user",
                "открой браузер",
                "ok",
                "trusted",
            ),
        )
        .unwrap();

        let saved =
            store_feedback(&db, &chain_id, ixi_learning::Verdict::Down, "не то окно").unwrap();
        assert_eq!(saved.chain_id, chain_id);

        let chain = db.journal_chain(&chain_id).unwrap();
        let kinds: Vec<ixi_memory::JournalKind> = chain.entries.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ixi_memory::JournalKind::Request,
                ixi_memory::JournalKind::Feedback
            ],
            "отзыв — шаг той же просьбы, а не отдельная запись"
        );
        assert_eq!(
            db.feedback_for(&chain_id).unwrap().unwrap().verdict,
            ixi_learning::Verdict::Down
        );
    }

    /// Оценивать нечего — значит и записывать нечего.
    #[test]
    fn a_verdict_without_a_chain_is_refused() {
        let db = ixi_memory::MemoryDb::open_in_memory().unwrap();
        assert!(store_feedback(&db, "нет такой", ixi_learning::Verdict::Up, "").is_err());
        assert_eq!(db.feedback_counts().unwrap(), (0, 0));
    }

    /// Полный навык, который можно довести до публикуемого состояния.
    fn publishable_skill() -> ixi_learning::Skill {
        let mut skill = ixi_learning::Skill::draft("open-app", "открыть приложение");
        skill.steps = vec!["window.focus".to_string(), "ui.type".to_string()];
        skill.permissions = vec!["input.keyboard".to_string()];
        skill.verification = "окно приложения на переднем плане".to_string();
        skill
    }

    /// Перевод навыка оставляет цепочку из двух шагов: что попросили и что
    /// стало.
    ///
    /// Проверяется именно пара: одного шага `skill` мало — без `request` он
    /// висел бы без повода, и по журналу нельзя было бы отличить «навык
    /// одобрен пользователем» от «навык одобрен самим собой».
    #[test]
    fn a_skill_transition_leaves_a_request_and_a_skill_step() {
        let db = ixi_memory::MemoryDb::open_in_memory().expect("база");
        let draft = publishable_skill();
        db.save_skill(&draft).expect("черновик сохранён");
        let tested = draft.clone().mark_tested();

        let chain_id =
            record_skill_transition(&db, &draft, &tested, "test").expect("цепочка записана");
        let chain = db.journal_chain(&chain_id).expect("цепочка читается");

        assert_eq!(chain.of_kind(ixi_memory::JournalKind::Request).len(), 1);
        let skill_steps = chain.of_kind(ixi_memory::JournalKind::Skill);
        assert_eq!(skill_steps.len(), 1);
        assert_eq!(skill_steps[0].subject, "open-app");
        assert_eq!(skill_steps[0].payload["from"], "draft");
        assert_eq!(skill_steps[0].payload["to"], "tested");
        assert_eq!(skill_steps[0].payload["action"], "test");
        assert_eq!(
            skill_steps[0].payload["publishable"], true,
            "полный навык после тестов публикуем"
        );
        // Порядок шагов задаёт база: запрос раньше исхода.
        assert!(chain.entries[0].kind == ixi_memory::JournalKind::Request);
    }

    /// Неполный навык после тестов остаётся непубликуемым — и журнал это
    /// фиксирует, а не выдаёт `tested` за готовность.
    ///
    /// Разница существенная: `approve` такого навыка откажет, и по журналу
    /// должно быть видно, почему одобрение не состоялось.
    #[test]
    fn an_incomplete_skill_is_recorded_as_not_publishable() {
        let db = ixi_memory::MemoryDb::open_in_memory().expect("база");
        let mut draft = publishable_skill();
        draft.verification.clear();
        db.save_skill(&draft).expect("черновик сохранён");
        let tested = draft.clone().mark_tested();

        let chain_id =
            record_skill_transition(&db, &draft, &tested, "test").expect("цепочка записана");
        let chain = db.journal_chain(&chain_id).expect("цепочка читается");

        let step = chain.of_kind(ixi_memory::JournalKind::Skill)[0];
        assert_eq!(step.payload["to"], "tested");
        assert_eq!(
            step.payload["publishable"], false,
            "без проверки результата навык непубликуем"
        );
    }

    /// Откат виден в журнале как движение назад: версия и состояние до и
    /// после.
    ///
    /// Без этого «навык откатили» и «навык никогда не менялся» выглядели бы
    /// одинаково: в `learning_skills` остаётся только текущая версия.
    #[test]
    fn a_rollback_is_recorded_as_a_move_backwards() {
        let db = ixi_memory::MemoryDb::open_in_memory().expect("база");
        let tested = publishable_skill().mark_tested();
        db.save_skill(&tested).expect("версия 1 сохранена");

        let mut approved = tested.clone().approve().expect("одобрен");
        approved.version = 2;
        db.save_skill(&approved).expect("версия 2 сохранена");

        let restored = db.rollback_skill("open-app").expect("откат выполнен");
        assert_eq!(restored.version, 1);
        let chain_id = record_skill_transition(&db, &approved, &restored, "rollback")
            .expect("цепочка записана");
        let chain = db.journal_chain(&chain_id).expect("цепочка читается");

        let step = chain.of_kind(ixi_memory::JournalKind::Skill)[0];
        assert_eq!(step.payload["from"], "approved");
        assert_eq!(step.payload["to"], "tested");
        assert_eq!(step.payload["version"], 1);
        assert_eq!(step.payload["action"], "rollback");
    }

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
        let Some(info) = ixi_voice::wav_info(&joined) else {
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
            let Ok(db) = ixi_memory::MemoryDb::open(&path) else {
                panic!("база памяти");
            };
            assert!(
                db.remember(ixi_memory::CATEGORY_PREFERENCES, "theme", "dark", "test")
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
        // Доменов восемь: к семи прежним добавился журнал запроса (фаза 4).
        assert_eq!(snapshot.domains, Some(8));
        assert_eq!(snapshot.breakdown.len(), 8);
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
        let Ok(db) = ixi_memory::MemoryDb::open(&path) else {
            panic!("база памяти");
        };
        assert!(db
            .remember(ixi_memory::CATEGORY_PREFERENCES, "theme", "dark", "test")
            .is_ok());
        assert!(db
            .remember(
                ixi_memory::CATEGORY_PREFERENCES,
                "language",
                "Russian",
                "test"
            )
            .is_ok());
        let Ok(browser_id) = db.remember(ixi_memory::CATEGORY_APPS, "browser", "firefox", "test")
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

    /// Вердикт панели — из домена, а не строка «на глазок»: обратный разбор
    /// обязан принимать ровно те имена, которые выдаёт `as_str`.
    #[test]
    fn verdicts_round_trip_through_their_names() {
        for verdict in [
            HealthVerdict::Healthy,
            HealthVerdict::AliveButNotServing,
            HealthVerdict::Dead,
            HealthVerdict::Missing,
        ] {
            assert_eq!(parse_verdict(verdict.as_str()), Some(verdict));
        }
        assert_eq!(parse_verdict("готово"), None);
    }

    /// Занятый замок ядра — это «работает прямо сейчас», а не «неизвестно»:
    /// во время ответа панель не должна показывать поломку.
    #[test]
    fn a_busy_core_is_not_mistaken_for_a_dead_one() {
        let component = core_health(None, true, None);
        assert_eq!(component.verdict, "ok");
        assert!(component.detail.contains("прямо сейчас"));
    }

    /// Ошибка ядра называется целиком: «не запустилось» без причины
    /// заставляет человека гадать.
    #[test]
    fn a_failed_core_carries_its_reason() {
        let component = core_health(None, false, Some("движок llama.cpp не найден"));
        assert_eq!(component.verdict, "failed");
        assert!(component.detail.contains("движок llama.cpp не найден"));
        assert!(
            component.action.is_none(),
            "кнопкой ядро не поднимается: действия нет, и это честно"
        );
    }

    /// Кнопка присылает только то, что ядро умеет: неизвестное действие —
    /// ошибка, а не тихий пропуск.
    #[test]
    fn only_known_health_actions_are_accepted() {
        assert_eq!(
            HealthAction::parse("install_ai"),
            Some(HealthAction::InstallAi)
        );
        assert_eq!(
            HealthAction::parse("retry_model"),
            Some(HealthAction::RetryModel)
        );
        assert_eq!(HealthAction::parse("reset_everything"), None);
        // Каждое действие, которое строка состояния предлагает, разбирается
        // обратно: иначе кнопка вела бы в ошибку.
        for action in [ACTION_INSTALL_AI, ACTION_RETRY_MODEL] {
            assert!(HealthAction::parse(action).is_some(), "действие {action}");
        }
    }

    /// Скрипт загрузки в packaged-layout ищется в корне поставки, ошибка
    /// называет ожидаемый путь.
    #[test]
    fn a_missing_installer_names_the_path_it_looked_for() {
        let Ok(dir) = tempfile::tempdir() else {
            panic!("временный каталог");
        };
        let core = dir.path().join("resources").join("core");
        assert!(std::fs::create_dir_all(&core).is_ok());
        let script = installer_script_in(&core);
        let error = find_installer_script(&core).expect_err("скрипта ещё нет");
        assert!(
            error.contains(&script.display().to_string()),
            "в ошибке нет пути: {error}"
        );

        let root_script = installer_script_in(dir.path());
        assert!(std::fs::create_dir_all(dir.path().join("scripts")).is_ok());
        assert!(std::fs::write(&root_script, "Write-Output 1").is_ok());
        assert_eq!(find_installer_script(&core).ok(), Some(root_script));
    }

    /// Сводка берёт худший вердикт: одна отсутствующая модель не должна
    /// тонуть в пяти зелёных строках.
    #[test]
    fn the_summary_takes_the_worst_component() {
        let worst = ixi_fault::health::worst([
            HealthVerdict::Healthy,
            HealthVerdict::Healthy,
            HealthVerdict::Missing,
        ]);
        assert_eq!(worst, HealthVerdict::Missing);
    }
}
