//! Голосовая сессия: микрофон → VAD → распознавание → активация по имени.
//!
//! Сессия не знает, откуда берётся звук (микрофон или синтетический источник)
//! и кто именно распознаёт (Vosk или тестовый движок). Она отвечает за
//! последовательность: слушать, не отправлять тишину, не потерять начало
//! фразы, дождаться итогового текста и отделить имя от команды.

use std::time::{Duration, Instant};

use alice_core::cancel::CancelScope;
use alice_platform::{AudioCapture, AudioChunk, PcmFormat};

use crate::buffer::{FrameSplitter, PreRoll};
use crate::engine::{AsrEvent, SpeechEngine};
use crate::error::{Result, VoiceError};
use crate::vad::{EnergyVad, VadConfig, VadEvent};
use crate::wake::WakeWord;

/// Источник звука для сессии.
pub trait AudioSource {
    /// Прочитать до `max_samples` отсчётов.
    fn read(&mut self, max_samples: usize, timeout: Duration) -> Result<AudioChunk>;
}

impl AudioSource for Box<dyn AudioCapture> {
    fn read(&mut self, max_samples: usize, timeout: Duration) -> Result<AudioChunk> {
        AudioCapture::read(self.as_mut(), max_samples, timeout).map_err(VoiceError::from)
    }
}

/// Параметры сессии.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    /// Формат звука (моно, 16 кГц по умолчанию).
    pub format: PcmFormat,
    /// Длина кадра VAD.
    pub frame_ms: u64,
    /// Сколько звука держать до начала речи.
    pub pre_roll: Duration,
    /// Сколько ждать начала речи.
    pub listen_timeout: Duration,
    /// Верхняя граница одной фразы.
    pub max_utterance: Duration,
    /// Слова активации.
    pub wake: WakeWord,
    /// Требовать имя для выполнения команды?
    pub require_wake: bool,
    /// Параметры VAD.
    pub vad: VadConfig,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            format: PcmFormat::SPEECH,
            frame_ms: 20,
            pre_roll: Duration::from_millis(500),
            listen_timeout: Duration::from_secs(6),
            max_utterance: Duration::from_secs(20),
            wake: WakeWord::alice(),
            require_wake: true,
            vad: VadConfig::default(),
        }
    }
}

impl SessionConfig {
    /// Проверить параметры до открытия микрофона.
    pub fn validate(&self) -> Result<()> {
        self.format.validate()?;
        self.vad.validate()?;
        if self.format.channels != 1 {
            return Err(VoiceError::Unsupported(
                "голосовая сессия работает с моно-звуком".into(),
            ));
        }
        if self.vad.sample_rate != self.format.sample_rate {
            return Err(VoiceError::Invalid(format!(
                "VAD настроен на {} Гц, а звук — {} Гц",
                self.vad.sample_rate, self.format.sample_rate
            )));
        }
        if !(5..=100).contains(&self.frame_ms) {
            return Err(VoiceError::Invalid(format!(
                "длина кадра вне диапазона 5…100 мс: {}",
                self.frame_ms
            )));
        }
        if self.listen_timeout.is_zero() {
            return Err(VoiceError::Invalid(
                "ожидание речи должно быть больше нуля".into(),
            ));
        }
        if self.max_utterance < self.listen_timeout {
            return Err(VoiceError::Invalid(
                "верхняя граница фразы не может быть меньше ожидания речи".into(),
            ));
        }
        Ok(())
    }
}

/// Распознанная фраза.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Utterance {
    /// Итоговая транскрипция целиком.
    pub text: String,
    /// Частичные транскрипции по порядку (без повторов).
    pub partials: Vec<String>,
    /// Обращение по имени прозвучало (или имя не требуется).
    pub activated: bool,
    /// Команда без имени; пуста, если имя не прозвучало.
    pub command: String,
}

/// Чем закончилась сессия.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionOutcome {
    /// Фраза распознана.
    Heard(Utterance),
    /// Речи не было (тишина, короткий щелчок).
    NoSpeech,
    /// Прослушивание отменено.
    Cancelled,
}

