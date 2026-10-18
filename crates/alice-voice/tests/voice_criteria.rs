//! Критерий Шага 12.4 на реальных компонентах.
//!
//! Проверяется поведение, а не наличие кода:
//! * VAD отделяет речь от тишины и не срабатывает на щелчок;
//! * Vosk распознаёт настоящую русскую фразу из WAV и выдаёт частичные
//!   результаты до итогового текста;
//! * имя «Алиса» активирует команду и не попадает в саму команду;
//! * сессия целиком (источник → VAD → распознавание → активация) возвращает
//!   команду;
//! * микрофон действительно читается, а при его отсутствии — честный отказ;
//! * горячая клавиша регистрируется в системе и освобождается;
//! * отсутствие движка и отмена не выглядят как успешное распознавание.
//!
//! Тесты требуют установленного локального Vosk (см. `docs/DEVELOPMENT_STATUS.md`).
//! Если его нет — тест падает с явной инструкцией, а не пропускается молча.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use alice_core::cancel::CancelScope;
use alice_platform::{AudioChunk, PcmFormat, Platform};
use alice_voice::{
    listen, AsrEvent, EnergyVad, PushToTalkHotkey, SessionConfig, SessionOutcome, SpeechEngine,
    VadConfig, VadEvent, VoskConfig, VoskEngine, WakeWord,
};

const LIMIT: Duration = Duration::from_secs(90);
static ENGINE_LOCK: Mutex<()> = Mutex::new(());

fn bounded(name: &str, body: impl FnOnce() + Send + 'static) {
    let (sender, receiver) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
        let _ = sender.send(());
        if let Err(payload) = result {
            std::panic::resume_unwind(payload);
        }
    });
    assert!(
        receiver.recv_timeout(LIMIT).is_ok(),
        "сценарий '{name}' не уложился в {LIMIT:?}"
    );
    handle.join().expect("поток сценария");
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("ru_command_16k.wav")
}

/// Прочитать WAV (16 кГц, моно, 16 бит) без внешних зависимостей.
fn load_wav(path: &PathBuf) -> Vec<i16> {
    let bytes = std::fs::read(path)
        .unwrap_or_else(|error| panic!("нет тестовой записи {}: {error}", path.display()));
    assert_eq!(&bytes[0..4], b"RIFF", "это не RIFF");
    assert_eq!(&bytes[8..12], b"WAVE", "это не WAV");

    let mut position = 12;
    let mut format_ok = false;
    while position + 8 <= bytes.len() {
        let id = &bytes[position..position + 4];
        let size = u32::from_le_bytes([
            bytes[position + 4],
            bytes[position + 5],
            bytes[position + 6],
            bytes[position + 7],
        ]) as usize;
        let body = position + 8;
        if id == b"fmt " {
            let channels = u16::from_le_bytes([bytes[body + 2], bytes[body + 3]]);
            let rate = u32::from_le_bytes([
                bytes[body + 4],
                bytes[body + 5],
                bytes[body + 6],
                bytes[body + 7],
            ]);
            let bits = u16::from_le_bytes([bytes[body + 14], bytes[body + 15]]);
            assert_eq!((channels, rate, bits), (1, 16_000, 16), "формат записи");
            format_ok = true;
        } else if id == b"data" {
            assert!(format_ok, "data раньше fmt");
            let end = (body + size).min(bytes.len());
            return bytes[body..end]
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
        }
        position = body + size + (size % 2);
    }
    panic!("в WAV нет блока data");
}

struct WavSource {
    samples: Vec<i16>,
    position: usize,
}

impl WavSource {
    fn new(mut samples: Vec<i16>) -> Self {
        // Хвост тишины, чтобы VAD увидел конец фразы.
        samples.extend(std::iter::repeat(5).take(16_000));
        Self {
            samples,
            position: 0,
        }
    }
}

