//! Evolution Orchestrator (addendum §6): координатор развития. Получает
//! наблюдения о состоянии модулей, выявляет слабые места, предлагает квесты и
//! цели, оценивает их по полезности/стоимости, учитывает зависимости навыков и
//! бюджет, запускает разрешённые эксперименты через Evolution Lab и сохраняет
//! историю решений. Не дублирует планировщик задач — работает поверх него.

use crate::evolution::{Dimension, EvolutionProfile, Mastery, SkillGraph};
use crate::evolution_lab::{compare, run_suite, ComparisonReport, TestSuite};

/// Наблюдение о результате задачи.
#[derive(Debug, Clone)]
pub struct TaskObservation {
    /// Навык/компетенция, которой касалась задача.
    pub skill: String,
    /// Успех.
    pub success: bool,
    /// Время, мс.
    pub latency_ms: u64,
}

/// Кандидат-цель развития.
#[derive(Debug, Clone)]
pub struct GoalCandidate {
    /// Формулировка цели для пользователя.
    pub title: String,
    /// Ожидаемая польза (0..1).
    pub benefit: f64,
    /// Ожидаемая стоимость/риск (0..1).
    pub cost: f64,
    /// Нужные навыки.
    pub requires: Vec<String>,
}

/// Решение по кандидату.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Цель принята к выполнению.
    Accepted,
    /// Цель отклонена (дорого, небезопасно или не хватает навыков).
    Rejected,
}

/// Запись решения.
#[derive(Debug, Clone)]
pub struct DecisionRecord {
    /// Заголовок рассмотренной цели.
    pub title: String,
    /// Принятое решение.
    pub decision: Decision,
    /// Причина решения (для журнала и интерфейса).
    pub reason: String,
}

/// Оркестратор.
#[derive(Debug, Clone)]
pub struct Orchestrator {
    /// Профиль развития с историей замеров.
    pub profile: EvolutionProfile,
    /// Граф навыков.
    pub graph: SkillGraph,
    /// История решений по целям.
    pub decisions: Vec<DecisionRecord>,
    /// Бюджет на фоновые эксперименты (условные единицы).
    pub budget: u64,
}

impl Orchestrator {
    /// Оркестратор с заданным бюджетом; профиль и граф пусты.
    pub fn new(budget: u64) -> Self {
        Self {
            profile: EvolutionProfile::default(),
            graph: SkillGraph::default(),
            decisions: Vec::new(),
            budget,
        }
    }

    /// Получить наблюдение и обновить профиль/граф.
    pub fn observe(&mut self, obs: TaskObservation) {
        if let Some(node) = self.graph.nodes.get_mut(&obs.skill) {
            node.record_trial(obs.success);
        }
        // Направление надёжности обновляем по последнему успеху (эвристика:
        // достоверный подсчёт — в Evaluation Engine).
        let value = if obs.success { 1.0 } else { 0.0 };
        self.profile.record(
            Dimension::Reliability,
            crate::evolution::DimensionSample {
                value,
                method: "task".into(),
                trials: 1,
                uncertainty: 0.1,
                at: crate::evolution::now_unix(),
            },
        );
    }

    /// Предложить цели развития из слабых направлений.
    pub fn propose_goals(&self) -> Vec<GoalCandidate> {
        let mut goals = Vec::new();
        // Слабое направление надёжности — цель «укрепить надёжность».
        match self.profile.value(Dimension::Reliability) {
            Some(v) if v < 0.6 => goals.push(GoalCandidate {
                title: "Повысить надёжность выполнения задач".into(),
                benefit: 0.7,
                cost: 0.3,
                requires: vec![],
            }),
            _ => {}
        }
        // Недостающие зависимости у навыков — цель «закрыть пробел».
        for node in self.graph.nodes.values() {
            let missing: Vec<String> = node
                .dependencies
                .iter()
                .filter(|dep| {
                    self.graph
                        .get(dep)
                        .map(|n| n.mastery() < Mastery::Practiced)
                        .unwrap_or(true)
                })
                .cloned()
                .collect();
            if !missing.is_empty() {
                goals.push(GoalCandidate {
                    title: format!("Закрыть зависимость {}", missing.join(", ")),
                    benefit: 0.5,
                    cost: 0.2,
                    requires: missing,
                });
            }
        }
        goals
    }

