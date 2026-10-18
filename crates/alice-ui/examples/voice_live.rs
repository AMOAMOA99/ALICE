//! Живой прогон голосового пути: микрофон → VAD → Vosk → текст.
//!
//! Печатает уровень и всё, что распознано. Запуск:
//! `cargo run -p alice-ui --example voice_live`
//! Говорите в микрофон 10 секунд.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_platform::{PcmFormat, Platform};

fn main() {
    let platform = Platform::current().expect("платформа");
    let devices = platform.microphone().devices().expect("устройства");
    println!("устройства записи:");
    for device in &devices {
        println!("  {} (default={})", device.name, device.is_default);
    }
    let mut capture = platform
        .microphone()
        .start(None, PcmFormat::SPEECH)
        .expect("старт записи");

    let mut recognizer = alice_ui::recognizer::Recognizer::new().expect("распознаватель");
    if let Some(error) = recognizer.error() {
        println!("ВНИМАНИЕ: {error}");
    }
    println!("готов={}", recognizer.ready());
    println!("говорите 10 секунд…");

    let started = Instant::now();
    let mut peak = 0.0_f32;
    let mut heard = Vec::new();
    while started.elapsed() < Duration::from_secs(10) {
        let Ok(chunk) = capture.read(320, Duration::from_millis(200)) else {
            continue;
        };
        let rms = (chunk
            .samples
            .iter()
            .map(|s| f64::from(*s) * f64::from(*s))
            .sum::<f64>()
            / chunk.samples.len().max(1) as f64)
            .sqrt() as f32;
        peak = peak.max(rms);
        // То же усиление, что в интерфейсе.
        let amplified: Vec<i16> = chunk
            .samples
            .iter()
            .map(|sample| (f32::from(*sample) * 12.0).clamp(-32_768.0, 32_767.0) as i16)
            .collect();
        for event in recognizer.push(&amplified) {
            println!("  событие: {event:?} (rms={rms:.0})");
            if let alice_ui::recognizer::Speech::Phrase(text) = event {
                heard.push(text);
            }
        }
    }
    capture.stop();
    println!("пик RMS: {peak:.0}");
    println!("распознано: {heard:?}");
    if heard.is_empty() {
        println!("НИЧЕГО НЕ РАСПОЗНАНО");
    }
}
