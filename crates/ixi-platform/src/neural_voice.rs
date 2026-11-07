//! Нейроголос (Qwen3-TTS): платформенно-нейтральный фасад.
//!
//! Верхние слои работают с [`NeuralVoice`] и не знают, какая ОС под ними
//! (ADR-0023). Сейчас движок есть только на Windows: его воркер и окружение
//! живут в `windows/qwen_tts.rs`. На остальных системах
//! [`open_neural_voice`] честно возвращает `None`, и приложение сообщает
//! «нейроголос недоступен», а не подставляет другой голос.

use std::sync::Arc;

use crate::traits::SpeechService;

/// Метрики последнего синтеза — для панели состояния.
#[derive(Clone, Debug, Default)]
pub struct VoiceMetrics {
    /// Язык, который выбрал воркер (`Russian`/`English`/`Auto`).
    pub language: Option<String>,
    /// Имя модели, которая реально синтезировала звук.
    pub model: Option<String>,
    /// Время синтеза без загрузки модели, мс.
    pub synth_ms: Option<f64>,
    /// Real-time factor: синтез / длительность.
    pub rtf: Option<f64>,
    /// Пик VRAM во время синтеза, МБ.
    pub vram_peak_mb: Option<f64>,
    /// Ответ взят из кэша?
    pub cached: bool,
    /// Последняя ошибка воркера (если была).
    pub last_error: Option<String>,
}

/// Нейроголосовой движок с предзагрузкой и метриками.
pub trait NeuralVoice: Send + Sync {
    /// Модель уже загружена в память видеокарты.
    fn is_loaded(&self) -> bool;
    /// Начать загрузку модели в фоне, не блокируя вызывающего.
    fn warm_in_background(&self);
    /// Метрики последнего синтеза.
    fn metrics(&self) -> VoiceMetrics;
    /// Тот же движок как общий контракт синтеза речи (для учёта VRAM).
    fn as_speech(&self) -> Arc<dyn SpeechService>;
}

/// Подпись модели нейроголоса для интерфейса.
#[cfg(windows)]
pub fn neural_voice_model() -> &'static str {
    crate::windows::qwen_tts::MODEL_NAME
}

/// Подпись модели нейроголоса для интерфейса.
#[cfg(not(windows))]
pub fn neural_voice_model() -> &'static str {
    "Qwen3-TTS"
}

/// Есть ли на этой системе нейроголос (файлы модели и окружение).
#[cfg(windows)]
pub fn neural_voice_available() -> bool {
    crate::windows::qwen_tts::available()
}

/// Есть ли на этой системе нейроголос (файлы модели и окружение).
#[cfg(not(windows))]
pub fn neural_voice_available() -> bool {
    false
}

/// Создать движок нейроголоса; `None` — недоступен на этой системе.
#[cfg(windows)]
pub fn open_neural_voice() -> Option<Arc<dyn NeuralVoice>> {
    use crate::windows::QwenSpeechService;

    struct Windows(Arc<QwenSpeechService>);

    impl NeuralVoice for Windows {
        fn is_loaded(&self) -> bool {
            self.0.is_loaded()
        }
        fn warm_in_background(&self) {
            self.0.warm_in_background();
        }
        fn metrics(&self) -> VoiceMetrics {
            let metrics = self.0.metrics();
            VoiceMetrics {
                language: metrics.language,
                model: metrics.model,
                synth_ms: metrics.synth_ms,
                rtf: metrics.rtf,
                vram_peak_mb: metrics.vram_peak_mb,
                cached: metrics.cached,
                last_error: metrics.last_error,
            }
        }
        fn as_speech(&self) -> Arc<dyn SpeechService> {
            Arc::clone(&self.0) as Arc<dyn SpeechService>
        }
    }

    neural_voice_available()
        .then(|| Arc::new(Windows(Arc::new(QwenSpeechService::new()))) as Arc<dyn NeuralVoice>)
}

/// Создать движок нейроголоса; `None` — недоступен на этой системе.
#[cfg(not(windows))]
pub fn open_neural_voice() -> Option<Arc<dyn NeuralVoice>> {
    None
}