/// Слушать одну фразу.
///
/// `engine` создаётся на одну фразу: после [`SpeechEngine::finish`] его нужно
/// заменить новым (Vosk-воркер завершает процесс).
pub fn listen<S, E>(
    config: &SessionConfig,
    source: &mut S,
    engine: &mut E,
    cancel: &CancelScope,
) -> Result<SessionOutcome>
where
    S: AudioSource + ?Sized,
    E: SpeechEngine + ?Sized,
{
    config.validate()?;
    if cancel.is_cancelled() {
        return Ok(SessionOutcome::Cancelled);
    }

    let sample_rate = config.format.sample_rate as u64;
    let frame_len = (sample_rate * config.frame_ms / 1000) as usize;
    let pre_roll_samples = (config.pre_roll.as_secs_f64() * sample_rate as f64) as usize;

    let mut splitter = FrameSplitter::new(frame_len)?;
    let mut preroll = PreRoll::new(pre_roll_samples);
    let mut vad = EnergyVad::new(config.vad.clone())?;
    let mut frames: Vec<Vec<i16>> = Vec::new();
    let mut partials: Vec<String> = Vec::new();
    let mut final_text = String::new();
    let mut engine_started = false;
    let started = Instant::now();

    while started.elapsed() < config.max_utterance {
        if cancel.is_cancelled() {
            engine.cancel();
            return Ok(SessionOutcome::Cancelled);
        }
        let remaining = config
            .max_utterance
            .saturating_sub(started.elapsed())
            .min(Duration::from_millis(200));
        let wait = remaining.max(Duration::from_millis(1));

        match source.read(frame_len, wait) {
            Ok(chunk) => {
                frames.clear();
                splitter.push(&chunk.samples, &mut frames);
                let mut stop = false;
                for frame in frames.drain(..) {
                    if !engine_started {
                        preroll.push(&frame);
                        if vad.push(&frame) == VadEvent::SpeechStart {
                            engine_started = true;
                            let history = preroll.take_all();
                            if !history.is_empty() {
                                let events = engine.feed(&history)?;
                                if absorb(events, &mut partials, &mut final_text) {
                                    stop = true;
                                }
                            }
                        }
                    } else {
                        let events = engine.feed(&frame)?;
                        if absorb(events, &mut partials, &mut final_text) {
                            stop = true;
                        }
                        if vad.push(&frame) == VadEvent::SpeechEnd {
                            stop = true;
                        }
                    }
                    if stop {
                        break;
                    }
                }
                if stop {
                    break;
                }
            }
            Err(VoiceError::Timeout { .. }) => {
                if !engine_started && started.elapsed() >= config.listen_timeout {
                    return Ok(SessionOutcome::NoSpeech);
                }
                // Источник мог вернуть тайм-аут мгновенно; не крутим цикл вхолостую.
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                engine.cancel();
                return Err(error);
            }
        }
    }

    if !engine_started {
        return Ok(SessionOutcome::NoSpeech);
    }

    if let Some(left) = splitter.finish() {
        let events = engine.feed(&left)?;
        absorb(events, &mut partials, &mut final_text);
    }
    let events = engine.finish()?;
    absorb(events, &mut partials, &mut final_text);

    let text = final_text.trim().to_string();
    if text.is_empty() {
        return Ok(SessionOutcome::NoSpeech);
    }
    let matched = config.wake.detect(&text);
    let (activated, command) = if config.require_wake {
        if matched.activated {
            (true, matched.command)
        } else {
            (false, String::new())
        }
    } else {
        (true, text.clone())
    };
    Ok(SessionOutcome::Heard(Utterance {
        text,
        partials,
        activated,
        command,
    }))
}

