//! Критерий Этапа 12 (Шаги 12.1–12.3) на реальном локальном runtime.
//!
//! Проверяется не «наличие кода», а поведение:
//! * провайдер честно сообщает доступность и возможности;
//! * локальная модель выбирается по ресурсам и требованиям;
//! * генерация идёт на настоящей модели (llama.cpp + GGUF);
//! * контекст ограничивается, тайм-аут и отмена работают;
//! * вызов инструмента доходит до ядра и возвращает результат модели;
//! * при недоступности основной модели работает резерв, а отсутствие
//!   возможности (зрение) сообщается как ограничение, а не как успех.
//!
//! Тесты требуют установленного runtime и модели в каталоге данных
//! (`IXI_LLAMA_SERVER` / `IXI_MODEL_DIR`, по умолчанию
//! `%LOCALAPPDATA%\IXI\runtime`). Если их нет — тест падает с явной
//! инструкцией: критерий нельзя считать подтверждённым.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use ixi_ai::{
    AiProvider, ChatRequest, LocalAi, LocalRuntime, Message, OpenAiCompatProvider, PreparedAi,
    Requirements,
};
use ixi_core::cancel::CancelScope;
use ixi_core::result::OperationResult;
use ixi_resources::{Profile, SystemSnapshot};
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;
use ixi_tools::contract::{ContractedTool, InputSchema, ResourceNeeds, ToolContract};
use serde_json::{json, Value};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// Верхняя граница времени на один сценарий.
const LIMIT: Duration = Duration::from_secs(60);
/// Верхняя граница на запуск runtime с моделью.
const START_LIMIT: Duration = Duration::from_secs(120);

/// Сериализует сценарии: каждый поднимает свой сервер и останавливает его.
static LOCAL_LOCK: Mutex<()> = Mutex::new(());

/// Выполнить сценарий с верхней границей времени.
fn bounded<T: Send + 'static>(
    name: &'static str,
    limit: Duration,
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let value = body();
        let _ = sender.send(value);
    });
    match receiver.recv_timeout(limit) {
        Ok(value) => {
            handle.join().expect("поток сценария");
            value
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("сценарий '{name}' не уложился в {limit:?}")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("сценарий '{name}' завершился паникой (см. сообщение потока выше)")
        }
    }
}

fn requirements() -> Requirements {
    Requirements {
        needs_tools: true,
        min_context: 4096,
        ..Requirements::default()
    }
}

/// Поднять локальную модель (runtime + модель обязаны быть установлены).
fn start_local() -> PreparedAi {
    let runtime = LocalRuntime::discover().unwrap_or_else(|error| {
        panic!(
            "критерий Этапа 12 не подтверждён: локальный runtime недоступен ({error}). \
             Установите llama.cpp и GGUF-модель, задайте IXI_LLAMA_SERVER и IXI_MODEL_DIR."
        )
    });
    let local = LocalAi::new(runtime, Profile::Eco);
    local.prepare(&requirements()).unwrap_or_else(|error| {
        panic!("критерий Этапа 12 не подтверждён: локальная модель не запустилась ({error})")
    })
}

fn user(text: &str) -> ChatRequest {
    ChatRequest::new("local", vec![Message::user(text)])
}

#[test]
fn step_12_1_availability_and_generation_on_real_model() {
    bounded(
        "12.1 доступность и генерация",
        START_LIMIT + LIMIT,
        || {
            let _guard = LOCAL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let prepared = start_local();
            let provider = prepared.server.provider();

            let availability = provider.probe().expect("проверка доступности");
            assert!(
                availability.is_ready(),
                "провайдер должен быть готов: {availability:?}"
            );
            eprintln!(
                "12.1: провайдер {} доступен за {:?}",
                provider.id(),
                availability.ready_latency().unwrap_or(Duration::ZERO)
            );

            let request =
                user("Ответь по-русски одним словом: столица Франции?").with_max_tokens(24);
            let started = Instant::now();
            let response = provider
                .generate(&request, &CancelScope::new())
                .expect("генерация");
            let elapsed = started.elapsed();

            eprintln!(
                "12.1: ответ за {:?}: {:?}; токены {}/{}",
                elapsed,
                response.text.trim(),
                response.usage.prompt_tokens,
                response.usage.completion_tokens
            );
            // Модель 1.5B иногда отвечает латиницей, несмотря на просьбу;
            // проверяется знание факта, а не язык ответа.
            let answer = response.text.to_lowercase();
            assert!(
                answer.contains("париж") || answer.contains("paris"),
                "модель должна ответить 'Париж' (или 'Paris'), получено {:?}",
                response.text
            );
            assert!(response.usage.prompt_tokens > 0);
            assert!(response.usage.completion_tokens > 0);
            assert!(!response.tool_calls.iter().any(|_| true));
        },
    );
}

