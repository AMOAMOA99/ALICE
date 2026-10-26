//! Эволюционный слой: профиль развития, граф навыков, квесты и допуск
//! (Trust & Autonomy). Это расширение модуля `learning` (`Skill`, `Experiment`,
//! `QualityRecord`), а не вторая параллельная система: навыки и эксперименты
//! живут в `learning`, а здесь — их граф, оценки и политика допуска.
//!
//! Принципы (addendum «Evolution Engine», §3–5, 13):
//! - показатели считаются по наблюдаемым данным, а не назначаются произвольно;
//! - новый навык не считается освоенным без проверки и критериев;
//! - игровой уровень не даёт системных привилегий: допуск — через
//!   `PermissionRequest`/`PermissionPolicy` существующего контура.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{SystemTime, UNIX_EPOCH};

/// Направление компетентности.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Dimension {
    /// Продвижение по курсу: сколько этапов пройдено.
    Progress,
    /// Компетентность: качество выполнения освоенного.
    Competence,
    /// Надёжность: доля успехов без повторных попыток.
    Reliability,
    /// Перенос: применение навыка в новой ситуации.
    Transfer,
    /// Планирование: качество декомпозиции цели.
    Planning,
    /// Устойчивость: поведение при сбоях и помехах.
    Resilience,
    /// Восстановление: возврат к работе после сбоя.
    Recovery,
    /// Эффективность: время и число шагов на задачу.
    Efficiency,
    /// Память: удержание контекста между сессиями.
    Memory,
    /// Автономность: доля шагов без подсказки.
    Autonomy,
}

impl Dimension {
    /// Строка для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Progress => "progress",
            Self::Competence => "competence",
            Self::Reliability => "reliability",
            Self::Transfer => "transfer",
            Self::Planning => "planning",
            Self::Resilience => "resilience",
            Self::Recovery => "recovery",
            Self::Efficiency => "efficiency",
            Self::Memory => "memory",
            Self::Autonomy => "autonomy",
        }
    }
}

/// Одна проверка показателя.
#[derive(Debug, Clone)]
pub struct DimensionSample {
    /// Значение (0..=1).
    pub value: f64,
    /// Чем считается (тест, проверка, наблюдение).
    pub method: String,
    /// Число испытаний, по которым считается.
    pub trials: u64,
    /// Уровень неопределённости (0..=1), выше — менее надёжно.
    pub uncertainty: f64,
    /// Дата (Unix-секунды).
    pub at: u64,
}

/// Профиль развития: история по каждому измерению.
#[derive(Debug, Clone, Default)]
pub struct EvolutionProfile {
    /// dimension -> история проверок (последняя — актуальная).
    pub dimensions: BTreeMap<Dimension, Vec<DimensionSample>>,
}

impl EvolutionProfile {
    /// Записать проверку показателя.
    pub fn record(&mut self, dimension: Dimension, sample: DimensionSample) {
        let history = self.dimensions.entry(dimension).or_default();
        history.push(sample);
    }

    /// Актуальное значение направления (последняя проверка), если есть.
    pub fn value(&self, dimension: Dimension) -> Option<f64> {
        self.dimensions
            .get(&dimension)
            .and_then(|h| h.last())
            .map(|s| s.value)
    }

    /// Число испытаний по направлению.
    pub fn trials(&self, dimension: Dimension) -> u64 {
        self.dimensions
            .get(&dimension)
            .map(|h| h.iter().map(|s| s.trials).sum())
            .unwrap_or(0)
    }

    /// Взвешенное «по всем направлениям» среднее (актуальные значения).
    pub fn overall(&self) -> f64 {
        if self.dimensions.is_empty() {
            return 0.0;
        }
        let sum: f64 = self
            .dimensions
            .values()
            .filter_map(|h| h.last().map(|s| s.value))
            .sum();
        sum / self.dimensions.len() as f64
    }
}

/// Уровень мастерства навыка — производный от числа успешных испытаний.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mastery {
    /// Навык ещё не встречался.
    Unseen,
    /// Начальный уровень: единичные успехи.
    Novice,
    /// Есть практика, но результат нестабилен.
    Practiced,
    /// Устойчивый результат при достаточном числе испытаний.
    Proficient,
}