/// Собрать события движка; вернуть `true`, если пришёл итоговый текст.
fn absorb(events: Vec<AsrEvent>, partials: &mut Vec<String>, final_text: &mut String) -> bool {
    let mut done = false;
    for event in events {
        match event {
            AsrEvent::Partial(text) => {
                let text = text.trim().to_string();
                if !text.is_empty() && partials.last() != Some(&text) {
                    partials.push(text);
                }
            }
            AsrEvent::Final(text) => {
                let text = text.trim().to_string();
                if !text.is_empty() {
                    *final_text = text;
                }
                done = true;
            }
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    struct SyntheticSource {
        samples: Vec<i16>,
        position: usize,
        fail: bool,
    }

    impl SyntheticSource {
        fn new(samples: Vec<i16>, fail: bool) -> Self {
            Self {
                samples,
                position: 0,
                fail,
            }
        }
    }

    impl AudioSource for SyntheticSource {
        fn read(&mut self, max_samples: usize, _timeout: Duration) -> Result<AudioChunk> {
            if self.fail {
                return Err(VoiceError::Device("микрофон отключён".into()));
            }
            if self.position >= self.samples.len() {
                return Err(VoiceError::Timeout {
                    what: "тишина".into(),
                    after: Duration::from_millis(100),
                });
            }
            let end = (self.position + max_samples).min(self.samples.len());
            let chunk = AudioChunk {
                samples: self.samples[self.position..end].to_vec(),
                format: PcmFormat::SPEECH,
            };
            self.position = end;
            Ok(chunk)
        }
    }

    struct MockEngine {
        fed: usize,
        finish_called: usize,
        final_text: String,
        cancel_called: bool,
        partial_once: bool,
    }

    impl MockEngine {
        fn new(final_text: &str) -> Self {
            Self {
                fed: 0,
                finish_called: 0,
                final_text: final_text.to_string(),
                cancel_called: false,
                partial_once: true,
            }
        }
    }

    impl SpeechEngine for MockEngine {
        fn describe(&self) -> String {
            "mock".into()
        }

        fn feed(&mut self, samples: &[i16]) -> Result<Vec<AsrEvent>> {
            self.fed += samples.len();
            if self.partial_once {
                self.partial_once = false;
                return Ok(vec![AsrEvent::Partial("алиса".into())]);
            }
            Ok(Vec::new())
        }

        fn finish(&mut self) -> Result<Vec<AsrEvent>> {
            self.finish_called += 1;
            Ok(vec![AsrEvent::Final(self.final_text.clone())])
        }

        fn cancel(&mut self) {
            self.cancel_called = true;
        }
    }

    fn bounded(name: &str, body: impl FnOnce() + Send + 'static) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            body();
            let _ = sender.send(());
        });
        assert!(
            receiver.recv_timeout(Duration::from_secs(20)).is_ok(),
            "тест '{name}' не уложился в 20 с"
        );
        handle.join().expect("поток теста");
    }

    fn tone(seconds: f64) -> Vec<i16> {
        let count = (f64::from(16_000u32) * seconds) as usize;
        (0..count)
            .map(|index| {
                let phase = 2.0 * std::f64::consts::PI * 440.0 * index as f64 / 16_000.0;
                (4000.0 * phase.sin()) as i16
            })
            .collect()
    }

    #[test]
    fn speech_is_recognised_and_wake_word_is_separated() {
        bounded("распознавание", || {
            let mut samples = tone(0.6);
            samples.extend(std::iter::repeat(5).take(16_000));
            let mut source = SyntheticSource::new(samples, false);
            let mut engine = MockEngine::new("алиса открой браузер");
            let outcome = listen(
                &SessionConfig::default(),
                &mut source,
                &mut engine,
                &CancelScope::new(),
            )
            .expect("сессия");
            let SessionOutcome::Heard(utterance) = outcome else {
                panic!("ожидалась фраза, получено {outcome:?}");
            };
            assert_eq!(utterance.text, "алиса открой браузер");
            assert!(utterance.activated);
            assert_eq!(utterance.command, "открой браузер");
            assert_eq!(utterance.partials, vec!["алиса"]);
            assert!(
                engine.fed > 8_000,
                "движку передано {} отсчётов",
                engine.fed
            );
            assert_eq!(engine.finish_called, 1);
        });
    }

    #[test]
    fn command_without_name_is_not_activated() {
        bounded("без имени", || {
            let mut samples = tone(0.5);
            samples.extend(std::iter::repeat(5).take(16_000));
            let mut source = SyntheticSource::new(samples, false);
            let mut engine = MockEngine::new("открой браузер");
            let outcome = listen(
                &SessionConfig::default(),
                &mut source,
                &mut engine,
                &CancelScope::new(),
            )
            .expect("сессия");
            let SessionOutcome::Heard(utterance) = outcome else {
                panic!("ожидалась фраза");
            };
            assert!(!utterance.activated);
            assert!(utterance.command.is_empty());
        });
    }

    #[test]
    fn silence_ends_as_no_speech_without_starting_engine() {
        bounded("тишина", || {
            let mut source = SyntheticSource::new(vec![5i16; 16_000], false);
            let mut engine = MockEngine::new("не должно быть");
            let outcome = listen(
                &SessionConfig {
                    listen_timeout: Duration::from_millis(300),
                    ..SessionConfig::default()
                },
                &mut source,
                &mut engine,
                &CancelScope::new(),
            )
            .expect("сессия");
            assert_eq!(outcome, SessionOutcome::NoSpeech);
            assert_eq!(engine.fed, 0);
            assert_eq!(engine.finish_called, 0);
        });
    }

    #[test]
    fn device_failure_is_not_reported_as_no_speech() {
        bounded("сбой устройства", || {
            let mut source = SyntheticSource::new(Vec::new(), true);
            let mut engine = MockEngine::new("текст");
            let error = match listen(
                &SessionConfig::default(),
                &mut source,
                &mut engine,
                &CancelScope::new(),
            ) {
                Ok(outcome) => panic!("ожидалась ошибка устройства, получено {outcome:?}"),
                Err(error) => error,
            };
            assert!(matches!(error, VoiceError::Device(_)), "{error:?}");
            assert!(engine.cancel_called);
        });
    }

    #[test]
    fn cancellation_before_start_does_not_touch_the_engine() {
        bounded("отмена", || {
            let mut source = SyntheticSource::new(tone(0.5), false);
            let mut engine = MockEngine::new("текст");
            let cancel = CancelScope::new();
            cancel.cancel();
            let outcome = listen(&SessionConfig::default(), &mut source, &mut engine, &cancel)
                .expect("сессия");
            assert_eq!(outcome, SessionOutcome::Cancelled);
            assert_eq!(engine.fed, 0);
        });
    }

    #[test]
    fn invalid_configuration_is_rejected_before_listening() {
        let config = SessionConfig {
            frame_ms: 0,
            ..SessionConfig::default()
        };
        assert!(config.validate().is_err());

        let config = SessionConfig {
            format: PcmFormat {
                channels: 2,
                ..PcmFormat::SPEECH
            },
            ..SessionConfig::default()
        };
        assert!(matches!(config.validate(), Err(VoiceError::Unsupported(_))));
    }
}