#[test]
fn step_12_1_context_limit_is_enforced_before_sending() {
    bounded(
        "12.1 ограничение контекста",
        START_LIMIT + LIMIT,
        || {
            let _guard = LOCAL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
            let prepared = start_local();
            let provider = prepared.server.provider();

            let mut messages = vec![Message::system("Отвечай кратко.")];
            for index in 0..40 {
                messages.push(Message::user(format!(
                    "старое сообщение {index}: {}",
                    "текст ".repeat(40)
                )));
            }
            messages.push(Message::user("Скажи 'готово'."));

            let budget = ixi_ai::ContextBudget::new(1024, 256, 2.5).expect("бюджет");
            let fitted = ixi_ai::fit(&messages, &budget).expect("сжатие");
            assert!(fitted.changed, "контекст должен быть сжат");
            assert!(fitted.dropped > 0 || fitted.truncated > 0);
            assert!(fitted.estimated_tokens <= budget.available());

            let request = ChatRequest::new("local", fitted.messages).with_max_tokens(16);
            let response = provider
                .generate(&request, &CancelScope::new())
                .expect("генерация после сжатия");
            eprintln!(
                "12.1: контекст сжат (отброшено {}, обрезано {}), ответ: {:?}",
                fitted.dropped,
                fitted.truncated,
                response.text.trim()
            );
            assert!(!response.text.trim().is_empty());
        },
    );
}

#[test]
fn step_12_1_timeout_is_reported_as_timeout() {
    bounded("12.1 тайм-аут", START_LIMIT + LIMIT, || {
        let _guard = LOCAL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let prepared = start_local();
        let short = OpenAiCompatProvider::with_options(
            prepared.server.provider().base_url().to_string(),
            "local",
            None,
            Duration::from_millis(300),
            4096,
        )
        .expect("провайдер");

        let request = user("Напиши длинное эссе о Москве.").with_max_tokens(512);
        let started = Instant::now();
        let error = short
            .generate(&request, &CancelScope::new())
            .expect_err("должен быть тайм-аут");
        eprintln!("12.1: тайм-аут через {:?}: {error}", started.elapsed());
        assert!(
            matches!(error, ixi_ai::AiError::Timeout { .. }),
            "ожидался Timeout, получено {error:?}"
        );
    });
}

#[test]
fn step_12_1_cancellation_stops_generation_but_keeps_runtime() {
    bounded("12.1 отмена", START_LIMIT + LIMIT, || {
        let _guard = LOCAL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let prepared = start_local();
        let provider = prepared.server.provider();
        let cancel = CancelScope::new();

        let request = user("Напиши длинное эссе о Москве.").with_max_tokens(512);
        let started = Instant::now();
        let mut fragments = 0usize;
        let result = provider.generate_stream(&request, &cancel, &mut |fragment| {
            fragments += 1;
            if fragments == 1 {
                cancel.cancel();
            }
            let _ = fragment;
        });
        let elapsed = started.elapsed();
        assert!(
            matches!(result, Err(ixi_ai::AiError::Cancelled)),
            "ожидалась отмена, получено {result:?}"
        );
        eprintln!(
            "12.1: отмена после {fragments} фрагмента(ов) за {:?}",
            elapsed
        );
        assert!(
            elapsed < Duration::from_secs(30),
            "отмена должна срабатывать быстро, а не ждать конца генерации"
        );

        // Runtime после отмены обязан остаться работоспособным.
        let availability = provider.probe().expect("проверка после отмены");
        assert!(availability.is_ready());
    });
}

