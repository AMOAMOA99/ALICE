//! IXI: голосовой ввод (Шаг 12.4).
//!
//! Состав:
//! * [`vad`] — определение речевой активности с адаптацией к шуму;
//! * [`buffer`] — нарезка на кадры и предыстория, чтобы не потерять начало;
//! * [`engine`] + [`vosk`] — распознавание и частичная транскрипция на
//!   локальном Vosk (Python-воркер, без облака и оплаты);
//! * [`wake`] — активация по имени («Икси, …»);
//! * [`streaming`] — ранний старт на частичной гипотезе (Фаза 5);
//! * [`session`] — связка «микрофон → VAD → распознавание → команда»;
//! * [`hotkey`] — глобальная горячая клавиша через платформенный контракт.
//!
//! Правила те же, что и во всём проекте: нет фиктивного распознавания. Если
//! нет микрофона, Python, библиотеки или модели — возвращается `Unavailable`
//! с причиной, а не пустой «успешный» текст.
//!
//! # Пример
//!
//! ```no_run
//! use ixi_core::cancel::CancelScope;
//! use ixi_platform::Platform;
//! use ixi_voice::{listen, SessionConfig, SessionOutcome, VoskConfig, VoskEngine};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let platform = Platform::current()?;
//! let mut capture = platform.microphone().start(None, ixi_platform::PcmFormat::SPEECH)?;
//! let mut engine = VoskEngine::start(&VoskConfig::discover()?)?;
//! let cancel = CancelScope::new();
//! match listen(&SessionConfig::default(), &mut capture, &mut engine, &cancel)? {
//!     SessionOutcome::Heard(utterance) if utterance.activated => {
//!         println!("команда: {}", utterance.command);
//!     }
//!     SessionOutcome::NoSpeech => println!("речи не было"),
//!     _ => {}
//! }
//! # Ok(())
//! # }
//! ```
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod asr_router;
pub mod buffer;
pub mod dialog;
pub mod engine;
pub mod error;
pub mod hotkey;
pub mod language;
pub mod metered;
pub mod mic_recovery;
pub mod pcm;
pub mod self_listen;
pub mod session;
pub mod speech;
pub mod streaming;
pub mod text;
pub mod vad;
pub mod vosk;
pub mod wake;

pub use asr_router::{AsrEngineChoice, SttProfile, SttRouter};
pub use buffer::{FrameSplitter, PreRoll};
pub use dialog::VoiceDialogState;
pub use engine::{AsrEvent, SpeechEngine};
pub use error::{Result, VoiceError};
pub use hotkey::{PushToTalkHotkey, DEFAULT_HOTKEY_KEY};
pub use language::{detect_language, expand_paths, language_runs, LanguageRun};
pub use metered::MeteredSpeech;
pub use mic_recovery::{MicRecovery, MicRecoveryConfig, MicRecoveryStats};
pub use pcm::{duration_ms, pitch_wav, stretch_wav, trim_silence, wav_info, WavInfo};
pub use self_listen::{decide, ListenDecision, SelfListenGuard};
pub use session::{listen, AudioSource, SessionConfig, SessionOutcome, Utterance};
pub use speech::{SpeechEvent, SpeechOutcome, SpeechQueue, SpeechQueueConfig};
pub use streaming::{EarlyStart, EarlyStartConfig, PartialReady};
pub use text::{normalize, segment, Phrase};
pub use vad::{EnergyVad, VadConfig, VadEvent};
pub use vosk::{VoskConfig, VoskEngine};
pub use wake::{WakeMatch, WakeWord};
