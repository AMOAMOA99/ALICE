//! Диагностика: речь подаётся в реальном темпе, печатаются все события.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_platform::{Platform, SpeechRequest};
use alice_ui::recognizer::Recognizer;

fn main() {
    let platform = Platform::current().expect("платформа");
    let wav = platform
        .speech()
        .synthesize(&SpeechRequest::new("открой блокнот".to_string()))
        .expect("синтез");
    let (samples, rate) = pcm_from_wav(&wav).expect("pcm");
    let samples = resample(&samples, rate);
    let source = rms(&samples).max(1.0);
    let factor = 20.0 / source;
    let amplified: Vec<i16> = samples
        .iter()
        .map(|s| (f32::from(*s) * factor * 12.0).clamp(-32_768.0, 32_767.0) as i16)
        .collect();
    println!(
        "сэмплов={} rms={:.1} длительность={:.1}с",
        amplified.len(),
        rms(&amplified),
        amplified.len() as f32 / 16_000.0
    );

    let mut rec = Recognizer::new().expect("recognizer");
    println!("готов={} ошибка={:?}", rec.ready(), rec.error());

    let started = Instant::now();
    let mut count = 0;
    for (index, chunk) in amplified.chunks(320).enumerate() {
        let due = Duration::from_millis(index as u64 * 20);
        let elapsed = started.elapsed();
        if due > elapsed {
            std::thread::sleep(due - elapsed);
        }
        for event in rec.push(chunk) {
            println!("  [{:>4} мс] {event:?}", started.elapsed().as_millis());
            count += 1;
        }
    }
    println!("кадров подано, событий: {count}");
    let silence = vec![0_i16; 320];
    for _ in 0..45 {
        for event in rec.push(&silence) {
            println!("  [тишина] {event:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    for event in rec.close() {
        println!("  [close] {event:?}");
    }
}

fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|s| f64::from(*s) * f64::from(*s)).sum();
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
            let sum: i32 = window.iter().map(|v| i32::from(*v)).sum();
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
            return Some((
                data.chunks_exact(2)
                    .map(|p| i16::from_le_bytes([p[0], p[1]]))
                    .collect(),
                rate,
            ));
        }
        offset += 8 + size + (size % 2);
    }
    None
}
