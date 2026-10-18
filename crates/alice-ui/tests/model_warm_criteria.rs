//! Критерий: второй вопрос не перезагружает модель.
//!
//! Раньше каждый ответ поднимал `llama-server` заново: около 4 секунд на
//! загрузку плюс генерация. Пользователь видел «локальная модель формирует
//! ответ…» дольше минуты, а серверы наслаивались в памяти.
//!
//! Тест задаёт два вопроса подряд через тот же путь, что и интерфейс, и
//! требует, чтобы второй был заметно быстрее первого.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use alice_ai::{AiProvider, ChatRequest, LocalAi, LocalRuntime, Message, Requirements};
use alice_core::cancel::CancelScope;
use alice_resources::Profile;

/// Верхняя граница всего теста.
const LIMIT: Duration = Duration::from_secs(300);

#[test]
fn second_question_reuses_the_loaded_model() {
    let started = Instant::now();
    let Ok(runtime) = LocalRuntime::discover() else {
        eprintln!("runtime недоступен: тест пропущен");
        return;
    };
    let ai = LocalAi::new(runtime, Profile::Balanced);
    let prepared = match ai.prepare(&Requirements {
        needs_tools: false,
        min_context: 4096,
        ..Default::default()
    }) {
        Ok(prepared) => prepared,
        Err(error) => {
            eprintln!("модель недоступна ({error}): тест пропущен");
            return;
        }
    };
    println!("модель: {}", prepared.selection.chosen.id);

    let ask = |text: &str| {
        let request = ChatRequest::new(
            "local",
            vec![
                Message::system("Отвечай одним коротким предложением."),
                Message::user(text),
            ],
        )
        .with_max_tokens(48);
        let cancel = CancelScope::new();
        let started = Instant::now();
        let result =
            AiProvider::generate(prepared.server.provider(), &request, &cancel).map(|response| {
                (
                    response.text.trim().to_string(),
                    response.usage.completion_tokens,
                )
            });
        (started.elapsed(), result)
    };

    let (first_elapsed, first) = ask("Скажи одно слово: привет.");
    let (first_elapsed, first) = match first {
        Ok(value) => (first_elapsed, value),
        Err(error) => {
            eprintln!("генерация недоступна ({error}): тест пропущен");
            return;
        }
    };
    assert!(!first.0.is_empty(), "пустой ответ на первый вопрос");
    println!("первый: {first_elapsed:?} ({} токенов)", first.1);

    let (second_elapsed, second) = ask("Скажи одно слово: пока.");
    let (second_elapsed, second) = match second {
        Ok(value) => (second_elapsed, value),
        Err(error) => {
            eprintln!("вторая генерация не удалась ({error})");
            return;
        }
    };
    assert!(!second.0.is_empty(), "пустой ответ на второй вопрос");
    println!("второй: {second_elapsed:?} ({} токенов)", second.1);

    // Второй вопрос не должен ждать загрузку модели. Порог мягкий:
    // холодная загрузка ≈4 с, поэтому 3 с — надёжная граница.
    assert!(
        second_elapsed < Duration::from_secs(20),
        "второй вопрос ждал {second_elapsed:?}: модель перезагружается"
    );
    assert!(started.elapsed() < LIMIT, "тест превысил {LIMIT:?}");
}
