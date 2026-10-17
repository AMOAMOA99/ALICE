//! Краткосрочная память (Шаг 8.2 спеки).
//!
//! Контекст диалога и активной задачи с жёсткими ограничениями: число
//! реплик и объём символов. При превышении лимитов вытесняются самые
//! старые реплики. Для передачи модели выбирается релевантная часть:
//! пересечение по словам с текущим запросом плюс свежесть.

use std::collections::VecDeque;

use crate::db::now_millis;

/// Роль участника диалога.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnRole {
    /// Пользователь.
    User,
    /// Элис.
    Alice,
    /// Системное сообщение (служебное).
    System,
}

impl TurnRole {
    /// Короткое имя роли.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Alice => "alice",
            Self::System => "system",
        }
    }
}

/// Реплика диалога.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    /// Роль.
    pub role: TurnRole,
    /// Текст.
    pub text: String,
    /// Время (мс Unix).
    pub at_ms: i64,
    /// Задача, к которой относится реплика.
    pub task_id: Option<String>,
}

impl Turn {
    /// Объём реплики в символах.
    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }
}

/// Ограниченная краткосрочная память.
#[derive(Debug, Clone)]
pub struct ShortTermMemory {
    max_turns: usize,
    max_chars: usize,
    turns: VecDeque<Turn>,
    active_task: Option<String>,
}

/// Лимит реплик по умолчанию.
pub const DEFAULT_MAX_TURNS: usize = 24;
/// Лимит символов по умолчанию (примерно 4 КБ текста).
pub const DEFAULT_MAX_CHARS: usize = 4096;

impl Default for ShortTermMemory {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_TURNS, DEFAULT_MAX_CHARS)
    }
}

impl ShortTermMemory {
    /// Создать память с ограничениями. Нулевые лимиты поднимаются до 1.
    pub fn new(max_turns: usize, max_chars: usize) -> Self {
        Self {
            max_turns: max_turns.max(1),
            max_chars: max_chars.max(1),
            turns: VecDeque::new(),
            active_task: None,
        }
    }

    /// Текущий лимит реплик.
    pub fn max_turns(&self) -> usize {
        self.max_turns
    }

    /// Текущий лимит символов.
    pub fn max_chars(&self) -> usize {
        self.max_chars
    }

    /// Число реплик.
    pub fn len(&self) -> usize {
        self.turns.len()
    }

    /// Пуста ли память.
    pub fn is_empty(&self) -> bool {
        self.turns.is_empty()
    }

    /// Суммарный объём символов.
    pub fn char_count(&self) -> usize {
        self.turns.iter().map(Turn::len_chars).sum()
    }

    /// Все реплики (от старых к новым).
    pub fn turns(&self) -> impl Iterator<Item = &Turn> {
        self.turns.iter()
    }

    /// Активная задача (если есть).
    pub fn active_task(&self) -> Option<&str> {
        self.active_task.as_deref()
    }

    /// Установить активную задачу.
    pub fn set_active_task(&mut self, task_id: Option<&str>) {
        self.active_task = task_id.map(str::to_string);
    }

    /// Добавить реплику, вытесняя старые при превышении лимитов.
    pub fn push(&mut self, role: TurnRole, text: impl Into<String>, task_id: Option<&str>) -> Turn {
        let turn = Turn {
            role,
            text: text.into(),
            at_ms: now_millis(),
            task_id: task_id.map(str::to_string),
        };
        self.turns.push_back(turn.clone());
        self.evict();
        turn
    }

    /// Вытеснить старые реплики до соблюдения лимитов, но всегда
    /// оставить хотя бы последнюю.
    fn evict(&mut self) {
        while self.turns.len() > self.max_turns
            || (self.char_count() > self.max_chars && self.turns.len() > 1)
        {
            self.turns.pop_front();
        }
    }

    /// Очистить память.
    pub fn clear(&mut self) {
        self.turns.clear();
        self.active_task = None;
    }

