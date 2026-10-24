//! RPG-экономика (addendum §16): XP/очки развития начисляются только за
//! подтверждённые результаты, а не за «активность». Игровые валюты не
//! смешиваются с системными привилегиями.

/// Игровые валюты.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Economy {
    /// Опыт: подтверждённый прогресс.
    pub xp: u64,
    /// Очки исследования: завершённые и проверенные эксперименты.
    pub research_points: u64,
    /// Очки развития: освоение новых компетенций.
    pub development_points: u64,
    /// Показатель доверия (статистика надёжности), 0..=1.
    pub trust_ratio: f64,
}

/// Причина начисления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwardKind {
    /// Успешно завершённая задача (прогресс).
    TaskSuccess,
    /// Завершённый и принятый эксперимент.
    ExperimentAccepted,
    /// Освоена новая компетенция.
    SkillAcquired,
    /// Подтверждение надёжности (успешная проверка).
    ReliabilityConfirmed,
}

/// Начисление очков по виду.
pub fn award(kind: AwardKind) -> Economy {
    match kind {
        AwardKind::TaskSuccess => Economy {
            xp: 10,
            research_points: 0,
            development_points: 0,
            trust_ratio: 0.0,
        },
        AwardKind::ExperimentAccepted => Economy {
            xp: 25,
            research_points: 20,
            development_points: 0,
            trust_ratio: 0.0,
        },
        AwardKind::SkillAcquired => Economy {
            xp: 40,
            research_points: 0,
            development_points: 15,
            trust_ratio: 0.0,
        },
        AwardKind::ReliabilityConfirmed => Economy {
            xp: 5,
            research_points: 0,
            development_points: 0,
            trust_ratio: 0.0,
        },
    }
}

impl Economy {
    /// Применить начисление.
    pub fn apply(&mut self, other: Economy) {
        self.xp += other.xp;
        self.research_points += other.research_points;
        self.development_points += other.development_points;
        // trust_ratio обновляется отдельно (среднее), не здесь.
    }

    /// Обновить показатель доверия по доле успехов среди проверок.
    pub fn update_trust(&mut self, successes: u64, total: u64) {
        if total > 0 {
            self.trust_ratio = successes as f64 / total as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepted_experiment_awards_research_points() {
        let mut e = Economy::default();
        e.apply(award(AwardKind::ExperimentAccepted));
        assert_eq!(e.research_points, 20);
        assert_eq!(e.xp, 25);
    }

    #[test]
    fn skill_acquired_gives_development_points() {
        let mut e = Economy::default();
        e.apply(award(AwardKind::SkillAcquired));
        assert_eq!(e.development_points, 15);
    }

    #[test]
    fn trust_ratio_updates_from_checks() {
        let mut e = Economy::default();
        e.update_trust(8, 10);
        assert!((e.trust_ratio - 0.8).abs() < 1e-9);
    }
}