impl alice_voice::AudioSource for WavSource {
    fn read(
        &mut self,
        max_samples: usize,
        _timeout: Duration,
    ) -> Result<AudioChunk, alice_voice::VoiceError> {
        if self.position >= self.samples.len() {
            return Err(alice_voice::VoiceError::Timeout {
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

fn engine() -> VoskEngine {
    let config = VoskConfig::discover().unwrap_or_else(|error| {
        panic!(
            "локальный Vosk не найден: {error}. Установите libvosk и модель \
             (ALICE_VOSK_LIB, ALICE_VOSK_MODEL) — без этого критерий Шага 12.4 \
             нельзя считать подтверждённым"
        )
    });
    VoskEngine::start(&config).expect("запуск Vosk")
}

fn feed_engine(
    engine: &mut VoskEngine,
    pcm: &[i16],
    chunk: usize,
) -> (Vec<String>, Option<String>) {
    let mut partials = Vec::new();
    let mut final_text = None;
    let mut position = 0;
    while position < pcm.len() {
        let end = (position + chunk).min(pcm.len());
        let events = engine.feed(&pcm[position..end]).expect("подача звука");
        for event in events {
            match event {
                AsrEvent::Partial(text) => {
                    if !text.is_empty() {
                        partials.push(text);
                    }
                }
                AsrEvent::Final(text) => {
                    if !text.is_empty() {
                        final_text = Some(text);
                    }
                }
            }
        }
        position = end;
    }
    let events = engine.finish().expect("завершение распознавания");
    for event in events {
        match event {
            AsrEvent::Partial(text) => {
                if !text.is_empty() {
                    partials.push(text);
                }
            }
            AsrEvent::Final(text) => {
                if !text.is_empty() {
                    final_text = Some(text);
                }
            }
        }
    }
    (partials, final_text)
}

#[test]
fn step_12_4_vad_separates_real_speech_from_silence() {
    bounded("12.4 VAD", || {
        let pcm = load_wav(&fixture());
        let mut vad = EnergyVad::new(VadConfig::default()).expect("VAD");
        let mut events = Vec::new();
        for frame in pcm.chunks(320) {
            events.push(vad.push(frame));
        }
        assert!(
            events.contains(&VadEvent::SpeechStart),
            "VAD не заметил речь в записи"
        );
        assert!(
            events.contains(&VadEvent::Speech),
            "VAD не подтвердил продолжение речи"
        );

        for _ in 0..(16_000 / 320) {
            events.push(vad.push(&vec![5i16; 320]));
        }
        assert!(
            events.contains(&VadEvent::SpeechEnd),
            "VAD не завершил фразу после тишины"
        );
        assert!(!vad.is_speaking());

        let mut silence_only = EnergyVad::new(VadConfig::default()).expect("VAD");
        let mut started = false;
        for _ in 0..50 {
            started |= silence_only.push(&vec![5i16; 320]) == VadEvent::SpeechStart;
        }
        assert!(!started, "тишина не должна запускать распознавание");
    });
}

#[test]
fn step_12_4_real_recognition_gives_partials_then_final_text() {
    bounded("12.4 распознавание", || {
        let _guard = ENGINE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let started = Instant::now();
        let mut engine = engine();
        let pcm = load_wav(&fixture());
        let (partials, final_text) = feed_engine(&mut engine, &pcm, 3_200);
        let final_text = final_text.expect("итоговая транскрипция");
        eprintln!(
            "12.4: {} за {:?}; частичных результатов: {}; итог: {:?}",
            engine.describe(),
            started.elapsed(),
            partials.len(),
            final_text
        );
        assert!(
            !partials.is_empty(),
            "движок не выдал ни одного частичного результата"
        );
        assert!(
            partials.len() > 1,
            "частичная транскрипция должна обновляться по ходу фразы"
        );
        let lower = final_text.to_lowercase();
        assert!(lower.contains("алиса"), "имя не распознано: {final_text:?}");
        assert!(
            lower.contains("браузер"),
            "команда не распознана: {final_text:?}"
        );
    });
}

#[test]
fn step_12_4_wake_word_activation_strips_the_name() {
    bounded("12.4 активация", || {
        let _guard = ENGINE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut engine = engine();
        let pcm = load_wav(&fixture());
        let (_, final_text) = feed_engine(&mut engine, &pcm, 6_400);
        let final_text = final_text.expect("итоговая транскрипция");
        let matched = WakeWord::alice().detect(&final_text);
        eprintln!(
            "12.4: активация {:?} → команда {:?}",
            matched.activated, matched.command
        );
        assert!(matched.activated, "имя не найдено в {final_text:?}");
        assert!(
            !matched.command.to_lowercase().contains("алиса"),
            "имя осталось в команде: {:?}",
            matched.command
        );
        assert!(
            matched.command.to_lowercase().contains("браузер"),
            "команда потеряна: {:?}",
            matched.command
        );
    });
}

#[test]
fn step_12_4_full_session_returns_a_command() {
    bounded("12.4 сессия", || {
        let _guard = ENGINE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let mut source = WavSource::new(load_wav(&fixture()));
        let mut engine = engine();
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
        eprintln!(
            "12.4: сессия: текст {:?}, активирована {}, команда {:?}, частичных {}",
            utterance.text,
            utterance.activated,
            utterance.command,
            utterance.partials.len()
        );
        assert!(!utterance.text.is_empty());
        assert!(utterance.activated);
        assert!(utterance.command.to_lowercase().contains("браузер"));
        assert!(utterance.command.to_lowercase() != utterance.text.to_lowercase());
    });
}

#[test]
fn step_12_4_microphone_capture_is_real_or_unavailable() {
    bounded("12.4 микрофон", || {
        let platform = Platform::current().expect("платформа");
        let microphone = platform.microphone();
        let devices = microphone.devices().expect("перечисление микрофонов");
        eprintln!(
            "12.4: микрофоны: {:?}",
            devices
                .iter()
                .map(|device| device.name.as_str())
                .collect::<Vec<_>>()
        );
        if devices.is_empty() {
            let error = match microphone.start(None, PcmFormat::SPEECH) {
                Ok(_) => panic!("без микрофона захват не должен открываться"),
                Err(error) => error,
            };
            assert!(
                error.is_unavailable()
                    || matches!(error, alice_platform::PlatformError::NotFound(_)),
                "{error:?}"
            );
            return;
        }
        let mut capture = microphone
            .start(None, PcmFormat::SPEECH)
            .expect("захват с микрофона");
        let started = Instant::now();
        let mut total = 0usize;
        while started.elapsed() < Duration::from_millis(800) {
            match capture.read(1_600, Duration::from_millis(200)) {
                Ok(chunk) => total += chunk.samples.len(),
                Err(error) => assert!(
                    matches!(error, alice_platform::PlatformError::Timeout(_)),
                    "{error:?}"
                ),
            }
        }
        capture.stop();
        eprintln!("12.4: с микрофона получено {total} отсчётов");
        assert!(
            total > 0,
            "микрофон открылся, но не отдал ни одного отсчёта"
        );
        assert!(!capture.is_running());
    });
}

#[test]
fn step_12_4_hotkey_is_registered_in_the_system_and_released() {
    bounded("12.4 горячая клавиша", || {
        let platform = Platform::current().expect("платформа");
        let service = platform.hotkeys();
        let mut registered = None;
        let mut chosen_key = 0u16;
        let mut errors = Vec::new();
        // Ctrl+Alt+F10/F9/F8: первое свободное сочетание.
        for key in [0x79u16, 0x78, 0x77] {
            match PushToTalkHotkey::register_with(service, 1204, key) {
                Ok(hotkey) => {
                    chosen_key = key;
                    registered = Some(hotkey);
                    break;
                }
                Err(error) => errors.push(format!("{key:#04x}: {error}")),
            }
        }
        let hotkey = registered
            .unwrap_or_else(|| panic!("не удалось зарегистрировать ни одно сочетание: {errors:?}"));
        eprintln!(
            "12.4: горячая клавиша {} зарегистрирована (id {})",
            hotkey.description(),
            hotkey.id()
        );
        assert!(!hotkey.poll(), "нажатия не было, а событие уже есть");

        // Повторная регистрация того же сочетания должна быть отклонена системой.
        let duplicate = PushToTalkHotkey::register_with(service, 1205, chosen_key);
        assert!(
            duplicate.is_err(),
            "система не должна разрешать два перехвата одного сочетания"
        );

        drop(hotkey);
        // После освобождения сочетание снова доступно.
        let again = PushToTalkHotkey::register_with(service, 1206, chosen_key)
            .expect("после снятия регистрации сочетание свободно");
        drop(again);
    });
}

#[test]
fn step_12_4_unknown_device_is_reported_not_ignored() {
    bounded("12.4 неизвестное устройство", || {
        let platform = Platform::current().expect("платформа");
        let error = match platform.microphone().start(Some("9999"), PcmFormat::SPEECH) {
            Ok(_) => panic!("устройства 9999 не существует"),
            Err(error) => error,
        };
        assert!(
            matches!(error, alice_platform::PlatformError::NotFound(_))
                || matches!(error, alice_platform::PlatformError::Unavailable { .. }),
            "{error:?}"
        );
        eprintln!("12.4: неизвестное устройство: {error}");
    });
}

#[test]
fn step_12_4_missing_engine_is_unavailable() {
    bounded("12.4 нет движка", || {
        let mut config = VoskConfig::discover().expect("конфигурация Vosk");
        config.model_dir = std::env::temp_dir().join("alice-voice-нет-модели");
        let error = match VoskEngine::start(&config) {
            Ok(_) => panic!("без модели движок не должен запускаться"),
            Err(error) => error,
        };
        eprintln!("12.4: нет модели: {error}");
        assert!(error.is_unavailable(), "{error:?}");

        let mut config = VoskConfig::discover().expect("конфигурация Vosk");
        config.library_dir = std::env::temp_dir();
        let error = match VoskEngine::start(&config) {
            Ok(_) => panic!("без библиотеки движок не должен запускаться"),
            Err(error) => error,
        };
        assert!(error.is_unavailable(), "{error:?}");
    });
}

#[test]
fn step_12_4_cancellation_stops_recognition_without_success() {
    bounded("12.4 отмена", || {
        let _guard = ENGINE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let pcm = load_wav(&fixture());
        let mut engine = engine();
        engine.feed(&pcm[..3_200]).expect("первая порция");
        let started = Instant::now();
        engine.cancel();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "отмена заняла {:?}",
            started.elapsed()
        );
        let error = engine
            .feed(&pcm[3_200..6_400])
            .expect_err("после отмены движок не должен принимать звук");
        assert!(
            matches!(error, alice_voice::VoiceError::Engine(_)),
            "{error:?}"
        );
        eprintln!("12.4: после отмены: {error}");
    });
}
