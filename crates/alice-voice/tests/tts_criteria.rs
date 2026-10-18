//! Критерий Шага 12.5 — синтез речи.
//!
//! Проверяются реальные локальные движки (WinRT и SAPI), очередь, остановка,
//! скорость, громкость и текстовый fallback. У каждого сценария есть верхняя
//! граница времени; отсутствие движка не превращается в «успех».
//!
//! Запуск: `cargo test -p alice-voice --test tts_criteria -- --nocapture`.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use alice_platform::{Platform, SpeechRequest, SpeechService, UnavailableSpeechService};
use alice_voice::{SpeechOutcome, SpeechQueue, SpeechQueueConfig};

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

fn queue(primary: Arc<dyn SpeechService>, fallback: Arc<dyn SpeechService>) -> SpeechQueue {
    SpeechQueue::new(
        primary,
        fallback,
        SpeechQueueConfig {
            capacity: 8,
            synthesize_timeout: Duration::from_secs(30),
            play_timeout: Duration::from_secs(60),
        },
    )
    .expect("очередь синтеза")
}

#[test]
fn platform_exposes_real_engines_and_a_female_russian_voice() {
    bounded(
        "движки синтеза",
        Duration::from_secs(30),
        || {
            let platform = Platform::current().expect("платформа");
            let primary = platform.speech().name();
            let fallback = platform.speech_fallback().name();
            assert!(
                matches!(primary, "silero" | "piper" | "winrt"),
                "неожиданный основной движок: {primary}"
            );
            assert!(
                matches!(fallback, "winrt" | "sapi"),
                "неожиданный резервный движок: {fallback}"
            );
            if primary == "piper" {
                assert!(
                    platform.natural_voice_available(),
                    "Piper выбран, но discover не подтверждает модель"
                );
            }

            let voices = platform.speech().voices().expect("голоса основного движка");
            let female_ru = voices
                .iter()
                .find(|voice| voice.language.starts_with("ru") && voice.gender == "Female")
                .expect("женский русский голос");
            assert!(!female_ru.name.is_empty());

            let fallback_voices = platform
                .speech_fallback()
                .voices()
                .expect("голоса резервного движка");
            assert!(!fallback_voices.is_empty());
        },
    );
}

#[test]
fn natural_voice_is_used_when_available() {
    bounded(
        "естественный голос",
        Duration::from_secs(45),
        || {
            let platform = Platform::current().expect("платформа");
            if !platform.natural_voice_available() {
                return;
            }
            assert!(matches!(platform.speech().name(), "silero" | "piper"));
            let (primary, _fallback) = platform.speech_owned();
            assert!(matches!(primary.name(), "silero" | "piper"));
            let wav = primary
                .synthesize(&SpeechRequest::new(
                    "Привет. Я Алиса. Это естественный голос.",
                ))
                .expect("WAV естественного голоса");
            assert_eq!(&wav[0..4], b"RIFF");
            assert!(
                wav.len() > 40_000,
                "WAV Piper слишком короткий: {}",
                wav.len()
            );
        },
    );
}

#[test]
fn winrt_synthesizes_audible_wav_with_rate_and_volume() {
    bounded("реальный WAV", Duration::from_secs(60), || {
        let platform = Platform::current().expect("платформа");
        let service = if platform.speech().name() == "winrt" {
            platform.speech()
        } else {
            platform.speech_fallback()
        };
        if service.name() != "winrt" {
            return;
        }

        let normal = service
            .synthesize(&SpeechRequest::new("Алиса готова говорить."))
            .expect("обычный синтез");
        assert_eq!(&normal[0..4], b"RIFF");
        assert_eq!(&normal[8..12], b"WAVE");
        assert!(
            normal.len() > 8_000,
            "слишком короткий WAV: {}",
            normal.len()
        );

        let mut slow = SpeechRequest::new("Алиса готова говорить.");
        slow.rate = 0.5;
        let slow_wav = service.synthesize(&slow).expect("медленный синтез");
        let mut fast = SpeechRequest::new("Алиса готова говорить.");
        fast.rate = 2.0;
        let fast_wav = service.synthesize(&fast).expect("быстрый синтез");
        assert_ne!(slow_wav, fast_wav, "скорость не повлияла на звук");
        assert!(
            slow_wav.len() > fast_wav.len(),
            "медленная речь должна быть длиннее"
        );

        let mut quiet = SpeechRequest::new("Алиса готова говорить.");
        quiet.volume = 0.1;
        let quiet_wav = service.synthesize(&quiet).expect("тихий синтез");
        assert_ne!(quiet_wav, normal, "громкость не повлияла на звук");
    });
}

