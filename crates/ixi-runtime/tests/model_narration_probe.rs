//! Живая проверка: что модель делает с короткой репликой-уточнением.
//!
//! Пробник поднимается к уже работающему серверу модели (адрес в
//! `IXI_PROBE_SERVER`) и прогоняет настоящий агентский цикл: так видно,
//! печатает ли модель вызов инструмента текстом вместо настоящего вызова
//! и срабатывает ли защита от уточнения. Без адреса — честно пропуск.
//!
//! Пример:
//! `IXI_PROBE_SERVER=http://127.0.0.1:8080/v1 cargo test -p ixi-runtime --test model_narration_probe -- --nocapture`

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::sync::Arc;
use std::time::Duration;

use ixi_ai::openai::OpenAiCompatProvider;
use ixi_ai::AiProvider;
use ixi_core::cancel::CancelScope;
use ixi_core::journal::Chain;
use ixi_runtime::agent::{agent_request_with_context, run_agent_with_context};

#[test]
fn probe_short_correction() {
    let Ok(url) = std::env::var("IXI_PROBE_SERVER") else {
        eprintln!("IXI_PROBE_SERVER не задан — пробник пропущен");
        return;
    };
    let provider =
        OpenAiCompatProvider::with_options(url, "local", None, Duration::from_secs(180), 8192)
            .expect("провайдер");

    let context = std::env::var("IXI_PROBE_CONTEXT").unwrap_or_else(|_| {
        "— пользователь: открой бонгу сайт\n— ты: Ищу «бонгу» в интернете.".to_string()
    });
    let asked = std::env::var("IXI_PROBE_ASKED").unwrap_or_else(|_| "не бонгу".to_string());

    // Сырой ответ модели: так видно, печатает ли она вызов инструмента
    // текстом вместо настоящего вызова.
    let request = agent_request_with_context(&asked, &context).with_tools(
        ixi_runtime::agent::build_tool_bridge()
            .expect("мост")
            .specs(),
    );
    let raw = provider
        .generate(&request, &CancelScope::new())
        .expect("ответ модели");
    println!("=== RAW TEXT ===\n{}", raw.text);
    println!("=== RAW TOOL CALLS ===\n{:#?}", raw.tool_calls);

    // Настоящий агентский цикл: защита от уточнения должна сработать раньше
    // модели и не трогать браузер.
    let outcome = run_agent_with_context(
        &provider,
        &asked,
        Some(Arc::new(ixi_ai::tools::GrantedAutoApprove)),
        &Chain::detached(),
        &context,
    )
    .expect("ответ агента");
    println!("=== AGENT ANSWER ===\n{}", outcome.text);
    println!("=== AGENT ACTIONS ===\n{:#?}", outcome.actions);
}
