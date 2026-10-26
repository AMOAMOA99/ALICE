//! Составные навыки (addendum §9): из повторяющихся успешных последовательностей
//! действий предлагается проект составной процедуры. Предложение — не освоение:
//! кандидат обязан пройти проверки и согласование, прежде чем стать навыком.

use std::collections::BTreeMap;

/// Один шаг действия (инструмент + нормализованная сигнатура аргументов).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActionStep {
    /// Имя инструмента.
    pub tool: String,
    /// Нормализованная сигнатура аргументов (без значений, меняющихся от запуска).
    pub signature: String,
}

impl ActionStep {
    /// Создать шаг из имени инструмента и сигнатуры аргументов.
    pub fn new(tool: impl Into<String>, signature: impl Into<String>) -> Self {
        Self {
            tool: tool.into(),
            signature: signature.into(),
        }
    }
}

/// Кандидат в составной навык.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompositeCandidate {
    /// Стабильный id (по сигнатуре последовательности).
    pub id: String,
    /// Шаги последовательности в порядке выполнения.
    pub steps: Vec<ActionStep>,
    /// Сколько раз успешно повторена.
    pub occurrences: u64,
}

/// Правила предложения составных навыков.
#[derive(Debug, Clone, Copy)]
pub struct CompositionParams {
    /// Минимум успешных повторений для предложения.
    pub min_occurrences: u64,
    /// Минимальная длина последовательности, не участвуем в цепочках.
    pub min_length: usize,
    /// Максимальная длина, которую стоит объединять в один навык.
    pub max_length: usize,
}

impl Default for CompositionParams {
    fn default() -> Self {
        Self {
            min_occurrences: 3,
            min_length: 2,
            max_length: 8,
        }
    }
}

/// Накопитель последовательностей и генератор кандидатов.
#[derive(Debug, Clone)]
pub struct Composer {
    /// Правила предложения.
    pub params: CompositionParams,
    counts: BTreeMap<Vec<ActionStep>, u64>,
}

impl Default for Composer {
    fn default() -> Self {
        Self::new(CompositionParams::default())
    }
}

impl Composer {
    /// Накопитель с заданными правилами; наблюдений пока нет.
    pub fn new(params: CompositionParams) -> Self {
        Self {
            params,
            counts: BTreeMap::new(),
        }
    }

    /// Зафиксировать успешно завершённую последовательность.
    pub fn observe_success(&mut self, steps: &[ActionStep]) {
        if steps.len() < self.params.min_length || steps.len() > self.params.max_length {
            return;
        }
        *self.counts.entry(steps.to_vec()).or_insert(0) += 1;
    }

    /// Зафиксировать неуспешную попытку (на предложение не влияет).
    pub fn observe_failure(&mut self, _steps: &[ActionStep]) {}

    /// Кандидаты, достигшие порога повторений, по убыванию частоты.
    pub fn candidates(&self) -> Vec<CompositeCandidate> {
        let mut out: Vec<CompositeCandidate> = self
            .counts
            .iter()
            .filter(|(_, count)| **count >= self.params.min_occurrences)
            .map(|(steps, count)| CompositeCandidate {
                id: sequence_id(steps),
                steps: steps.clone(),
                occurrences: *count,
            })
            .collect();
        out.sort_by(|a, b| {
            b.occurrences
                .cmp(&a.occurrences)
                .then_with(|| a.id.cmp(&b.id))
        });
        out
    }

    /// Есть ли уже предложение именно для этой последовательности.
    pub fn has_candidate(&self, steps: &[ActionStep]) -> bool {
        self.counts.get(steps).copied().unwrap_or(0) >= self.params.min_occurrences
    }
}

/// Стабильный id по содержимому последовательности.
pub fn sequence_id(steps: &[ActionStep]) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    steps.hash(&mut hasher);
    format!("composite-{:016x}", hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq() -> Vec<ActionStep> {
        vec![
            ActionStep::new("code.read", "file"),
            ActionStep::new("shell.run", "tests"),
            ActionStep::new("git.commit", "fix"),
        ]
    }

    #[test]
    fn below_threshold_proposes_nothing() {
        let mut composer = Composer::default();
        for _ in 0..2 {
            composer.observe_success(&seq());
        }
        assert!(composer.candidates().is_empty());
    }

    #[test]
    fn repeated_success_proposes_once() {
        let mut composer = Composer::default();
        for _ in 0..3 {
            composer.observe_success(&seq());
        }
        let candidates = composer.candidates();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].steps, seq());
        assert_eq!(candidates[0].occurrences, 3);
        // Повторный вызов не плодит дубликаты.
        assert_eq!(composer.candidates().len(), 1);
    }

    #[test]
    fn short_sequences_are_ignored() {
        let mut composer = Composer::default();
        let short = vec![ActionStep::new("time.get", "")];
        for _ in 0..10 {
            composer.observe_success(&short);
        }
        assert!(composer.candidates().is_empty());
    }

    #[test]
    fn failure_does_not_advance_proposal() {
        let mut composer = Composer::default();
        for _ in 0..3 {
            composer.observe_failure(&seq());
        }
        assert!(composer.candidates().is_empty());
    }

    #[test]
    fn multiple_sequences_ranked_by_frequency() {
        let mut composer = Composer::default();
        let other = vec![
            ActionStep::new("http.get", "url"),
            ActionStep::new("http.parse", "body"),
        ];
        for _ in 0..4 {
            composer.observe_success(&other);
        }
        for _ in 0..3 {
            composer.observe_success(&seq());
        }
        let candidates = composer.candidates();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].steps, other); // чаще — выше
    }
}