#[test]
fn sapi_fallback_engine_synthesizes_real_wav() {
    bounded("резервный WAV", Duration::from_secs(40), || {
        let platform = Platform::current().expect("платформа");
        let service = platform.speech_fallback();
        if service.name() == "winrt" {
            // Основной движок — Piper, резерв — WinRT: он уже проверен.
            return;
        }
        let wav = service
            .synthesize(&SpeechRequest::new("Резервный движок ALICE."))
            .expect("SAPI WAV");
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert!(wav.len() > 8_000, "слишком короткий WAV: {}", wav.len());
    });
}

#[test]
fn real_queue_speaks_a_phrase_and_reports_the_engine() {
    bounded(
        "очередь со звуком",
        Duration::from_secs(60),
        || {
            let platform = Platform::current().expect("платформа");
            let (primary, fallback) = platform.speech_owned();
            let queue = queue(primary, fallback);
            let id = queue
                .speak("Проверка очереди синтеза речи.")
                .expect("фраза");
            let outcome = queue
                .wait_for(id, Duration::from_secs(50))
                .expect("результат");
            match outcome {
                SpeechOutcome::Spoken { engine, .. } => {
                    assert!(
                        matches!(engine.as_str(), "silero" | "piper" | "winrt" | "sapi"),
                        "неизвестный движок: {engine}"
                    );
                }
                other => panic!("ожидалась живая речь, получено {other:?}"),
            }
        },
    );
}

#[test]
fn stop_interrupts_long_speech_without_hanging() {
    bounded(
        "остановка речи",
        Duration::from_secs(30),
        || {
            let platform = Platform::current().expect("платформа");
            let (primary, fallback) = platform.speech_owned();
            let queue = queue(primary, fallback);
            let long = "Алиса продолжает говорить. ".repeat(40);
            let id = queue.speak(long).expect("длинная фраза");

            // Дождаться фактического старта, иначе остановка может прийти до него.
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut started = false;
            while Instant::now() < deadline && !started {
                match queue.next_event(Duration::from_millis(100)) {
                    Ok(Some(alice_voice::SpeechEvent::Started { .. })) => started = true,
                    Ok(Some(_)) => {}
                    Ok(None) => {}
                    Err(error) => panic!("событие очереди: {error}"),
                }
            }
            assert!(started, "воспроизведение не началось за 15 с");

            queue.stop().expect("остановка");
            assert_eq!(queue.pending(), 0);
            let outcome = queue.wait_for(id, Duration::from_secs(10));
            match outcome {
                Ok(SpeechOutcome::Spoken { .. }) | Ok(SpeechOutcome::Cancelled { .. }) => {}
                other => panic!("после остановки недопустимый итог: {other:?}"),
            }
            assert!(!queue.is_speaking());
        },
    );
}

#[test]
fn speech_respects_a_hard_time_limit() {
    bounded(
        "жёсткий предел синтеза",
        Duration::from_secs(15),
        || {
            let platform = Platform::current().expect("платформа");
            let mut request = SpeechRequest::new("Проверка верхней границы времени.");
            request.rate = 1.0;
            let start = Instant::now();
            let wav = platform
                .speech()
                .synthesize(&request)
                .expect("синтез уложился в предел");
            let elapsed = start.elapsed();
            assert!(!wav.is_empty());
            assert!(
                elapsed < Duration::from_secs(15),
                "синтез занял {elapsed:?}"
            );
        },
    );
}

#[test]
fn text_fallback_is_returned_instead_of_silent_success() {
    bounded(
        "текстовый fallback",
        Duration::from_secs(10),
        || {
            let none = Arc::new(UnavailableSpeechService::new("синтез речи"));
            let none_fallback = Arc::new(UnavailableSpeechService::new("резервный синтез"));
            let queue = queue(none, none_fallback);
            let id = queue
                .speak("Этот текст должен остаться текстом.")
                .expect("фраза");
            let outcome = queue
                .wait_for(id, Duration::from_secs(5))
                .expect("результат");
            match outcome {
                SpeechOutcome::TextOnly { text, reason, .. } => {
                    assert_eq!(text, "Этот текст должен остаться текстом.");
                    assert!(!reason.is_empty());
                }
                other => panic!("ожидался TextOnly, получено {other:?}"),
            }
        },
    );
}

#[test]
fn invalid_speech_options_are_rejected() {
    bounded(
        "валидация параметров",
        Duration::from_secs(2),
        || {
            let platform = Platform::current().expect("платформа");
            let service = platform.speech();
            let mut request = SpeechRequest::new("текст");
            request.rate = 0.0;
            assert!(service.synthesize(&request).is_err());
            let mut request = SpeechRequest::new("текст");
            request.volume = -0.1;
            assert!(service.synthesize(&request).is_err());
            assert!(service.synthesize(&SpeechRequest::new("  ")).is_err());
        },
    );
}
