//! Вызов инструментов моделью (Шаг 12.1, «вызов инструментов»).
//!
//! Модель предлагает вызов, но исполняет его ядро — через общие контракты
//! [`alice_tools`] и права доступа [`ToolBridge::allowed_permissions`]. Модель
//! не получает новых прав: нет разрешения — нет выполнения, даже если вызов
//! выглядит безопасным.

use crate::error::{AiError, Result};
use crate::message::{ChatRequest, ChatResponse, Message, ToolCall, ToolSpec};
use crate::provider::AiProvider;
use alice_core::cancel::CancelScope;
use alice_core::result::OperationStatus;
use alice_tools::contract::{ContractedTool, ToolContract};
use alice_tools::safety::check_schema;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Итог одного вызова инструмента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    /// Идентификатор вызова.
    pub call_id: String,
    /// Имя инструмента.
    pub name: String,
    /// Статус выполнения.
    pub status: OperationStatus,
    /// Текст результата (данные или причина отказа).
    pub content: String,
}

impl ToolOutcome {
    /// Успешен ли вызов.
    pub fn is_success(&self) -> bool {
        matches!(self.status, OperationStatus::Ok | OperationStatus::Partial)
    }

    /// Сообщение для модели.
    pub fn to_message(&self) -> Message {
        let body = json!({
            "status": self.status.to_string(),
            "result": self.content,
        });
        Message::tool(&self.call_id, &self.name, body.to_string())
    }
}

/// Мост между вызовами модели и инструментами ядра.
pub struct ToolBridge {
    tools: BTreeMap<String, Arc<dyn ContractedTool>>,
    allowed_permissions: BTreeSet<String>,
}

impl ToolBridge {
    /// Мост с явно выданными разрешениями.
    pub fn new(allowed_permissions: impl IntoIterator<Item = String>) -> Self {
        Self {
            tools: BTreeMap::new(),
            allowed_permissions: allowed_permissions.into_iter().collect(),
        }
    }

    /// Зарегистрировать инструмент (дубликат имени — ошибка).
    pub fn register(&mut self, tool: Arc<dyn ContractedTool>) -> Result<()> {
        let name = tool.contract().name;
        if self.tools.contains_key(&name) {
            return Err(AiError::Invalid(format!(
                "инструмент '{name}' уже зарегистрирован"
            )));
        }
        self.tools.insert(name, tool);
        Ok(())
    }

    /// Имена зарегистрированных инструментов.
    pub fn names(&self) -> Vec<String> {
        self.tools.keys().cloned().collect()
    }

    /// Описания инструментов для модели (JSON-схема из контракта).
    pub fn specs(&self) -> Vec<ToolSpec> {
        self.tools
            .values()
            .map(|tool| {
                let contract = tool.contract();
                let mut properties = Map::new();
                let mut required = Vec::new();
                for (field, is_required) in &contract.input.fields {
                    properties.insert(
                        field.clone(),
                        json!({ "type": "string", "description": format!("параметр {field}") }),
                    );
                    if *is_required {
                        required.push(Value::String(field.clone()));
                    }
                }
                ToolSpec::new(
                    contract.name,
                    contract.description,
                    json!({
                        "type": "object",
                        "properties": properties,
                        "required": required,
                    }),
                )
            })
            .collect()
    }

    /// Контракт инструмента (для отчётов и проверок).
    pub fn contract(&self, name: &str) -> Option<ToolContract> {
        self.tools.get(name).map(|tool| tool.contract())
    }

    /// Выполнить вызов модели.
    pub async fn execute(&self, call: &ToolCall, cancel: &CancellationToken) -> ToolOutcome {
        let fail = |status: OperationStatus, content: String| ToolOutcome {
            call_id: call.id.clone(),
            name: call.name.clone(),
            status,
            content,
        };

        let Some(tool) = self.tools.get(&call.name) else {
            return fail(
                OperationStatus::Fail,
                format!("инструмент '{}' не зарегистрирован", call.name),
            );
        };

        let contract = tool.contract();
        let missing = contract
            .permissions
            .iter()
            .filter(|permission| !self.allowed_permissions.contains(*permission))
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return fail(
                OperationStatus::Fail,
                format!(
                    "нет разрешения на инструмент '{}': требуется {}",
                    call.name,
                    missing.join(", ")
                ),
            );
        }

        let Some(arguments) = call.arguments.as_object() else {
            return fail(
                OperationStatus::Fail,
                "аргументы инструмента должны быть JSON-объектом".into(),
            );
        };
        if let Err(violations) = check_schema(arguments, &contract) {
            return fail(OperationStatus::Fail, violations.join("; "));
        }

