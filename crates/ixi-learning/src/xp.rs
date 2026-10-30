//! Методика XP: версия, по которой считаются мастерство, общая оценка и награды.
//!
//! # Зачем версия
//!
//! «Уровень мастерства» и «общая оценка развития» — это вывод из сырых данных
//! (испытаний, замеров), а не сами данные. Когда меняется формула, старые
//! выводы перестают быть верными, а сырьё остаётся годным. Поэтому формула
//! имеет номер: по нему видно, чем считали, и можно пересчитать заново, не
//! трогая историю.
//!
//! Отсюда правило: **сырьё не переписывается, выводы пересчитываются.** Число
//! испытаний и замеры остаются как были; меняется только то, что из них
//! следует.
//!
//! # Формулы старых версий не удаляются
//!
//! Без них нельзя показать, что именно изменилось при переходе, и отчёт о
//! миграции стал бы выдумкой. Поэтому [`XpModel::overall`] помнит, как считала
//! каждая версия, а [`XpModel::migrate_from`] сравнивает старое с новым.
//!
//! # Что изменилось в версии 3
//!
//! **Подтверждённое улучшение начало приносить очки.** Вид награды
//! [`AwardKind::ReliabilityConfirmed`] был объявлен, но писателя у него не
//! было: очки за надёжность начисляться было некому. Теперь их даёт
//! подтверждение человека — «исправление помогло» после применённого
//! действия. Поиск решения и сам факт попытки очков не дают: очки идут за
//! подтверждённое улучшение, а не за факт поиска.
//!
//! Формула счёта изменилась, поэтому версия поднята: старые и новые начисления
//! несравнимы, а пересчёт старой базы по новой методике — отдельный отчёт о
//! миграции.
//!
//! # Что изменилось в версии 2
//!
//! 1. **Общая оценка взвешивается по объёму доказательств.** В версии 1 она
//!    была простым средним по направлениям: замер по одному испытанию весил
//!    столько же, сколько замер по пятидесяти. Теперь вес — число испытаний,
//!    умноженное на уверенность замера. Поле `uncertainty` раньше писалось в
//!    базу и не читалось никем.
//! 2. **«Пробовали и ни разу не вышло» — не `Novice`.** В версии 1 навык с
//!    нулём успехов получал уровень `Novice` («единичные успехи»), то есть
//!    заявлял успехи, которых не было. Теперь это [`Mastery::Attempted`].

use crate::economy::{AwardKind, Economy};
use crate::evolution::{DimensionSample, EvolutionProfile, SkillGraph};

/// Версия методики, по которой считает эта сборка.
pub const CURRENT_VERSION: u16 = 3;

/// Сколько опыта стоит один уровень.
///
/// Порог — часть методики: он меняет то, что видит пользователь, и потому
/// живёт рядом с формулами, а не в интерфейсе.
pub const LEVEL_STEP: u64 = 200;

/// Уровень мастерства навыка — производный от числа испытаний.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Mastery {
    /// Навык ещё не встречался.
    Unseen,
    /// Навык пробовали, но он ни разу не получился.
    Attempted,
    /// Начальный уровень: единичные успехи.
    Novice,
    /// Есть практика, но результат нестабилен.
    Practiced,
    /// Устойчивый результат при достаточном числе испытаний.
    Proficient,
}

impl Mastery {
    /// Строковое представление для интерфейса.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unseen => "unseen",
            Self::Attempted => "attempted",
            Self::Novice => "novice",
            Self::Practiced => "practiced",
            Self::Proficient => "proficient",
        }
    }
}

/// Итог по накопленным достижениям.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct XpTally {
    /// Опыт.
    pub xp: u64,
    /// Очки исследования.
    pub research_points: u64,
    /// Очки развития.
    pub development_points: u64,
    /// Уровень (с единицы).
    pub level: u64,
    /// Сколько опыта до следующего уровня.
    pub xp_to_next: u64,
}

