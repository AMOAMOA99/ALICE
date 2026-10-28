//! Сколько стоит увидеть экран: полный проход и инкрементальный.
//!
//! ```text
//! cargo run --release -p ixi-platform --example screen_ocr_probe
//! ```
//!
//! Замер на фикстуре (1000×300, см. `ocr_bench`) отвечает на вопрос «быстр ли
//! движок», но не на вопрос «сколько ждёт человек». Настоящий снимок —
//! 2560×1440, и на нём всё решает не число пикселей, а количество текста:
//! PP-OCR платит за каждую найденную строку.
//!
//! Проба меряет два режима:
//!
//! * **полный** — весь кадр отличается (меняется альфа во всех пикселях), и
//!   воркер вынужден перечитать кадр целиком;
//! * **инкрементальный** — отличается один блок 32×32, и воркер перечитывает
//!   только изменившуюся область.
//!
//! Альфа-канал движок отбрасывает (BGRA → BGR), поэтому текст в обоих
//! случаях один и тот же — меняется только объём работы. Ничего не
//! изменяется: только читается экран.

#![allow(clippy::expect_used)]

use std::cmp::Ordering;
use std::time::{Duration, Instant};

use ixi_platform::windows::OcrChain;
use ixi_platform::{CaptureTarget, OcrService, OcrText, Platform};

/// Сколько замеров на режим (первый — прогрев, в статистику не идёт).
const RUNS: usize = 3;

/// Блок, который меняется в инкрементальном замере.
const BLOCK: usize = 32;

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

    let language = Some("rus+eng");

    // Прогрев: загрузка моделей в первый вызов не входит в замер.
    if let Err(error) = chain.recognize(&capture.pixels, capture.width, capture.height, language) {
        println!("OCR недоступен: {error}");
        return;
    }

    // Полный проход: меняем альфу во всех пикселях — тогда весь кадр
    // отличается от предыдущего и воркер читает его целиком.
    let mut frame = capture.pixels.clone();
    let mut full = Vec::with_capacity(RUNS);
    let mut words = 0usize;
    let mut full_text = None;
    for _ in 0..RUNS {
        for pixel in frame.chunks_exact_mut(4) {
            pixel[3] = pixel[3].wrapping_add(1);
        }
        let at = Instant::now();
        match chain.recognize(&frame, capture.width, capture.height, language) {
            Ok(text) => {
                full.push(at.elapsed());
                words = text.words.len();
                full_text = Some(text);
            }
            Err(error) => {
                println!("ошибка на замере: {error}");
                return;
            }
        }
    }
    println!(
        "полный проход: p50 {:>7.1} мс, строк {words}",
        millis(median(&mut full))
    );

    // Инкрементальный: меняем альфу в одном блоке посреди настоящей строки —
    // воркер перечитывает только её. Блок без текста мерил бы не тот путь:
    // изменившаяся область ничего не задевает, строки склеиваются без
    // перечитывания, и самый дорогой случай остаётся непроверенным.
    let mut frame = capture.pixels.clone();
    let Some(full_text) = full_text else {
        println!("на экране не найдено ни одной строки — мерить нечего");
        return;
    };
    let anchor = anchor_of(&full_text);
    let mut incremental = Vec::with_capacity(RUNS);
    let mut incremental_words = 0usize;
    let mut modes = Vec::with_capacity(RUNS);
    for index in 0..RUNS {
        let at = Instant::now();
        let row = anchor.1 as usize + index * BLOCK;
        if row < capture.height as usize {
            let start = (row * capture.width as usize + anchor.0 as usize) * 4;
            for pixel in frame[start..start + BLOCK * 4].chunks_exact_mut(4) {
                pixel[3] = pixel[3].wrapping_add(1);
            }
        }
        match chain.recognize(&frame, capture.width, capture.height, language) {
            Ok(text) => {
                incremental.push(at.elapsed());
                incremental_words = text.words.len();
                modes.push(format!("{:?}", text.mode));
            }
            Err(error) => {
                println!("ошибка на замере: {error}");
                return;
            }
        }
    }
    println!(
        "инкрементальный: p50 {:>7.1} мс, строк {}, режимы {}",
        millis(median(&mut incremental)),
        incremental_words,
        modes.join(", ")
    );
}

/// Центр самой широкой строки: точка, где изменение гарантированно задевает
/// текст.
fn anchor_of(text: &OcrText) -> (u32, u32) {
    let best = text.words.iter().max_by(|left, right| {
        left.width
            .partial_cmp(&right.width)
            .unwrap_or(Ordering::Equal)
    });
    match best {
        Some(word) => (
            (word.x + word.width / 2.0) as u32,
            (word.y + word.height / 2.0) as u32,
        ),
        None => (0, 0),
    }
}

/// Медиана по отсортированному вектору.
fn median(values: &mut [Duration]) -> Duration {
    values.sort_unstable();
    values[values.len() / 2]
}

fn millis(value: Duration) -> f64 {
    value.as_secs_f64() * 1000.0
}