    /// Принять или отклонить цель по соотношению польза/стоимость и бюджету.
    pub fn decide(&mut self, goal: &GoalCandidate) -> Decision {
        let ratio = if goal.cost <= 0.0 {
            f64::MAX
        } else {
            goal.benefit / goal.cost
        };
        if ratio >= 1.0 && self.budget >= 1 {
            self.budget -= 1;
            self.decisions.push(DecisionRecord {
                title: goal.title.clone(),
                decision: Decision::Accepted,
                reason: format!("польза/стоимость = {ratio:.2}"),
            });
            Decision::Accepted
        } else {
            self.decisions.push(DecisionRecord {
                title: goal.title.clone(),
                decision: Decision::Rejected,
                reason: "польза не оправдывает стоимость или нет бюджета".into(),
            });
            Decision::Rejected
        }
    }

    /// Прогнать эксперимент через Evolution Lab и принять решение.
    pub fn evaluate_experiment(
        &mut self,
        suite: &TestSuite,
        run: &dyn Fn(&str) -> (String, f64),
        baseline_fn: &dyn Fn(&str) -> (String, f64),
        min_gain: f64,
        min_trials: usize,
    ) -> ComparisonReport {
        let baseline = run_suite(suite, baseline_fn);
        let candidate = run_suite(suite, run);
        let report = compare(suite, &baseline, &candidate, min_gain, min_trials);
        if report.verdict == crate::evolution_lab::Verdict::Accepted {
            self.decisions.push(DecisionRecord {
                title: format!("Эксперимент «{}»", suite.id),
                decision: Decision::Accepted,
                reason: report.note.clone(),
            });
        } else {
            self.decisions.push(DecisionRecord {
                title: format!("Эксперимент «{}»", suite.id),
                decision: Decision::Rejected,
                reason: report.note.clone(),
            });
        }
        report
    }

    /// История решений.
    pub fn decision_count(&self, decision: Decision) -> usize {
        self.decisions
            .iter()
            .filter(|r| r.decision == decision)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evaluation::ControlCase;
    use crate::evolution::SkillNode;

    #[test]
    fn observe_updates_graph_mastery() {
        let mut orch = Orchestrator::new(10);
        orch.graph.register(SkillNode::new("a")).unwrap();
        for _ in 0..5 {
            orch.observe(TaskObservation {
                skill: "a".into(),
                success: true,
                latency_ms: 10,
            });
        }
        assert_eq!(orch.graph.get("a").unwrap().mastery(), Mastery::Practiced);
    }

    #[test]
    fn weak_reliability_proposes_goal() {
        let mut orch = Orchestrator::new(10);
        orch.graph.register(SkillNode::new("x")).unwrap();
        for _ in 0..3 {
            orch.observe(TaskObservation {
                skill: "x".into(),
                success: false,
                latency_ms: 10,
            });
        }
        let goals = orch.propose_goals();
        assert!(goals.iter().any(|g| g.title.contains("надёжность")));
    }

    #[test]
    fn goal_accepted_when_beneficial() {
        let mut orch = Orchestrator::new(5);
        let goal = GoalCandidate {
            title: "g".into(),
            benefit: 0.9,
            cost: 0.2,
            requires: vec![],
        };
        assert_eq!(orch.decide(&goal), Decision::Accepted);
        assert_eq!(orch.decision_count(Decision::Accepted), 1);
        assert_eq!(orch.budget, 4);
    }

    #[test]
    fn goal_rejected_without_budget() {
        let mut orch = Orchestrator::new(0);
        let goal = GoalCandidate {
            title: "g".into(),
            benefit: 1.0,
            cost: 0.1,
            requires: vec![],
        };
        assert_eq!(orch.decide(&goal), Decision::Rejected);
    }

    #[test]
    fn experiment_verdict_is_recorded() {
        let cases: Vec<ControlCase> = (0..10)
            .map(|i| ControlCase::new(format!("q{i}"), format!("a{i}")))
            .collect();
        let suite = TestSuite::open("exp", cases);
        let mut orch = Orchestrator::new(10);
        let perfect = |input: &str| (format!("a{}", input.trim_start_matches('q')), 0.5);
        let empty = |_: &str| (String::new(), 0.2);
        orch.evaluate_experiment(&suite, &perfect, &empty, 0.2, 5);
        assert!(orch.decision_count(Decision::Accepted) >= 1);
    }
}
