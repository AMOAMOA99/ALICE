//! Замер пути «команда → модель → ответ».
//!
//! ```text
//! cargo run -p alice-ai --example answer_timing
//! cargo run -p alice-ai --example answer_timing -- --stream --iterations 10 --json
//! ```
//!
//! `--stream` измеряет время до первого фрагмента (TTFT) через
//! `generate_stream`; `--iterations N` повторяет запрос и печатает p50/p95.
//! Промпт меняется на каждом повторе, чтобы кэш префикса не занижал TTFT.
//! Замер не выдаёт TTFT для не-streaming провайдера: там первого фрагмента нет.

#![allow(clippy::expect_used)]

use std::time::Instant;

use alice_ai::{AiProvider, ChatRequest, LocalAi, LocalRuntime, Message, Requirements};
use alice_core::cancel::CancelScope;
use alice_resources::Profile;
use serde_json::json;

fn argument(name: &str) -> Option<String> {
    let mut arguments = std::env::args().skip_while(|value| value != name);
    arguments.next()?;
    arguments.next()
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

fn main() {
    let streaming = std::env::args().any(|argument| argument == "--stream");
    let json_output = std::env::args().any(|argument| argument == "--json");
    let iterations = argument("--iterations")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 50);

    let started = Instant::now();
    let runtime = LocalRuntime::discover().expect("runtime");
    let discover = started.elapsed();
    println!("discover: {discover:?}");

    let t = Instant::now();
    let prepared = LocalAi::new(runtime, Profile::Balanced)
        .prepare(&Requirements {
            needs_tools: false,
            min_context: 4096,
            ..Default::default()
        })
        .expect("подготовка");
    let prepare = t.elapsed();
    println!(
        "prepare: {prepare:?} (модель {})",
        prepared.selection.chosen.id
    );

    let mut ttft = Vec::new();
    let mut total = Vec::new();
    let mut tokens = Vec::new();
    let mut failures = 0usize;

    for index in 0..iterations {
        // Разный префикс на каждый повтор: кэш промпта не должен улучшать TTFT
        // второго и последующих запросов.
        let nonce = format!("{}-{}", std::process::id(), index);
        let request = ChatRequest::new(
            "local",
            vec![
                Message::system(format!("Ты ALICE. Отвечай кратко. Сессия {nonce}.")),
                Message::user("привет, что ты умеешь"),
            ],
        )
        .with_max_tokens(128);
        let cancel = CancelScope::new();
        let t = Instant::now();
        let mut first = None;
        let result = if streaming {
            AiProvider::generate_stream(
                prepared.server.provider(),
                &request,
                &cancel,
                &mut |delta| {
                    if first.is_none() && !delta.is_empty() {
                        first = Some(t.elapsed());
                    }
                },
            )
        } else {
            AiProvider::generate(prepared.server.provider(), &request, &cancel)
        };

        match result {
            Ok(response) => {
                let elapsed = t.elapsed();
                total.push(elapsed.as_secs_f64() * 1000.0);
                tokens.push(f64::from(response.usage.completion_tokens));
                if let Some(first) = first {
                    ttft.push(first.as_secs_f64() * 1000.0);
                }
                if iterations == 1 && !json_output {
                    println!(
                        "generate: {elapsed:?}, токенов {}: {}",
                        response.usage.completion_tokens,
                        response.text.trim()
                    );
                }
            }
            Err(error) => {
                failures += 1;
                println!("generate FAIL за {:?}: {error}", t.elapsed());
            }
        }
    }

    if iterations == 1 && !json_output {
        println!("итого: {:?}", started.elapsed());
        return;
    }

    let ttft_json = if ttft.is_empty() {
        serde_json::Value::Null
    } else {
        json!({
            "p50_ms": round(percentile(ttft.clone(), 0.50)),
            "p95_ms": round(percentile(ttft.clone(), 0.95)),
            "mean_ms": round(mean(&ttft)),
        })
    };
    let output = json!({
        "iterations": iterations,
        "streaming": streaming,
        "model": prepared.selection.chosen.id,
        "discover_ms": round(discover.as_secs_f64() * 1000.0),
        "prepare_ms": round(prepare.as_secs_f64() * 1000.0),
        "ttft_ms": ttft_json,
        "total_ms": {
            "p50_ms": round(percentile(total.clone(), 0.50)),
            "p95_ms": round(percentile(total.clone(), 0.95)),
            "mean_ms": round(mean(&total)),
        },
        "completion_tokens_mean": round(mean(&tokens)),
        "failures": failures,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&output).expect("json")
    );
}
