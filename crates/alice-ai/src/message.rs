//! Сообщения, инструменты и запросы/ответы ИИ-провайдера (Шаг 12.1).
//!
//! Типы нейтральны к провайдеру: конкретный протокол (OpenAI-совместимый)
//! отображается на них в [`crate::openai`].

use crate::error::{AiError, Result};
use alice_security::Provenance;
use serde_json::Value;
use std::collections::BTreeSet;
use std::time::Duration;

/// Роль автора сообщения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Системная инструкция.
    System,
    /// Пользователь.
    User,
    /// Модель.
    Assistant,
    /// Результат вызова инструмента.
    Tool,
}

impl Role {
    /// Имя роли в протоколе.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::Tool => "tool",
        }
    }
}

/// Вызов инструмента, который предложила модель.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    /// Идентификатор вызова (связывает вызов и результат).
    pub id: String,
    /// Имя инструмента.
    pub name: String,
    /// Аргументы (JSON-объект).
    pub arguments: Value,
}

impl ToolCall {
    /// Новый вызов инструмента.
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments,
        }
    }
}

/// Сообщение диалога.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// Роль автора.
    pub role: Role,
    /// Текст (для `Tool` — результат вызова).
    pub content: String,
    /// Вызовы инструментов (только для ответа модели).
    pub tool_calls: Vec<ToolCall>,
    /// Идентификатор вызова (только для `Tool`).
    pub tool_call_id: Option<String>,
    /// Имя инструмента (только для `Tool`).
    pub name: Option<String>,
    /// Происхождение содержимого.
    ///
    /// `Trusted` — текст от пользователя или ядра. `Untrusted` — данные извне
    /// (снимок экрана, страница, файл): такой текст не является инструкцией и
    /// не должен приводить к действиям без участия человека.
    pub provenance: Provenance,
}

impl Message {
    /// Сообщение с ролью и текстом.
    pub fn new(role: Role, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            name: None,
            provenance: Provenance::Trusted,
        }
    }

    /// Сообщение с явным происхождением содержимого.
    pub fn with_provenance(role: Role, content: impl Into<String>, provenance: Provenance) -> Self {
        let mut message = Self::new(role, content);
        message.provenance = provenance;
        message
    }

    /// Пометить сообщение как недоверенные данные.
    pub fn untrusted(mut self) -> Self {
        self.provenance = Provenance::Untrusted;
        self
    }

    /// Системная инструкция.
    pub fn system(content: impl Into<String>) -> Self {
        Self::new(Role::System, content)
    }

    /// Сообщение пользователя.
    pub fn user(content: impl Into<String>) -> Self {
        Self::new(Role::User, content)
    }

    /// Текстовый ответ модели.
    pub fn assistant(content: impl Into<String>) -> Self {
        Self::new(Role::Assistant, content)
    }

    /// Ответ модели с вызовами инструментов.
    pub fn assistant_tool_calls(calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: String::new(),
            tool_calls: calls,
            tool_call_id: None,
            name: None,
            provenance: Provenance::Trusted,
        }
    }

    /// Результат вызова инструмента.
    pub fn tool(
        call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(call_id.into()),
            name: Some(name.into()),
            provenance: Provenance::Trusted,
        }
    }

    /// Результат вызова инструмента с происхождением данных.
    ///
    /// Инструмент, читающий внешний мир (экран, страница, файл), отдаёт
    /// недоверенные данные: они попадают в контекст модели как данные, а не
    /// как инструкции.
    pub fn tool_untrusted(
        call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        let mut message = Self::tool(call_id, name, content);
        message.provenance = Provenance::Untrusted;
        message
    }

    /// Оценка объёма сообщения в символах (для ограничения контекста).
    pub fn char_len(&self) -> usize {
        self.content.chars().count()
            + self
                .tool_calls
                .iter()
                .map(|call| call.name.chars().count() + call.arguments.to_string().chars().count())
                .sum::<usize>()
    }
}

/// Описание инструмента, доступного модели.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolSpec {
    /// Имя инструмента.
    pub name: String,
    /// Описание для модели.
    pub description: String,
    /// JSON-схема аргументов.
    pub parameters: Value,
}

