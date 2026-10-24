//! Каталог моделей и критерии выбора (Шаг 12.2).
//!
//! Спека требует выбирать модель по качеству русского языка, скорости,
//! потреблению RAM/VRAM, качеству вызова инструментов, лицензии и возможности
//! автономной работы. Эти свойства хранятся здесь данными, а не «в голове»
//! разработчика, поэтому выбор можно объяснить и проверить тестом.

/// Оценка свойства модели.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rating {
    /// Слабо.
    Poor,
    /// Приемлемо.
    Fair,
    /// Хорошо.
    Good,
    /// Отлично.
    Excellent,
}

impl Rating {
    /// Русское название для отчётов.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Poor => "слабо",
            Self::Fair => "приемлемо",
            Self::Good => "хорошо",
            Self::Excellent => "отлично",
        }
    }
}

/// Описание модели.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelSpec {
    /// Идентификатор для выбора и журнала.
    pub id: &'static str,
    /// Имя файла GGUF.
    pub file: &'static str,
    /// Число параметров (млрд).
    pub parameters_b: f32,
    /// Квантование.
    pub quantization: &'static str,
    /// Оценка потребления RAM при работе.
    pub ram_bytes: u64,
    /// Оценка потребления VRAM при полном переносе на GPU.
    pub vram_bytes: u64,
    /// Контекстное окно в токенах.
    pub context: usize,
    /// Лицензия.
    pub license: &'static str,
    /// Качество русского языка.
    pub russian: Rating,
    /// Скорость генерации.
    pub speed: Rating,
    /// Качество вызова инструментов.
    pub tool_calls: Rating,
    /// Работает без сети.
    pub offline: bool,
    /// Понимает изображения.
    pub vision: bool,
}

impl ModelSpec {
    /// Объяснение выбора по всем критериям спеки.
    pub fn rationale(&self) -> String {
        format!(
            "{} ({} параметров, {}): русский — {}, скорость — {}, инструменты — {}, \
             RAM ≈ {:.1} ГиБ, VRAM ≈ {:.1} ГиБ, контекст {} токенов, лицензия {}, {}",
            self.id,
            self.parameters_b,
            self.quantization,
            self.russian.as_str(),
            self.speed.as_str(),
            self.tool_calls.as_str(),
            self.ram_bytes as f64 / 1024.0 / 1024.0 / 1024.0,
            self.vram_bytes as f64 / 1024.0 / 1024.0 / 1024.0,
            self.context,
            self.license,
            if self.offline {
                "автономна"
            } else {
                "требует сеть"
            }
        )
    }

    /// Помещается ли модель в доступные ресурсы.
    pub fn fits(&self, vram_available: Option<u64>, ram_available: u64) -> bool {
        // Запас 10% по VRAM и 20% по RAM: драйвер и runtime тоже что-то занимают.
        let in_vram = vram_available
            .map(|vram| self.vram_bytes <= vram.saturating_sub(vram / 10))
            .unwrap_or(false);
        let in_ram = self.ram_bytes <= ram_available.saturating_sub(ram_available / 5);
        in_vram || in_ram
    }
}

