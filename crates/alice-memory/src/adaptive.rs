//! Адаптивное развитие (addendum §8): подбор сложности следующего задания по
//! накопленным результатам, а не по одному примеру.
//!
//! Правила честные: сложность повышается только при устойчиво высокой
//! успешности (с достаточным числом испытаний), снижается при систематических
//! ошибках, но не ниже минимального уровня. Одиночный результат уровень не
//! меняет.

/// Уровень сложности.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Difficulty {
    /// Простой уровень: вход без предварительных навыков.
    Easy,
    /// Средний уровень.
    Medium,
    /// Сложный уровень.
    Hard,
}

/// Пороги и минимумы для перехода.
#[derive(Debug, Clone, Copy)]
pub struct AdaptiveParams {
    /// Сколько испытаний нужно, чтобы менять уровень.
    pub min_trials: u64,
    /// Доля успехов, при которой уровень повышается.
    pub promote_rate: f64,
    /// Доля успехов, ниже которой уровень понижается.
    pub demote_rate: f64,
    /// Минимальный уровень (не опускаемся ниже).
    pub floor: Difficulty,
}

impl Default for AdaptiveParams {
    fn default() -> Self {
        Self {
            min_trials: 5,
            promote_rate: 0.9,
            demote_rate: 0.4,
            floor: Difficulty::Easy,
        }
    }
}

/// Снимок результатов по уровню.
#[derive(Debug, Clone, Copy, Default)]
pub struct LevelStats {
    /// Сколько испытаний пройдено на уровне.
    pub trials: u64,
    /// Сколько из них успешных.
    pub successes: u64,
}

impl LevelStats {
    /// Доля успехов (`0.0`, если испытаний не было).
    pub fn rate(&self) -> f64 {
        if self.trials == 0 {
            0.0
        } else {
            self.successes as f64 / self.trials as f64
        }
    }
}

/// Текущий адаптивный курс: уровень и история по уровням.
#[derive(Debug, Clone)]
pub struct AdaptiveCourse {
    /// Уровень, на котором идут текущие испытания.
    pub current: Difficulty,
    /// Пороги перехода между уровнями.
    pub params: AdaptiveParams,
    /// Накопленная статистика по каждому уровню.
    pub stats: std::collections::BTreeMap<Difficulty, LevelStats>,
}

impl AdaptiveCourse {
    /// Начать курс с указанного уровня (статистика пуста).
    pub fn start(level: Difficulty) -> Self {
        Self {
            current: level,
            params: AdaptiveParams::default(),
            stats: std::collections::BTreeMap::new(),
        }
    }

    /// Записать результат испытания на текущем уровне.
    pub fn record(&mut self, success: bool) {
        let stats = self.stats.entry(self.current).or_default();
        stats.trials += 1;
        if success {
            stats.successes += 1;
        }
        self.recompute();
    }

    /// Пересчитать уровень по накопленным данным (только при достаточном
    /// числе испытаний; иначе уровень не трогаем).
    fn recompute(&mut self) {
        let stats = self.stats.get(&self.current).copied().unwrap_or_default();
        if stats.trials < self.params.min_trials {
            return;
        }
        let rate = stats.rate();
        let next = if rate >= self.params.promote_rate {
            next_harder(self.current)
        } else if rate <= self.params.demote_rate {
            next_easier(self.current).max(self.params.floor)
        } else {
            self.current
        };
        if next != self.current {
            // Переходим на новый уровень; считаем его с чистого листа.
            self.current = next;
            self.stats.entry(next).or_default();
        }
    }
}

fn next_harder(level: Difficulty) -> Difficulty {
    match level {
        Difficulty::Easy => Difficulty::Medium,
        Difficulty::Medium => Difficulty::Hard,
        Difficulty::Hard => Difficulty::Hard,
    }
}

fn next_easier(level: Difficulty) -> Difficulty {
    match level {
        Difficulty::Easy => Difficulty::Easy,
        Difficulty::Medium => Difficulty::Easy,
        Difficulty::Hard => Difficulty::Medium,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_result_does_not_change_level() {
        let mut course = AdaptiveCourse::start(Difficulty::Medium);
        course.record(true);
        assert_eq!(course.current, Difficulty::Medium);
        course.record(false);
        assert_eq!(course.current, Difficulty::Medium);
    }

    #[test]
    fn sustained_success_promotes_but_not_above_hard() {
        let mut course = AdaptiveCourse::start(Difficulty::Medium);
        for _ in 0..5 {
            course.record(true);
        }
        assert_eq!(course.current, Difficulty::Hard);
        for _ in 0..5 {
            course.record(true);
        }
        assert_eq!(course.current, Difficulty::Hard);
    }

    #[test]
    fn systematic_failures_demote_but_not_below_floor() {
        let mut course = AdaptiveCourse::start(Difficulty::Hard);
        for _ in 0..5 {
            course.record(false);
        }
        assert_eq!(course.current, Difficulty::Medium);
        for _ in 0..5 {
            course.record(false);
        }
        assert_eq!(course.current, Difficulty::Easy);
        for _ in 0..5 {
            course.record(false);
        }
        assert_eq!(course.current, Difficulty::Easy);
    }

    #[test]
    fn middling_performance_holds_level() {
        let mut course = AdaptiveCourse::start(Difficulty::Medium);
        for i in 0..10 {
            course.record(i % 2 == 0); // 50%
        }
        assert_eq!(course.current, Difficulty::Medium);
    }
}