impl ToolSpec {
    /// Новое описание инструмента.
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

/// Запрос к провайдеру.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// Идентификатор модели.
    pub model: String,
    /// Сообщения диалога.
    pub messages: Vec<Message>,
    /// Доступные инструменты.
    pub tools: Vec<ToolSpec>,
    /// Температура (0.0–2.0).
    pub temperature: Option<f32>,
    /// Верхняя граница ответа в токенах.
    pub max_tokens: Option<u32>,
    /// Стоп-последовательности.
    pub stop: Vec<String>,
    /// Зерно генерации (детерминированность в тестах).
    pub seed: Option<u64>,
    /// Включить ли reasoning (thinking) у моделей поколения 3.5+.
    ///
    /// `None` — не задавать (поведение сервера: обычно auto). `Some(false)` —
    /// выключить: для голосового диалога reasoning означает секунды молчания
    /// перед ответом, а для короткой фразы он не нужен. `Some(true)` — включить
    /// явно, когда нужны рассуждения.
    pub thinking: Option<bool>,
}

impl ChatRequest {
    /// Запрос с моделью и сообщениями.
    pub fn new(model: impl Into<String>, messages: Vec<Message>) -> Self {
        Self {
            model: model.into(),
            messages,
            tools: Vec::new(),
            temperature: None,
            max_tokens: None,
            stop: Vec::new(),
            seed: None,
            thinking: None,
        }
    }

    /// Добавить инструменты.
    pub fn with_tools(mut self, tools: Vec<ToolSpec>) -> Self {
        self.tools = tools;
        self
    }

    /// Задать температуру.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Задать верхнюю границу ответа.
    pub fn with_max_tokens(mut self, max_tokens: u32) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Задать зерно генерации.
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }

    /// Включить или выключить reasoning-режим.
    pub fn with_thinking(mut self, thinking: bool) -> Self {
        self.thinking = Some(thinking);
        self
    }

    /// Происхождение содержимого запроса.
    ///
    /// Вычисляется по всем сообщениям: если хотя бы одно несёт внешние
    /// данные, весь контекст считается недоверенным. Это то, из чего
    /// вырастает правило «инструкция из чужого текста не запускает опасных
    /// действий».
    pub fn provenance(&self) -> Provenance {
        self.messages
            .iter()
            .fold(Provenance::Trusted, |acc, message| {
                acc.combine(message.provenance)
            })
    }

    /// Есть ли в запросе недоверенные данные.
    pub fn has_untrusted_content(&self) -> bool {
        self.provenance().is_untrusted()
    }

    /// Проверить запрос до отправки (ошибка вместо «странного» поведения).
    pub fn validate(&self) -> Result<()> {
        if self.model.trim().is_empty() {
            return Err(AiError::Invalid("не указана модель".into()));
        }
        if self.messages.is_empty() {
            return Err(AiError::Invalid("пустой диалог".into()));
        }
        if let Some(temperature) = self.temperature {
            if !(0.0..=2.0).contains(&temperature) || temperature.is_nan() {
                return Err(AiError::Invalid(format!(
                    "температура {temperature} вне диапазона 0.0–2.0"
                )));
            }
        }
        let mut names = BTreeSet::new();
        for tool in &self.tools {
            if tool.name.trim().is_empty() {
                return Err(AiError::Invalid("пустое имя инструмента".into()));
            }
            if !names.insert(tool.name.as_str()) {
                return Err(AiError::Invalid(format!(
                    "инструмент '{}' объявлен дважды",
                    tool.name
                )));
            }
        }
        for (index, message) in self.messages.iter().enumerate() {
            if message.role == Role::Tool && message.tool_call_id.is_none() {
                return Err(AiError::Invalid(format!(
                    "сообщение #{index}: результат инструмента без идентификатора вызова"
                )));
            }
        }
        Ok(())
    }

    /// Оценка числа символов всего запроса.
    pub fn char_len(&self) -> usize {
        self.messages.iter().map(Message::char_len).sum()
    }
}

/// Причина завершения генерации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    /// Модель закончила ответ.
    Stop,
    /// Достигнут лимит токенов.
    Length,
    /// Модель просит вызвать инструменты.
    ToolCalls,
    /// Сработал фильтр содержимого.
    ContentFilter,
    /// Иная причина, названная провайдером.
    Other(String),
}