/// Изменение уровня мастерства при переходе на новую методику.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasteryChange {
    /// Идентификатор навыка.
    pub skill: String,
    /// Уровень по прежней методике.
    pub before: Mastery,
    /// Уровень по новой методике.
    pub after: Mastery,
}

/// Что изменилось при переходе на новую методику.
///
/// Отчёт существует ради честности: переход меняет цифры, которые видит
/// пользователь, и он должен увидеть, какие именно.
#[derive(Debug, Clone, PartialEq)]
pub struct MigrationReport {
    /// С какой версии.
    pub from: u16,
    /// На какую.
    pub to: u16,
    /// Общая оценка по прежней методике.
    pub overall_before: f64,
    /// Общая оценка по новой методике.
    pub overall_after: f64,
    /// Навыки, сменившие уровень.
    pub mastery_changes: Vec<MasteryChange>,
}

impl MigrationReport {
    /// Изменилось ли хоть что-то заметное.
    pub fn changed(&self) -> bool {
        !self.mastery_changes.is_empty() || (self.overall_before - self.overall_after).abs() > 1e-9
    }
}

/// Методика начисления и оценки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XpModel {
    version: u16,
}

impl Default for XpModel {
    fn default() -> Self {
        Self::CURRENT
    }
}

impl XpModel {
    /// Методика, по которой считает эта сборка.
    pub const CURRENT: Self = Self {
        version: CURRENT_VERSION,
    };

    /// Методика известной версии.
    ///
    /// `None` — версия не наша: либо такой ещё не было, либо она новее этой
    /// сборки. Второй случай важнее первого: читать базу, записанную новой
    /// методикой, старыми формулами значило бы выдать старое за новое.
    pub fn of(version: u16) -> Option<Self> {
        (1..=CURRENT_VERSION)
            .contains(&version)
            .then_some(Self { version })
    }

    /// Номер версии.
    pub fn version(self) -> u16 {
        self.version
    }

    /// Уровень мастерства по числу успехов и попыток.
    ///
    /// Уровень ставится по накопленным данным, а не по одной удаче: пороги
    /// требуют и доли успехов, и их числа.
    pub fn mastery(self, successful: u64, total: u64) -> Mastery {
        if total == 0 {
            return Mastery::Unseen;
        }
        if successful == 0 {
            // Версия 1 называла это `Novice` — «единичные успехи» без единого
            // успеха. Уровень заявлял то, чего не было.
            return if self.version >= 2 {
                Mastery::Attempted
            } else {
                Mastery::Novice
            };
        }
        let rate = successful as f64 / total as f64;
        if total >= 10 && rate >= 0.9 {
            Mastery::Proficient
        } else if total >= 5 && rate >= 0.75 {
            Mastery::Practiced
        } else {
            Mastery::Novice
        }
    }

    /// Актуальное значение направления по истории замеров.
    ///
    /// «Актуальное» — последнее по времени, а не последнее в списке: список
    /// приходит из базы, но полагаться на его порядок нельзя.
    pub fn dimension_value(self, samples: &[DimensionSample]) -> Option<f64> {
        if self.version <= 1 {
            samples.last().map(|sample| sample.value)
        } else {
            samples
                .iter()
                .max_by_key(|sample| sample.at)
                .map(|sample| sample.value)
        }
    }

    /// Общая оценка развития по профилю.
    ///
    /// Версия 1 — простое среднее по направлениям. Версия 2 взвешивает
    /// направления по объёму доказательств: замер по одному испытанию — это
    /// догадка, замер по пятидесяти — основание.
    pub fn overall(self, profile: &EvolutionProfile) -> f64 {
        if self.version <= 1 {
            return Self::overall_flat(profile);
        }
        let mut weighted = 0.0;
        let mut weight = 0.0;
        for samples in profile.dimensions.values() {
            let Some(sample) = samples.iter().max_by_key(|sample| sample.at) else {
                continue;
            };
            let evidence = sample.trials.max(1) as f64;
            // Полностью неуверенный замер не исчезает совсем: нулевой вес
            // означал бы «данных нет», а они есть — просто слабые.
            let certainty = (1.0 - sample.uncertainty.clamp(0.0, 1.0)).max(0.05);
            let w = evidence * certainty;
            weighted += sample.value.clamp(0.0, 1.0) * w;
            weight += w;
        }
        if weight == 0.0 {
            0.0
        } else {
            weighted / weight
        }
    }

