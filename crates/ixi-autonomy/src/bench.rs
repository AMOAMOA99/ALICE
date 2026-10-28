//! Grounding-бенчмарк (этап 4.2): оценка точности сопоставления цели по
//! ground-truth-набору без живого экрана.
//!
//! Живой замер на реальном экране (UIA/OCR против реальных окон) требует
//! ground-truth-набора, снятого вручную с рабочего стола, и относится к
//! финальной приёмке. Здесь же живёт **детерминированная** оценка математики
//! сопоставления: на фиксированном наборе пар «запрос → ожидаемый результат»
//! считается точность (accuracy), доля ошибочных действий (ложные/пропущенные
//! победы ниже порога) и перцентили времени вычисления.
//!
//! Это не подмена живого прогона: он остаётся обязательным критерием готовности
//! этапа. Бенчмарк гарантирует, что score-функции ведут себя предсказуемо и
//! что порог `MIN_CONFIDENCE` не пропускает слабые находки.

use std::time::{Duration, Instant};

use crate::target::{uia_match_confidence, MIN_CONFIDENCE};

/// Подтверждённый пример из ground-truth: как сопоставить имя и что ожидать.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundTruthUia {
    /// Имя элемента в дереве UIA.
    pub element_name: &'static str,
    /// Запрос пользователя.
    pub query: &'static str,
    /// Элемент включён (клик по нему что-то сделает).
    pub enabled: bool,
    /// Ожидаемый вердикт надёжности.
    pub expected_reliable: bool,
}

/// Измеренный исход одного сопоставления.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Принято и надёжно (правильное действие).
    Confirmed,
    /// Отклонено из-за слабой уверенности (безопасное «нет»).
    Rejected,
    /// Принято, но по ground-truth это была ошибка (ложное действие).
    FalsePositive,
    /// Отклонено, но по ground-truth следовало действовать (пропуск).
    Miss,
}

/// Сопоставить по ground-truth-правилам (детерминированно).
pub fn verdict_uia(truth: &GroundTruthUia) -> Verdict {
    let score = uia_match_confidence(truth.element_name, truth.query, truth.enabled);
    let reliable = score.is_some_and(|score| score >= MIN_CONFIDENCE);
    match (reliable, truth.expected_reliable) {
        (true, true) => Verdict::Confirmed,
        (false, false) => Verdict::Rejected,
        (true, false) => Verdict::FalsePositive,
        (false, true) => Verdict::Miss,
    }
}

/// Отчёт бенчмарка.
#[derive(Debug, Clone)]
pub struct GroundingReport {
    /// Всего примеров.
    pub total: usize,
    /// Правильно принято.
    pub confirmed: usize,
    /// Правильно отклонено.
    pub rejected: usize,
    /// Ложные действия.
    pub false_positives: usize,
    /// Пропущенные надёжные цели.
    pub misses: usize,
    /// Точность = (confirmed+rejected)/total.
    pub accuracy: f64,
    /// Доля ошибочных действий = false_positives/total.
    pub erroneous_actions: f64,
    /// Медиана времени одного вычисления.
    pub score_p50: Duration,
    /// 95-й перцентиль времени одного вычисления.
    pub score_p95: Duration,
}

impl GroundingReport {
    fn new(timings: &[Duration]) -> Self {
        let total = timings.len();
        Self {
            total,
            confirmed: 0,
            rejected: 0,
            false_positives: 0,
            misses: 0,
            accuracy: 0.0,
            erroneous_actions: 0.0,
            score_p50: percentile(timings, 50),
            score_p95: percentile(timings, 95),
        }
    }
}

