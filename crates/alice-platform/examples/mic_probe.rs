//! Диагностика микрофона: пишет 3 секунды и показывает громкость.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_platform::{PcmFormat, Platform};

fn main() {
    let platform = Platform::current().expect("платформа");
    let devices = platform.microphone().devices().expect("устройства");
    println!("устройств: {}", devices.len());
    for device in &devices {
        println!("  {} (default={})", device.name, device.is_default);
    }
    let mut capture = platform
        .microphone()
        .start(None, PcmFormat::SPEECH)
        .expect("старт записи");
    println!("формат: {}", PcmFormat::SPEECH.sample_rate);

    let started = Instant::now();
    let mut peak = 0_i32;
    let mut total = 0_usize;
    let mut silent_chunks = 0;
    while started.elapsed() < Duration::from_secs(3) {
        match capture.read(320, Duration::from_millis(200)) {
            Ok(chunk) => {
                if chunk.samples.is_empty() {
                    silent_chunks += 1;
                    continue;
                }
                total += chunk.samples.len();
                let rms = (chunk
                    .samples
                    .iter()
                    .map(|s| f64::from(*s) * f64::from(*s))
                    .sum::<f64>()
                    / chunk.samples.len() as f64)
                    .sqrt();
                peak = peak.max(rms as i32);
                if rms < 1.0 {
                    silent_chunks += 1;
                }
            }
            Err(error) => {
                println!("ошибка чтения: {error}");
                break;
            }
        }
    }
    capture.stop();
    println!("сэмплов: {total}, пик RMS: {peak}, тихих кадров: {silent_chunks}");
}
