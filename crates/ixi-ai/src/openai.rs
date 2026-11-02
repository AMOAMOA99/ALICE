//! OpenAI-совместимый провайдер (Шаги 12.1–12.2).
//!
//! Один адаптер обслуживает локальный `llama-server`, Ollama (`/v1`), vLLM и
//! удалённые API с тем же протоколом. Генерация всегда идёт потоком (SSE):
//! так работает настоящая отмена — между фрагментами проверяется токен отмены,
//! а разрыв соединения останавливает генерацию на стороне runtime.
//!
//! Транспорт — `ureq`: блокирующий HTTP-клиент без скрытого runtime. Это важно,
//! потому что провайдер живёт и в синхронном коде ядра, и в асинхронном цикле
//! инструментов (`block_in_place`); клиент с собственным runtime нельзя
//! уничтожать внутри async-контекста.

use crate::error::{AiError, Result};
use crate::message::{ChatRequest, ChatResponse, FinishReason, Message, Role, ToolCall, Usage};
use crate::provider::{AiProvider, Availability, ProviderCapabilities};
use ixi_core::cancel::CancelScope;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};

/// Провайдер, говорящий на OpenAI-совместимом протоколе.
pub struct OpenAiCompatProvider {
    id: String,
    base_url: String,
    model: String,
    api_key: Option<String>,
    timeout: Duration,
    max_context: usize,
    agent: ureq::Agent,
    probe_agent: ureq::Agent,
}

impl OpenAiCompatProvider {
    /// Провайдер для локального runtime (без ключа).
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Result<Self> {
        Self::with_options(base_url, model, None, Duration::from_secs(120), 4096)
    }

    /// Провайдер с полными параметрами.
    pub fn with_options(
        base_url: impl Into<String>,
        model: impl Into<String>,
        api_key: Option<String>,
        timeout: Duration,
        max_context: usize,
    ) -> Result<Self> {
        if timeout.is_zero() {
            return Err(AiError::Invalid(
                "верхняя граница времени должна быть больше нуля".into(),
            ));
        }
        if max_context == 0 {
            return Err(AiError::Invalid(
                "окно контекста не может быть нулевым".into(),
            ));
        }
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let lower = base_url.to_ascii_lowercase();
        if !(lower.starts_with("http://") || lower.starts_with("https://")) {
            return Err(AiError::Invalid(
                "адрес провайдера должен начинаться с http:// или https://".into(),
            ));
        }

        let connect = timeout.min(Duration::from_secs(10));
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(connect)
            .timeout_read(timeout)
            .timeout_write(timeout)
            .build();
        let quick = timeout.min(Duration::from_secs(3));
        let probe_agent = ureq::AgentBuilder::new()
            .timeout_connect(quick)
            .timeout_read(quick)
            .timeout_write(quick)
            .build();

        Ok(Self {
            id: "openai-compatible".into(),
            base_url,
            model: model.into(),
            api_key,
            timeout,
            max_context,
            agent,
            probe_agent,
        })
    }

    /// Задать собственный идентификатор (для журнала и выбора резерва).
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// Адрес сервера.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Модель, которую запрашиваем.
    pub fn model(&self) -> &str {
        &self.model
    }

