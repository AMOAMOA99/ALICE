//! Ограничение контекста (Шаг 12.1).
//!
//! Оценка токенов без токенизатора модели: настраиваемое отношение «символов
//! на токен», измеренное на живом сервере (см. [`CHARS_PER_TOKEN`]). Оценка
//! держится с запасом в сторону переполнения, но не выдумывает его там, где
//! места хватает. Правила сжатия:
//!
//! 1. Системные сообщения не выбрасываются никогда (это инструкции и
//!    разрешения). Если они сами не помещаются — [`AiError::ContextOverflow`].
//! 2. Сохраняются самые свежие сообщения; старые отбрасываются с подсчётом.
//! 3. Длинное сообщение обрезается с явной пометкой, а не молча.
//! 4. Результат инструмента без своего вызова не остаётся (иначе протокол
//!    ломается): осиротевшие результаты отбрасываются.

use crate::error::{AiError, Result};
use crate::message::{Message, Role};

/// Бюджет контекста.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextBudget {
    /// Полное окно модели в токенах.
    pub window: usize,
    /// Сколько токенов зарезервировано под ответ.
    pub reserve_for_reply: usize,
    /// Сколько символов в среднем приходится на токен.
    pub chars_per_token: f32,
}

/// Сколько символов в среднем приходится на один токен у наших моделей.
///
/// Число измерено, а не выбрано на глаз: `/tokenize` живого сервера
/// (Qwen3.5-9B, 2026-11-01) дал системному промпту 1874 символа = 507
/// токенов (3,70 симв/ток), схемам инструментов 6984 символа = 1977 токенов
/// (3,53). Прежняя оценка 0,8 (1,25 токена на символ) завышала цену запроса
/// в 4,6 раза: девятимиллиардная модель с окном 8192 отказывалась начинать
/// разговор, «требуя» 4423 токена на промпт, который занимает 507.
/// Берём 2,5 — запас 35 % на кириллицу, длинные URL и JSON в результатах
/// инструментов, где символов на токен меньше.
pub const CHARS_PER_TOKEN: f32 = 2.5;

impl ContextBudget {
    /// Бюджет по умолчанию для локальной модели с окном 4096.
    pub fn local_default() -> Self {
        Self {
            window: 4096,
            reserve_for_reply: 512,
            chars_per_token: CHARS_PER_TOKEN,
        }
    }

    /// Новый бюджет с проверкой значений.
    pub fn new(window: usize, reserve_for_reply: usize, chars_per_token: f32) -> Result<Self> {
        if window == 0 {
            return Err(AiError::Invalid(
                "окно контекста не может быть нулевым".into(),
            ));
        }
        if reserve_for_reply >= window {
            return Err(AiError::Invalid(
                "резерв под ответ должен быть меньше окна контекста".into(),
            ));
        }
        if !(chars_per_token.is_finite()) || chars_per_token <= 0.5 {
            return Err(AiError::Invalid(
                "символов на токен должно быть конечное число больше 0.5".into(),
            ));
        }
        Ok(Self {
            window,
            reserve_for_reply,
            chars_per_token,
        })
    }

    /// Сколько токенов доступно под сообщения.
    pub fn available(&self) -> usize {
        self.window.saturating_sub(self.reserve_for_reply)
    }

    /// Оценка токенов для текста.
    pub fn estimate(&self, chars: usize) -> usize {
        let per_token = self.chars_per_token as f64;
        ((chars as f64) / per_token).ceil() as usize + 4
    }

    /// Сколько символов помещается в заданное число токенов.
    pub fn chars_for(&self, tokens: usize) -> usize {
        ((tokens.saturating_sub(4)) as f64 * self.chars_per_token as f64) as usize
    }
}

/// Результат сжатия диалога.
#[derive(Debug, Clone, PartialEq)]
pub struct Fitted {
    /// Сообщения, которые пойдут провайдеру.
    pub messages: Vec<Message>,
    /// Сколько сообщений отброшено.
    pub dropped: usize,
    /// Сколько сообщений обрезано.
    pub truncated: usize,
    /// Оценка токенов после сжатия.
    pub estimated_tokens: usize,
    /// Был ли диалог изменён.
    pub changed: bool,
}

