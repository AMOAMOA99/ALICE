//! Бюджет ресурсов тяжёлого компонента (Шаг 6.2 спеки).
//!
//! Каждый тяжёлый компонент объявляет предполагаемый расход RAM/VRAM,
//! требуемую загрузку CPU, время холодного запуска, время ответа,
//! возможность выгрузки и восстановления. Показатели помечаются как
//! измеренные или приблизительные — смешивать их нельзя.

use std::time::Duration;

/// Точность показателя бюджета.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precision {
    /// Показатель получен реальным измерением.
    Measured,
    /// Показатель приблизительный (оценка).
    Approximate,
}

/// Бюджет ресурсов тяжёлого компонента.
#[derive(Debug, Clone)]
pub struct ComponentBudget {
    /// Имя компонента (для журнала, планировщика и выгрузки).
    pub name: String,
    /// Предполагаемый расход RAM.
    pub ram_bytes: u64,
    /// Точность RAM-показателя.
    pub ram_precision: Precision,
    /// Предполагаемый расход VRAM (0 — не требуется).
    pub vram_bytes: u64,
    /// Точность VRAM-показателя.
    pub vram_precision: Precision,
    /// Требуемая загрузка CPU (доля, проценты от одного ядра, 1..=100).
    pub cpu_share_pct: u8,
    /// Время холодного запуска.
    pub cold_start: Duration,
    /// Время ответа.
    pub response_time: Duration,
    /// Можно ли безопасно выгрузить.
    pub unloadable: bool,
    /// Можно ли восстановить после выгрузки.
    pub recoverable: bool,
    /// Хранит ли компонент незавершённое состояние (запрет выгрузки).
    pub holds_state: bool,
    /// Исполняет ли компонент критическую операцию (запрет выгрузки).
    pub executing_critical: bool,
}

impl ComponentBudget {
    /// Лёгкий бюджет (для базовых компонентов ядра): типичный расход
    /// инструментов мегабайтового порядка, помечен как приблизительный.
    pub fn light(name: &str) -> Self {
        Self {
            name: name.to_string(),
            ram_bytes: 32 * 1024 * 1024,
            ram_precision: Precision::Approximate,
            vram_bytes: 0,
            vram_precision: Precision::Measured,
            cpu_share_pct: 20,
            cold_start: Duration::from_millis(50),
            response_time: Duration::from_millis(100),
            unloadable: true,
            recoverable: true,
            holds_state: false,
            executing_critical: false,
        }
    }

    /// Бюджет синтеза речи Qwen3-TTS Base (клон).
    ///
    /// Значения — из реального замера 0.12.0: пик VRAM 4756 **МиБ** (воркер
    /// отдаёт `vram_peak_mb`, то есть уже мебибайты), процесс Python +
    /// CUDA-контекст ≈ 2 ГБ RAM. VRAM — `Measured` (пик замера + запас 3%),
    /// RAM — `Approximate`. Синтез не хранит незавершённое состояние между
    /// запросами, поэтому компонент безопасно выгружаем.
    ///
    /// Здесь была ошибка в единицах: 4756 подставлялось как десятичные
    /// мегабайты, и бюджет выходил 4535 МиБ — **меньше** измеренного пика.
    /// Гейт на таком бюджете пропускал загрузку, которая потом не помещалась.
    /// Теперь мебибайты умножаются на 1024², и бюджет (4898 МиБ) больше пика.
    pub fn tts() -> Self {
        Self {
            name: "qwen-tts".to_string(),
            ram_bytes: 2 * 1024 * 1024 * 1024,
            ram_precision: Precision::Approximate,
            // Пик 4756 МиБ + 3%: умножение до деления, иначе теряется МиБ.
            vram_bytes: (4_756 * 1024 * 1024 * 103) / 100,
            vram_precision: Precision::Measured,
            cpu_share_pct: 60,
            cold_start: Duration::from_millis(3_500),
            response_time: Duration::from_millis(20_000),
            unloadable: true,
            recoverable: true,
            holds_state: false,
            executing_critical: false,
        }
    }

    /// Валидация бюджета (Шаг 6.2: объявления согласованы).
    ///
    /// # Errors
    /// Строка с причиной несогласованности.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("бюджет без имени".to_string());
        }
        if self.cpu_share_pct == 0 || self.cpu_share_pct > 100 {
            return Err(format!(
                "компонент '{}': доля CPU {} вне диапазона 1..=100",
                self.name, self.cpu_share_pct
            ));
        }
        if self.executing_critical && self.unloadable {
            return Err(format!(
                "компонент '{}': помечен критическим, но объявлен как выгружаемый — противоречие",
                self.name
            ));
        }
        if self.recoverable && !self.unloadable && self.holds_state {
            return Err(format!(
                "компонент '{}': заявлено восстановление без выгрузки при хранении состояния",
                self.name
            ));
        }
        Ok(())
    }

    /// Можно ли выгрузить прямо сейчас (защита критического и состояния).
    pub fn safe_to_unload(&self) -> bool {
        self.unloadable && !self.holds_state && !self.executing_critical
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn light_budget_is_valid_and_unloadable() {
        let b = ComponentBudget::light("sysinfo");
        assert!(b.validate().is_ok());
        assert!(b.safe_to_unload());
        assert_eq!(b.ram_precision, Precision::Approximate);
    }

    #[test]
    fn critical_component_cannot_be_unloadable() {
        let mut b = ComponentBudget::light("storage");
        b.executing_critical = true;
        assert!(b.validate().is_err());
        b.unloadable = false;
        assert!(b.validate().is_ok());
        assert!(!b.safe_to_unload());
    }

    #[test]
    fn cpu_share_bounds() {
        let mut b = ComponentBudget::light("x");
        b.cpu_share_pct = 0;
        assert!(b.validate().is_err());
        b.cpu_share_pct = 101;
        assert!(b.validate().is_err());
        b.cpu_share_pct = 100;
        assert!(b.validate().is_ok());
    }

    #[test]
    fn tts_budget_matches_measured_clone_and_is_valid() {
        let b = ComponentBudget::tts();
        assert!(b.validate().is_ok());
        assert!(
            b.safe_to_unload(),
            "синтез не хранит незавершённое состояние"
        );
        // Пик замера 0.12.0 — 4756 МиБ. Бюджет обязан быть больше пика, иначе
        // гейт одобрит загрузку, которая не поместится. Запас — единицы
        // процентов: 4898 МиБ (4,78 ГиБ) против 4756 МиБ.
        let peak = 4_756 * 1024 * 1024;
        assert!(b.vram_bytes > peak, "{} <= {peak}", b.vram_bytes);
        assert!(
            b.vram_bytes <= peak + peak / 20,
            "запас больше 5%: {}",
            b.vram_bytes
        );
        assert_eq!(b.vram_precision, Precision::Measured);
        assert_eq!(b.ram_precision, Precision::Approximate);
    }
}