    /// Верхняя граница времени запроса.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}/{path}", self.base_url)
    }

    fn authorized(&self, request: ureq::Request) -> ureq::Request {
        match &self.api_key {
            Some(key) => request.set("Authorization", &format!("Bearer {key}")),
            None => request,
        }
    }

    fn wire_body(&self, request: &ChatRequest, stream: bool) -> Value {
        let messages = request
            .messages
            .iter()
            .map(wire_message)
            .collect::<Vec<Value>>();
        let mut body = Map::new();
        body.insert(
            "model".into(),
            json!(if request.model.is_empty() {
                self.model.clone()
            } else {
                request.model.clone()
            }),
        );
        body.insert("messages".into(), Value::Array(messages));
        body.insert("stream".into(), json!(stream));
        if stream {
            body.insert("stream_options".into(), json!({ "include_usage": true }));
        }
        if !request.tools.is_empty() {
            body.insert(
                "tools".into(),
                Value::Array(
                    request
                        .tools
                        .iter()
                        .map(|tool| {
                            json!({
                                "type": "function",
                                "function": {
                                    "name": tool.name,
                                    "description": tool.description,
                                    "parameters": tool.parameters,
                                }
                            })
                        })
                        .collect(),
                ),
            );
        }
        if let Some(temperature) = request.temperature {
            body.insert("temperature".into(), json!(temperature));
        }
        if let Some(max_tokens) = request.max_tokens {
            body.insert("max_tokens".into(), json!(max_tokens));
        }
        if !request.stop.is_empty() {
            body.insert("stop".into(), json!(request.stop));
        }
        if let Some(seed) = request.seed {
            body.insert("seed".into(), json!(seed));
        }
        // Reasoning на OpenAI-совместимом endpoint задаётся только явно:
        // серверы по-разному трактуют chat_template_kwargs.
        if let Some(thinking) = request.thinking {
            body.insert(
                "chat_template_kwargs".into(),
                json!({ "enable_thinking": thinking }),
            );
        }
        Value::Object(body)
    }

    /// Отладочный дамп тела запроса (`IXI_DEBUG_WIRE=1`).
    fn debug_dump(body: &Value) {
        if std::env::var("IXI_DEBUG_WIRE").is_ok() {
            eprintln!("WIRE: {body}");
        }
    }

    fn map_transport_error(&self, error: ureq::Transport) -> AiError {
        let message = error
            .message()
            .unwrap_or("неизвестная ошибка транспорта")
            .to_string();
        let lower = message.to_lowercase();
        if lower.contains("timed out") || lower.contains("timeout") {
            return AiError::Timeout {
                what: format!("запрос к '{}'", self.id),
                after: self.timeout,
            };
        }
        match error.kind() {
            ureq::ErrorKind::ConnectionFailed
            | ureq::ErrorKind::Dns
            | ureq::ErrorKind::InvalidUrl
            | ureq::ErrorKind::UnknownScheme => AiError::unavailable(
                format!("провайдер '{}'", self.id),
                format!(
                    "нет соединения с {} (runtime не запущен или адрес недоступен): {message}",
                    self.base_url
                ),
            ),
            _ => AiError::Io(format!("запрос к '{}': {message}", self.id)),
        }
    }

    fn stream_chat(
        &self,
        request: &ChatRequest,
        cancel: &CancelScope,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse> {
        request.validate()?;
        if cancel.is_cancelled() {
            return Err(AiError::Cancelled);
        }

        let started = Instant::now();
        let deadline = started + self.timeout;
        let body = self.wire_body(request, true);
        Self::debug_dump(&body);
        let http = self.authorized(self.agent.post(&self.endpoint("chat/completions")));
        let response = match http.send_json(body) {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let text = response.into_string().unwrap_or_default();
                return Err(AiError::Provider {
                    provider: self.id.clone(),
                    status: Some(status),
                    message: sanitize(&text, 400),
                });
            }
            Err(ureq::Error::Transport(error)) => {
                return Err(self.map_transport_error(error));
            }
        };

        let mut result = ChatResponse::empty(self.id.clone(), request.model.clone());
        let mut accumulators: BTreeMap<usize, CallAccumulator> = BTreeMap::new();
        let mut reader = BufReader::new(response.into_reader());
        let mut line = String::new();

        loop {
            if cancel.is_cancelled() {
                return Err(AiError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(AiError::Timeout {
                    what: format!("генерация '{}'", self.id),
                    after: self.timeout,
                });
            }

            line.clear();
            let read = reader
                .read_line(&mut line)
                .map_err(|error| AiError::Io(format!("поток провайдера: {error}")))?;
            if read == 0 {
                break;
            }

            let Some(payload) = line.strip_prefix("data:") else {
                continue;
            };
            let payload = payload.trim();
            if payload.is_empty() {
                continue;
            }
            if payload == "[DONE]" {
                break;
            }
            let chunk: Value =
                serde_json::from_str(payload).map_err(|error| AiError::Provider {
                    provider: self.id.clone(),
                    status: None,
                    message: format!("некорректный фрагмент SSE: {error}"),
                })?;

            if let Some(usage) = chunk.get("usage").filter(|value| !value.is_null()) {
                result.usage = parse_usage(usage);
            }

            let Some(choice) = chunk
                .get("choices")
                .and_then(Value::as_array)
                .and_then(|choices| choices.first())
            else {
                continue;
            };

            if let Some(delta) = choice.get("delta") {
                if let Some(text) = delta.get("content").and_then(Value::as_str) {
                    if !text.is_empty() {
                        result.text.push_str(text);
                        on_delta(text);
                    }
                }
                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for call in calls {
                        accumulate_call(&mut accumulators, call);
                    }
                }
            }

            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str) {
                result.finish = FinishReason::parse(reason);
            }
        }

        result.tool_calls = finish_calls(accumulators)?;
        if !result.tool_calls.is_empty() && result.finish == FinishReason::Stop {
            result.finish = FinishReason::ToolCalls;
        }
        result.elapsed = started.elapsed();
        Ok(result)
    }
}

