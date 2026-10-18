//! Критерий: тихий микрофон (как у встроенного) всё равно распознаётся.
//!
//! Реальный микрофон этого стенда даёт RMS около 16–30 на нормальной речи.
//! Тест берёт синтезированную фразу, приводит её к такому уровню и
//! прогоняет через тот же распознаватель с тем же усилением, что в
//! приложении. Это ловит класс ошибок «порог VAD выше реального сигнала».

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_platform::{Platform, SpeechRequest};
use alice_ui::recognizer::{Recognizer, Speech};

/// Верхняя граница времени теста.
const LIMIT: Duration = Duration::from_secs(180);

/// Уровень тихого микрофона (RMS в отсчётах i16).
const QUIET_RMS: f32 = 20.0;

/// Усиление, которое применяет интерфейс перед распознаванием.
const GAIN: f32 = 12.0;

#[test]
fn quiet_microphone_is_still_recognised() {
    let started = Instant::now();
    let Some(mut recognizer) = Recognizer::new() else {
        eprintln!("распознаватель недоступен: тест пропущен");
        return;
    };
    if !recognizer.ready() {
        eprintln!(
            "Vosk недоступен ({}): тест пропущен",
            recognizer.error().unwrap_or("причина неизвестна")
        );
        return;
    }
    let Ok(platform) = Platform::current() else {
        eprintln!("платформа недоступна: тест пропущен");
        return;
    };
    if !platform.silero_available() {
        eprintln!("Silero недоступен: тест пропущен");
        return;
    }

    let wav = platform
        .speech()
        .synthesize(&SpeechRequest::new("открой блокнот".to_string()))
        .expect("синтез");
    let (samples, rate) = pcm_from_wav(&wav).expect("PCM");
    let mut samples = resample(&samples, rate);

    // Приводим к уровню тихого микрофона.
    let source_rms = rms(&samples).max(1.0);
    let factor = QUIET_RMS / source_rms;
    for sample in samples.iter_mut() {
        *sample = (f32::from(*sample) * factor).round() as i16;
    }
    let quiet_rms = rms(&samples);
    assert!(
        (quiet_rms - QUIET_RMS).abs() < 3.0,
        "не удалось выставить тихий уровень: {quiet_rms}"
    );

    // То же усиление, что в приложении.
    let amplified: Vec<i16> = samples
        .iter()
        .map(|sample| (f32::from(*sample) * GAIN).clamp(-32_768.0, 32_767.0) as i16)
        .collect();

    let events = recognizer.run(&amplified);
    let text = events
        .iter()
        .filter_map(|event| match event {
            Speech::Phrase(text) => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        !text.is_empty(),
        "тихий микрофон не распознан (RMS {quiet_rms}); события: {events:?}"
    );
    let lowered = text.to_lowercase();
    assert!(
        lowered.contains("блокнот") || lowered.contains("открой"),
        "распознано не то: {text:?}"
    );
    assert!(started.elapsed() < LIMIT, "тест превысил {LIMIT:?}");
}

fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    (sum / samples.len() as f64).sqrt() as f32
}

fn resample(samples: &[i16], rate: u32) -> Vec<i16> {
    if rate == 16_000 || rate == 0 {
        return samples.to_vec();
    }
    let factor = (rate as f64 / 16_000.0).round().max(1.0) as usize;
    samples
        .chunks(factor)
        .map(|window| {
            let sum: i32 = window.iter().map(|value| i32::from(*value)).sum();
            (sum / window.len() as i32) as i16
        })
        .collect()
}

fn pcm_from_wav(bytes: &[u8]) -> Option<(Vec<i16>, u32)> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" {
        return None;
    }
    let mut rate = 16_000_u32;
    let mut offset = 12;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        if id == b"fmt " && offset + 16 <= bytes.len() {
            rate = u32::from_le_bytes(bytes[offset + 12..offset + 16].try_into().ok()?);
        }
        if id == b"data" {
            let data = bytes.get(offset + 8..offset + 8 + size)?;
            let samples = data
                .chunks_exact(2)
                .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
                .collect();
            return Some((samples, rate));
        }
        offset += 8 + size + (size % 2);
    }
    None
}
