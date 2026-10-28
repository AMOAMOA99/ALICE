//! Ранний старт на частичной гипотезе (Фаза 5, streaming ASR).
//!
//! # Задача
//!
//! Распознавание отдаёт гипотезу по кускам: «икси», «икси который»,
//! «икси который час». Ждать итоговый текст целиком — это ещё пауза тишины и
//! доработка хвоста. Если гипотеза уже перестала меняться, ждать нечего.
//!
//! # Почему порог по уверенности здесь не годится
//!
//! В спецификации порог сформулирован как «≥2 слова И уверенность ≥ 0.70».
//! Уверенность взять неоткуда: Vosk возвращает её только в итоговом
//! результате (`result[].conf`), а в частичной гипотезе — один текст. Поэтому
//! вместо несуществующего числа используется **устойчивость**: пока человек
//! говорит, Vosk переписывает хвост гипотезы, и как только она перестала
//! меняться на нескольких обновлениях подряд — она созрела. Это измеримо,
//! проверяемо и не требует ничего, чего у движка нет.
//!
//! # Две разные готовности
//!
//! * [`PartialReady::settled`] — гипотеза перестала меняться. Это сильное
//!   условие: по нему можно **отвечать**.
//! * Готовность вообще (`Some`) наступает и по дедлайну — «хватит ждать
//!   уточнений». По дедлайну отвечать нельзя: человек мог ещё не договорить.
//!
//! Разделение не формальность: ответ по несозревшей гипотезе — это ответ не на
//! тот вопрос, и он звучит вслух.

use std::time::Duration;

use crate::wake::normalize;

/// Настройки раннего старта.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EarlyStartConfig {
    /// Сколько слов должно быть в гипотезе, чтобы её вообще рассматривать.
    pub min_words: usize,
    /// Сколько обновлений подряд гипотеза должна не меняться.
    pub stable_updates: usize,
    /// После этого срока ждать уточнений больше не нужно.
    pub deadline: Duration,
}

impl Default for EarlyStartConfig {
    fn default() -> Self {
        Self {
            min_words: 2,
            stable_updates: 2,
            deadline: Duration::from_millis(800),
        }
    }
}

/// Созревшая гипотеза.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartialReady {
    /// Гипотеза в нормализованном виде — та же форма, что у итогового текста.
    pub hypothesis: String,
    /// Сколько в ней слов.
    pub words: usize,
    /// Сколько звука уже прошло через распознавание.
    pub elapsed: Duration,
    /// Гипотеза перестала меняться. Только в этом случае по ней можно
    /// отвечать; при `false` сработал дедлайн.
    pub settled: bool,
}

impl PartialReady {
    /// Можно ли отвечать по этой гипотезе прямо сейчас.
    pub fn answerable(&self) -> bool {
        self.settled && self.words >= 1
    }
}

/// Решение «гипотеза созрела».
///
/// Состояние одной реплики: создаётся при её начале, [`EarlyStart::reset`] —
/// при следующей. Внутри нет часов: время передаёт вызывающий, поэтому
/// проверки детерминированы.
#[derive(Clone, Debug)]
pub struct EarlyStart {
    config: EarlyStartConfig,
    /// Прошлая нормализованная гипотеза.
    last: String,
    /// Сколько раз подряд она повторилась (1 — пришла впервые).
    repeats: usize,
    /// Гипотеза, по которой уже стартовали.
    ready: Option<String>,
}

impl EarlyStart {
    /// Новое состояние с настройками.
    pub fn new(config: EarlyStartConfig) -> Self {
        Self {
            config,
            last: String::new(),
            repeats: 0,
            ready: None,
        }
    }

    /// Действующие настройки.
    pub fn config(&self) -> &EarlyStartConfig {
        &self.config
    }

    /// Начать реплику заново.
    pub fn reset(&mut self) {
        self.last.clear();
        self.repeats = 0;
        self.ready = None;
    }

    /// Новая гипотеза. `elapsed` — сколько звука уже прошло через движок.
    ///
    /// Возвращает `Some` **один раз за реплику**: повторный старт по той же
    /// реплике не нужен и только дублировал бы ответ.
    pub fn observe(&mut self, hypothesis: &str, elapsed: Duration) -> Option<PartialReady> {
        let normalized = normalize(hypothesis);
        if normalized.is_empty() {
            // Пустая гипотеза — это не «стабильная гипотеза»: она ничего не
            // утверждает, и отвечать по ней нечего.
            return None;
        }
        if normalized == self.last {
            self.repeats = self.repeats.saturating_add(1);
        } else {
            self.last = normalized.clone();
            self.repeats = 1;
        }
        if self.ready.is_some() {
            return None;
        }

        let words = normalized.split_whitespace().count();
        let settled = self.repeats >= self.config.stable_updates.max(1);
        let due = words >= self.config.min_words.max(1) && settled;
        let overdue = elapsed >= self.config.deadline;
        if !(due || overdue) {
            return None;
        }
        self.ready = Some(normalized.clone());
        Some(PartialReady {
            hypothesis: normalized,
            words,
            elapsed,
            settled,
        })
    }

    /// Гипотеза, по которой уже стартовали.
    pub fn ready_hypothesis(&self) -> Option<&str> {
        self.ready.as_deref()
    }

    /// Совпал ли итоговый текст с той гипотезой, по которой стартовали.
    ///
    /// `true`, если старта не было: тогда расходиться нечему.
    pub fn agrees_with_ready(&self, final_text: &str) -> bool {
        match &self.ready {
            None => true,
            Some(ready) => agrees(ready, final_text),
        }
    }
}