impl AiProvider for OpenAiCompatProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            streaming: true,
            tool_calls: true,
            vision: false,
            max_context: self.max_context,
        }
    }

    fn probe(&self) -> Result<Availability> {
        let started = Instant::now();
        let request = self.authorized(self.probe_agent.get(&self.endpoint("models")));
        match request.call() {
            Ok(response) if (200..300).contains(&response.status()) => Ok(Availability::Ready {
                latency: started.elapsed(),
            }),
            Ok(response) => Ok(Availability::Unavailable {
                reason: format!("HTTP {}", response.status()),
            }),
            Err(ureq::Error::Status(status, _)) => Ok(Availability::Unavailable {
                reason: format!("HTTP {status}"),
            }),
            Err(ureq::Error::Transport(error)) => {
                let mapped = self.map_transport_error(error);
                Ok(Availability::Unavailable {
                    reason: mapped.to_string(),
                })
            }
        }
    }

    fn generate(&self, request: &ChatRequest, cancel: &CancelScope) -> Result<ChatResponse> {
        self.stream_chat(request, cancel, &mut |_| {})
    }

    fn generate_stream(
        &self,
        request: &ChatRequest,
        cancel: &CancelScope,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse> {
        self.stream_chat(request, cancel, on_delta)
    }
}

fn wire_message(message: &Message) -> Value {
    match message.role {
        Role::Assistant if !message.tool_calls.is_empty() => json!({
            "role": "assistant",
            "content": if message.content.is_empty() { Value::Null } else { json!(message.content) },
            "tool_calls": message
                .tool_calls
                .iter()
                .map(|call| json!({
                    "id": call.id,
                    "type": "function",
                    "function": {
                        "name": call.name,
                        "arguments": call.arguments.to_string(),
                    }
                }))
                .collect::<Vec<Value>>(),
        }),
        Role::Tool => json!({
            "role": "tool",
            "tool_call_id": message.tool_call_id.clone().unwrap_or_default(),
            "content": message.content,
        }),
        Role::System | Role::User | Role::Assistant => json!({
            "role": message.role.as_str(),
            "content": message.content,
        }),
    }
}

#[derive(Default)]
struct CallAccumulator {
    id: String,
    name: String,
    arguments: String,
}

fn accumulate_call(accumulators: &mut BTreeMap<usize, CallAccumulator>, call: &Value) {
    let index = call
        .get("index")
        .and_then(Value::as_u64)
        .map(|value| value as usize)
        .unwrap_or(0);
    let accumulator = accumulators.entry(index).or_default();
    if let Some(id) = call.get("id").and_then(Value::as_str) {
        accumulator.id = id.to_string();
    }
    if let Some(function) = call.get("function") {
        if let Some(name) = function.get("name").and_then(Value::as_str) {
            accumulator.name.push_str(name);
        }
        if let Some(arguments) = function.get("arguments").and_then(Value::as_str) {
            accumulator.arguments.push_str(arguments);
        }
    }
}

