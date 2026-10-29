//! Явный отзыв человека на ответ.
//!
//! Отзыв — единственный источник достоверности [`crate::skill::Trust::Fact`]:
//! модель не может подтвердить саму себя, а повтор наблюдения не делает
//! поведение правильным. Поэтому «так» и «не так» — не оценка настроения, а
//! данные с наивысшим доверием: человек видел результат и сказал, верен ли он.
//!
//! Здесь только словарь и правило годности. Запись — в `ixi-memory`, показ —
//! в журнале.

use serde::Serialize;

/// Оценка ответа человеком.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    /// Ответ верный.
    Up,
    /// Ответ неверный.
    Down,
}

impl Verdict {
    /// Имя для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }

    /// Разбор сохранённого значения.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            _ => None,
        }
    }

    /// Годится ли отзыв как положительный пример.
    ///
    /// «Не так» — тоже данные, но другие: оно говорит, чего делать не надо,
    /// и не говорит, как надо. Считать его подтверждением значило бы
    /// выучить ошибку как правило.
    pub fn confirms(self) -> bool {
        matches!(self, Self::Up)
    }
}

/// Сохранённый отзыв: одна оценка на цепочку запроса.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Feedback {
    /// Цепочка журнала, к которой относится оценка.
    pub chain_id: String,
    /// Оценка.
    pub verdict: Verdict,
    /// Пояснение человека (может быть пустым).
    pub comment: String,
    /// Когда поставили, мс с эпохи.
    pub at_ms: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_up_verdict_confirms() {
        // Отказ не подтверждает ничего: иначе «не так» стало бы примером
        // «как надо», и обучение закрепило бы ошибку.
        assert!(Verdict::Up.confirms());
        assert!(!Verdict::Down.confirms());
    }

    #[test]
    fn a_verdict_round_trips_through_its_name() {
        for verdict in [Verdict::Up, Verdict::Down] {
            assert_eq!(Verdict::parse(verdict.as_str()), Some(verdict));
        }
        // Неизвестное значение — не «пусто»: разбор обязан сказать «нет».
        assert_eq!(Verdict::parse("может быть"), None);
        assert_eq!(Verdict::parse(""), None);
    }
}