/// Прогнать детерминированный UIA-grounding-набор.
pub fn run_uia_benchmark(set: &[GroundTruthUia]) -> GroundingReport {
    let mut report = GroundingReport::new(&[]);
    let mut timings = Vec::with_capacity(set.len());
    for truth in set {
        let start = Instant::now();
        let verdict = verdict_uia(truth);
        timings.push(start.elapsed());
        match verdict {
            Verdict::Confirmed => report.confirmed += 1,
            Verdict::Rejected => report.rejected += 1,
            Verdict::FalsePositive => report.false_positives += 1,
            Verdict::Miss => report.misses += 1,
        }
    }
    let total = set.len().max(1);
    report.total = set.len();
    report.accuracy = (report.confirmed + report.rejected) as f64 / total as f64;
    report.erroneous_actions = report.false_positives as f64 / total as f64;
    report.score_p50 = percentile(&timings, 50);
    report.score_p95 = percentile(&timings, 95);
    report
}

fn percentile(sorted_source: &[Duration], pct: u8) -> Duration {
    let mut sorted = sorted_source.to_vec();
    sorted.sort_unstable();
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let index = ((sorted.len() as f64 * pct as f64 / 100.0).ceil() as usize)
        .saturating_sub(1)
        .min(sorted.len() - 1);
    sorted[index]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn truth(
        name: &'static str,
        query: &'static str,
        enabled: bool,
        expected: bool,
    ) -> GroundTruthUia {
        GroundTruthUia {
            element_name: name,
            query,
            enabled,
            expected_reliable: expected,
        }
    }

    #[test]
    fn confirmed_and_rejected_are_correct() {
        let set = vec![
            truth("OK", "ok", true, true),
            truth("Cancel", "ok", true, false),
            truth("Отмена", "ок", true, false),
        ];
        let report = run_uia_benchmark(&set);
        assert_eq!(report.total, 3);
        assert_eq!(report.confirmed, 1);
        assert_eq!(report.rejected, 2);
        assert_eq!(report.false_positives, 0);
        assert_eq!(report.misses, 0);
        assert!((report.accuracy - 1.0).abs() < 1e-9);
        assert_eq!(report.erroneous_actions, 0.0);
    }

    #[test]
    fn disabled_partial_element_is_not_a_reliable_target() {
        // Частичное имя + отключённый элемент: 70 − 20 = 50 < порог.
        let set = vec![truth("OkButton", "ok", false, false)];
        let report = run_uia_benchmark(&set);
        assert_eq!(report.rejected, 1);
        assert_eq!(report.confirmed, 0);
        assert_eq!(report.false_positives, 0);
    }

    #[test]
    fn ambiguous_partial_match_and_miss_are_counted() {
        let set = vec![
            // Частичное совпадение с низкой уверенностью — ложное действие,
            // если ground-truth говорит «действовать нельзя».
            truth("OkButton", "ok", true, false),
            // Совпадение есть, но элемент не должен считаться надёжным — miss.
            truth("Resume", "start", true, true),
        ];
        let report = run_uia_benchmark(&set);
        // "OkButton" частично, но отключено-включено → score 70 > порог, значит
        // reliable=true. Ожидалось false → FalsePositive.
        assert_eq!(report.false_positives, 1);
        // "Resume" не содержит "start" → score None → reliable=false. Ожидалось
        // true → Miss.
        assert_eq!(report.misses, 1);
        assert_eq!(report.confirmed, 0);
        assert_eq!(report.rejected, 0);
    }

    #[test]
    fn percentile_selects_expected_quantile() {
        let d = Duration::from_millis;
        let timings = vec![d(1), d(2), d(3), d(4), d(5), d(6), d(7), d(8), d(9), d(10)];
        assert_eq!(percentile(&timings, 50), d(5));
        assert_eq!(percentile(&timings, 95), d(10));
        assert_eq!(percentile(&[], 50), Duration::ZERO);
    }

    #[test]
    fn report_records_timing_percentiles() {
        let set = vec![
            truth("OK", "ok", true, true),
            truth("Cancel", "ok", true, false),
        ];
        let report = run_uia_benchmark(&set);
        assert!(report.score_p50 >= Duration::ZERO);
        assert!(report.score_p95 >= report.score_p50);
    }
}
