//! Живая проба моста Chrome: поиск и открытие первой находки.
//!
//! Запускается вручную при закрытом IXI: мост должен быть свободен, а
//! расширение — подключиться само. Печатает ответы инструмента как есть,
//! чтобы видеть, что реально происходит с вкладкой.
//!
//! `cargo run -p ixi-autonomy --example extension_probe`

use std::time::Instant;

use ixi_tasks::executor::ToolExecutor;
use tokio_util::sync::CancellationToken;

fn first_hit_url(found: &str) -> Option<String> {
    let mut inside_hit = false;
    for line in found.lines() {
        let trimmed = line.trim();
        if let Some((number, rest)) = trimmed.split_once(". ") {
            if number.parse::<u32>().is_ok() && !rest.trim().is_empty() {
                inside_hit = true;
                continue;
            }
        }
        if !inside_hit {
            continue;
        }
        if let Some(url) = trimmed.strip_prefix("Адрес: ").map(str::trim) {
            if url.starts_with("http") {
                return Some(url.to_string());
            }
        }
    }
    None
}

fn report(
    label: &str,
    elapsed: std::time::Duration,
    result: &ixi_core::result::OperationResult<String>,
) {
    println!("--- {label} ({elapsed:?}) ---");
    println!("status: {:?}", result.status);
    if let Some(message) = &result.user_message {
        println!("message: {message}");
    }
    if let Some(reason) = &result.technical_reason {
        println!("reason: {reason}");
    }
    if let Some(data) = &result.data {
        println!("{data}");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let tool = ixi_autonomy::browser_tools::InternetTool;
    let cancel = CancellationToken::new();

    let started = Instant::now();
    let search = runtime.block_on(tool.execute(
        r#"{"action":"search","query":"бонга камс","limit":6}"#,
        &cancel,
    ));
    report("search", started.elapsed(), &search);

    let default_url = search
        .data
        .as_deref()
        .and_then(first_hit_url)
        .unwrap_or_default();
    let url = std::env::args().nth(1).unwrap_or(default_url);
    if url.is_empty() {
        println!("нет первой находки — открывать нечего");
        return Ok(());
    }

    let started = Instant::now();
    let opened =
        runtime.block_on(tool.execute(&format!(r#"{{"action":"open","url":"{url}"}}"#), &cancel));
    report("open", started.elapsed(), &opened);

    let started = Instant::now();
    let state = runtime.block_on(tool.execute(r#"{"action":"state"}"#, &cancel));
    report("state", started.elapsed(), &state);

    std::thread::sleep(std::time::Duration::from_secs(5));
    let started = Instant::now();
    let later = runtime.block_on(tool.execute(r#"{"action":"state"}"#, &cancel));
    report("state +5s", started.elapsed(), &later);
    Ok(())
}
