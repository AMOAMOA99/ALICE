//! Пороги уверенности и калибровка (Шаг 9.3).
//!
//! Численная оценка движка НЕ является вероятностью. Сырая оценка честно
//! помечается как неоткалиброванная; откалиброванное значение появляется
//! только после прогона контрольных примеров ([`Calibrator::fit`]).

use alice_tasks::RiskLevel;

use crate::intent::TaskType;

/// Пороги уверенности по уровню риска.
#[derive(Debug, Clone, PartialEq)]
pub struct Thresholds {
    /// Порог для низкого риска.
    pub low: f64,
    /// Порог для среднего риска.
    pub medium: f64,
    /// Порог для высокого риска.
    pub high: f64,
    /// Зазор неоднозначности между первым и вторым кандидатом.
    pub ambiguity_margin: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            low: 0.45,
            medium: 0.60,
            high: 0.80,
            ambiguity_margin: 0.10,
        }
    }
}

impl Thresholds {
    /// Порог для конкретного типа задачи и риска.
    ///
    /// Справочные задачи требуют меньшей уверенности (действие безопасно),
    /// коммуникация — большей (внешний эффект), опасные — самой высокой.
    pub fn for_task(&self, risk: RiskLevel, task_type: TaskType) -> f64 {
        let base = match risk {
            RiskLevel::Low => self.low,
            RiskLevel::Medium => self.medium,
            RiskLevel::High => self.high,
        };
        let adjust = match task_type {
            TaskType::Question | TaskType::Search => -0.05,
            TaskType::Capture => 0.0,
            TaskType::SystemControl => 0.0,
            TaskType::Communication => 0.05,
        };
        (base + adjust).clamp(0.0, 1.0)
    }
}

/// Уверенность в предсказании.
#[derive(Debug, Clone, PartialEq)]
pub struct Confidence {
    /// Сырая оценка движка (0..1). НЕ вероятность.
    pub raw: f64,
    /// Откалиброванная оценка (если калибровка выполнена).
    pub calibrated: Option<f64>,
    /// Описание метода/источника оценки.
    pub method: String,
}

impl Confidence {
    /// Неоткалиброванная уверенность.
    pub fn raw(value: f64) -> Self {
        Self {
            raw: value.clamp(0.0, 1.0),
            calibrated: None,
            method: "эвристическая оценка без калибровки".to_string(),
        }
    }

    /// Откалиброванная уверенность.
    pub fn calibrated(value: f64, method: &str) -> Self {
        Self {
            raw: value.clamp(0.0, 1.0),
            calibrated: Some(value.clamp(0.0, 1.0)),
            method: method.to_string(),
        }
    }

    /// Значение, которое можно считать откалиброванным.
    pub fn is_calibrated(&self) -> bool {
        self.calibrated.is_some()
    }

    /// Эффективное значение: откалиброванное, иначе сырое.
    /// Перед использованием для опасных решений проверяйте
    /// [`Confidence::is_calibrated`].
    pub fn value(&self) -> f64 {
        self.calibrated.unwrap_or(self.raw)
    }
}

/// Один контрольный пример для калибровки.
#[derive(Debug, Clone, PartialEq)]
pub struct CalibrationSample {
    /// Сырая оценка предсказания.
    pub raw: f64,
    /// Было ли основное предсказание верным.
    pub correct: bool,
}

/// Калибровка по контрольным примерам (гистограммная).
#[derive(Debug, Clone, PartialEq)]
pub struct Calibrator {
    bins: usize,
    /// Для каждого бина: (верхняя граница, эмпирическая частота верных).
    table: Vec<(f64, f64)>,
    samples: usize,
    accuracy: f64,
}

/// Минимальное число примеров для признания калибровки действительной.
pub const MIN_CALIBRATION_SAMPLES: usize = 8;

