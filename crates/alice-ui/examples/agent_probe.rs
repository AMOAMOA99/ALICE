//! Живая проба: ALICE видит экран и работает в уже открытом приложении.
//!
//! Это не тест: проба реально снимает экран, двигает мышь и печатает текст.
//! Запуск (модель должна быть установлена):
//!
//! ```text
//! cargo run --release -p alice-ui --example agent_probe -- "открой ютуб в уже открытом браузере"
//! cargo run --release -p alice-ui --example agent_probe -- --trace "открой ютуб"
//! cargo run --release -p alice-ui --example agent_probe -- --look-only
//! ```
//!
//! Печатает то, что «видит» ALICE (снимок, текст, окна) и что она сделала по
//! просьбе — теми же инструментами, что и в интерфейсе. `--trace` печатает
//! каждый раунд «модель ↔ инструменты»: что модель просит и что получает.

#![allow(clippy::expect_used)]

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Instant;

use alice_ai::{
    AiError, AiProvider, Availability, ChatRequest, ChatResponse, LocalAi, LocalRuntime, Message,
    ProviderCapabilities, Requirements, Role,
};
use alice_core::cancel::CancelScope;
use alice_resources::Profile;

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    // `--look-only` проверяет только зрение: ничего не нажимает и не печатает.
    if arguments.iter().any(|argument| argument == "--look-only") {
        report_view();
        return;
    }
    let trace = arguments.iter().any(|argument| argument == "--trace");
    let phrase = arguments
        .into_iter()
        .find(|argument| !argument.starts_with("--"))
        .unwrap_or_else(|| "открой ютуб в уже открытом браузере".to_string());
    println!("просьба: {phrase}");

    report_view();

    // Что ALICE делает: инструменты, модель и разрешения — как в окне.
    let runtime = LocalRuntime::discover().expect("данные ALICE");
    let prepared = LocalAi::new(runtime, Profile::Balanced)
        .prepare(&Requirements {
            needs_tools: true,
            min_context: 4096,
            ..Default::default()
        })
        .expect("модель");
    println!("модель: {}", prepared.selection.chosen.id);

    let started = Instant::now();
    if trace {
        run_traced(prepared.server.provider(), &phrase);
    } else {
        match alice_runtime::agent::run_agent(prepared.server.provider(), &phrase) {
            Ok((answer, actions)) => {
                println!("за {:.1} с", started.elapsed().as_secs_f32());
                for action in &actions {
                    println!("  действие: {action}");
                }
                println!("ответ: {answer}");
            }
            Err(error) => println!("ОШИБКА: {error}"),
        }
    }
    println!("всего {:.1} с", started.elapsed().as_secs_f32());
}

/// Тот же путь, что и `run_agent`, но с печатью каждого раунда.
fn run_traced(provider: &dyn AiProvider, phrase: &str) {
    let bridge = alice_runtime::agent::build_tool_bridge().expect("мост");
    let request = alice_runtime::agent::agent_request(phrase);
    let traced = Traced {
        inner: provider,
        round: AtomicU32::new(0),
        printed: AtomicUsize::new(0),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio");
    let outcome = runtime.block_on(alice_ai::tools::run_tool_loop(
        &traced,
        &bridge,
        request,
        &CancelScope::new(),
        alice_runtime::agent::MAX_ROUNDS,
    ));
    match outcome {
        Ok(outcome) => {
            println!("раундов: {}", outcome.rounds);
            for result in &outcome.tool_results {
                println!(
                    "  {:?}: {} / {}",
                    result.status, result.name, result.content
                );
            }
            println!("ответ: {}", outcome.response.text.trim());
        }
        Err(error) => println!("ОШИБКА цикла: {error}"),
    }
}

/// Обёртка над провайдером: печатает раунды, чтобы проба была видна.
struct Traced<'a> {
    inner: &'a dyn AiProvider,
    round: AtomicU32,
    printed: AtomicUsize,
}

impl AiProvider for Traced<'_> {
    fn id(&self) -> &str {
        self.inner.id()
    }

    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }

    fn probe(&self) -> Result<Availability, AiError> {
        self.inner.probe()
    }

    fn generate(
        &self,
        request: &ChatRequest,
        cancel: &CancelScope,
    ) -> Result<ChatResponse, AiError> {
        let round = self.round.fetch_add(1, Ordering::SeqCst) + 1;
        // Результаты вызовов прошлого раунда приходят сообщениями роли tool.
        let results: Vec<&Message> = request
            .messages
            .iter()
            .filter(|message| message.role == Role::Tool)
            .collect();
        let printed = self.printed.load(Ordering::SeqCst);
        for message in results.iter().skip(printed) {
            println!("  результат: {}", message.content);
        }
        self.printed.store(results.len(), Ordering::SeqCst);

        let response = self.inner.generate(request, cancel)?;
        if response.tool_calls.is_empty() {
            println!(
                "раунд {round}: ответ текстом, {} символов",
                response.text.len()
            );
        } else {
            for call in &response.tool_calls {
                println!("раунд {round}: просит {}({})", call.name, call.arguments);
            }
        }
        Ok(response)
    }
}

/// Печать того, что ALICE видит: тот же путь, что и на вкладке «Зрение».
fn report_view() {
    let started = Instant::now();
    let view = alice_ui::vision::look();
    println!(
        "взгляд: {} ({} мс)",
        view.error.as_deref().unwrap_or("снимок получен"),
        started.elapsed().as_millis()
    );
    if let Some(image) = &view.image {
        println!("снимок: {}×{} (уменьшен)", image.width, image.height);
    }
    println!("окон видно: {}", view.windows.len());
    for window in &view.windows {
        let mark = if window.active {
            " [активно]"
        } else {
            ""
        };
        println!("  {} | {}{mark}", window.id, window.title);
    }
    let preview: String = view.text.chars().take(300).collect();
    println!("текст с экрана: {preview}");
}