    /// Как считала версия 1: среднее по направлениям без весов.
    fn overall_flat(profile: &EvolutionProfile) -> f64 {
        if profile.dimensions.is_empty() {
            return 0.0;
        }
        let sum: f64 = profile
            .dimensions
            .values()
            .filter_map(|history| history.last().map(|sample| sample.value))
            .sum();
        sum / profile.dimensions.len() as f64
    }

    /// Начисление очков по виду события.
    ///
    /// Числа наград — тоже методика: если менять их «на месте», старые и
    /// новые начисления станут несравнимыми без следа о том, что изменилось.
    pub fn award(self, kind: AwardKind) -> Economy {
        let (xp, research, development) = match kind {
            AwardKind::TaskSuccess => (10, 0, 0),
            AwardKind::ExperimentAccepted => (25, 20, 0),
            AwardKind::SkillAcquired => (40, 0, 15),
            AwardKind::ReliabilityConfirmed => (5, 0, 0),
        };
        Economy {
            xp,
            research_points: research,
            development_points: development,
            trust_ratio: 0.0,
        }
    }

    /// Сколько очков накоплено и какой уровень из этого следует.
    ///
    /// Счёт идёт от подтверждённых достижений, а не от активности: навык,
    /// принятый эксперимент, наблюдение опыта. Числа берутся из
    /// [`XpModel::award`], а не повторяются здесь второй раз — иначе смена
    /// награды разошлась бы между начислением и итогом.
    pub fn tally(
        self,
        skills_acquired: u64,
        experiments_accepted: u64,
        observations: u64,
        reliability_confirmed: u64,
    ) -> XpTally {
        let skill = self.award(AwardKind::SkillAcquired);
        let experiment = self.award(AwardKind::ExperimentAccepted);
        let reliability = self.award(AwardKind::ReliabilityConfirmed);
        let xp = skills_acquired
            .saturating_mul(skill.xp)
            .saturating_add(experiments_accepted.saturating_mul(experiment.xp))
            // Наблюдение опыта — одно очко: это след, а не достижение.
            .saturating_add(observations)
            // Подтверждённое улучшение — достижение, а не след.
            .saturating_add(reliability_confirmed.saturating_mul(reliability.xp));
        XpTally {
            xp,
            research_points: experiments_accepted.saturating_mul(experiment.research_points),
            development_points: skills_acquired.saturating_mul(skill.development_points),
            level: 1 + xp / LEVEL_STEP,
            xp_to_next: LEVEL_STEP - xp % LEVEL_STEP,
        }
    }

