//! Живая проба prefetch-кольца: несколько вызовов `screen.see` подряд.
//!
//! ```text
//! cargo run -p ixi-autonomy --example prefetch_probe
//! ```
//!
//! Проба печатает две цифры на вызов:
//!
//! * **сколько ждал вызывающий** — то, что чувствует модель;
//! * **сколько стоил сам снимок** (число из ответа) — работа, оплаченная один
//!   раз, даже если снимок читают несколько раз.
//!
//! Если первая цифра заметно меньше второй, кольцо работает. Если обе равны
//! или вызов стал медленнее первого — кольцо и вызывающий делают одну и ту же
//! работу дважды, и это дефект, а не оптимизация.
//!
//! Проба ничего не меняет: только читает экран.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;

/// Пауза между вызовами: кольцо успевает снять свежий кадр.
const PAUSE: Duration = Duration::from_millis(400);

#[tokio::main]
async fn main() {
    let tools = ixi_autonomy::vision_contracted_tools();
    let Some(tool) = tools.iter().find(|tool| tool.name() == "screen.see") else {
        println!("инструмент screen.see не зарегистрирован");
        return;
    };
    let cancel = CancellationToken::new();
    let mut paid_once = 0.0_f64;
    let mut cached = 0.0_f64;

    // Прогрев: первый вызов поднимает воркер и грузит модели (1,8 с). Он не
    // характеристика цикла, поэтому меряется отдельно.
    let (cold, cost, chars, message) = call(tool, &cancel).await;
    println!("прогрев: {cold:>7.1} мс, снимок {cost:>7.1} мс, {chars} символов{message}");
    if chars == 0 {
        return;
    }

    println!("-- с паузой {PAUSE:?}: кольцо успевает снять новый кадр");
    for attempt in 1..=4 {
        let (waited, cost, chars, message) = call(tool, &cancel).await;
        println!(
            "вызов {attempt}: ждал {waited:>7.1} мс, снимок {cost:>7.1} мс, {chars} символов{message}"
        );
        if chars == 0 {
            return;
        }
        if waited < cost / 2.0 {
            cached += cost;
        } else {
            paid_once += cost;
        }
        tokio::time::sleep(PAUSE).await;
    }

    println!("-- без паузы: кадра ещё нет, вызывающий обязан дождаться, а не снимать вторым");
    for attempt in 1..=3 {
        let (waited, cost, chars, message) = call(tool, &cancel).await;
        println!(
            "вызов {attempt}: ждал {waited:>7.1} мс, снимок {cost:>7.1} мс, {chars} символов{message}"
        );
        if chars == 0 {
            return;
        }
    }

    println!(
        "итого: работа, оплаченная один раз, {:.0} мс; снимков отдано из кольца на {:.0} мс",
        paid_once, cached
    );
}

/// Один вызов: (сколько ждал вызывающий, сколько стоил снимок, символов, отказ).
async fn call(
    tool: &std::sync::Arc<dyn ixi_tools::contract::ContractedTool>,
    cancel: &CancellationToken,
) -> (f64, f64, usize, String) {
    let started = Instant::now();
    let result = tool.execute("{}", cancel).await;
    let waited = started.elapsed().as_secs_f64() * 1000.0;
    let text = result.data.as_deref().unwrap_or_default();
    let cost = snapshot_cost(text);
    let message = result
        .user_message
        .as_deref()
        .map(|message| format!(" — {message}"))
        .unwrap_or_default();
    (waited, cost, text.len(), message)
}

/// «Снимок 2026-10-28T…, 381 мс» → 381.0
fn snapshot_cost(text: &str) -> f64 {
    text.lines()
        .next()
        .and_then(|line| line.rsplit_once(", "))
        .and_then(|(_, tail)| tail.trim_end_matches(" мс").parse().ok())
        .unwrap_or(0.0)
}
