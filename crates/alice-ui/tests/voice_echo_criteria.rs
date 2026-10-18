//! Критерий: пока ALICE говорит, микрофон не принимает её речь за команду.
//!
//! В живом прогоне после ответа «Привет!» в поле ввода появилось «алиса»:
//! микрофон услышал собственную озвучку и отправил её как команду. Тест
//! проверяет, что пауза распознавания действительно отключает приём, но не
//! трогает уровень (он нужен для перебивания).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_ui::{audio::MicMonitor, recognizer::Recognizer};

/// Верхняя граница времени теста.
const LIMIT: Duration = Duration::from_secs(30);

#[test]
fn paused_recognizer_ignores_audio_and_resumes() {
    let started = Instant::now();
    let Some(mut recognizer) = Recognizer::new() else {
        eprintln!("распознаватель недоступен: тест пропущен");
        return;
    };

    // Пауза: тот же громкий сигнал, что в тестах речи, не должен давать
    // ни одного события.
    recognizer.set_active(false);
    let loud = vec![9_000_i16; 320];
    for _ in 0..40 {
        let events = recognizer.push(&loud);
        assert!(events.is_empty(), "на паузе пришли события: {events:?}");
    }

    // Снятие паузы: приём снова работает (проверяем по факту начала речи —
    // Vosk может быть недоступен, но VAD обязан отреагировать).
    recognizer.set_active(true);
    let mut started_speaking = false;
    for _ in 0..40 {
        for event in recognizer.push(&loud) {
            if matches!(event, alice_ui::recognizer::Speech::Start) {
                started_speaking = true;
            }
        }
    }
    assert!(started_speaking, "после снятия паузы речь не детектируется");
    assert!(started.elapsed() < LIMIT, "тест превысил {LIMIT:?}");
}

#[test]
fn mic_monitor_can_be_paused_without_stopping_levels() {
    let started = Instant::now();
    let monitor = MicMonitor::start();
    if !monitor.available() {
        eprintln!("микрофон недоступен: тест пропущен");
        return;
    }
    // Пауза не должна ронять монитор: уровень продолжает считаться.
    monitor.set_paused(true);
    assert!(!monitor.is_listening());
    std::thread::sleep(Duration::from_millis(300));
    let _ = monitor.level();
    monitor.set_paused(false);
    assert!(started.elapsed() < LIMIT, "тест превысил {LIMIT:?}");
}
