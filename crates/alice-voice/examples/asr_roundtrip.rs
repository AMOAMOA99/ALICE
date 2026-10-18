//! Сквозная диагностика: синтез Silero → ресемплинг → Vosk → текст.
//!
//! Проверяет, что распознавание действительно слышит русскую речь, а не
//! просто запускается. Требует установленных Silero и Vosk.

#![allow(clippy::expect_used)]

use alice_platform::{Platform, SpeechRequest};
use alice_voice::{SpeechEngine, VoskConfig, VoskEngine};

fn main() {
    let platform = Platform::current().expect("платформа");
    println!("голос: silero={}", platform.silero_available());
    let wav = platform
        .speech()
        .synthesize(&SpeechRequest::new(
            "открой блокнот и создай файл".to_string(),
        ))
        .expect("синтез");
    println!("wav: {} байт", wav.len());

    let (samples, rate) = pcm_from_wav(&wav).expect("PCM из WAV");
    println!("сэмплов: {}, частота: {rate} Гц", samples.len());
    let samples = resample_to_16k(&samples, rate);
    println!("после ресемплинга: {} сэмплов", samples.len());

    let config = VoskConfig::discover().expect("конфиг");
    let mut engine = VoskEngine::start(&config).expect("движок");
    for chunk in samples.chunks(3_200) {
        let _ = engine.feed(chunk);
    }
    let events = engine.finish().expect("финал");
    println!("события: {events:?}");
}

/// Привести PCM к 16 кГц простым усреднением по окну.
///
/// Для диагностики достаточно: 48 кГц делится на 16 кГц ровно на 3.
fn resample_to_16k(samples: &[i16], rate: u32) -> Vec<i16> {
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

/// Достать PCM и частоту из WAV (16-бит).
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
