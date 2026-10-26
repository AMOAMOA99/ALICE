//! Динамический квест-движок (addendum §5): автоматическое формирование квестов
//! из диагностических событий, неудачных задач и слабых компетенций. С защитой
//! от бесконечных/бесполезных заданий и с приоритизацией по пользе/срочности/
//! стоимости/риску.

use std::collections::BTreeSet;

use crate::evolution::{Quest, QuestStatus};

/// Категория диагностического события.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DiagnosticKind {
    /// Отказ модуля.
    ModuleFailed,
    /// Задача провалилась.
    TaskFailed,
    /// Деградация ресурсов.
    ResourceDegradation,
    /// Недостаточно развитая компетенция.
    WeakCompetence,
    /// Возможность улучшения (наблюдение).
    Opportunity,
}

/// Диагностическое событие.
#[derive(Debug, Clone)]
pub struct DiagnosticEvent {
    /// Категория события.
    pub kind: DiagnosticKind,
    /// Краткое описание.
    pub message: String,
    /// Срочность 0..1.
    pub urgency: f64,
    /// Шаблон, из которого порождается квест (для дедупликации).
    pub fingerprint: String,
}

impl DiagnosticEvent {
    /// Событие с вычисленным отпечатком для дедупликации квестов.
    pub fn new(kind: DiagnosticKind, message: impl Into<String>, urgency: f64) -> Self {
        let message = message.into();
        let fingerprint = format!("{}:{message}", kind_fingerprint(kind));
        Self {
            kind,
            message,
            urgency,
            fingerprint,
        }
    }
}

fn kind_fingerprint(kind: DiagnosticKind) -> &'static str {
    match kind {
        DiagnosticKind::ModuleFailed => "module_failed",
        DiagnosticKind::TaskFailed => "task_failed",
        DiagnosticKind::ResourceDegradation => "resource_degradation",
        DiagnosticKind::WeakCompetence => "weak_competence",
        DiagnosticKind::Opportunity => "opportunity",
    }
}

/// Квест-движок.
#[derive(Debug, Clone)]
pub struct QuestEngine {
    /// Созданные квесты.
    pub quests: Vec<Quest>,
    /// Уже обработанные отпечатки (защита от дубликатов).
    seen: BTreeSet<String>,
    /// Предел хранимых квестов (защита от бесконечного накопления).
    pub max_quests: usize,
}

impl QuestEngine {
    /// Движок с ограничением на число одновременных квестов.
    pub fn new(max_quests: usize) -> Self {
        Self {
            quests: Vec::new(),
            seen: BTreeSet::new(),
            max_quests,
        }
    }

    /// Предложить квест по диагностическому событию. Возвращает `true`, если
    /// квест создан.
    pub fn ingest(&mut self, event: &DiagnosticEvent) -> bool {
        if self.seen.contains(&event.fingerprint) {
            return false; // уже было
        }
        if self.quests.len() >= self.max_quests {
            return false; // не плодим бесконечно
        }
        let goal = match event.kind {
            DiagnosticKind::ModuleFailed => format!("Восстановить модуль: {}", event.message),
            DiagnosticKind::TaskFailed => format!("Разобраться с провалом: {}", event.message),
            DiagnosticKind::ResourceDegradation => format!("Снизить нагрузку: {}", event.message),
            DiagnosticKind::WeakCompetence => format!("Укрепить компетенцию: {}", event.message),
            DiagnosticKind::Opportunity => format!("Улучшить: {}", event.message),
        };
        let quest = Quest::propose(&event.fingerprint, goal, vec![], vec![], vec![]);
        self.seen.insert(event.fingerprint.clone());
        self.quests.push(quest);
        true
    }

    /// Активных квестов.
    pub fn active_count(&self) -> usize {
        self.quests
            .iter()
            .filter(|q| q.status == QuestStatus::Active)
            .count()
    }

    /// Приоритизация: отсортировать незавершённые по убыванию срочности.
    pub fn prioritized<'a>(&self, events: &'a [DiagnosticEvent]) -> Vec<&'a DiagnosticEvent> {
        let mut items: Vec<&'a DiagnosticEvent> = events
            .iter()
            .filter(|e| !self.seen.contains(&e.fingerprint))
            .collect();
        items.sort_by(|a, b| {
            b.urgency
                .partial_cmp(&a.urgency)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_fingerprint_ignored() {
        let mut engine = QuestEngine::new(5);
        let e = DiagnosticEvent::new(DiagnosticKind::ModuleFailed, "audio", 0.8);
        assert!(engine.ingest(&e));
        assert!(!engine.ingest(&e));
        assert_eq!(engine.quests.len(), 1);
    }

    #[test]
    fn active_limit_prevents_infinite_quests() {
        let mut engine = QuestEngine::new(2);
        for i in 0..10 {
            let e = DiagnosticEvent::new(DiagnosticKind::Opportunity, format!("o{i}"), 0.5);
            engine.ingest(&e);
        }
        assert_eq!(engine.quests.len(), 2);
    }

    #[test]
    fn prioritization_orders_by_urgency() {
        let engine = QuestEngine::new(5);
        let low = DiagnosticEvent::new(DiagnosticKind::Opportunity, "low", 0.2);
        let high = DiagnosticEvent::new(DiagnosticKind::TaskFailed, "high", 0.9);
        let events = [low.clone(), high.clone()];
        let prio = engine.prioritized(&events);
        assert_eq!(prio[0].fingerprint, high.fingerprint);
    }

    #[test]
    fn weak_competence_creates_goal_quest() {
        let mut engine = QuestEngine::new(5);
        let e = DiagnosticEvent::new(DiagnosticKind::WeakCompetence, "reliability", 0.6);
        assert!(engine.ingest(&e));
        assert!(engine.quests[0].goal.contains("компетенцию"));
    }
}
