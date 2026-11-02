//! Живая проба агентского цикла: поднимает локальную модель и выполняет
//! просьбы из аргументов командной строки, по одной на запрос.
//!
//! Требует установленный runtime (`IXI_LLAMA_SERVER` / `IXI_MODEL_DIR` или
//! `%LOCALAPPDATA%\IXI\runtime`). Запуск:
//! `cargo run -p ixi-runtime --example agent_live -- "вопрос" "ещё просьба"`

use ixi_ai::AiProvider;
use std::time::Instant;

fn main() -> Result<(), String> {
    let asks: Vec<String> = std::env::args().skip(1).collect();
    if asks.is_empty() {
        return Err(
            "укажите хотя бы одну просьбу: cargo run -p ixi-runtime --example agent_live -- \
             \"сколько времени\""
                .to_string(),
        );
    }

    let runtime = ixi_ai::LocalRuntime::discover().map_err(|error| format!("runtime: {error}"))?;
    // Профиль влияет на выбор модели: Eco — самая экономная, Performance —
    // крупнейшая, которая помещается. Задаётся IXI_AGENT_PROFILE.
    let profile = match std::env::var("IXI_AGENT_PROFILE")
        .unwrap_or_default()
        .as_str()
    {
        "balanced" => ixi_resources::Profile::Balanced,
        "performance" => ixi_resources::Profile::Performance,
        "adaptive" => ixi_resources::Profile::Adaptive,
        _ => ixi_resources::Profile::Eco,
    };
    let local = ixi_ai::LocalAi::new(runtime, profile);
    let prepared = local
        .prepare(&ixi_ai::Requirements {
            needs_tools: true,
            min_context: 4096,
            ..Default::default()
        })
        .map_err(|error| format!("модель: {error}"))?;
    let provider = prepared.server.provider();
    println!("модель: {}", provider.id());

    for text in &asks {
        println!("\n=== просьба: {text}");
        let started = Instant::now();
        let outcome = ixi_runtime::run_agent(provider, text)?;
        println!("время: {:?}", started.elapsed());
        println!("--- ответ ---\n{}", outcome.text);
        if !outcome.actions.is_empty() {
            println!("--- действия ---");
            for action in &outcome.actions {
                println!("  {action}");
            }
        }
        for source in &outcome.sources {
            println!("  источник: {}", source.url);
        }
    }
    Ok(())
}