impl Fitted {
    /// Пометка об обрезке, добавляемая в текст.
    pub const TRUNCATION_MARKER: &'static str = "\n\n[…сообщение обрезано по лимиту контекста]";
}

/// Вписать диалог в бюджет контекста.
pub fn fit(messages: &[Message], budget: &ContextBudget) -> Result<Fitted> {
    // Системные сообщения сохраняются в исходном порядке.
    let (system, dialogue): (Vec<Message>, Vec<Message>) = messages
        .iter()
        .cloned()
        .partition(|message| message.role == Role::System);

    let mut used = system
        .iter()
        .map(|message| budget.estimate(message.char_len()))
        .sum::<usize>();

    if used > budget.available() {
        return Err(AiError::ContextOverflow {
            limit: budget.available(),
            estimated: used,
        });
    }

    // Идём с конца: свежие сообщения важнее.
    let mut kept_reversed: Vec<Message> = Vec::new();
    let mut dropped = 0usize;
    let mut truncated = 0usize;

    let mut index = dialogue.len();
    while index > 0 {
        index -= 1;
        let message = &dialogue[index];
        let cost = budget.estimate(message.char_len());
        if used + cost <= budget.available() {
            used += cost;
            kept_reversed.push(message.clone());
            continue;
        }

        // Первое (самое старое из сохраняемых) сообщение можно обрезать,
        // если в бюджете есть место хотя бы на часть текста.
        let remaining = budget.available().saturating_sub(used);
        if kept_reversed.is_empty() && remaining > 8 {
            let allowed = budget.chars_for(remaining);
            if allowed > 16 {
                let mut trimmed = message.clone();
                trimmed.content = truncate_text(&message.content, allowed);
                trimmed.tool_calls.clear();
                kept_reversed.push(trimmed);
                truncated += 1;
                // Всё, что старше обрезанного, уже не помещается.
                dropped += index;
            } else {
                dropped += index + 1;
            }
            break;
        }

        dropped += 1;
    }

    kept_reversed.reverse();

    // Осиротевшие результаты инструментов отбрасываем: их вызов уже потерян.
    while kept_reversed
        .first()
        .is_some_and(|message| message.role == Role::Tool)
    {
        kept_reversed.remove(0);
        dropped += 1;
    }

    let mut result = system;
    result.extend(kept_reversed);

    // Реплика пользователя обязательна: запрос без неё бессмыслен, а шаблон
    // чата Qwen3.5 падает с «No user query found in messages». Живой прогон
    // 2026-11-01: длинная выдача поиска вытеснила всю переписку, осиротевший
    // результат инструмента отбросился, и на сервер ушёл голый системный
    // промпт — HTTP 500 вместо ответа. Поэтому свежая реплика пользователя
    // сохраняется всегда, пусть и обрезанной.
    if !result.iter().any(|message| message.role == Role::User) {
        let newest = dialogue
            .iter()
            .rev()
            .find(|message| message.role == Role::User);
        let Some(user) = newest else {
            return Err(AiError::ContextOverflow {
                limit: budget.available(),
                estimated: budget.available() + 1,
            });
        };
        let spent = result
            .iter()
            .map(|message| budget.estimate(message.char_len()))
            .sum::<usize>();
        let remaining = budget.available().saturating_sub(spent);
        let allowed = budget.chars_for(remaining);
        if allowed <= 16 {
            return Err(AiError::ContextOverflow {
                limit: budget.available(),
                estimated: spent + budget.estimate(user.char_len()),
            });
        }
        let mut kept = user.clone();
        kept.content = truncate_text(&user.content, allowed);
        kept.tool_calls.clear();
        result.push(kept);
        truncated += 1;
    }

    let estimated_tokens = result
        .iter()
        .map(|message| budget.estimate(message.char_len()))
        .sum::<usize>();

    Ok(Fitted {
        changed: dropped > 0 || truncated > 0,
        messages: result,
        dropped,
        truncated,
        estimated_tokens,
    })
}

