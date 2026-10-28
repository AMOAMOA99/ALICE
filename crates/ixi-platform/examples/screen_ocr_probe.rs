//! Сколько стоит распознать настоящий экран и как цена зависит от разрешения.
//!
//! ```text
//! cargo run -p ixi-platform --example screen_ocr_probe
//! ```
//!
//! Замер на фикстуре (1000×300, см. `ocr_bench`) отвечает на вопрос «быстр ли
//! движок», но не на вопрос «сколько ждёт человек». Снимок экрана — это
//! 2560×1440, в двенадцать раз больше пикселей, и именно эта цифра решает,
//! нужен ли prefetch и есть ли смысл в понижении разрешения.
//!
//! Проба печатает для каждого масштаба: время распознавания, число слов и
//! долю слов, совпавших с полным разрешением. Ничего не меняет: только читает.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use ixi_platform::windows::OcrChain;
use ixi_platform::{CaptureTarget, OcrService, Platform};

/// Сколько замеров на каждый масштаб (первый — прогрев, в статистику не идёт).
const RUNS: usize = 3;

/// Масштабы, на которых проверяется цена.
const SCALES: [f64; 4] = [1.0, 0.75, 0.5, 0.35];

fn main() {
    let chain = OcrChain::discover();
    println!("движок: {}", chain.active_engine());
    let platform = Platform::current().expect("платформа");
    let capture = match platform.screen().capture(&CaptureTarget::Primary) {
        Ok(capture) => capture,
        Err(error) => {
            println!("снимок экрана не удался: {error}");
            return;
        }
    };
    println!(
        "экран: {}x{} ({:.1} Мпикс, {} МиБ BGRA)",
        capture.width,
        capture.height,
        capture.width as f64 * capture.height as f64 / 1_048_576.0,
        capture.pixels.len() / 1_048_576
    );

    // Полное разрешение — точка отсчёта для «что потерялось».
    let reference = match measure(&chain, &capture.pixels, capture.width, capture.height) {
        Some(result) => result,
        None => return,
    };
    println!(
        "масштаб 1.00: медиана {:>7.1} мс, {} слов, {} символов — отсчёт",
        millis(reference.median),
        reference.words.len(),
        reference.text.chars().count()
    );

    for scale in SCALES.iter().copied().filter(|scale| *scale < 1.0) {
        let at = Instant::now();
        let (pixels, width, height) =
            downscale(&capture.pixels, capture.width, capture.height, scale);
        let scaled_in = at.elapsed();
        let Some(result) = measure(&chain, &pixels, width, height) else {
            return;
        };
        let kept = kept_words(&result.words, &reference.words);
        println!(
            "масштаб {scale:.2}: медиана {:>7.1} мс, {}x{}, {} слов, сохранено {:.0} % слов \
             (понижение {:?})",
            millis(result.median),
            width,
            height,
            result.words.len(),
            kept * 100.0,
            scaled_in
        );
    }
}

struct Measured {
    median: Duration,
    text: String,
    words: Vec<String>,
}

/// Замерить распознавание: первый вызов — прогрев, он в статистику не входит.
fn measure(chain: &OcrChain, pixels: &[u8], width: u32, height: u32) -> Option<Measured> {
    let mut frame = pixels.to_vec();
    let mut samples: Vec<Duration> = Vec::with_capacity(RUNS);
    let mut last: Option<ixi_platform::OcrText> = None;
    for index in 0..=RUNS {
        // Альфа-байт движок отбрасывает, а хеш кадра меняется: иначе воркер
        // вернул бы кэш, и замер показывал бы попадание в кэш, а не работу.
        frame[3] = frame[3].wrapping_add(1);
        let at = Instant::now();
        let text = match chain.recognize(&frame, width, height, Some("rus+eng")) {
            Ok(text) => text,
            Err(error) => {
                println!("ошибка на замере: {error}");
                return None;
            }
        };
        // Первый вызов оплачивает загрузку моделей: включать его в медиану
        // значило бы врать про рабочую задержку.
        if index > 0 {
            samples.push(at.elapsed());
            last = Some(text);
        }
    }
    let text = last?;
    samples.sort_unstable();
    Some(Measured {
        median: samples[samples.len() / 2],
        words: text
            .words
            .into_iter()
            .map(|word| normalize(&word.text))
            .filter(|word| word.len() >= 2)
            .collect(),
        text: text.text,
    })
}

/// Доля слов полного разрешения, найденных в уменьшенном кадре.
fn kept_words(small: &[String], reference: &[String]) -> f64 {
    if reference.is_empty() {
        return 0.0;
    }
    let found = reference
        .iter()
        .filter(|word| small.iter().any(|candidate| candidate == *word))
        .count();
    found as f64 / reference.len() as f64
}

fn normalize(word: &str) -> String {
    word.trim()
        .to_lowercase()
        .replace('ё', "е")
        .trim_matches(|symbol: char| !symbol.is_alphanumeric())
        .to_string()
}

/// Понизить разрешение усреднением по площади (BGRA).
fn downscale(pixels: &[u8], width: u32, height: u32, factor: f64) -> (Vec<u8>, u32, u32) {
    let target_width = ((f64::from(width) * factor).round() as u32).max(1);
    let target_height = ((f64::from(height) * factor).round() as u32).max(1);
    let source_width = width as usize;
    let source_height = height as usize;
    let step_x = f64::from(width) / f64::from(target_width);
    let step_y = f64::from(height) / f64::from(target_height);
    let mut out = vec![0u8; target_width as usize * target_height as usize * 4];
    for target_y in 0..target_height as usize {
        let from_y = (target_y as f64 * step_y) as usize;
        let to_y = (((target_y + 1) as f64 * step_y) as usize).clamp(from_y + 1, source_height);
        for target_x in 0..target_width as usize {
            let from_x = (target_x as f64 * step_x) as usize;
            let to_x = (((target_x + 1) as f64 * step_x) as usize).clamp(from_x + 1, source_width);
            let mut sums = [0u32; 4];
            let mut count = 0u32;
            for y in from_y..to_y {
                let row = y * source_width;
                for x in from_x..to_x {
                    let at = (row + x) * 4;
                    for (channel, sum) in sums.iter_mut().enumerate() {
                        *sum += u32::from(pixels[at + channel]);
                    }
                    count += 1;
                }
            }
            let at = (target_y * target_width as usize + target_x) * 4;
            for (channel, sum) in sums.iter().enumerate() {
                out[at + channel] = (sum / count.max(1)) as u8;
            }
        }
    }
    (out, target_width, target_height)
}

fn millis(value: Duration) -> f64 {
    value.as_secs_f64() * 1000.0
}
