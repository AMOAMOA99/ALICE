//! Замер: сколько занимает путь «команда → модель → ответ».

#![allow(clippy::expect_used)]

use std::time::Instant;

use alice_ai::{AiProvider, ChatRequest, LocalAi, LocalRuntime, Message, Requirements};
use alice_core::cancel::CancelScope;
use alice_resources::Profile;

fn main() {
    let started = Instant::now();
    let runtime = LocalRuntime::discover().expect("runtime");
    println!("discover: {:?}", started.elapsed());

    let t = Instant::now();
    let prepared = LocalAi::new(runtime, Profile::Balanced)
        .prepare(&Requirements {
            needs_tools: false,
            min_context: 4096,
            ..Default::default()
        })
        .expect("подготовка");
    println!(
        "prepare: {:?} (модель {})",
        t.elapsed(),
        prepared.selection.chosen.id
    );

    let request = ChatRequest::new(
        "local",
        vec![
            Message::system("Ты ALICE. Отвечай кратко."),
            Message::user("привет, что ты умеешь"),
        ],
    )
    .with_max_tokens(256);
    let cancel = CancelScope::new();
    let t = Instant::now();
    match AiProvider::generate(prepared.server.provider(), &request, &cancel) {
        Ok(response) => println!(
            "generate: {:?}, токенов {}: {}",
            t.elapsed(),
            response.usage.completion_tokens,
            response.text.trim()
        ),
        Err(error) => println!("generate FAIL за {:?}: {error}", t.elapsed()),
    }
    println!("итого: {:?}", started.elapsed());
}
