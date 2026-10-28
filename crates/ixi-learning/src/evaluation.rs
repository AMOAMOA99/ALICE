//! Оценка улучшений правил (Фаза 4).
//!
//! Для каждой новой версии правила прогоняются контрольные примеры:
//! измеряется точность, число ложных срабатываний и ненужных уточнений,
//! результат сравнивается с предыдущей версией. Если качество ухудшилось,
//! предыдущая версия возвращается автоматически.
//!
//! Метрики и правило применения — здесь; хранение — в `ixi-memory`.

/// Замена, означающая «здесь надо уточнить у пользователя».
///
/// Живёт в домене, потому что это смысл правила, а не строка для базы:
/// оценка отличает «правило уточнило» от «правило ответило».
pub const CLARIFY_MARKER: &str = "<уточнить>";

/// Контрольный пример: вход и ожидаемый результат.
///
/// Ожидание [`CLARIFY_MARKER`] означает, что правильным поведением
/// считается уточняющий вопрос.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlCase {
    /// Входная строка.
    pub input: String,
    /// Ожидаемый результат.
    pub expected: String,
}

impl ControlCase {
    /// Создать контрольный пример.
    pub fn new(input: impl Into<String>, expected: impl Into<String>) -> Self {
        Self {
            input: input.into(),
            expected: expected.into(),
        }
    }
}

/// Метрики версии правила на контрольных примерах.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Evaluation {
    /// Имя правила.
    pub rule_name: String,
    /// Версия.
    pub version: i64,
    /// Всего примеров.
    pub total: i64,
    /// Совпало с ожиданием.
    pub correct: i64,
    /// Ложные срабатывания (правило изменило то, что менять не следовало).
    pub false_positives: i64,
    /// Ненужные уточнения (уточнение там, где ожидался конкретный ответ).
    pub needless_clarifications: i64,
    /// Точность (0.0..1.0).
    pub accuracy: f64,
}

impl Evaluation {
    /// Суммарная «цена» ошибок (меньше — лучше).
    pub fn error_cost(&self) -> i64 {
        self.false_positives + self.needless_clarifications
    }

    /// Измерить версию правила на контрольных примерах.
    ///
    /// Считаются три вещи, и все три нужны: сколько совпало с ожиданием,
    /// сколько раз правило изменило то, что менять не следовало, и сколько
    /// раз оно уточняло там, где ждали ответа. Точность без двух последних
    /// скрывала бы правило, которое «в основном право», но мешает.
    pub fn measure(
        rule_name: &str,
        version: i64,
        pattern: &str,
        replacement: &str,
        cases: &[ControlCase],
    ) -> Self {
        let mut correct = 0i64;
        let mut false_positives = 0i64;
        let mut needless_clarifications = 0i64;
        for case in cases {
            let actual = apply(pattern, replacement, &case.input);
            if actual == case.expected {
                correct += 1;
            }
            // Ложное срабатывание: правило изменило вход, хотя менять не следовало.
            if actual != case.input && case.expected == case.input {
                false_positives += 1;
            }
            // Ненужное уточнение: правило попросило уточнить, а ждали ответа.
            if actual == CLARIFY_MARKER && case.expected != CLARIFY_MARKER {
                needless_clarifications += 1;
            }
        }
        let total = cases.len() as i64;
        let accuracy = if total == 0 {
            0.0
        } else {
            correct as f64 / total as f64
        };
        Self {
            rule_name: rule_name.to_string(),
            version,
            total,
            correct,
            false_positives,
            needless_clarifications,
            accuracy,
        }
    }
}

impl VersionComparison {
    /// Сравнить новую версию с предыдущей.
    ///
    /// Новая версия хуже, если её точность ниже, либо точность равна, но
    /// цена ошибок выше. Равная точность при большем числе ложных
    /// срабатываний — это ухудшение, которое по одной точности не видно.
    pub fn compare(new: Evaluation, previous: Option<Evaluation>) -> Self {
        let worse = previous.as_ref().is_some_and(|previous| {
            new.accuracy < previous.accuracy
                || (new.accuracy == previous.accuracy && new.error_cost() > previous.error_cost())
        });
        Self {
            rule_name: new.rule_name.clone(),
            new_version: new.version,
            previous_version: previous.as_ref().map(|previous| previous.version),
            new,
            previous,
            worse,
        }
    }
}