fn finish_calls(accumulators: BTreeMap<usize, CallAccumulator>) -> Result<Vec<ToolCall>> {
    let mut calls = Vec::with_capacity(accumulators.len());
    for (index, accumulator) in accumulators {
        if accumulator.name.is_empty() {
            return Err(AiError::Provider {
                provider: "openai-compatible".into(),
                status: None,
                message: format!("вызов инструмента #{index} без имени"),
            });
        }
        let arguments = if accumulator.arguments.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&accumulator.arguments).map_err(|error| AiError::Provider {
                provider: "openai-compatible".into(),
                status: None,
                message: format!(
                    "аргументы инструмента '{}' не являются JSON: {error}",
                    accumulator.name
                ),
            })?
        };
        calls.push(ToolCall::new(
            if accumulator.id.is_empty() {
                format!("call-{index}")
            } else {
                accumulator.id
            },
            accumulator.name,
            arguments,
        ));
    }
    Ok(calls)
}

fn parse_usage(usage: &Value) -> Usage {
    Usage {
        prompt_tokens: usage
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
        completion_tokens: usage
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    }
}

fn sanitize(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        trimmed.to_string()
    } else {
        let short: String = trimmed.chars().take(limit).collect();
        format!("{short}…")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    /// Верхняя граница времени для каждого теста (правило проекта).
    fn bounded(name: &str, body: impl FnOnce() + Send + 'static) {
        let (sender, receiver) = mpsc::channel();
        let handle = thread::spawn(move || {
            body();
            let _ = sender.send(());
        });
        if receiver.recv_timeout(Duration::from_secs(20)).is_err() {
            panic!("тест '{name}' не уложился в 20 с");
        }
        handle.join().expect("поток теста");
    }

    struct TestServer {
        base_url: String,
        received: mpsc::Receiver<String>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl TestServer {
        fn start(response: String) -> Self {
            let (sender, received) = mpsc::channel();
            let listener = TcpListener::bind("127.0.0.1:0").expect("слушатель");
            let address = listener.local_addr().expect("адрес");
            let handle = thread::spawn(move || {
                if let Ok((mut socket, _)) = listener.accept() {
                    let mut request = Vec::new();
                    let mut buffer = [0u8; 1024];
                    while let Ok(read) = socket.read(&mut buffer) {
                        if read == 0 {
                            break;
                        }
                        request.extend_from_slice(&buffer[..read]);
                        let text = String::from_utf8_lossy(&request).to_string();
                        if let Some(headers_end) = text.find("\r\n\r\n") {
                            let length = text[..headers_end]
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|value| value.trim().parse::<usize>().unwrap_or(0))
                                })
                                .unwrap_or(0);
                            if request.len() >= headers_end + 4 + length {
                                break;
                            }
                        }
                    }
                    let _ = sender.send(String::from_utf8_lossy(&request).to_string());
                    let _ = socket.write_all(response.as_bytes());
                    let _ = socket.flush();
                }
            });
            Self {
                base_url: format!("http://{address}/v1"),
                received,
                handle: Some(handle),
            }
        }

        fn request(&self) -> String {
            self.received
                .recv_timeout(Duration::from_secs(5))
                .expect("запрос получен")
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn sse_response(chunks: &[&str]) -> String {
        let mut events = String::new();
        for chunk in chunks {
            events.push_str(&format!("data: {chunk}\r\n\r\n"));
        }
        events.push_str("data: [DONE]\r\n\r\n");
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n{events}"
        )
    }

    fn chat_chunk(text: &str) -> String {
        json!({
            "choices": [{ "index": 0, "delta": { "content": text }, "finish_reason": Value::Null }]
        })
        .to_string()
    }

    #[test]
    fn parses_streamed_text_and_usage() {
        bounded("потоковый текст", || {
            let server = TestServer::start(sse_response(&[
                &chat_chunk("Привет"),
                &chat_chunk(", мир"),
                &json!({
                    "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
                    "usage": { "prompt_tokens": 12, "completion_tokens": 3 }
                })
                .to_string(),
            ]));
            let provider = OpenAiCompatProvider::new(server.base_url.clone(), "test-model")
                .expect("провайдер");
            let mut fragments = Vec::new();
            let response = provider
                .generate_stream(
                    &ChatRequest::new("test-model", vec![Message::user("привет")]),
                    &CancelScope::new(),
                    &mut |fragment| fragments.push(fragment.to_string()),
                )
                .expect("ответ");
            assert_eq!(response.text, "Привет, мир");
            assert_eq!(fragments, vec!["Привет", ", мир"]);
            assert_eq!(response.usage.prompt_tokens, 12);
            assert_eq!(response.usage.completion_tokens, 3);
            assert_eq!(response.finish, FinishReason::Stop);
            let request = server.request();
            assert!(request.contains("\"stream\": true") || request.contains("\"stream\":true"));
        });
    }

    #[test]
    fn generic_endpoint_does_not_receive_unrequested_template_overrides() {
        let provider =
            OpenAiCompatProvider::new("http://127.0.0.1:9000/v1", "qwen3-test").expect("provider");
        let request = ChatRequest::new("qwen3-test", vec![Message::user("hello")]);
        let body = provider.wire_body(&request, true);
        assert!(body.get("chat_template_kwargs").is_none());

        let explicit = request.with_thinking(false);
        assert_eq!(
            provider.wire_body(&explicit, true)["chat_template_kwargs"]["enable_thinking"],
            false
        );
    }

    #[test]
    fn accumulates_streamed_tool_calls() {
        bounded("вызов инструмента", || {
            let server = TestServer::start(sse_response(&[
                &json!({
                    "choices": [{ "index": 0, "delta": { "tool_calls": [{
                        "index": 0, "id": "call-1", "type": "function",
                        "function": { "name": "file.read", "arguments": "{\"path\":" }
                    }]}, "finish_reason": Value::Null }]
                })
                .to_string(),
                &json!({
                    "choices": [{ "index": 0, "delta": { "tool_calls": [{
                        "index": 0, "function": { "arguments": "\"README.md\"}" }
                    }]}, "finish_reason": "tool_calls" }]
                })
                .to_string(),
            ]));
            let provider = OpenAiCompatProvider::new(server.base_url.clone(), "test-model")
                .expect("провайдер");
            let response = provider
                .generate(
                    &ChatRequest::new("test-model", vec![Message::user("прочитай файл")]),
                    &CancelScope::new(),
                )
                .expect("ответ");
            assert_eq!(response.tool_calls.len(), 1);
            assert_eq!(response.tool_calls[0].name, "file.read");
            assert_eq!(response.tool_calls[0].arguments["path"], "README.md");
            assert_eq!(response.finish, FinishReason::ToolCalls);
        });
    }

    #[test]
    fn http_error_is_reported_with_status() {
        bounded("ошибка HTTP", || {
            let server = TestServer::start(
                "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 15\r\nConnection: close\r\n\r\nmodel exploded!!"
                    .into(),
            );
            let provider = OpenAiCompatProvider::new(server.base_url.clone(), "test-model")
                .expect("провайдер");
            let error = provider
                .generate(
                    &ChatRequest::new("test-model", vec![Message::user("привет")]),
                    &CancelScope::new(),
                )
                .expect_err("ошибка");
            match error {
                AiError::Provider { status, .. } => assert_eq!(status, Some(500)),
                other => panic!("ожидалась ошибка провайдера, получено {other:?}"),
            }
        });
    }

    #[test]
    fn missing_runtime_is_unavailable_not_success() {
        bounded("нет runtime", || {
            let provider = OpenAiCompatProvider::new("http://127.0.0.1:9/v1", "test-model")
                .expect("провайдер");
            let availability = provider.probe().expect("проверка");
            assert!(!availability.is_ready());
            assert!(availability
                .reason()
                .expect("причина")
                .contains("нет соединения"));

            let error = provider
                .generate(
                    &ChatRequest::new("test-model", vec![Message::user("привет")]),
                    &CancelScope::new(),
                )
                .expect_err("недоступность");
            assert!(matches!(error, AiError::Unavailable { .. }));
        });
    }

    #[test]
    fn cancellation_is_honoured_between_fragments() {
        bounded("отмена", || {
            let (sender, receiver) = mpsc::channel::<()>();
            let listener = TcpListener::bind("127.0.0.1:0").expect("слушатель");
            let address = listener.local_addr().expect("адрес");
            let handle = thread::spawn(move || {
                if let Ok((mut socket, _)) = listener.accept() {
                    let mut buffer = [0u8; 4096];
                    let _ = socket.read(&mut buffer);
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let first = format!("data: {}\r\n\r\n", chat_chunk("первый"));
                    let _ = socket.write_all(head.as_bytes());
                    let _ = socket.write_all(first.as_bytes());
                    let _ = socket.flush();
                    let _ = receiver.recv_timeout(Duration::from_secs(10));
                    for _ in 0..20 {
                        let chunk = format!("data: {}\r\n\r\n", chat_chunk("ещё"));
                        if socket.write_all(chunk.as_bytes()).is_err() {
                            break;
                        }
                        let _ = socket.flush();
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            });

            let provider = OpenAiCompatProvider::new(format!("http://{address}/v1"), "test-model")
                .expect("провайдер");
            let cancel = CancelScope::new();
            let trigger = sender;
            let result = provider.generate_stream(
                &ChatRequest::new("test-model", vec![Message::user("долго")]),
                &cancel,
                &mut |_fragment| {
                    cancel.cancel();
                    let _ = trigger.send(());
                },
            );
            assert!(matches!(result, Err(AiError::Cancelled)));
            let _ = handle.join();
        });
    }

    #[test]
    fn overall_deadline_is_enforced_during_streaming() {
        bounded("общий дедлайн", || {
            let listener = TcpListener::bind("127.0.0.1:0").expect("слушатель");
            let address = listener.local_addr().expect("адрес");
            let handle = thread::spawn(move || {
                if let Ok((mut socket, _)) = listener.accept() {
                    let mut buffer = [0u8; 4096];
                    let _ = socket.read(&mut buffer);
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
                    let _ = socket.write_all(head.as_bytes());
                    // Непрерывный поток дольше дедлайна: клиент обязан прервать.
                    for _ in 0..100 {
                        let chunk = format!("data: {}\r\n\r\n", chat_chunk("ещё"));
                        if socket.write_all(chunk.as_bytes()).is_err() {
                            break;
                        }
                        let _ = socket.flush();
                        thread::sleep(Duration::from_millis(20));
                    }
                }
            });

            let provider = OpenAiCompatProvider::with_options(
                format!("http://{address}/v1"),
                "test-model",
                None,
                Duration::from_millis(200),
                4096,
            )
            .expect("провайдер");
            let started = Instant::now();
            let error = provider
                .generate(
                    &ChatRequest::new("test-model", vec![Message::user("долго")]),
                    &CancelScope::new(),
                )
                .expect_err("должен быть тайм-аут");
            assert!(matches!(error, AiError::Timeout { .. }), "{error:?}");
            assert!(started.elapsed() < Duration::from_secs(2));
            let _ = handle.join();
        });
    }

    #[test]
    fn api_key_goes_to_header_not_body() {
        bounded("ключ не в теле", || {
            let server = TestServer::start(sse_response(&[&chat_chunk("ok")]));
            let provider = OpenAiCompatProvider::with_options(
                server.base_url.clone(),
                "test-model",
                Some("secret-token".into()),
                Duration::from_secs(10),
                4096,
            )
            .expect("провайдер");
            provider
                .generate(
                    &ChatRequest::new("test-model", vec![Message::user("привет")]),
                    &CancelScope::new(),
                )
                .expect("ответ");
            let request = server.request();
            let (headers, body) = request.split_once("\r\n\r\n").expect("запрос");
            assert!(headers
                .to_ascii_lowercase()
                .contains("authorization: bearer secret-token"));
            assert!(!body.contains("secret-token"));
        });
    }

    #[test]
    fn invalid_configuration_is_rejected_early() {
        assert!(OpenAiCompatProvider::with_options(
            "ftp://example.com",
            "m",
            None,
            Duration::from_secs(1),
            10
        )
        .is_err());
        assert!(OpenAiCompatProvider::with_options(
            "http://127.0.0.1:1/v1",
            "m",
            None,
            Duration::ZERO,
            10
        )
        .is_err());
        assert!(OpenAiCompatProvider::with_options(
            "http://127.0.0.1:1/v1",
            "m",
            None,
            Duration::from_secs(1),
            0
        )
        .is_err());
    }
}
