//! Живой grounding-бенчмарк (этап 4.2/4.3): прогон `locate` на реальном
//! экране против списка ожидаемых текстов.
//!
//! ```text
//! cargo run -p alice-autonomy --example grounding_probe -- "Создать" "OK" "Сохранить"
//! cargo run -p alice-autonomy --example grounding_probe -- --file truth.csv
//! cargo run -p alice-autonomy --example grounding_probe -- --iterations 10 --json
//! ```
//!
//! Что делает:
//! - для каждого запроса вызывает `locate` (UIA → OCR → координаты);
//! - считает успехом надёжный `Target` (`is_reliable()`), который был найден
//!   не по явным координатам;
//! - измеряет время `locate` (p50/p95);
//! - выдаёт точность (accuracy) и долю ненадёжных (ошибочных) находок.
//!
//! Формат `--file` (CSV, без шапки): `text,expected_present` где
//! `expected_present` — `1`/`0`. Если файл не задан, все запросы считаются
//! ожидаемо присутствующими (режим «что нашлось надёжно»).

#![allow(clippy::expect_used)]

use std::time::Instant;

use alice_autonomy::{locate, Strategy, TargetQuery};
use alice_platform::Platform;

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

#[allow(dead_code)]
struct Case {
    text: String,
    expected_present: bool,
}

fn main() {
    let platform = Platform::current().expect("платформа");
    let json_output = flag("--json");
    let iterations = argument("--iterations")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 200);

    let mut cases = Vec::new();
    if let Some(path) = argument("--file") {
        let content = std::fs::read_to_string(&path).expect("read truth file");
        for line in content.lines().filter(|l| !l.trim().is_empty()) {
            let parts: Vec<&str> = line.split(',').collect();
            let text = parts
                .first()
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let present = parts
                .get(1)
                .and_then(|v| v.trim().parse::<u8>().ok())
                .map(|v| v == 1)
                .unwrap_or(true);
            if !text.is_empty() {
                cases.push(Case {
                    text,
                    expected_present: present,
                });
            }
        }
    } else {
        for arg in std::env::args().skip(1) {
            if arg.starts_with("--") {
                continue;
            }
            cases.push(Case {
                text: arg,
                expected_present: true,
            });
        }
    }
    if cases.is_empty() {
        eprintln!("нет запросов: передайте тексты или --file truth.csv");
        std::process::exit(2);
    }

    let mut timings = Vec::new();
    let mut true_positive = 0usize;
    let mut false_negative = 0usize;
    let mut false_positive = 0usize;
    let mut true_negative = 0usize;

    for case in &cases {
        let query = TargetQuery::text(case.text.clone());
        let mut reliable_target = false;
        for _ in 0..iterations {
            let start = Instant::now();
            let result = locate(&platform, &query);
            timings.push(start.elapsed().as_secs_f64() * 1000.0);
            match &result {
                Ok(target) => {
                    if !json_output {
                        println!(
                            "  ~ {:?} reliable={} candidates={} desc={}",
                            target.strategy,
                            target.is_reliable(),
                            target.candidates,
                            target.description
                        );
                    }
                    if target.is_reliable() && target.strategy != Strategy::Coordinates {
                        reliable_target = true;
                    }
                }
                Err(e) => {
                    if !json_output {
                        println!("  ~ ERR {e}");
                    }
                }
            }
        }
        let verdict = match (reliable_target, case.expected_present) {
            (true, true) => "TP",
            (false, true) => "FN",
            (true, false) => "FP",
            (false, false) => "TN",
        };
        if !json_output {
            println!("  [{verdict}] {}", case.text);
        }
        match (reliable_target, case.expected_present) {
            (true, true) => true_positive += 1,
            (false, true) => false_negative += 1,
            (true, false) => false_positive += 1,
            (false, false) => true_negative += 1,
        }
    }

    let total = cases.len().max(1) as f64;
    let accuracy = (true_positive + true_negative) as f64 / total;
    let erroneous = false_positive as f64 / total;
    let precision = if true_positive + false_positive == 0 {
        0.0
    } else {
        true_positive as f64 / (true_positive + false_positive) as f64
    };
    let recall = if true_positive + false_negative == 0 {
        0.0
    } else {
        true_positive as f64 / (true_positive + false_negative) as f64
    };

    if json_output {
        println!(
            "{}",
            serde_json::json!({
                "cases": cases.len(),
                "iterations": iterations,
                "true_positive": true_positive,
                "false_negative": false_negative,
                "false_positive": false_positive,
                "true_negative": true_negative,
                "accuracy_pct": (accuracy * 100.0 * 10.0).round() / 10.0,
                "erroneous_pct": (erroneous * 100.0 * 10.0).round() / 10.0,
                "precision_pct": (precision * 100.0 * 10.0).round() / 10.0,
                "recall_pct": (recall * 100.0 * 10.0).round() / 10.0,
                "locate_ms": {
                    "p50": (percentile(timings.clone(), 0.50) * 10.0).round() / 10.0,
                    "p95": (percentile(timings.clone(), 0.95) * 10.0).round() / 10.0,
                },
            })
        );
    } else {
        println!("всего запросов: {}", cases.len());
        println!("истинно положительных: {true_positive}");
        println!("ложно отрицательных (пропуски): {false_negative}");
        println!("ложно положительных: {false_positive}");
        println!("истинно отрицательных: {true_negative}");
        println!("точность (accuracy): {:.1}%", accuracy * 100.0);
        println!("precision: {:.1}%", precision * 100.0);
        println!("recall: {:.1}%", recall * 100.0);
        println!("доля ошибочных действий: {:.1}%", erroneous * 100.0);
        println!(
            "locate p50/p95: {:.1}/{:.1} мс",
            percentile(timings.clone(), 0.50),
            percentile(timings.clone(), 0.95)
        );
    }
}
