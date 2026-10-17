//! Качество предсказаний на контрольных примерах (Шаг 9.3).
//!
//! Контрольные примеры — реальные фразы с ожидаемым намерением. По ним
//! измеряется точность и строится калибровка: сырая эвристическая оценка
//! не считается вероятностью, пока не подтверждена примерами.

use crate::confidence::CalibrationSample;
use crate::engine::{IntentEngine, IntentInput};

/// Контрольный пример предсказания.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PredictionCase {
    /// Вход движка.
    pub input: IntentInput,
    /// Ожидаемое намерение (`None` — намерение не должно определиться).
    pub expected: Option<String>,
}

impl PredictionCase {
    /// Пример с ожидаемым намерением.
    pub fn new(partial: &str, expected: &str) -> Self {
        Self {
            input: IntentInput::new(partial),
            expected: Some(expected.to_string()),
        }
    }

    /// Пример, на котором намерение не должно определиться (шум).
    pub fn noise(partial: &str) -> Self {
        Self {
            input: IntentInput::new(partial),
            expected: None,
        }
    }

    /// Пример с произвольным входом.
    pub fn with_input(input: IntentInput, expected: Option<&str>) -> Self {
        Self {
            input,
            expected: expected.map(str::to_string),
        }
    }
}

/// Расхождение предсказания с ожиданием.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// Частичная транскрипция.
    pub partial: String,
    /// Ожидаемое намерение.
    pub expected: Option<String>,
    /// Полученное намерение.
    pub got: Option<String>,
}

/// Отчёт о качестве предсказаний.
#[derive(Debug, Clone, PartialEq)]
pub struct QualityReport {
    /// Всего примеров.
    pub total: usize,
    /// Верных предсказаний.
    pub correct: usize,
    /// Точность (0..1).
    pub accuracy: f64,
    /// Ложные срабатывания (намерение найдено там, где не ожидалось).
    pub false_positives: usize,
    /// Пропуски (намерение не найдено там, где ожидалось).
    pub misses: usize,
    /// Подробности расхождений.
    pub mismatches: Vec<Mismatch>,
}

/// Оценить качество предсказаний движка на контрольных примерах.
pub fn evaluate(engine: &IntentEngine, cases: &[PredictionCase]) -> QualityReport {
    let mut correct = 0usize;
    let mut false_positives = 0usize;
    let mut misses = 0usize;
    let mut mismatches = Vec::new();

    for case in cases {
        let got = engine.predict(&case.input).intent.map(|c| c.name);
        if got == case.expected {
            correct += 1;
        } else {
            if case.expected.is_none() && got.is_some() {
                false_positives += 1;
            }
            if case.expected.is_some() && got.is_none() {
                misses += 1;
            }
            mismatches.push(Mismatch {
                partial: case.input.partial.clone(),
                expected: case.expected.clone(),
                got,
            });
        }
    }

    let total = cases.len();
    QualityReport {
        total,
        correct,
        accuracy: if total == 0 {
            0.0
        } else {
            correct as f64 / total as f64
        },
        false_positives,
        misses,
        mismatches,
    }
}

/// Превратить контрольные примеры в выборку для калибровки.
pub fn calibration_samples(
    engine: &IntentEngine,
    cases: &[PredictionCase],
) -> Vec<CalibrationSample> {
    cases
        .iter()
        .filter_map(|case| {
            let prediction = engine.predict(&case.input);
            let intent = prediction.intent.as_ref()?;
            Some(CalibrationSample {
                raw: prediction.confidence.raw,
                correct: case.expected.as_deref() == Some(intent.name.as_str()),
            })
        })
        .collect()
}

/// Откалибровать движок по контрольным примерам (Шаг 9.3).
///
/// Возвращает число использованных примеров.
pub fn calibrate_engine(engine: &mut IntentEngine, cases: &[PredictionCase], bins: usize) -> usize {
    let samples = calibration_samples(engine, cases);
    let used = samples.len();
    engine.calibrate(&samples, bins);
    used
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    fn cases() -> Vec<PredictionCase> {
        vec![
            PredictionCase::new("открой брау", "app.open"),
            PredictionCase::new("запусти почту", "app.open"),
            PredictionCase::new("который час", "time.get"),
            PredictionCase::new("скажи дату", "time.get"),
            PredictionCase::new("найди файл отчёт", "file.find"),
            PredictionCase::new("поиск папки проекты", "file.find"),
            PredictionCase::new("покажи процессы", "proc.list"),
            PredictionCase::new("прочитай документ путь", "doc.read"),
            PredictionCase::new("сделай громкость на", "volume.set"),
            PredictionCase::noise("ммм ааа"),
            PredictionCase::noise("ну это самое"),
        ]
    }

    #[test]
    fn evaluation_reports_accuracy_and_mismatches() {
        let engine = IntentEngine::builtin();
        let all = cases();
        let report = evaluate(&engine, &all);
        assert_eq!(report.total, all.len());
        assert!(
            report.accuracy >= 0.9,
            "точность: {} (расхождения: {:?})",
            report.accuracy,
            report.mismatches
        );
        assert_eq!(report.false_positives, 0, "шум не даёт намерения");
    }

    #[test]
    fn calibration_makes_confidence_grounded() {
        let mut engine = IntentEngine::builtin();
        assert!(!engine.is_calibrated());
        let used = calibrate_engine(&mut engine, &cases(), 5);
        assert!(used >= 4);
        assert!(engine.is_calibrated());
        let prediction = engine.predict(&IntentInput::new("открой брау"));
        assert!(prediction.confidence.is_calibrated());
    }

    #[test]
    fn noise_case_has_no_intent() {
        let engine = IntentEngine::builtin();
        let report = evaluate(&engine, &[PredictionCase::noise("ммм ааа")]);
        assert_eq!(report.correct, 1);
    }
}