impl Calibrator {
    /// Построить калибровку по примерам. Бины равномерны по 0..1.
    /// Пустые бины наследуют ближайшую известную частоту (монотонно).
    pub fn fit(samples: &[CalibrationSample], bins: usize) -> Self {
        let bins = bins.max(1);
        let mut counts = vec![0usize; bins];
        let mut correct = vec![0usize; bins];
        let mut total_correct = 0usize;
        for s in samples {
            let idx = ((s.raw.clamp(0.0, 1.0) * bins as f64).floor() as usize).min(bins - 1);
            counts[idx] += 1;
            if s.correct {
                correct[idx] += 1;
                total_correct += 1;
            }
        }
        let overall = if samples.is_empty() {
            0.0
        } else {
            total_correct as f64 / samples.len() as f64
        };

        // Сырые частоты по бинам.
        let mut table: Vec<f64> = (0..bins)
            .map(|i| {
                if counts[i] == 0 {
                    f64::NAN
                } else {
                    correct[i] as f64 / counts[i] as f64
                }
            })
            .collect();
        // Заполняем пустые бины: вперёд — последней известной, назад — первой.
        let mut last = overall;
        for value in table.iter_mut() {
            if value.is_nan() {
                *value = last;
            } else {
                last = *value;
            }
        }
        let first = table[0];
        for value in table.iter_mut() {
            if value.is_nan() {
                *value = first;
            }
        }
        // Обратный проход: пустые в начале получают первую известную.
        let mut next = table[bins - 1];
        for i in (0..bins).rev() {
            if table[i].is_nan() {
                table[i] = next;
            } else {
                next = table[i];
            }
        }

        let table: Vec<(f64, f64)> = (0..bins)
            .map(|i| ((i + 1) as f64 / bins as f64, table[i]))
            .collect();
        Self {
            bins,
            table,
            samples: samples.len(),
            accuracy: overall,
        }
    }

    /// Откалибровать сырую оценку.
    pub fn calibrate(&self, raw: f64) -> f64 {
        let raw = raw.clamp(0.0, 1.0);
        for (upper, rate) in &self.table {
            if raw <= *upper {
                return rate.clamp(0.0, 1.0);
            }
        }
        self.table
            .last()
            .map(|(_, r)| r.clamp(0.0, 1.0))
            .unwrap_or(raw)
    }

    /// Достаточно ли данных для действительной калибровки.
    pub fn is_valid(&self) -> bool {
        self.samples >= MIN_CALIBRATION_SAMPLES
    }

    /// Число примеров.
    pub fn samples(&self) -> usize {
        self.samples
    }

    /// Точность на обучающих примерах.
    pub fn accuracy(&self) -> f64 {
        self.accuracy
    }

    /// Число бинов.
    pub fn bins(&self) -> usize {
        self.bins
    }

    /// Создать уверенность с применением калибровки,
    /// если она действительна.
    pub fn confidence_for(&self, raw: f64) -> Confidence {
        if self.is_valid() {
            Confidence::calibrated(
                self.calibrate(raw),
                &format!("калибровка по {} примерам", self.samples),
            )
        } else {
            Confidence::raw(raw)
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn thresholds_grow_with_risk_and_communication() {
        let t = Thresholds::default();
        assert!(
            t.for_task(RiskLevel::Low, TaskType::Question)
                < t.for_task(RiskLevel::Medium, TaskType::Capture)
        );
        assert!(
            t.for_task(RiskLevel::Medium, TaskType::Capture)
                < t.for_task(RiskLevel::High, TaskType::SystemControl)
        );
        // Коммуникация строже того же риска.
        assert!(
            t.for_task(RiskLevel::High, TaskType::Communication)
                > t.for_task(RiskLevel::High, TaskType::SystemControl)
        );
        // Справочные задачи мягче.
        assert!(
            t.for_task(RiskLevel::Low, TaskType::Question)
                < t.for_task(RiskLevel::Low, TaskType::Capture)
        );
    }

    #[test]
    fn raw_confidence_is_not_claimed_calibrated() {
        let c = Confidence::raw(0.73);
        assert!(!c.is_calibrated());
        assert!((c.value() - 0.73).abs() < f64::EPSILON);
    }

    #[test]
    fn calibrator_requires_enough_samples_and_maps_values() {
        let few = vec![CalibrationSample {
            raw: 0.9,
            correct: true,
        }];
        let small = Calibrator::fit(&few, 5);
        assert!(!small.is_valid());
        assert!(!small.confidence_for(0.9).is_calibrated());

        // 10 примеров: при сырой оценке ~0.9 предсказание верно в 80%.
        let mut samples = Vec::new();
        for i in 0..10 {
            samples.push(CalibrationSample {
                raw: 0.9,
                correct: i < 8,
            });
        }
        let cal = Calibrator::fit(&samples, 5);
        assert!(cal.is_valid());
        assert!((cal.accuracy() - 0.8).abs() < 1e-9);
        let c = cal.confidence_for(0.9);
        assert!(c.is_calibrated());
        assert!((c.value() - 0.8).abs() < 1e-9, "оценка откалибрована к 0.8");
    }

    #[test]
    fn empty_samples_do_not_panic() {
        let cal = Calibrator::fit(&[], 4);
        assert!(!cal.is_valid());
        assert_eq!(cal.samples(), 0);
        assert!((cal.calibrate(0.5) - 0.0).abs() < f64::EPSILON);
    }
}