/// Узел графа навыков.
#[derive(Debug, Clone)]
pub struct SkillNode {
    /// Идентификатор навыка (совпадает с `learning::Skill.id`).
    pub id: String,
    /// Непосредственные зависимости (должны быть освоены раньше).
    pub dependencies: BTreeSet<String>,
    /// Успешные провеки.
    pub successful_trials: u64,
    /// Все попытки.
    pub total_trials: u64,
}

impl SkillNode {
    /// Новый узел без зависимостей и без испытаний.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            dependencies: BTreeSet::new(),
            successful_trials: 0,
            total_trials: 0,
        }
    }

    /// Зафиксировать результат испытания.
    pub fn record_trial(&mut self, success: bool) {
        self.total_trials += 1;
        if success {
            self.successful_trials += 1;
        }
    }

    /// Уровень мастерства по накопленным данным (не по одной удаче).
    pub fn mastery(&self) -> Mastery {
        if self.total_trials == 0 {
            return Mastery::Unseen;
        }
        let rate = self.successful_trials as f64 / self.total_trials as f64;
        if self.total_trials >= 10 && rate >= 0.9 {
            Mastery::Proficient
        } else if self.total_trials >= 5 && rate >= 0.75 {
            Mastery::Practiced
        } else {
            Mastery::Novice
        }
    }

    /// Освоен ли (минимум Практикуется) и закрыты ли зависимости.
    pub fn acquired(&self, graph: &SkillGraph) -> bool {
        self.mastery() >= Mastery::Practiced
            && self.dependencies.iter().all(|dep| {
                graph
                    .get(dep)
                    .map(|node| node.acquired(graph))
                    .unwrap_or(false)
            })
    }
}

/// Граф навыков (ациклический по назначению; циклы отклоняются).
#[derive(Debug, Clone, Default)]
pub struct SkillGraph {
    /// Узлы графа по идентификатору навыка.
    pub nodes: BTreeMap<String, SkillNode>,
}

impl SkillGraph {
    /// Зарегистрировать навык; цикл в зависимостях отклоняется.
    ///
    /// # Errors
    /// Навык уже зарегистрирован или его зависимости образуют цикл.
    pub fn register(&mut self, node: SkillNode) -> Result<(), String> {
        if self.nodes.contains_key(&node.id) {
            return Err(format!("навык уже зарегистрирован: {}", node.id));
        }
        if self.would_cycle(&node.id, &node.dependencies) {
            return Err(format!("зависимости образуют цикл с «{}»", node.id));
        }
        self.nodes.insert(node.id.clone(), node);
        Ok(())
    }

    /// Узел навыка по идентификатору.
    pub fn get(&self, id: &str) -> Option<&SkillNode> {
        self.nodes.get(id)
    }

    /// Есть ли путь из id обратно в кого-то из зависимостей.
    fn would_cycle(&self, id: &str, dependencies: &BTreeSet<String>) -> bool {
        let mut stack: Vec<String> = dependencies.iter().cloned().collect();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        while let Some(current) = stack.pop() {
            if current == id {
                return true;
            }
            if !seen.insert(current.clone()) {
                continue;
            }
            if let Some(node) = self.nodes.get(&current) {
                stack.extend(node.dependencies.iter().cloned());
            }
        }
        false
    }

    /// Недостающие компетенции для цели (DAG), до корней.
    pub fn missing_for(&self, ids: &[String]) -> Vec<String> {
        let mut missing = Vec::new();
        let mut seen = BTreeSet::new();
        let mut stack: Vec<String> = ids.to_vec();
        while let Some(id) = stack.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let ok = self.get(&id).map(|n| n.acquired(self)).unwrap_or(false);
            if !ok {
                missing.push(id.clone());
                if let Some(node) = self.get(&id) {
                    stack.extend(node.dependencies.iter().cloned());
                }
            }
        }
        missing
    }
}

/// Статус квеста.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuestStatus {
    /// Квест предложен, но не принят пользователем.
    Proposed,
    /// Квест в работе.
    Active,
    /// Квест завершён, критерий успеха достигнут.
    Completed,
    /// Квест отменён (пользователем или по истечении срока).
    Cancelled,
}

/// Квест: цель, компетенции, этапы, критерии успеха.
#[derive(Debug, Clone)]
pub struct Quest {
    /// Идентификатор квеста.
    pub id: String,
    /// Цель, сформулированная пользователю.
    pub goal: String,
    /// Навыки, которые должны быть освоены до старта.
    pub required_skills: Vec<String>,
    /// Этапы выполнения по порядку.
    pub stages: Vec<String>,
    /// Критерии, по которым квест считается завершённым.
    pub success_criteria: Vec<String>,
    /// Текущий статус.
    pub status: QuestStatus,
    /// Время создания, Unix-секунды.
    pub created_at: u64,
}

