//! Профили ресурсов (Шаг 6.3 спеки) и ADR-0006 (Eco — по умолчанию).
//!
//! Eco — минимум фоновых процессов; Balanced — компромисс;
//! Performance — доступное ускорение и больший лимит параллельных задач;
//! Adaptive — динамика по нагрузке (в v1 ведёт себя как Balanced и
//! переключает ограничения при давлении памяти).
//!
//! Правило спеки (Шаг 6.6): НИКАКИХ универсальных лимитов RAM — профиль
//! задаёт только число тяжёлых задач и разрешение на фоновую работу;
//! конкретные объёмы всегда из бюджета компонента и реального снимка.

/// Профиль работы системы.
///
/// Порядок вариантов значим: профили упорядочены от строгого к свободному,
/// и карта «профиль → выбранная модель» хранится в упорядоченном виде, чтобы
/// решение о модели не зависело от порядка обхода.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Profile {
    /// Минимум фоновых процессов (по умолчанию, ADR-0006).
    Eco,
    /// Компромисс между скоростью и качеством.
    Balanced,
    /// Доступное ускорение, более высокие лимиты.
    Performance,
    /// Динамическое изменение стратегии по нагрузке.
    Adaptive,
}

impl Profile {
    /// Все профили в фиксированном порядке.
    ///
    /// Нужен там, где профили перебираются целиком: например, чтобы узнать,
    /// какие профили выбирают одну и ту же модель. Порядок фиксирован, чтобы
    /// результат не зависел от порядка обхода.
    pub const ALL: [Profile; 4] = [
        Profile::Eco,
        Profile::Balanced,
        Profile::Performance,
        Profile::Adaptive,
    ];

    /// Разбор строки конфигурации (слой пользователя/машины).
    ///
    /// # Errors
    /// Неизвестное имя профиля.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "eco" => Ok(Self::Eco),
            "balanced" => Ok(Self::Balanced),
            "performance" => Ok(Self::Performance),
            "adaptive" => Ok(Self::Adaptive),
            other => Err(format!(
                "неизвестный профиль '{other}' (допустимы eco/balanced/performance/adaptive)"
            )),
        }
    }

    /// Максимум одновременно активных тяжёлых компонентов.
    pub fn max_heavy_tasks(&self) -> usize {
        match self {
            Self::Eco => 1,
            Self::Balanced => 2,
            Self::Performance => 4,
            Self::Adaptive => 2, // до первого срабатывания давления
        }
    }

    /// Сколько необязательных фоновых операций разрешено.
    pub fn allowed_background(&self) -> usize {
        match self {
            Self::Eco => 0,
            Self::Balanced => 1,
            Self::Performance | Self::Adaptive => 2,
        }
    }

    /// Разрешено ли предварительное использование ускорения.
    pub fn use_acceleration(&self) -> bool {
        matches!(self, Self::Performance)
    }

    /// Предварительная загрузка востребованных компонентов (Performance).
    pub fn preload_first(&self) -> bool {
        matches!(self, Self::Performance)
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn eco_is_default_profile_rules() {
        assert!(Profile::parse("eco").unwrap() == Profile::Eco);
        let eco = Profile::Eco;
        assert_eq!(eco.max_heavy_tasks(), 1);
        assert_eq!(eco.allowed_background(), 0);
        assert!(!eco.use_acceleration());
        assert!(!eco.preload_first());
    }

    #[test]
    fn profiles_scale() {
        assert!(Profile::Performance.max_heavy_tasks() > Profile::Balanced.max_heavy_tasks());
        assert!(Profile::Balanced.max_heavy_tasks() > Profile::Eco.max_heavy_tasks());
        assert!(Profile::Performance.allowed_background() > Profile::Balanced.allowed_background());
        assert!(Profile::Performance.use_acceleration());
        assert!(Profile::Performance.preload_first());
    }

    #[test]
    fn parse_rejects_unknown_profile() {
        assert!(Profile::parse("turbo").is_err());
        assert!(Profile::parse("  Eco ").unwrap() == Profile::Eco);
    }

    #[test]
    fn no_universal_ram_limits_in_profiles() {
        // Профили НЕ содержат порогов RAM — только политика задач.
        // Защита спеки: каждый порог всегда из снимка машины + бюджета.
        let p = Profile::Performance;
        assert_eq!(p.max_heavy_tasks(), 4);
        assert!(core::mem::size_of_val(&p) <= 8);
    }
}
