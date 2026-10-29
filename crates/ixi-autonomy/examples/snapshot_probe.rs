//! Живая проба единого снимка и замер задержек (p50/p95).
//!
//! ```text
//! cargo run -p ixi-autonomy --example snapshot_probe
//! cargo run -p ixi-autonomy --example snapshot_probe -- --elements
//! cargo run -p ixi-autonomy --example snapshot_probe -- --iterations 20 --json
//! cargo run -p ixi-autonomy --example snapshot_probe -- --window "блокнот"
//! cargo run -p ixi-autonomy --example snapshot_probe -- --region 0,0,1280,720
//! ```
//!
//! `--elements` добавляет дерево UIA (отдельный процесс, заметное время).
//! `--iterations N` повторяет снимок и печатает p50/p95 по всему снимку и по
//! каждому источнику. `--json` печатает машинночитаемый результат.
//! `--window` снимает только окно (по части заголовка), `--region` — область
//! `x,y,width,height`: цена распознавания зависит от площади, и без этих двух
//! флагов её нельзя измерить, не меняя поведение `screen.see`.
//! Проба ничего не меняет: только читает.

#![allow(clippy::expect_used)]

use std::collections::BTreeMap;

use ixi_autonomy::{OcrCache, ScreenSnapshot, SnapshotLimits, Source};
use ixi_platform::{CaptureTarget, Platform};
use serde_json::{json, Map};

fn source_key(source: Source) -> &'static str {
    match source {
        Source::Monitors => "monitors",
        Source::ActiveWindow => "active_window",
        Source::Windows => "windows",
        Source::Ocr => "ocr",
        Source::Elements => "uia",
    }
}

fn percentile(mut values: Vec<f64>, p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let index = (((values.len() - 1) as f64) * p).round() as usize;
    values[index.min(values.len() - 1)]
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn argument(name: &str) -> Option<String> {
    let mut arguments = std::env::args().skip_while(|value| value != name);
    arguments.next()?;
    arguments.next()
}

/// Что снимать в этой пробе.
///
/// Ошибка в аргументе не отменяет замер: печатается причина, и снимается
/// экран целиком — проба должна мерить, а не спорить.
fn target(platform: &Platform) -> CaptureTarget {
    if let Some(text) = argument("--region") {
        let numbers: Vec<i64> = text
            .split(',')
            .filter_map(|part| part.trim().parse::<i64>().ok())
            .collect();
        if numbers.len() == 4 && numbers[2] > 0 && numbers[3] > 0 {
            return CaptureTarget::Region {
                x: numbers[0] as i32,
                y: numbers[1] as i32,
                width: numbers[2] as u32,
                height: numbers[3] as u32,
            };
        }
        eprintln!("--region ждёт x,y,width,height — снимаю экран целиком");
    }
    if let Some(query) = argument("--window") {
        let wanted = query.to_lowercase();
        let list = platform.windows().list().unwrap_or_default();
        match list
            .iter()
            .find(|window| window.visible && window.title.to_lowercase().contains(&wanted))
        {
            Some(window) => {
                println!("окно: «{}»", window.title);
                return CaptureTarget::Window(window.id);
            }
            None => eprintln!("окно «{query}» не найдено — снимаю экран целиком"),
        }
    }
    CaptureTarget::Primary
}

fn main() {
    let platform = Platform::current().expect("платформа");
    let elements = std::env::args().any(|argument| argument == "--elements");
    let json_output = std::env::args().any(|argument| argument == "--json");
    let iterations = argument("--iterations")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 200);
    let target = target(&platform);
    let limits = SnapshotLimits {
        elements,
        target,
        ..SnapshotLimits::default()
    };

    // Демонстрация OCR-кэша: два снимка подряд с одним кэшем. Второй должен
    // переиспользовать текст, если кадр не изменился.
    if std::env::args().any(|argument| argument == "--cache") {
        let mut cache = OcrCache::default();
        let first = ScreenSnapshot::capture_with_cache(&platform, &limits, &mut cache);
        let second = ScreenSnapshot::capture_with_cache(&platform, &limits, &mut cache);
        let ocr = |snapshot: &ScreenSnapshot| {
            snapshot
                .sources
                .iter()
                .find(|report| report.source == Source::Ocr)
                .map(|report| {
                    json!({
                        "ms": round(report.elapsed.as_secs_f64() * 1000.0),
                        "note": report.note.clone(),
                    })
                })
        };
        if json_output {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "first_ms": round(first.elapsed.as_secs_f64() * 1000.0),
                    "second_ms": round(second.elapsed.as_secs_f64() * 1000.0),
                    "first_ocr": ocr(&first),
                    "second_ocr": ocr(&second),
                }))
                .expect("json")
            );
        } else {
            println!(
                "first: {} мс, OCR {:?}",
                round(first.elapsed.as_secs_f64() * 1000.0),
                ocr(&first)
            );
            println!(
                "second: {} мс, OCR {:?}",
                round(second.elapsed.as_secs_f64() * 1000.0),
                ocr(&second)
            );
        }
        return;
    }

    let mut total = Vec::with_capacity(iterations);
    let mut per_source: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut last = None;
    for _ in 0..iterations {
        let snapshot = ScreenSnapshot::capture(&platform, &limits);
        total.push(snapshot.elapsed.as_secs_f64() * 1000.0);
        for report in &snapshot.sources {
            per_source
                .entry(source_key(report.source))
                .or_default()
                .push(report.elapsed.as_secs_f64() * 1000.0);
        }
        last = Some(snapshot);
    }

    if iterations == 1 && !json_output {
        if let Some(snapshot) = &last {
            println!("{}", snapshot.describe());
        }
        return;
    }

    let mut sources = Map::new();
    for (name, values) in &per_source {
        sources.insert(
            (*name).to_string(),
            json!({
                "p50_ms": round(percentile(values.clone(), 0.50)),
                "p95_ms": round(percentile(values.clone(), 0.95)),
                "mean_ms": round(mean(values)),
            }),
        );
    }
    let output = json!({
        "iterations": iterations,
        "elements": elements,
        "target": format!("{:?}", limits.target),
        "total_ms": {
            "p50_ms": round(percentile(total.clone(), 0.50)),
            "p95_ms": round(percentile(total.clone(), 0.95)),
            "mean_ms": round(mean(&total)),
        },
        "sources": sources,
    });
    println!("{}", serde_json::to_string_pretty(&output).expect("json"));
}
