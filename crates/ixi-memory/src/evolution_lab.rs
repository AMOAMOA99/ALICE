//! Эволюционная лаборатория: независимая оценка кандидатов на улучшение.
//!
//! Это отдельная от механизма-источника проверка (addendum §11–12): кандидат
//! принимается только по воспроизводимому выигрышу на контрольном наборе, а не
//! по одному удачному примеру и не по субъективной оценке LLM. Регрессия
//! фиксируется и должна быть явно видна в отчёте.

use crate::evaluation::ControlCase;

/// Тестовый набор: открытый или скрытый (hidden не попадает в обучение).
#[derive(Debug, Clone)]
pub struct TestSuite {
    /// Идентификатор набора.
    pub id: String,
    /// Скрытый набор: его примеры не попадают в обучение.
    pub hidden: bool,
    /// Контрольные примеры набора.
    pub cases: Vec<ControlCase>,
}

impl TestSuite {
    /// Открытый набор: может использоваться в обучении.
    pub fn open(id: impl Into<String>, cases: Vec<ControlCase>) -> Self {
        Self {
            id: id.into(),
            hidden: false,
            cases,
        }
    }

    /// Скрытый набор: держится отдельно от обучающих данных.
    pub fn hidden(id: impl Into<String>, cases: Vec<ControlCase>) -> Self {
        Self {
            id: id.into(),
            hidden: true,
            cases,
        }
    }
}

/// Результат прогона набора.
#[derive(Debug, Clone, PartialEq)]
pub struct RunMetrics {
    /// Сколько примеров было в наборе.
    pub total: usize,
    /// Сколько примеров совпало с ожидаемым ответом.
    pub passed: usize,
    /// Доля совпавших (0..=1).
    pub accuracy: f64,
    /// Средняя задержка ответа, мс.
    pub avg_latency_ms: f64,
    /// Доля ошибок (0..=1), дополнение к `accuracy`.
    pub error_rate: f64,
}

/// Исполнитель теста: вход -> (ответ, задержка мс).
pub type Executor<'a> = dyn Fn(&str) -> (String, f64) + 'a;

/// Прогнать набор исполнителем.
pub fn run_suite(suite: &TestSuite, executor: &Executor) -> RunMetrics {
    let mut passed = 0usize;
    let mut latency_sum = 0.0;
    for case in &suite.cases {
        let (answer, latency) = executor(&case.input);
        latency_sum += latency;
        if answer.trim() == case.expected.trim() {
            passed += 1;
        }
    }
    let total = suite.cases.len().max(1);
    RunMetrics {
        total: suite.cases.len(),
        passed,
        accuracy: passed as f64 / total as f64,
        avg_latency_ms: latency_sum / total as f64,
        error_rate: (total - passed) as f64 / total as f64,
    }
}

/// Вердикт сравнения базовой и кандидатской версии.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Кандидат воспроизводимо лучше базовой версии.
    Accepted,
    /// Кандидат не дал выигрыша или ухудшил результат.
    Rejected,
    /// Данных недостаточно для решения.
    Pending,
}

/// Отчёт о сравнении.
#[derive(Debug, Clone)]
pub struct ComparisonReport {
    /// Набор, на котором сравнивали.
    pub suite: String,
    /// Метрики базовой версии.
    pub baseline: RunMetrics,
    /// Метрики кандидата.
    pub candidate: RunMetrics,
    /// Вердикт сравнения.
    pub verdict: Verdict,
    /// Пояснение к вердикту (в том числе причина `Pending`).
    pub note: String,
}

/// Сравнить версии. Решение принимается только при достаточном числе испытаний
/// и выигрыше не меньше `min_gain` (в долях точности). Недостаток испытаний —
/// `Pending`, а не «принято» или «отклонено» на глаз.
pub fn compare(
    suite: &TestSuite,
    baseline: &RunMetrics,
    candidate: &RunMetrics,
    min_gain: f64,
    min_trials: usize,
) -> ComparisonReport {
    let note = if baseline.total < min_trials || candidate.total < min_trials {
        format!(
            "испытаний мало (база {}, кандидат {}; нужно {min_trials})",
            baseline.total, candidate.total
        )
    } else {
        let delta = candidate.accuracy - baseline.accuracy;
        if delta >= min_gain {
            format!("точность +{:.1} п.п.", delta * 100.0)
        } else if delta <= -min_gain {
            format!("регрессия {:.1} п.п.", -delta * 100.0)
        } else {
            format!("изменение {:.1} п.п. ниже порога", delta * 100.0)
        }
    };

    let verdict = if baseline.total < min_trials || candidate.total < min_trials {
        Verdict::Pending
    } else if candidate.accuracy - baseline.accuracy >= min_gain {
        Verdict::Accepted
    } else {
        Verdict::Rejected
    };

    ComparisonReport {
        suite: suite.id.clone(),
        baseline: baseline.clone(),
        candidate: candidate.clone(),
        verdict,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suite() -> TestSuite {
        let cases = (0..20)
            .map(|i| ControlCase::new(format!("q{i}"), format!("a{i}")))
            .collect();
        TestSuite::open("s", cases)
    }

    /// Идеальный ответ на любой вопрос.
    fn perfect(input: &str) -> (String, f64) {
        (format!("a{}", input.trim_start_matches('q')), 0.5)
    }

    /// Всегда пустой ответ.
    fn empty(_: &str) -> (String, f64) {
        (String::new(), 0.2)
    }

    #[test]
    fn perfect_candidate_gets_accuracy_one() {
        let s = suite();
        let m = run_suite(&s, &perfect);
        assert!((m.accuracy - 1.0).abs() < 1e-9);
        assert_eq!(m.passed, m.total);
    }

    #[test]
    fn acceptance_requires_minimum_trials() {
        let s = suite();
        let baseline = run_suite(&s, &empty);
        let candidate = run_suite(&s, &perfect);
        // Всего 20 испытаний, а требуется 50 — нельзя делать вывод.
        let report = compare(&s, &baseline, &candidate, 0.2, 50);
        assert_eq!(report.verdict, Verdict::Pending);
    }

    #[test]
    fn clear_improvement_is_accepted() {
        let s = suite();
        let baseline = run_suite(&s, &empty);
        let candidate = run_suite(&s, &perfect);
        let report = compare(&s, &baseline, &candidate, 0.2, 10);
        assert_eq!(report.verdict, Verdict::Accepted);
        assert!(report.note.contains("+"));
    }

    #[test]
    fn regression_is_rejected_and_visible() {
        let s = suite();
        let baseline = run_suite(&s, &perfect);
        let candidate = run_suite(&s, &empty);
        let report = compare(&s, &baseline, &candidate, 0.2, 10);
        assert_eq!(report.verdict, Verdict::Rejected);
        assert!(report.note.contains("регрессия"));
    }

    #[test]
    fn single_success_is_not_enough() {
        // Один пример не может подтвердить улучшение: набор из 1 кейса.
        let one = TestSuite::open("tiny", vec![ControlCase::new("q", "a")]);
        let baseline = run_suite(&one, &empty);
        let candidate = run_suite(&one, &perfect);
        let report = compare(&one, &baseline, &candidate, 0.2, 5);
        assert_eq!(report.verdict, Verdict::Pending);
    }

    #[test]
    fn latency_is_measured() {
        let s = suite();
        let m = run_suite(&s, &perfect);
        assert!(m.avg_latency_ms >= 0.0);
    }
}