/// Сравнение двух версий правила.
#[derive(Debug, Clone, PartialEq)]
pub struct VersionComparison {
    /// Имя правила.
    pub rule_name: String,
    /// Новая версия.
    pub new_version: i64,
    /// Предыдущая версия (если есть).
    pub previous_version: Option<i64>,
    /// Метрики новой версии.
    pub new: Evaluation,
    /// Метрики предыдущей версии.
    pub previous: Option<Evaluation>,
    /// Ухудшилось ли качество относительно предыдущей версии.
    pub worse: bool,
}

/// Итог оценки активной версии с возможным откатом.
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackOutcome {
    /// Был ли выполнен откат.
    pub rolled_back: bool,
    /// Активная версия после оценки.
    pub active_version: i64,
    /// Сравнение версий.
    pub comparison: VersionComparison,
}

/// Применить правило к тексту: заменить `pattern` на `replacement`.
///
/// Пустой образец ничего не меняет: правило без образца — это не «заменить
/// всё», а отсутствие правила.
pub fn apply(pattern: &str, replacement: &str, input: &str) -> String {
    if pattern.is_empty() {
        input.to_string()
    } else {
        input.replace(pattern, replacement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(input: &str, expected: &str) -> ControlCase {
        ControlCase::new(input, expected)
    }

    #[test]
    fn accuracy_counts_what_matched() {
        let cases = [
            case("открой браузер", "открой firefox"),
            case("привет", "привет"),
        ];
        let measured = Evaluation::measure("rules", 1, "браузер", "firefox", &cases);
        assert_eq!(measured.total, 2);
        assert_eq!(measured.correct, 2);
        assert_eq!(measured.accuracy, 1.0);
        assert_eq!(measured.error_cost(), 0);
    }

    #[test]
    fn a_false_positive_is_counted_even_when_it_looks_harmless() {
        // Правило тронуло текст, который трогать не следовало: точность
        // это не ловит, а цена ошибки — ловит.
        let cases = [case("открой браузер", "открой браузер")];
        let measured = Evaluation::measure("rules", 1, "браузер", "firefox", &cases);
        assert_eq!(measured.correct, 0);
        assert_eq!(measured.false_positives, 1);
        assert_eq!(measured.error_cost(), 1);
    }

    #[test]
    fn a_needless_clarification_costs_too() {
        // «Уточнить» там, где ждали ответа, — это не ответ. Засчитывается
        // только полная замена: «открой <уточнить>» — другой ответ, а не
        // просьба уточнить.
        let cases = [case("браузер", "firefox")];
        let measured = Evaluation::measure("rules", 1, "браузер", CLARIFY_MARKER, &cases);
        assert_eq!(measured.needless_clarifications, 1);
        assert_eq!(measured.correct, 0);
    }

    #[test]
    fn equal_accuracy_with_more_errors_is_worse() {
        // Главное правило отката: одинаковая точность не означает
        // одинаковое качество. Точность та же, ложных срабатываний больше —
        // версия хуже, и по одной точности этого не видно.
        let mut new = Evaluation {
            rule_name: "rules".to_string(),
            version: 2,
            total: 10,
            correct: 9,
            false_positives: 3,
            needless_clarifications: 0,
            accuracy: 0.9,
        };
        let mut previous = new.clone();
        previous.version = 1;
        previous.false_positives = 0;

        let comparison = VersionComparison::compare(new.clone(), Some(previous.clone()));
        assert_eq!(comparison.previous_version, Some(1));
        assert!(comparison.worse, "{comparison:?}");

        // Обратный случай: меньше ошибок при той же точности — не хуже.
        new.false_positives = 0;
        let comparison = VersionComparison::compare(new, Some(previous));
        assert!(!comparison.worse, "{comparison:?}");
    }

    #[test]
    fn a_first_version_is_not_worse_than_nothing() {
        let first = Evaluation::measure("rules", 1, "a", "b", &[case("a", "b")]);
        let comparison = VersionComparison::compare(first, None);
        assert_eq!(comparison.previous_version, None);
        assert!(!comparison.worse);
    }

    #[test]
    fn no_cases_means_no_accuracy_claim() {
        // Пустой набор — это не «идеально»: точность 0 без примеров честнее
        // единицы, которая выглядела бы доказанной.
        let measured = Evaluation::measure("rules", 1, "a", "b", &[]);
        assert_eq!(measured.total, 0);
        assert_eq!(measured.accuracy, 0.0);
    }
}