/// Совпадают ли две фразы с точностью до регистра и пунктуации.
///
/// Сравнение строгое — по всем словам. Итог с лишним словом в конце означает,
/// что человек договорил после того, как мы начали отвечать: это расхождение,
/// а не совпадение.
pub fn agrees(left: &str, right: &str) -> bool {
    normalize(left) == normalize(right)
}

/// Сколько слов в фразе.
pub fn word_count(text: &str) -> usize {
    normalize(text).split_whitespace().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    /// Прокормить последовательность гипотез, возвращая все старты.
    fn feed(start: &mut EarlyStart, hypotheses: &[(&str, u64)]) -> Vec<PartialReady> {
        hypotheses
            .iter()
            .filter_map(|(text, at)| start.observe(text, ms(*at)))
            .collect()
    }

    #[test]
    fn a_stable_hypothesis_starts_early() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        let ready = feed(
            &mut start,
            &[
                ("икси", 250),
                ("икси который", 500),
                ("икси который час", 750),
            ],
        );
        // «икси который час» пришло первый раз — ещё не стабильно.
        assert!(ready.is_empty(), "{ready:?}");
        let ready = feed(&mut start, &[("икси который час", 1000)]);
        assert_eq!(ready.len(), 1);
        assert!(
            ready[0].settled,
            "два одинаковых обновления — это устойчивость"
        );
        assert_eq!(ready[0].hypothesis, "икси который час");
        assert_eq!(ready[0].words, 3);
        assert!(ready[0].answerable());
    }

    #[test]
    fn one_word_waits_for_the_deadline() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        // Одно слово повторяется сколько угодно — порога в два слова нет.
        let ready = feed(&mut start, &[("стоп", 200), ("стоп", 400), ("стоп", 600)]);
        assert!(
            ready.is_empty(),
            "до дедлайна одно слово не стартует: {ready:?}"
        );
        let ready = feed(&mut start, &[("стоп", 900)]);
        assert_eq!(ready.len(), 1);
        // Слово одно, но оно не менялось: гипотеза устойчива, по ней можно
        // отвечать — дедлайн здесь ни при чём.
        assert!(ready[0].settled);
        assert!(ready[0].answerable());
    }

    #[test]
    fn the_deadline_starts_a_hypothesis_that_is_still_changing() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        let ready = feed(
            &mut start,
            &[
                ("привет", 300),
                ("привет как", 600),
                ("привет как дела", 900),
            ],
        );
        assert_eq!(ready.len(), 1, "дедлайн 800 мс должен сработать: {ready:?}");
        assert!(!ready[0].settled, "гипотеза всё ещё меняется");
        assert!(
            !ready[0].answerable(),
            "по дедлайну отвечать нельзя: человек мог не договорить"
        );
    }

    #[test]
    fn a_changing_hypothesis_does_not_become_stable() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        let ready = feed(
            &mut start,
            &[
                ("икси который", 250),
                ("икси который час", 500),
                ("икси который час в лондоне", 750),
            ],
        );
        assert!(ready.is_empty(), "гипотеза всё время меняется: {ready:?}");
    }

    #[test]
    fn early_start_happens_once_per_utterance() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        let ready = feed(
            &mut start,
            &[
                ("который час", 250),
                ("который час", 500),
                ("который час", 750),
                ("который час", 1000),
            ],
        );
        assert_eq!(ready.len(), 1, "старт должен быть один: {ready:?}");
        assert_eq!(start.ready_hypothesis(), Some("который час"));
    }

    #[test]
    fn a_new_utterance_can_start_again() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        feed(&mut start, &[("который час", 250), ("который час", 500)]);
        assert!(start.ready_hypothesis().is_some());
        start.reset();
        assert!(start.ready_hypothesis().is_none());
        let ready = feed(&mut start, &[("какое число", 250), ("какое число", 500)]);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].hypothesis, "какое число");
    }

    #[test]
    fn an_empty_hypothesis_never_starts() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        let ready = feed(
            &mut start,
            &[("", 100), ("   ", 200), ("!!!", 300), ("", 5000)],
        );
        assert!(ready.is_empty(), "пустота не гипотеза: {ready:?}");
    }

    #[test]
    fn the_final_agrees_with_the_hypothesis_it_started_from() {
        let mut start = EarlyStart::new(EarlyStartConfig::default());
        feed(&mut start, &[("который час", 250), ("который час", 500)]);
        assert!(start.agrees_with_ready("Который час?"));
        assert!(
            !start.agrees_with_ready("который час в лондоне"),
            "лишнее слово в конце — это расхождение"
        );
    }

    #[test]
    fn without_an_early_start_there_is_nothing_to_disagree_with() {
        let start = EarlyStart::new(EarlyStartConfig::default());
        assert!(start.agrees_with_ready("что угодно"));
    }

    #[test]
    fn comparison_ignores_case_punctuation_and_yo() {
        assert!(agrees("Икси, который час!", "икси который час"));
        assert!(agrees("ещё раз", "еще раз"));
        assert!(!agrees("икси который час", "икси который"));
        assert_eq!(word_count("  Икси,   который  час! "), 3);
        assert_eq!(word_count(""), 0);
    }

    #[test]
    fn a_zero_stability_setting_still_needs_one_update() {
        // Настройка «не требовать устойчивости» не должна означать «стартовать
        // на пустоте»: минимум — одно непустое обновление.
        let mut start = EarlyStart::new(EarlyStartConfig {
            min_words: 1,
            stable_updates: 0,
            deadline: Duration::from_secs(10),
        });
        let ready = feed(&mut start, &[("привет", 100)]);
        assert_eq!(ready.len(), 1);
        assert!(ready[0].settled);
    }
}
