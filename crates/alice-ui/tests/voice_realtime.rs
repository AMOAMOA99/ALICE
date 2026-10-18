//! Критерий: распознавание успевает за микрофоном в реальном времени.
//!
//! Тест подаёт речь кадрами по 20 мс с настоящими паузами — ровно так, как
//! это делает устройство записи. Это ловит ошибку «распознавание медленнее
//! микрофона»: при блокирующем ожидании внутри `feed` часть речи теряется,
//! и ALICE молчит, хотя индикатор уровня двигается.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_platform::{Platform, SpeechRequest};
use alice_ui::recognizer::{Recognizer, Speech};

/// Верхняя граница времени теста.
const LIMIT: Duration = Duration::from_secs(180);

/// Кадр 20 мс при 16 кГц.
const FRAME: usize = 320;

/// Усиление, которое применяет интерфейс.
const GAIN: f32 = 12.0;

#[test]
fn recognition_keeps_up_with_realtime_audio() {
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
    let samples = resample(&samples, rate);

    // Тихий микрофон + усиление, как в приложении.
    let source = rms(&samples).max(1.0);
    let factor = 20.0 / source;
    let amplified: Vec<i16> = samples
        .iter()
        .map(|sample| {
            let quiet = f32::from(*sample) * factor;
            (quiet * GAIN).clamp(-32_768.0, 32_767.0) as i16
        })
        .collect();

    // Реальный темп: кадр каждые 20 мс.
    let audio_started = Instant::now();
    let mut heard = Vec::new();
    for (index, chunk) in amplified.chunks(FRAME).enumerate() {
        let due = Duration::from_millis(index as u64 * 20);
        let elapsed = audio_started.elapsed();
        if due > elapsed {
            std::thread::sleep(due - elapsed);
        }
        for event in recognizer.push(chunk) {
            if let Speech::Phrase(text) = event {
                heard.push(text);
            }
        }
    }
    // Хвост тишины, чтобы VAD закрыл фразу.
    let silence = vec![0_i16; FRAME];
    for _ in 0..40 {
        for event in recognizer.push(&silence) {
            if let Speech::Phrase(text) = event {
                heard.push(text);
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let text = heard.join(" ").to_lowercase();
    assert!(
        !text.is_empty(),
        "в реальном темпе речь не распознана; ожидалось «открой блокнот»"
    );
    assert!(
        text.contains("блокнот") || text.contains("открой"),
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
