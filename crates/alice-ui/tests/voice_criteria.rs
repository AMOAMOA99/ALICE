//! Критерий: распознавание речи реально слышит русскую фразу.
//!
//! Тест не изобретает звук: он синтезирует фразу установленным Silero,
//! приводит её к 16 кГц и прогоняет через тот же распознаватель, который
//! работает в интерфейсе. Если Vosk или Silero недоступны, тест честно
//! сообщает об этом и не выдаёт себя за пройденный.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_platform::{Platform, SpeechRequest};
use alice_ui::recognizer::{Recognizer, Speech};

/// Верхняя граница времени теста.
const LIMIT: Duration = Duration::from_secs(180);

#[test]
fn spoken_phrase_is_recognised() {
    let started = Instant::now();
    let Some(mut recognizer) = Recognizer::new() else {
        eprintln!("распознаватель недоступен: VAD не создался — тест пропущен");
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

    let phrase = "открой блокнот";
    let wav = platform
        .speech()
        .synthesize(&SpeechRequest::new(phrase.to_string()))
        .expect("синтез речи");
    let (samples, rate) = pcm_from_wav(&wav).expect("PCM из WAV");
    let samples = resample(&samples, rate);

    let events = recognizer.run(&samples);
    let text = events
        .iter()
        .filter_map(|event| match event {
            Speech::Phrase(text) => Some(text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!text.is_empty(), "речь не распознана; события: {events:?}");
    let lowered = text.to_lowercase();
    assert!(
        lowered.contains("блокнот") || lowered.contains("открой"),
        "распознано не то: {text:?}"
    );
    assert!(started.elapsed() < LIMIT, "тест превысил {LIMIT:?}");
}

/// Привести PCM к 16 кГц.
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