    /// Пересчитать выводы прежней методики по новой и показать разницу.
    ///
    /// Сырьё не трогается: в графе остаются те же испытания, в профиле — те же
    /// замеры. Меняется только то, что из них следует.
    pub fn migrate_from(
        self,
        previous: XpModel,
        profile: &EvolutionProfile,
        graph: &SkillGraph,
    ) -> MigrationReport {
        let mut mastery_changes = Vec::new();
        for (id, node) in &graph.nodes {
            let before = previous.mastery(node.successful_trials, node.total_trials);
            let after = self.mastery(node.successful_trials, node.total_trials);
            if before != after {
                mastery_changes.push(MasteryChange {
                    skill: id.clone(),
                    before,
                    after,
                });
            }
        }
        MigrationReport {
            from: previous.version,
            to: self.version,
            overall_before: previous.overall(profile),
            overall_after: self.overall(profile),
            mastery_changes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::evolution::{Dimension, EvolutionProfile};

    fn sample(value: f64, trials: u64, uncertainty: f64, at: u64) -> DimensionSample {
        DimensionSample {
            value,
            method: "test".to_string(),
            trials,
            uncertainty,
            at,
        }
    }

    #[test]
    fn a_skill_never_tried_is_unseen() {
        assert_eq!(XpModel::CURRENT.mastery(0, 0), Mastery::Unseen);
    }

    #[test]
    fn a_skill_tried_without_success_is_not_novice() {
        // Версия 2 перестала заявлять «единичные успехи» там, где успехов нет.
        assert_eq!(XpModel::CURRENT.mastery(0, 7), Mastery::Attempted);
        let first = XpModel::of(1).expect("версия 1");
        assert_eq!(first.mastery(0, 7), Mastery::Novice);
    }

    #[test]
    fn mastery_needs_both_rate_and_volume() {
        // Одна удача из одной попытки — не мастерство.
        assert_eq!(XpModel::CURRENT.mastery(1, 1), Mastery::Novice);
        assert_eq!(XpModel::CURRENT.mastery(3, 5), Mastery::Novice);
        assert_eq!(XpModel::CURRENT.mastery(5, 5), Mastery::Practiced);
        assert_eq!(XpModel::CURRENT.mastery(8, 10), Mastery::Practiced);
        assert_eq!(XpModel::CURRENT.mastery(10, 10), Mastery::Proficient);
    }

    #[test]
    fn evidence_outweighs_a_single_guess() {
        // Одно направление измерено один раз и высоко, другое — много раз и
        // скромно. Простое среднее поставило бы первое наравне со вторым.
        let mut profile = EvolutionProfile::default();
        profile.record(Dimension::Competence, sample(1.0, 1, 0.5, 10));
        profile.record(Dimension::Reliability, sample(0.6, 50, 0.1, 20));

        let flat = XpModel::of(1).expect("версия 1").overall(&profile);
        let weighted = XpModel::CURRENT.overall(&profile);

        assert!((flat - 0.8).abs() < 1e-9, "{flat}");
        assert!(
            weighted < 0.65,
            "уверенный замер должен перевесить догадку: {weighted}"
        );
    }

    #[test]
    fn uncertainty_lowers_the_weight() {
        let mut sure = EvolutionProfile::default();
        sure.record(Dimension::Competence, sample(0.9, 10, 0.0, 1));
        sure.record(Dimension::Reliability, sample(0.1, 10, 0.0, 2));

        let mut unsure = EvolutionProfile::default();
        unsure.record(Dimension::Competence, sample(0.9, 10, 0.9, 1));
        unsure.record(Dimension::Reliability, sample(0.1, 10, 0.0, 2));

        // Неуверенный высокий замер тянет оценку вниз меньше, чем уверенный.
        assert!(
            XpModel::CURRENT.overall(&unsure) < XpModel::CURRENT.overall(&sure),
            "{} vs {}",
            XpModel::CURRENT.overall(&unsure),
            XpModel::CURRENT.overall(&sure)
        );
    }

    #[test]
    fn the_latest_sample_is_chosen_by_time_not_by_position() {
        // Замеры приходят из базы, но полагаться на порядок списка нельзя:
        // «последний в списке» и «последний по времени» — разные вещи.
        let samples = vec![sample(0.9, 5, 0.0, 300), sample(0.4, 5, 0.0, 100)];
        assert_eq!(XpModel::CURRENT.dimension_value(&samples), Some(0.9));
        // Версия 1 брала последний в списке — и получала устаревшее значение.
        assert_eq!(XpModel::of(1).unwrap().dimension_value(&samples), Some(0.4));
    }

    #[test]
    fn an_empty_profile_is_zero_not_a_guess() {
        assert_eq!(XpModel::CURRENT.overall(&EvolutionProfile::default()), 0.0);
    }

    #[test]
    fn migration_reports_what_changed() {
        // Сырьё: навык пробовали семь раз, ни разу не вышло.
        let mut graph = SkillGraph::default();
        let mut node = crate::evolution::SkillNode::new("open-app");
        for _ in 0..7 {
            node.record_trial(false);
        }
        graph.register(node).expect("навык");

        let report = XpModel::CURRENT.migrate_from(
            XpModel::of(1).expect("версия 1"),
            &EvolutionProfile::default(),
            &graph,
        );

        // Цель миграции — текущая методика: номер меняется с её версией,
        // и тест не должен ломаться на каждом подъёме.
        assert_eq!((report.from, report.to), (1, CURRENT_VERSION));
        assert_eq!(report.mastery_changes.len(), 1);
        assert_eq!(report.mastery_changes[0].skill, "open-app");
        assert_eq!(report.mastery_changes[0].before, Mastery::Novice);
        assert_eq!(report.mastery_changes[0].after, Mastery::Attempted);
        assert!(report.changed());
    }

    #[test]
    fn migration_keeps_the_evidence_and_only_redoes_the_conclusion() {
        // Пересчёт не имеет права менять испытания: иначе история подгоняется
        // под новую методику, и сравнивать становится нечего.
        let mut graph = SkillGraph::default();
        let mut node = crate::evolution::SkillNode::new("open-app");
        node.record_trial(true);
        node.record_trial(false);
        graph.register(node).expect("навык");

        let report = XpModel::CURRENT.migrate_from(
            XpModel::of(1).expect("версия 1"),
            &EvolutionProfile::default(),
            &graph,
        );
        let node = graph.get("open-app").expect("навык на месте");
        assert_eq!(node.successful_trials, 1);
        assert_eq!(node.total_trials, 2);
        assert!(report.mastery_changes.is_empty());
    }

    #[test]
    fn a_version_from_the_future_is_not_known() {
        // Читать базу новой методики старыми формулами нельзя: это выдало бы
        // старое за новое.
        assert!(XpModel::of(CURRENT_VERSION + 1).is_none());
        assert!(XpModel::of(0).is_none());
        assert_eq!(
            XpModel::of(CURRENT_VERSION).map(XpModel::version),
            Some(CURRENT_VERSION)
        );
    }

    #[test]
    fn awards_are_part_of_the_model() {
        let award = XpModel::CURRENT.award(AwardKind::ExperimentAccepted);
        assert_eq!(award.xp, 25);
        assert_eq!(award.research_points, 20);
    }

    /// Подтверждённое улучшение стоит больше наблюдения опыта.
    ///
    /// Наблюдение — след, очко; подтверждение — достижение, и очки за него
    /// даёт сама методика, а не повторённое здесь число.
    #[test]
    fn a_confirmed_improvement_is_worth_more_than_an_observation() {
        let model = XpModel::CURRENT;
        let observation = model.tally(0, 0, 1, 0);
        let confirmed = model.tally(0, 0, 0, 1);
        assert_eq!(observation.xp, 1);
        assert_eq!(
            confirmed.xp,
            model.award(AwardKind::ReliabilityConfirmed).xp
        );
        assert!(confirmed.xp > observation.xp);
    }

    /// Подтверждения не вытесняют наблюдения: они считаются рядом.
    #[test]
    fn confirmations_and_observations_are_counted_together() {
        let model = XpModel::CURRENT;
        let tally = model.tally(0, 0, 3, 2);
        let expected = 3 + 2 * model.award(AwardKind::ReliabilityConfirmed).xp;
        assert_eq!(tally.xp, expected);
    }

    /// Методика прежней версии остаётся известной: по ней считается миграция.
    #[test]
    fn the_previous_version_is_still_known() {
        assert!(
            XpModel::of(2).is_some(),
            "методика версии 2 нужна для миграции"
        );
        assert!(XpModel::of(CURRENT_VERSION).is_some());
        assert!(
            XpModel::of(CURRENT_VERSION + 1).is_none(),
            "новая методика не наша"
        );
    }
}