    /// Полное представление контекста (не длиннее лимита символов).
    pub fn render(&self) -> String {
        self.turns
            .iter()
            .map(|t| format!("{}: {}", t.role.as_str(), t.text))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Объём реплики с учётом служебного префикса при выводе.
    fn turn_cost(turn: &Turn) -> usize {
        turn.role.as_str().chars().count() + 2 + turn.len_chars() + 1
    }

    /// Реплики, релевантные запросу: пересечение слов с запросом плюс
    /// свежесть. Последняя реплика включается всегда. Результат
    /// детерминирован и ограничен `budget_chars` (с учётом префиксов).
    pub fn relevant(&self, query: &str, budget_chars: usize) -> Vec<Turn> {
        let query_words = tokenize(query);
        let total = self.turns.len();
        let mut scored: Vec<(usize, usize, f64, &Turn)> = self
            .turns
            .iter()
            .enumerate()
            .map(|(idx, turn)| {
                let words = tokenize(&turn.text);
                let overlap = words.iter().filter(|w| query_words.contains(*w)).count() as f64;
                // Свежесть: линейно от 0 (самая старая) до 1 (последняя).
                let recency = if total <= 1 {
                    1.0
                } else {
                    idx as f64 / (total - 1) as f64
                };
                (idx, overlap as usize, overlap * 2.0 + recency, turn)
            })
            .collect();

        // Детерминированный порядок: по убыванию оценки, затем по свежести.
        scored.sort_by(|a, b| {
            b.2.partial_cmp(&a.2)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.0.cmp(&a.0))
        });

        let mut chosen: Vec<(usize, &Turn)> = Vec::new();
        let mut used = 0usize;
        // Последняя реплика обязательна (даже если превышает бюджет).
        if let Some(last) = self.turns.back() {
            let last_idx = total - 1;
            used += Self::turn_cost(last);
            chosen.push((last_idx, last));
        }
        for (idx, _overlap, _score, turn) in scored {
            if idx == total - 1 {
                continue;
            }
            let cost = Self::turn_cost(turn);
            if used + cost > budget_chars {
                continue;
            }
            used += cost;
            chosen.push((idx, turn));
        }
        chosen.sort_by_key(|(idx, _)| *idx);
        chosen.into_iter().map(|(_, t)| t.clone()).collect()
    }

    /// Готовый блок контекста для запроса, не длиннее `budget_chars`
    /// (плюс активная задача, если задана). Если бюджет меньше объёма
    /// последней реплики, она всё равно включается — контекст без
    /// последней реплики бесполезен.
    pub fn context_for(&self, query: &str, budget_chars: usize) -> String {
        let mut out = String::new();
        let mut prefix_chars = 0usize;
        if let Some(task) = &self.active_task {
            let line = format!("[активная задача: {task}]\n");
            prefix_chars = line.chars().count();
            out.push_str(&line);
        }
        let budget = budget_chars.saturating_sub(prefix_chars);
        let relevant = self.relevant(query, budget);
        for turn in relevant {
            out.push_str(turn.role.as_str());
            out.push_str(": ");
            out.push_str(&turn.text);
            out.push('\n');
        }
        out.trim_end().to_string()
    }
}

/// Разбить текст на слова (строчные, буквы/цифры).
fn tokenize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn eviction_respects_turn_limit() {
        let mut mem = ShortTermMemory::new(3, 1000);
        for i in 0..10 {
            mem.push(TurnRole::User, format!("реплика {i}"), None);
        }
        assert_eq!(mem.len(), 3);
        let texts: Vec<String> = mem.turns().map(|t| t.text.clone()).collect();
        assert_eq!(texts, vec!["реплика 7", "реплика 8", "реплика 9"]);
    }

    #[test]
    fn eviction_respects_char_limit_but_keeps_last() {
        let mut mem = ShortTermMemory::new(100, 20);
        mem.push(TurnRole::User, "aaaaaaaaaa", None); // 10
        mem.push(TurnRole::User, "bbbbbbbbbb", None); // 10 -> 20, ок
        mem.push(TurnRole::User, "cccccccccc", None); // 30 -> вытесняем первый
        assert_eq!(mem.len(), 2);
        assert!(mem.char_count() <= 20);

        // Огромная последняя реплика не вытесняется полностью.
        mem.push(TurnRole::User, "d".repeat(100), None);
        assert_eq!(mem.len(), 1);
        assert!(mem.char_count() > 20);
    }

    #[test]
    fn relevant_prefers_query_overlap_and_always_includes_last() {
        let mut mem = ShortTermMemory::new(50, 4096);
        mem.push(TurnRole::User, "открой браузер", None);
        mem.push(TurnRole::Alice, "открываю firefox", None);
        mem.push(TurnRole::User, "какая погода", None);
        mem.push(TurnRole::Alice, "погода ясная", None);
        mem.push(TurnRole::User, "спасибо", None);

        let picked = mem.relevant("браузер firefox", 200);
        let texts: Vec<&str> = picked.iter().map(|t| t.text.as_str()).collect();
        assert!(texts.contains(&"открой браузер"), "пересечение по словам");
        assert!(texts.contains(&"спасибо"), "последняя реплика обязательна");
        // «какая погода» не пересекается и должна быть отброшена при малом бюджете.
        let tight = mem.relevant("браузер firefox", 40);
        let tight_texts: Vec<&str> = tight.iter().map(|t| t.text.as_str()).collect();
        assert!(tight_texts.contains(&"спасибо"));
        assert!(!tight_texts.contains(&"какая погода"));
    }

    #[test]
    fn context_includes_active_task_and_budget() {
        let mut mem = ShortTermMemory::new(10, 4096);
        mem.set_active_task(Some("task-42"));
        mem.push(TurnRole::User, "продолжай", Some("task-42"));
        let ctx = mem.context_for("продолжай", 100);
        assert!(ctx.contains("активная задача: task-42"));
        assert!(ctx.contains("user: продолжай"));
        assert!(ctx.chars().count() <= 100);
    }
}