fn truncate_text(text: &str, max_chars: usize) -> String {
    let mut result: String = text.chars().take(max_chars).collect();
    result.push_str(Fitted::TRUNCATION_MARKER);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Message;

    fn budget() -> ContextBudget {
        ContextBudget::new(100, 20, 2.5).expect("бюджет")
    }

    #[test]
    fn system_messages_are_never_dropped() {
        let messages = vec![
            Message::system("правила безопасности"),
            Message::user("старое сообщение ".repeat(40)),
            Message::user("свежее"),
        ];
        let fitted = fit(&messages, &budget()).expect("сжатие");
        assert_eq!(fitted.messages[0].role, Role::System);
        assert!(fitted.messages[0].content.contains("безопасности"));
        assert!(fitted.messages.iter().any(|m| m.content.contains("свежее")));
        assert!(fitted.dropped >= 1 || fitted.truncated >= 1);
    }

    #[test]
    fn oversized_system_prompt_is_context_overflow() {
        let messages = vec![Message::system("очень длинная инструкция ".repeat(100))];
        assert!(matches!(
            fit(&messages, &budget()),
            Err(AiError::ContextOverflow { .. })
        ));
    }

    #[test]
    fn newest_messages_survive_trimming() {
        let messages = vec![
            Message::user("1".repeat(200)),
            Message::user("2".repeat(200)),
            Message::user("3".repeat(200)),
            Message::user("последний вопрос"),
        ];
        let fitted = fit(&messages, &budget()).expect("сжатие");
        assert!(fitted
            .messages
            .last()
            .expect("есть")
            .content
            .contains("последний"));
        assert!(fitted.dropped > 0);
    }

    #[test]
    fn orphan_tool_result_is_not_kept() {
        let messages = vec![
            Message::user("x".repeat(200)),
            Message::assistant_tool_calls(vec![crate::message::ToolCall::new(
                "call-1",
                "file.read",
                serde_json::json!({}),
            )]),
            Message::tool("call-1", "file.read", "результат ".repeat(30)),
            Message::user("продолжай"),
        ];
        let fitted = fit(&messages, &budget()).expect("сжатие");
        assert_ne!(
            fitted.messages.first().map(|m| m.role),
            Some(Role::Tool),
            "результат инструмента без вызова не должен оставаться первым"
        );
    }

    /// Живой прогон 2026-11-01: длинная выдача поиска вытеснила всю переписку,
    /// остался голый системный промпт, и шаблон Qwen3.5 ответил HTTP 500
    /// «No user query found in messages». Реплика пользователя обязана выжить.
    #[test]
    fn user_message_survives_when_tool_output_does_not_fit() {
        let messages = vec![
            Message::system("правила"),
            Message::user("какая погода в Москве"),
            Message::assistant_tool_calls(vec![crate::message::ToolCall::new(
                "call-1",
                "web.search",
                serde_json::json!({}),
            )]),
            Message::tool("call-1", "web.search", "выдача ".repeat(200)),
        ];
        let fitted = fit(&messages, &budget()).expect("сжатие");
        assert!(
            fitted
                .messages
                .iter()
                .any(|message| message.role == Role::User),
            "без реплики пользователя запрос невалиден: {:?}",
            fitted.messages
        );
    }

    #[test]
    fn unchanged_dialog_is_reported_as_unchanged() {
        let messages = vec![Message::system("кратко"), Message::user("привет")];
        let fitted = fit(&messages, &budget()).expect("сжатие");
        assert!(!fitted.changed);
        assert_eq!(fitted.dropped, 0);
        assert_eq!(fitted.truncated, 0);
    }

    #[test]
    fn budget_rejects_nonsense_values() {
        assert!(ContextBudget::new(0, 1, 2.5).is_err());
        assert!(ContextBudget::new(100, 100, 2.5).is_err());
        assert!(ContextBudget::new(100, 10, f32::NAN).is_err());
        assert!(ContextBudget::new(100, 10, 0.1).is_err());
        assert_eq!(
            ContextBudget::new(100, 10, 2.5).expect("ок").available(),
            90
        );
    }
}
