//! Диагностика: вызов инструментов через `run_tool_loop`.
//!
//! Проверяет, что модель просит `app.open`, действие выполняется, и ответ
//! приходит. Печатает каждый шаг, чтобы видеть, где задержка.

#![allow(clippy::expect_used)]

use std::time::Instant;

use ixi_ai::{ChatRequest, LocalAi, LocalRuntime, Message, Requirements};
use ixi_core::cancel::CancelScope;
use ixi_resources::Profile;

fn main() {
    let started = Instant::now();
    let runtime = LocalRuntime::discover().expect("runtime");
    let prepared = LocalAi::new(runtime, Profile::Balanced)
        .prepare(&Requirements {
            needs_tools: true,
            min_context: 4096,
            ..Default::default()
        })
        .expect("модель");
    println!(
        "модель: {} ({:?})",
        prepared.selection.chosen.id,
        started.elapsed()
    );

    let mut bridge =
        ixi_ai::tools::ToolBridge::new(["app.launch".to_string(), "url.open".to_string()]);
    for tool in ixi_tools::base_contracted_tools(
        vec![std::env::temp_dir()],
        vec![std::env::temp_dir()],
        std::env::temp_dir(),
    ) {
        bridge.register(tool).expect("регистрация");
    }
    println!("инструменты: {:?}", bridge.names());

    let request = ChatRequest::new(
        "local",
        vec![
            Message::system(
                "Ты IXI. Если просят открыть программу — вызови app.open с именем программы. \
                 Не отвечай, что не можешь.",
            ),
            Message::user("открой калькулятор"),
        ],
    )
    .with_max_tokens(200);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio");
    let loop_started = Instant::now();
    let outcome = runtime.block_on(ixi_ai::tools::run_tool_loop(
        prepared.server.provider(),
        &bridge,
        request,
        &CancelScope::new(),
        3,
        &ixi_core::journal::Chain::detached(),
    ));
    println!("цикл: {:?}", loop_started.elapsed());
    match outcome {
        Ok(outcome) => {
            println!("раундов: {}", outcome.rounds);
            println!("действий: {}", outcome.tool_results.len());
            for result in &outcome.tool_results {
                println!("  {:?} / {:?}", result.status, result.content);
            }
            println!("ответ: {:?}", outcome.response.text.trim());
        }
        Err(error) => println!("ОШИБКА: {error}"),
    }
}