/// Каталог моделей по умолчанию.
///
/// Значения RAM/VRAM — измерения/оценки для Q4_K_M: файл плюс накладные расходы
/// runtime. Указаны только модели с открытой лицензией и автономным запуском.
pub fn builtin_catalog() -> Vec<ModelSpec> {
    vec![
        ModelSpec {
            id: "qwen2.5-0.5b-instruct-q4",
            file: "qwen2.5-0.5b-instruct-q4_k_m.gguf",
            parameters_b: 0.5,
            quantization: "Q4_K_M",
            ram_bytes: 700 * 1024 * 1024,
            vram_bytes: 600 * 1024 * 1024,
            context: 4096,
            license: "Apache-2.0",
            russian: Rating::Fair,
            speed: Rating::Excellent,
            tool_calls: Rating::Poor,
            offline: true,
            vision: false,
        },
        ModelSpec {
            id: "qwen2.5-1.5b-instruct-q4",
            file: "qwen2.5-1.5b-instruct-q4_k_m.gguf",
            parameters_b: 1.5,
            quantization: "Q4_K_M",
            ram_bytes: 1536 * 1024 * 1024,
            vram_bytes: 1400 * 1024 * 1024,
            context: 8192,
            license: "Apache-2.0",
            russian: Rating::Good,
            speed: Rating::Excellent,
            tool_calls: Rating::Good,
            offline: true,
            vision: false,
        },
        ModelSpec {
            id: "qwen2.5-3b-instruct-q4",
            file: "qwen2.5-3b-instruct-q4_k_m.gguf",
            parameters_b: 3.0,
            quantization: "Q4_K_M",
            ram_bytes: 2560 * 1024 * 1024,
            vram_bytes: 2400 * 1024 * 1024,
            context: 8192,
            license: "Apache-2.0",
            russian: Rating::Good,
            speed: Rating::Good,
            tool_calls: Rating::Good,
            offline: true,
            vision: false,
        },
        ModelSpec {
            id: "qwen3-1.7b-instruct-q4",
            file: "Qwen3-1.7B-Q4_K_M.gguf",
            parameters_b: 1.7,
            quantization: "Q4_K_M",
            ram_bytes: 1740 * 1024 * 1024,
            vram_bytes: 1600 * 1024 * 1024,
            context: 32768,
            license: "Apache-2.0",
            russian: Rating::Good,
            speed: Rating::Excellent,
            tool_calls: Rating::Good,
            offline: true,
            vision: false,
        },
        ModelSpec {
            id: "qwen3-4b-instruct-2507-q4",
            file: "qwen3-4b-instruct-2507-q4_k_m.gguf",
            parameters_b: 4.0,
            quantization: "Q4_K_M",
            ram_bytes: 3484 * 1024 * 1024,
            vram_bytes: 3072 * 1024 * 1024,
            context: 32768,
            license: "Apache-2.0",
            russian: Rating::Excellent,
            speed: Rating::Good,
            tool_calls: Rating::Excellent,
            offline: true,
            vision: false,
        },
        // Qwen3-8B Q4_K_M (4,68 ГБ) замерена 2026-10-24 на RTX 3060:
        // TTFT p50 2868 мс, полный ответ 3168 мс — в 3,3 раза медленнее 4B
        // (963 мс). Для голосового диалога это регресс, поэтому в каталог она
        // не входит: 4B остаётся выбором по умолчанию, а веса 8B лежат для
        // будущих экспериментов (`scripts/fetch_model.ps1 -Model qwen3-8b`).
        ModelSpec {
            id: "qwen2.5-7b-instruct-q4",
            file: "qwen2.5-7b-instruct-q4_k_m.gguf",
            parameters_b: 7.0,
            quantization: "Q4_K_M",
            ram_bytes: 5632 * 1024 * 1024,
            vram_bytes: 5120 * 1024 * 1024,
            context: 8192,
            license: "Apache-2.0",
            russian: Rating::Excellent,
            speed: Rating::Fair,
            tool_calls: Rating::Excellent,
            offline: true,
            vision: false,
        },
    ]
}

/// Найти модель каталога по идентификатору.
pub fn find(id: &str) -> Option<ModelSpec> {
    builtin_catalog().into_iter().find(|model| model.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_models_are_offline_licensed_and_unique() {
        let catalog = builtin_catalog();
        assert!(!catalog.is_empty());
        let mut ids = std::collections::BTreeSet::new();
        for model in &catalog {
            assert!(ids.insert(model.id), "дубликат {}", model.id);
            assert!(model.offline, "{} должна работать автономно", model.id);
            assert!(!model.license.is_empty());
            assert!(model.context >= 2048);
        }
    }

    #[test]
    fn rationale_mentions_every_spec_criterion() {
        let model = find("qwen2.5-1.5b-instruct-q4").expect("модель");
        let rationale = model.rationale();
        for expected in [
            "русский",
            "скорость",
            "инструменты",
            "RAM",
            "VRAM",
            "лицензия",
            "автономна",
        ] {
            assert!(
                rationale.contains(expected),
                "в обосновании нет '{expected}': {rationale}"
            );
        }
    }

    #[test]
    fn fit_respects_vram_and_ram_with_headroom() {
        let model = find("qwen2.5-1.5b-instruct-q4").expect("модель");
        assert!(model.fits(Some(12 * 1024 * 1024 * 1024), 32 * 1024 * 1024 * 1024));
        assert!(model.fits(None, 32 * 1024 * 1024 * 1024));
        assert!(!model.fits(Some(512 * 1024 * 1024), 1024 * 1024 * 1024));
        let large = find("qwen2.5-7b-instruct-q4").expect("модель");
        assert!(!large.fits(Some(4 * 1024 * 1024 * 1024), 4 * 1024 * 1024 * 1024));
    }

    #[test]
    fn ratings_are_ordered() {
        assert!(Rating::Poor < Rating::Fair);
        assert!(Rating::Fair < Rating::Good);
        assert!(Rating::Good < Rating::Excellent);
    }
}
