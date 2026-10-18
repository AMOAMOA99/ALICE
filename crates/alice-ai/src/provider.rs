//! Контракт ИИ-провайдера (Шаг 12.1).
//!
//! Один интерфейс для локальных и удалённых моделей. Провайдер обязан честно
//! сообщать о доступности и возможностях, укладываться в верхнюю границу
//! времени, уважать отмену и не выдумывать возможности, которых нет.

use crate::error::Result;
use crate::message::{ChatRequest, ChatResponse};
use alice_core::cancel::CancelScope;
use std::time::Duration;

/// Что умеет провайдер.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderCapabilities {
    /// Потоковая передача токенов.
    pub streaming: bool,
    /// Вызов инструментов.
    pub tool_calls: bool,
    /// Понимание изображений.
    pub vision: bool,
    /// Полное окно контекста в токенах.
    pub max_context: usize,
}

impl ProviderCapabilities {
    /// Возможности текстовой модели без инструментов и зрения.
    pub fn text_only(max_context: usize) -> Self {
        Self {
            streaming: true,
            tool_calls: false,
            vision: false,
            max_context,
        }
    }
}

/// Доступность провайдера.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// Провайдер готов; замерена задержка проверки.
    Ready {
        /// Сколько заняла проверка.
        latency: Duration,
    },
    /// Провайдера сейчас нет, с причиной.
    Unavailable {
        /// Почему именно.
        reason: String,
    },
}

impl Availability {
    /// Готов ли провайдер.
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    /// Причина недоступности (если есть).
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Ready { .. } => None,
            Self::Unavailable { reason } => Some(reason),
        }
    }

    /// Задержка успешной проверки (если готов).
    pub fn ready_latency(&self) -> Option<Duration> {
        match self {
            Self::Ready { latency } => Some(*latency),
            Self::Unavailable { .. } => None,
        }
    }
}

/// ИИ-провайдер.
pub trait AiProvider: Send + Sync {
    /// Стабильный идентификатор (для журнала и выбора резерва).
    fn id(&self) -> &str;

    /// Возможности провайдера.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Проверка доступности с верхней границей времени.
    fn probe(&self) -> Result<Availability>;

    /// Сгенерировать ответ.
    fn generate(&self, request: &ChatRequest, cancel: &CancelScope) -> Result<ChatResponse>;

    /// Сгенерировать ответ с потоковой передачей фрагментов.
    ///
    /// Реализация по умолчанию не притворяется потоковой: она получает ответ
    /// целиком и отдаёт его одним фрагментом. Провайдеры, умеющие SSE,
    /// переопределяют метод.
    fn generate_stream(
        &self,
        request: &ChatRequest,
        cancel: &CancelScope,
        on_delta: &mut dyn FnMut(&str),
    ) -> Result<ChatResponse> {
        let response = self.generate(request, cancel)?;
        if !response.text.is_empty() {
            on_delta(&response.text);
        }
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn availability_never_pretends_to_be_ready() {
        let unavailable = Availability::Unavailable {
            reason: "нет модели".into(),
        };
        assert!(!unavailable.is_ready());
        assert_eq!(unavailable.reason(), Some("нет модели"));

        let ready = Availability::Ready {
            latency: Duration::from_millis(3),
        };
        assert!(ready.is_ready());
        assert_eq!(ready.reason(), None);
    }

    #[test]
    fn text_only_capabilities_do_not_claim_tools_or_vision() {
        let capabilities = ProviderCapabilities::text_only(4096);
        assert!(!capabilities.tool_calls);
        assert!(!capabilities.vision);
        assert_eq!(capabilities.max_context, 4096);
    }
}