        let args = call.arguments.to_string();
        let result = tool.execute(&args, cancel).await;
        ToolOutcome {
            call_id: call.id.clone(),
            name: call.name.clone(),
            status: result.status,
            content: result
                .data
                .or(result.technical_reason)
                .or(result.user_message)
                .unwrap_or_else(|| "инструмент не вернул данных".into()),
        }
    }
}

/// Итог цикла «модель ↔ инструменты».
#[derive(Debug, Clone, PartialEq)]
pub struct ToolLoopOutcome {
    /// Финальный ответ модели.
    pub response: ChatResponse,
    /// Сколько раундов заняло выполнение.
    pub rounds: u8,
    /// Выполненные вызовы.
    pub tool_results: Vec<ToolOutcome>,
    /// Модель не остановилась сама: цикл прерван по пределу раундов.
    ///
    /// Это не ошибка исполнения: действия уже выполнены, и вызывающий обязан
    /// показать их и честно сказать, что результат не подтверждён.
    pub exhausted: bool,
}

/// Выполнить запрос, исполняя вызовы инструментов, пока модель не ответит текстом.
///
/// Требует многопоточного runtime tokio: блокирующий вызов провайдера
/// выполняется через `block_in_place`, чтобы не останавливать остальные задачи.
///
/// # Errors
/// Ошибка провайдера, отмена.
///
/// Если модель израсходовала все раунды и не ответила текстом, возвращается
/// итог с `exhausted = true`: предел раундов сообщается вызывающему, а не
/// прячется за ошибкой — иначе выполненное теряется.
pub async fn run_tool_loop(
    provider: &dyn AiProvider,
    bridge: &ToolBridge,
    request: ChatRequest,
    cancel: &CancelScope,
    max_rounds: u8,
) -> Result<ToolLoopOutcome> {
    request.validate()?;
    if max_rounds == 0 {
        return Err(AiError::Invalid(
            "число раундов должно быть больше нуля".into(),
        ));
    }

    let tools = bridge.specs();
    let mut messages = request.messages.clone();
    let mut tool_results = Vec::new();
    let token = cancel.token();
    let mut response = ChatResponse::empty(provider.id(), &request.model);

    for round in 1..=max_rounds {
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }
        let mut call_request = request.clone();
        call_request.messages = messages.clone();
        call_request.tools = tools.clone();

        response = tokio::task::block_in_place(|| provider.generate(&call_request, cancel))?;

        if response.tool_calls.is_empty() {
            return Ok(ToolLoopOutcome {
                response,
                rounds: round,
                tool_results,
                exhausted: false,
            });
        }

        messages.push(Message::assistant_tool_calls(response.tool_calls.clone()));
        for call in &response.tool_calls {
            let outcome = bridge.execute(call, &token).await;
            messages.push(outcome.to_message());
            tool_results.push(outcome);
        }
    }

    Ok(ToolLoopOutcome {
        response,
        rounds: max_rounds,
        tool_results,
        exhausted: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{Availability, ProviderCapabilities};
    use alice_core::result::OperationResult;
    use alice_tasks::executor::ToolExecutor;
    use alice_tasks::plan::RiskLevel;
    use alice_tools::contract::{InputSchema, ResourceNeeds, ToolContract};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    const LIMIT: Duration = Duration::from_secs(20);

    fn contract(permissions: &[&str]) -> ToolContract {
        ToolContract {
            name: "echo".into(),
            version: 1,
            description: "возвращает аргументы".into(),
            input: InputSchema::new(&[("text", true)]),
            output_schema: "string".into(),
            permissions: permissions.iter().map(|item| (*item).to_string()).collect(),
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: Duration::from_secs(1),
            cancellable: true,
            max_retries: 0,
        }
    }

    struct EchoTool {
        calls: Arc<AtomicUsize>,
        permissions: Vec<String>,
    }

    impl ToolExecutor for EchoTool {
        fn name(&self) -> &str {
            "echo"
        }

        fn execute(
            &self,
            args: &str,
            _cancel: &CancellationToken,
        ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let args = args.to_string();
            Box::pin(async move { OperationResult::success(args) })
        }
    }

    impl ContractedTool for EchoTool {
        fn contract(&self) -> ToolContract {
            contract(
                &self
                    .permissions
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            )
        }

        fn describe_action(&self, _args: &str) -> String {
            "вернуть аргументы".into()
        }
    }

    fn bridge(permissions: &[&str]) -> (ToolBridge, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let mut bridge = ToolBridge::new(permissions.iter().map(|item| (*item).to_string()));
        bridge
            .register(Arc::new(EchoTool {
                calls: Arc::clone(&calls),
                permissions: vec!["filesystem.read".into()],
            }))
            .expect("регистрация");
        (bridge, calls)
    }

    fn call(text: &str) -> ToolCall {
        ToolCall::new("call-1", "echo", json!({ "text": text }))
    }

    #[test]
    fn specs_come_from_contracts() {
        let (bridge, _calls) = bridge(&["filesystem.read"]);
        let specs = bridge.specs();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "echo");
        assert_eq!(specs[0].parameters["required"][0], "text");
        assert_eq!(bridge.names(), vec!["echo".to_string()]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_permission_is_denied_without_execution() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, calls) = bridge(&[]);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert_eq!(outcome.status, OperationStatus::Fail);
            assert!(outcome.content.contains("нет разрешения"));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn schema_violation_is_reported_without_execution() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, calls) = bridge(&["filesystem.read"]);
            let bad = ToolCall::new("call-1", "echo", json!({}));
            let outcome = bridge.execute(&bad, &CancellationToken::new()).await;
            assert_eq!(outcome.status, OperationStatus::Fail);
            assert!(outcome.content.contains("text"));
            assert_eq!(calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn allowed_call_is_executed_for_real() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, calls) = bridge(&["filesystem.read"]);
            let outcome = bridge
                .execute(&call("привет"), &CancellationToken::new())
                .await;
            assert!(outcome.is_success());
            assert!(outcome.content.contains("привет"));
            assert_eq!(calls.load(Ordering::SeqCst), 1);

            let message = outcome.to_message();
            assert_eq!(message.role, crate::message::Role::Tool);
            assert_eq!(message.tool_call_id.as_deref(), Some("call-1"));
        })
        .await;
        result.expect("верхняя граница времени");
    }

    /// Провайдер, который первый раз просит инструмент, затем отвечает текстом.
    struct ToolThenTextProvider {
        calls: Arc<AtomicUsize>,
    }

    impl AiProvider for ToolThenTextProvider {
        fn id(&self) -> &str {
            "scripted"
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            Ok(Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(&self, request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            let round = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut response = ChatResponse::empty("scripted", &request.model);
            if round == 0 {
                assert!(request.tools.iter().any(|tool| tool.name == "echo"));
                response.tool_calls = vec![call("аргумент")];
            } else {
                let has_result = request
                    .messages
                    .iter()
                    .any(|message| message.role == crate::message::Role::Tool);
                assert!(has_result, "модель должна получить результат инструмента");
                response.text = "готово".into();
            }
            Ok(response)
        }
    }

    /// Провайдер, который всегда просит инструмент (проверка предела раундов).
    struct AlwaysToolProvider {
        calls: Arc<AtomicUsize>,
    }

    impl AiProvider for AlwaysToolProvider {
        fn id(&self) -> &str {
            "always-tool"
        }

        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::text_only(4096)
        }

        fn probe(&self) -> Result<Availability> {
            Ok(Availability::Ready {
                latency: Duration::ZERO,
            })
        }

        fn generate(&self, request: &ChatRequest, _cancel: &CancelScope) -> Result<ChatResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mut response = ChatResponse::empty("always-tool", &request.model);
            response.tool_calls = vec![call("ещё")];
            Ok(response)
        }
    }

    fn request() -> ChatRequest {
        ChatRequest::new("local", vec![Message::user("сделай")])
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tool_loop_executes_tool_and_returns_final_text() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = ToolThenTextProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let outcome = run_tool_loop(&provider, &bridge, request(), &CancelScope::new(), 3)
                .await
                .expect("цикл");
            assert_eq!(outcome.response.text, "готово");
            assert_eq!(outcome.rounds, 2);
            assert_eq!(outcome.tool_results.len(), 1);
            assert!(outcome.tool_results[0].is_success());
            assert_eq!(tool_calls.load(Ordering::SeqCst), 1);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn tool_loop_is_bounded_and_reports_limit() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = AlwaysToolProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let outcome = run_tool_loop(&provider, &bridge, request(), &CancelScope::new(), 2)
                .await
                .expect("цикл ограничен, а не падает");
            assert!(outcome.exhausted, "предел раундов должен быть виден");
            assert_eq!(outcome.rounds, 2);
            assert_eq!(outcome.tool_results.len(), 2);
            assert_eq!(tool_calls.load(Ordering::SeqCst), 2);
        })
        .await;
        result.expect("верхняя граница времени");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_loop_starts_no_calls() {
        let result = tokio::time::timeout(LIMIT, async {
            let (bridge, tool_calls) = bridge(&["filesystem.read"]);
            let provider = AlwaysToolProvider {
                calls: Arc::new(AtomicUsize::new(0)),
            };
            let cancel = CancelScope::new();
            cancel.cancel();
            let error = run_tool_loop(&provider, &bridge, request(), &cancel, 3)
                .await
                .expect_err("отмена");
            assert!(matches!(error, AiError::Cancelled));
            assert_eq!(tool_calls.load(Ordering::SeqCst), 0);
        })
        .await;
        result.expect("верхняя граница времени");
    }
}
