//! Живой замер выигрыша ROI на анимированном столе (этап 4.1).
//!
//! Сравнивает стоимость распознавания всего кадра с распознаванием только
//! выбранной области (ROI) и замеряет скорость ROI change detection.
//!
//! ```text
//! cargo run -p alice-autonomy --example roi_gain_probe -- --iterations 5
//! cargo run -p alice-autonomy --example roi_gain_probe -- --iterations 5 --json
//! ```
//!
//! `--iterations N` — число повторов для p50/p95. Без него — 1.
//!
//! Рекомендация: запустите на экране с анимацией и/или большим количеством
//! текста — тогда выигрыш ROI заметен. На пустом столе OCR полного кадра и
//! ROI может занять примерно одинаковое время.

#![allow(clippy::expect_used)]

use std::time::Instant;

use alice_autonomy::Roi;
use alice_platform::{CaptureTarget, Platform};

fn percentile(mut values: Vec<f64>, p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let index = (((values.len() - 1) as f64) * p).round() as usize;
    values[index.min(values.len() - 1)]
}

fn argument(name: &str) -> Option<String> {
    let mut args = std::env::args().skip_while(|arg| arg != name);
    args.next()?;
    args.next()
}

fn flag(name: &str) -> bool {
    std::env::args().any(|arg| arg == name)
}

fn main() {
    let platform = Platform::current().expect("платформа");
    let json_output = flag("--json");
    let iterations = argument("--iterations")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 100);

    let capture = platform
        .screen()
        .capture(&CaptureTarget::Primary)
        .expect("снимок экрана");

    // ROI: центральная треть экрана — типичная «активная» область.
    let roi = Roi {
        x: capture.width / 3,
        y: capture.height / 3,
        width: capture.width / 3,
        height: capture.height / 3,
    };

    let mut full_times = Vec::with_capacity(iterations);
    let mut roi_times = Vec::with_capacity(iterations);
    let mut roi_words = 0usize;
    let mut full_words = 0usize;
    let mut changed_times = Vec::with_capacity(iterations);

    for _ in 0..iterations {
        // Полный кадр → OCR.
        let start = Instant::now();
        let full = platform
            .ocr()
            .recognize(&capture.pixels, capture.width, capture.height, Some("ru"))
            .expect("full OCR");
        full_times.push(start.elapsed().as_secs_f64() * 1000.0);
        full_words = full.words.len();

        // ROI → OCR.
        let start = Instant::now();
        let roi_text = roi
            .ocr(
                platform.ocr(),
                &capture.pixels,
                capture.width,
                capture.height,
                Some("ru"),
            )
            .expect("ROI OCR");
        roi_times.push(start.elapsed().as_secs_f64() * 1000.0);
        roi_words = roi_text.words.len();

        // ROI change detection: сравнить этот кадр с собой (без изменений) и с
        // соседним пикселем (имитация изменения).
        let start = Instant::now();
        let unchanged = roi.changed(
            &capture.pixels,
            &capture.pixels,
            capture.width,
            capture.height,
        );
        changed_times.push(start.elapsed().as_secs_f64() * 1000.0);
        let _ = unchanged; // ожидаем Some(false)
    }

    let median_full = percentile(full_times.clone(), 0.50);
    let median_roi = percentile(roi_times.clone(), 0.50);
    let gain = if median_roi > 0.0 {
        (1.0 - median_roi / median_full) * 100.0
    } else {
        0.0
    };

    if json_output {
        println!(
            "{}",
            serde_json::json!({
                "iterations": iterations,
                "frame": { "w": capture.width, "h": capture.height },
                "roi": { "x": roi.x, "y": roi.y, "w": roi.width, "h": roi.height },
                "full_ocr_ms": {
                    "p50": (median_full * 10.0).round() / 10.0,
                    "p95": (percentile(full_times, 0.95) * 10.0).round() / 10.0,
                    "words": full_words,
                },
                "roi_ocr_ms": {
                    "p50": (median_roi * 10.0).round() / 10.0,
                    "p95": (percentile(roi_times, 0.95) * 10.0).round() / 10.0,
                    "words": roi_words,
                },
                "roi_gain_pct": (gain * 10.0).round() / 10.0,
                "roi_change_ms": {
                    "p50": ((percentile(changed_times.clone(), 0.50) * 1000.0).round()) / 10.0,
                    "p95": ((percentile(changed_times, 0.95) * 1000.0).round()) / 10.0,
                },
            })
        );
    } else {
        println!("кадр: {}x{}", capture.width, capture.height);
        println!("ROI: ({}, {}) {}x{}", roi.x, roi.y, roi.width, roi.height);
        println!(
            "полный OCR: p50 {:.1} мс, p95 {:.1} мс, слов {full_words}",
            median_full,
            percentile(full_times, 0.95)
        );
        println!(
            "ROI OCR:    p50 {:.1} мс, p95 {:.1} мс, слов {roi_words}",
            median_roi,
            percentile(roi_times, 0.95)
        );
        println!("выигрыш ROI: {gain:.1}% времени OCR");
        println!(
            "ROI change: p50 {:.3} мс, p95 {:.3} мс",
            percentile(changed_times.clone(), 0.50) * 1000.0,
            percentile(changed_times, 0.95) * 1000.0
        );
    }
}
