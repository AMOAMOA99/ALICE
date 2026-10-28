//! Замер OCR: p50/p95 на одном кадре, без интерфейса и без ядра.
//!
//! Зачем отдельный бинарник. У Фазы 3 критерий выхода — не «стало быстрее», а
//! «измерено p50/p95». Замер внутри теста не годится: он печатается только при
//! падении, и его никто не увидит. Здесь печатается всегда, а движок выбирается
//! переменной окружения, чтобы сравнивать на одном кадре.
//!
//! ```text
//! cargo run -p ixi-platform --example ocr_bench
//! IXI_OCR_ENGINE=tesseract cargo run -p ixi-platform --example ocr_bench
//! ```
//!
//! Кадр — та же фикстура, что у тестов (`tests/fixtures/ocr_hello.bmp`):
//! две строки, латиница и кириллица. Первый вызов не входит в статистику: он
//! оплачивает загрузку моделей, и включать его в p50 значило бы врать про
//! рабочую задержку.

use std::path::Path;
use std::time::{Duration, Instant};

use ixi_platform::windows::OcrChain;
use ixi_platform::OcrService;

/// Сколько замеров после прогрева.
const RUNS: usize = 10;

fn main() {
    let chain = OcrChain::discover();
    println!("движок: {}", chain.active_engine());
    for note in chain.notes() {
        println!("  замечание: {note}");
    }
    let Some((pixels, width, height)) = load_fixture() else {
        println!("фикстура не найдена или не разобрана — замер невозможен");
        return;
    };
    println!("кадр: {width}x{height}, {} КиБ", pixels.len() / 1024);

    let language = Some("rus+eng");
    let started = Instant::now();
    match chain.recognize(&pixels, width, height, language) {
        Ok(text) => println!("прогрев: {:?} → {:?}", started.elapsed(), text.text.trim()),
        Err(error) => {
            println!("OCR недоступен: {error}");
            return;
        }
    }

    let mut samples = Vec::with_capacity(RUNS);
    let mut last_text = String::new();
    let mut frame = pixels.clone();
    for index in 0..RUNS {
        // Альфа-байт первого пикселя: движок его отбрасывает (BGRA → BGR),
        // поэтому картинка та же, а хеш кадра другой. Без этого воркер вернул
        // бы кэш (2 мс) и замер показывал бы не распознавание, а попадание.
        frame[3] = index as u8;
        let at = Instant::now();
        match chain.recognize(&frame, width, height, language) {
            Ok(text) => {
                samples.push(at.elapsed());
                last_text = text.text;
            }
            Err(error) => {
                println!("ошибка на замере: {error}");
                return;
            }
        }
    }
    println!("текст: {:?}", last_text.trim());
    report(&mut samples);
}

/// Напечатать p50/p95/min/max.
fn report(samples: &mut [Duration]) {
    samples.sort_unstable();
    let at = |fraction: f64| -> Duration {
        let index = ((samples.len() - 1) as f64 * fraction).round() as usize;
        samples[index]
    };
    let total: Duration = samples.iter().sum();
    let mean = total / samples.len() as u32;
    println!("замеров: {}", samples.len());
    println!("  min  {:>7.1} мс", millis(samples[0]));
    println!("  p50  {:>7.1} мс", millis(at(0.50)));
    println!("  p95  {:>7.1} мс", millis(at(0.95)));
    println!("  max  {:>7.1} мс", millis(samples[samples.len() - 1]));
    println!("  mean {:>7.1} мс", millis(mean));
}

fn millis(value: Duration) -> f64 {
    value.as_secs_f64() * 1000.0
}

/// Разобрать BMP-фикстуру в BGRA сверху вниз.
fn load_fixture() -> Option<(Vec<u8>, u32, u32)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("ocr_hello.bmp");
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 54 || &bytes[0..2] != b"BM" {
        return None;
    }
    let offset = u32::from_le_bytes(bytes.get(10..14)?.try_into().ok()?) as usize;
    let width = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
    let height = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
    let bpp = u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?);
    if width <= 0 || height <= 0 || bpp != 24 {
        return None;
    }
    let width = width as u32;
    let height = height as u32;
    let row = (width as usize * 3 + 3) & !3;
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    for y in 0..height as usize {
        let source = offset + (height as usize - 1 - y) * row;
        let target = y * width as usize * 4;
        for x in 0..width as usize {
            let blue = *bytes.get(source + x * 3)?;
            let green = *bytes.get(source + x * 3 + 1)?;
            let red = *bytes.get(source + x * 3 + 2)?;
            pixels[target + x * 4] = blue;
            pixels[target + x * 4 + 1] = green;
            pixels[target + x * 4 + 2] = red;
            pixels[target + x * 4 + 3] = 255;
        }
    }
    Some((pixels, width, height))
}