struct FileReadTool {
    root: PathBuf,
}

impl ToolExecutor for FileReadTool {
    fn name(&self) -> &str {
        "file_read"
    }

    fn execute(
        &self,
        args: &str,
        _cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let root = self.root.clone();
        let args = args.to_string();
        Box::pin(async move {
            let value: Value = serde_json::from_str(&args).unwrap_or_else(|_| json!({}));
            let path = value
                .get("path")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim_start_matches("./")
                .to_string();
            let candidate = root.join(&path);
            if !candidate.starts_with(&root) {
                return OperationResult::failure(
                    "файл вне песочницы",
                    format!("путь {path} выходит за пределы каталога"),
                );
            }
            match std::fs::read_to_string(&candidate) {
                Ok(text) => OperationResult::success(text),
                Err(error) => {
                    OperationResult::failure("файл не прочитан", format!("{path}: {error}"))
                }
            }
        })
    }
}

impl ContractedTool for FileReadTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: "file_read".into(),
            version: 1,
            description: "Прочитать текстовый файл из рабочего каталога".into(),
            input: InputSchema::new(&[("path", true)]),
            output_schema: "string".into(),
            permissions: vec!["filesystem.read".into()],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: Duration::from_secs(5),
            cancellable: true,
            max_retries: 0,
            external_output: true,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        format!("прочитать файл ({args})")
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn step_12_1_tool_call_goes_through_core_and_back_to_model() {
    let prepared = start_local();
    let provider = prepared.server.provider();

    let sandbox = tempfile::tempdir().expect("каталог");
    std::fs::write(sandbox.path().join("note.txt"), "код: 42").expect("файл");

    let mut bridge = ixi_ai::tools::ToolBridge::new(["filesystem.read".to_string()]);
    bridge
        .register(std::sync::Arc::new(FileReadTool {
            root: sandbox.path().to_path_buf(),
        }))
        .expect("регистрация инструмента");

    let mut request = ChatRequest::new(
        "local",
        vec![
            Message::system("Ты — Икси. Обязательно вызови инструмент file_read с аргументом path=note.txt. Не отвечай, пока не вызовешь инструмент."),
            Message::user("Прочитай файл note.txt через file_read и назови число из него."),
        ],
    )
    .with_max_tokens(128)
    .with_temperature(0.0);
    request.seed = Some(42);

    let outcome = tokio::time::timeout(
        LIMIT,
        ixi_ai::tools::run_tool_loop(
            provider,
            &bridge,
            request,
            &CancelScope::new(),
            3,
            &ixi_core::journal::Chain::detached(),
        ),
    )
    .await
    .expect("верхняя граница времени")
    .expect("цикл инструментов");

    eprintln!(
        "12.1: раундов {}, вызовов {}, финальный ответ {:?}",
        outcome.rounds,
        outcome.tool_results.len(),
        outcome.response.text.trim()
    );
    assert_eq!(
        outcome.rounds, 2,
        "модель должна вызвать инструмент и ответить"
    );
    assert_eq!(outcome.tool_results.len(), 1);
    eprintln!(
        "12.1: результат инструмента: {:?} / {:?}",
        outcome.tool_results[0].status, outcome.tool_results[0].content
    );
    assert!(outcome.tool_results[0].is_success());
    assert!(
        outcome.tool_results[0].content.contains("42"),
        "инструмент должен вернуть содержимое файла, получено {:?}",
        outcome.tool_results[0].content
    );
    assert!(!outcome.response.text.trim().is_empty());
}