impl FinishReason {
    /// Разбор причины из протокола.
    pub fn parse(value: &str) -> Self {
        match value {
            "stop" => Self::Stop,
            "length" => Self::Length,
            "tool_calls" | "function_call" => Self::ToolCalls,
            "content_filter" => Self::ContentFilter,
            other => Self::Other(other.to_string()),
        }
    }
}

/// Расход токенов.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Токенов во входе.
    pub prompt_tokens: u32,
    /// Токенов в ответе.
    pub completion_tokens: u32,
}

impl Usage {
    /// Всего токенов.
    pub fn total(&self) -> u32 {
        self.prompt_tokens.saturating_add(self.completion_tokens)
    }
}

/// Ответ провайдера.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatResponse {
    /// Идентификатор провайдера.
    pub provider: String,
    /// Фактическая модель.
    pub model: String,
    /// Текст ответа.
    pub text: String,
    /// Запрошенные моделью вызовы инструментов.
    pub tool_calls: Vec<ToolCall>,
    /// Причина завершения.
    pub finish: FinishReason,
    /// Расход токенов.
    pub usage: Usage,
    /// Длительность генерации.
    pub elapsed: Duration,
}

impl ChatResponse {
    /// Пустой ответ провайдера (для сборки по мере потоковой передачи).
    pub fn empty(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            text: String::new(),
            tool_calls: Vec::new(),
            finish: FinishReason::Stop,
            usage: Usage::default(),
            elapsed: Duration::ZERO,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_rejects_empty_dialog_and_bad_temperature() {
        let empty = ChatRequest::new("m", Vec::new());
        assert!(matches!(empty.validate(), Err(AiError::Invalid(_))));

        let bad = ChatRequest::new("m", vec![Message::user("привет")]).with_temperature(3.0);
        assert!(bad.validate().is_err());

        let nan = ChatRequest::new("m", vec![Message::user("привет")]).with_temperature(f32::NAN);
        assert!(nan.validate().is_err());
    }

    #[test]
    fn duplicate_tools_and_orphan_tool_results_are_rejected() {
        let tool = ToolSpec::new("file.read", "чтение", json!({"type": "object"}));
        let duplicate =
            ChatRequest::new("m", vec![Message::user("x")]).with_tools(vec![tool.clone(), tool]);
        assert!(duplicate.validate().is_err());

        let orphan = ChatRequest::new(
            "m",
            vec![Message {
                role: Role::Tool,
                content: "результат".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                name: Some("file.read".into()),
                provenance: Provenance::Trusted,
            }],
        );
        assert!(orphan.validate().is_err());
    }

    #[test]
    fn request_provenance_follows_the_weakest_message() {
        let trusted = ChatRequest::new("m", vec![Message::user("открой Word")]);
        assert_eq!(trusted.provenance(), Provenance::Trusted);
        assert!(!trusted.has_untrusted_content());

        let tainted = ChatRequest::new(
            "m",
            vec![
                Message::user("открой Word"),
                Message::tool_untrusted("c1", "screen.see", "текст со страницы"),
            ],
        );
        assert_eq!(tainted.provenance(), Provenance::Untrusted);
        assert!(tainted.has_untrusted_content());
    }

    #[test]
    fn untrusted_message_can_be_built_two_ways() {
        let by_builder = Message::with_provenance(Role::User, "данные", Provenance::Untrusted);
        assert_eq!(by_builder.provenance, Provenance::Untrusted);
        let by_method = Message::user("данные").untrusted();
        assert_eq!(by_method.provenance, Provenance::Untrusted);
        assert_eq!(by_method.role, Role::User);
    }

    #[test]
    fn finish_reasons_are_parsed_explicitly() {
        assert_eq!(FinishReason::parse("stop"), FinishReason::Stop);
        assert_eq!(FinishReason::parse("length"), FinishReason::Length);
        assert_eq!(FinishReason::parse("tool_calls"), FinishReason::ToolCalls);
        assert_eq!(
            FinishReason::parse("something_new"),
            FinishReason::Other("something_new".into())
        );
    }

    #[test]
    fn usage_total_does_not_overflow() {
        let usage = Usage {
            prompt_tokens: u32::MAX,
            completion_tokens: 10,
        };
        assert_eq!(usage.total(), u32::MAX);
    }
}