impl Quest {
    /// Предложить квест: статус `Proposed`, время — текущее.
    pub fn propose(
        id: impl Into<String>,
        goal: impl Into<String>,
        required_skills: Vec<String>,
        stages: Vec<String>,
        success_criteria: Vec<String>,
    ) -> Self {
        Self {
            id: id.into(),
            goal: goal.into(),
            required_skills,
            stages,
            success_criteria,
            status: QuestStatus::Proposed,
            created_at: now_unix(),
        }
    }

    /// Начать можно, только если закрыты все нужные компетенции.
    pub fn activate(&mut self, graph: &SkillGraph) -> Result<(), String> {
        let missing = graph.missing_for(&self.required_skills);
        if !missing.is_empty() {
            return Err(format!("не хватает компетенций: {}", missing.join(", ")));
        }
        self.status = QuestStatus::Active;
        Ok(())
    }
}

/// Допуск к действию (Trust & Autonomy) — проверяется **до** исполнения.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AutonomyTier {
    /// Анализ и рекомендации.
    Analysis,
    /// Безопасные действия в изолированной среде.
    Isolated,
    /// Обратимые действия с файлами/приложениями.
    Reversible,
    /// Составные автоматизированные операции.
    Composite,
    /// Административные и потенциально разрушительные.
    Administrative,
}

impl AutonomyTier {
    /// Требует подтверждения пользователя (никогда не исполняется молча).
    pub fn requires_confirmation(self) -> bool {
        matches!(self, Self::Composite | Self::Administrative)
    }
}

/// Источник временной метки (инъектируемо для тестов).
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(value: f64) -> DimensionSample {
        DimensionSample {
            value,
            method: "Тест".into(),
            trials: 1,
            uncertainty: 0.1,
            at: now_unix(),
        }
    }

    #[test]
    fn profile_records_and_integrates_dimensions() {
        let mut p = EvolutionProfile::default();
        assert_eq!(p.overall(), 0.0);
        p.record(Dimension::Reliability, sample(0.8));
        p.record(Dimension::Efficiency, sample(0.6));
        assert!((p.overall() - 0.7).abs() < 1e-9);
        assert_eq!(p.trials(Dimension::Reliability), 1);
    }

    #[test]
    fn skill_mastery_needs_repeated_proof() {
        let mut skill = SkillNode::new("a");
        assert_eq!(skill.mastery(), Mastery::Unseen);
        skill.record_trial(true);
        assert_eq!(skill.mastery(), Mastery::Novice); // одна удача — не мастерство
        for _ in 0..9 {
            skill.record_trial(true);
        }
        assert_eq!(skill.mastery(), Mastery::Proficient);
    }

    #[test]
    fn graph_rejects_cycles_and_tracks_aquisition() {
        let mut graph = SkillGraph::default();
        let mut a = SkillNode::new("a");
        a.dependencies.insert("b".into());
        let mut b = SkillNode::new("b");
        b.dependencies.insert("a".into());
        // Цикл a->b->a отклоняется ещё на регистрации первого узла? Нет:
        // регистрируем a, затем b с циклом — отклоняется.
        graph.register(a.clone()).unwrap();
        assert!(graph.register(b.clone()).is_err());

        // Отдельный граф без цикла: b освоен, a зависит от b и тоже освоен.
        let mut graph = SkillGraph::default();
        let mut b = SkillNode::new("b");
        for _ in 0..6 {
            b.record_trial(true);
        }
        graph.register(b).unwrap();
        let mut a = SkillNode::new("a");
        a.dependencies.insert("b".into());
        for _ in 0..6 {
            a.record_trial(true);
        }
        graph.register(a).unwrap();
        assert!(graph.get("a").unwrap().acquired(&graph));
    }

    #[test]
    fn quest_requires_skills_before_activation() {
        let graph = SkillGraph::default();
        let mut quest = Quest::propose("q", "цель", vec!["нет_такого".into()], vec![], vec![]);
        assert!(quest.activate(&graph).is_err());
    }

    #[test]
    fn administrative_tier_requires_confirmation() {
        assert!(AutonomyTier::Administrative.requires_confirmation());
        assert!(!AutonomyTier::Analysis.requires_confirmation());
    }
}