#[test]
fn step_12_2_selection_uses_real_resources_and_installed_models() {
    bounded("12.2 выбор модели", START_LIMIT + LIMIT, || {
        let _guard = LOCAL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let snapshot = SystemSnapshot::capture();
        assert!(snapshot.total_ram_bytes > 0);
        assert!(!snapshot.os.is_empty());

        let runtime = LocalRuntime::discover().expect("runtime");
        let local = LocalAi::new(runtime, Profile::Eco);
        let selection = local
            .select(&requirements())
            .expect("выбор установленной модели");
        eprintln!(
            "12.2: ресурсы {} / {} ГиБ RAM, GPU {:?}; выбрано: {}",
            snapshot.available_ram_bytes / 1024 / 1024 / 1024,
            snapshot.total_ram_bytes / 1024 / 1024 / 1024,
            snapshot.gpu.as_ref().map(|gpu| gpu.name.clone()),
            selection.explain()
        );
        assert!(selection.rationale.contains("RAM"));
        assert!(selection.rationale.contains("VRAM"));

        // Каталог знает модель, но её файла нет: честная недоступность.
        // Берём существующую запись каталога и подменяем только имя файла —
        // тест не должен зависеть от того, какие модели пользователь уже
        // установил (7B может быть скачана намеренно).
        let missing = ixi_ai::ModelSpec {
            file: "not-installed-criteria.gguf",
            ..ixi_ai::find_model("qwen2.5-7b-abliterated-q4").expect("каталог")
        };
        assert!(!local.runtime().is_installed(&missing));
        let error = local
            .runtime()
            .require_model(&missing)
            .expect_err("нет файла");
        assert!(matches!(error, ixi_ai::AiError::Unavailable { .. }));
        assert!(error.to_string().contains("not-installed-criteria.gguf"));

        // Запуск и остановка: после остановки провайдер честно недоступен.
        let prepared = start_local();
        let port = prepared.server.port();
        assert!(prepared
            .server
            .provider()
            .probe()
            .expect("проверка")
            .is_ready());
        drop(prepared);
        let stopped = OpenAiCompatProvider::new(format!("http://127.0.0.1:{port}/v1"), "local")
            .expect("провайдер");
        let availability = stopped.probe().expect("проверка после остановки");
        assert!(!availability.is_ready());
        eprintln!("12.2: после остановки runtime: {availability:?}");
    });
}

#[test]
fn step_12_3_reserve_takes_over_when_primary_is_down() {
    bounded("12.3 резерв", START_LIMIT + LIMIT, || {
        let _guard = LOCAL_LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let prepared = start_local();
        let primary = OpenAiCompatProvider::with_options(
            "http://127.0.0.1:9/v1",
            "dead",
            None,
            Duration::from_secs(2),
            4096,
        )
        .expect("провайдер")
        .with_id("dead-primary");
        let reserve = OpenAiCompatProvider::with_options(
            prepared.server.provider().base_url().to_string(),
            "local",
            None,
            Duration::from_secs(60),
            4096,
        )
        .expect("провайдер")
        .with_id("local-reserve");

        let mut router = ixi_ai::AiRouter::new();
        router.add(ixi_ai::RouterStep::primary(std::sync::Arc::new(primary)));
        router.add(ixi_ai::RouterStep::reserve(std::sync::Arc::new(reserve)));

        let request = user("Скажи 'резерв работает'.").with_max_tokens(24);
        let outcome = router
            .chat(&request, &CancelScope::new(), "task-12-3")
            .expect("ответ резерва");
        eprintln!(
            "12.3: ответ {:?}, переключение с {:?}, причина: {}",
            outcome.response.text.trim(),
            outcome.switched_from,
            outcome.context.reason
        );
        assert_eq!(outcome.switched_from, vec!["dead-primary".to_string()]);
        assert!(outcome.quality_changed());
        assert!(outcome.context.reason.contains("dead-primary"));
        assert!(!outcome.response.text.trim().is_empty());
    });
}

#[test]
fn step_12_3_missing_capability_is_a_reported_limitation() {
    bounded(
        "12.3 ограничение",
        Duration::from_secs(20),
        || {
            let runtime = LocalRuntime::discover().expect("runtime");
            let local = LocalAi::new(runtime, Profile::Eco);
            let error = local
                .select(&Requirements {
                    needs_vision: true,
                    ..requirements()
                })
                .expect_err("нет модели со зрением");
            eprintln!("12.3: ограничение: {error}");
            match error {
                ixi_ai::AiError::NoModel(reason) => {
                    assert!(reason.contains("изображения"));
                }
                other => panic!("ожидался NoModel, получено {other:?}"),
            }
        },
    );
}
