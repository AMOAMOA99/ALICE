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

/// Роль модели в системе.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelRole {
    /// Основная модель диалога: ей отвечают пользователю.
    Dialogue,
    /// Draft-модель для speculative decoding: она не отвечает сама, а лишь
    /// предсказывает токены, которые проверяет основная модель.
    Draft,
    /// Модель передачи: поднимается только по точному идентификатору
    /// (`select_exact`) на сложный запрос и гасится первым же профильным.
    /// Профильная выборка её не выбирает — иначе самая крупная модель стала
    /// бы «повседневной» и утопила бы отклик (11,5 ток/с против 40).
    Handoff,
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
    /// Умеет рассуждения (thinking/reasoning-режим).
    ///
    /// У Qwen3.5 reasoning включён по умолчанию: в голосовом диалоге это лишние
    /// секунды молчания до ответа, поэтому для голоса режим выключается явно.
    pub reasoning: bool,
    /// Роль модели.
    pub role: ModelRole,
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

/// Модель, которая обслуживает голосовой ход.
///
/// Не «самая большая» и не «самая маленькая», а именно эта. Причина в памяти:
/// на карте 12 ГиБ синтез речи занимает ≈4,8 ГиБ, и 9B (6,2 ГиБ) рядом с ним
/// не помещается — остаётся 12 − 1,6 (чужие процессы) − 6,2 − 4,8 < 0.
/// 4B (3,0 ГиБ) помещается и отвечает втрое быстрее 9B.
///
/// Модель объявлена диалоговой и без reasoning: в голосе размышление — это
/// секунды молчания перед ответом, а на вопрос вслух отвечать нужно сразу.
pub const VOICE_MODEL_ID: &str = "qwen3-4b-instruct-2507-q4";

/// Тяжёлая модель для передачи (handoff): сложный запрос гасит резидента и
/// поднимает эту, после ответа обычный запрос возвращает профильную.
///
/// Причина существования — замер на эталонной машине (RTX 3060 12 ГБ, llama.cpp
/// build 11669, ctx 8192): 18/18 задач с точным ответом против 16/18 у 9B, при
/// том что оба промаха 9B — thinking, не влезший в потолок токенов. По токену
/// 27B медленнее втрое (11,5 против 40 ток/с), но на решённую задачу быстрее:
/// полный прогон комплекта — 8:49 против 13:11 у зеркала на 9B.
///
/// Ограничения, которые держим в каталоге честно: контекст 8192 — при 16384
/// модель не помещается (запас 400 МиБ, первый запуск упал); рядом с TTS не
/// живёт — только одиночный резидент.
pub const HEAVY_MODEL_ID: &str = "qwen3.8-27b-ud-q2-xl";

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
            reasoning: false,
            role: ModelRole::Dialogue,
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
            reasoning: false,
            role: ModelRole::Dialogue,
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
            reasoning: false,
            role: ModelRole::Dialogue,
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
            reasoning: false,
            role: ModelRole::Dialogue,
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
            reasoning: false,
            role: ModelRole::Dialogue,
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
            reasoning: false,
            role: ModelRole::Dialogue,
        },
        // Qwen3.5-9B (Apache-2.0) — целевая модель поколения 3.5.
        // Особенность: reasoning-режим включён по умолчанию и в диалоге даёт
        // длинные паузы, поэтому для голоса используется `thinking: false`
        // (см. `alice_ai::thinking::disable_thinking`).
        ModelSpec {
            id: "qwen3.5-9b-instruct-q4",
            file: "Qwen3.5-9B-Q4_K_M.gguf",
            parameters_b: 9.0,
            quantization: "Q4_K_M",
            ram_bytes: 6400 * 1024 * 1024,
            // Файл 5,29 ГиБ + KV-кэш 4k контекста во Flash Attention + запас
            // под вычисления: 6,2 ГиБ. Помещается в 12 ГиБ вместе с TTS
            // (8 ГиБ) не полностью — см. `local::fits_vram` и профили ресурсов.
            vram_bytes: 6340 * 1024 * 1024,
            context: 32768,
            license: "Apache-2.0",
            russian: Rating::Excellent,
            speed: Rating::Fair,
            tool_calls: Rating::Excellent,
            offline: true,
            // Модель мультимодальная по своей природе, но локальный запуск
            // не подключает `mmproj`: без него сервер не принимает
            // изображения. Ставим `false`, чтобы выбор модели не обещал
            // зрение, которого в рантайме нет (принцип C-05).
            vision: false,
            // Reasoning-режим есть, но для голоса выключается явно.
            reasoning: true,
            role: ModelRole::Dialogue,
        },
        // Qwen3.8-27B-UD-Q2_K_XL — тяжёлая модель передачи (HEAVY_MODEL_ID).
        // Не «основная»: профильная выборка её не выбирает — она поднимается
        // только по точному идентификатору на сложный запрос, и обычный запрос
        // возвращает профильную модель. Цифры VRAM — замер на RTX 3060:
        // 11 294 МиБ под нагрузкой минус ~1 224 МиБ чужих процессов; контекст
        // 8192 — измеренный потолок (16384 не помещается). KV-кеш дешёвый:
        // 64 КиБ/токен (16 full-attention слоёв из 64).
        ModelSpec {
            id: "qwen3.8-27b-ud-q2-xl",
            file: "Qwen3.8-27B-UD-Q2_K_XL.gguf",
            parameters_b: 27.0,
            quantization: "UD-Q2_K_XL",
            ram_bytes: 11_500 * 1024 * 1024,
            vram_bytes: 10_600 * 1024 * 1024,
            context: 8192,
            license: "Apache-2.0",
            // Русские задачи решает точнее 9B (18/18 против 16/18); стиль
            // длинных русских ответов специально не проверялся — «хорошо»,
            // не «отлично».
            russian: Rating::Good,
            // 11,5 ток/с на RTX 3060 — втрое медленнее 9B.
            speed: Rating::Poor,
            // Одна проверка: корректный вызов get_weather с аргументами.
            // «Отлично» требует больше, чем один успешный тест.
            tool_calls: Rating::Good,
            offline: true,
            // Мультимодальная по природе (mmproj отдельно), но как и у 9B:
            // локальный запуск mmproj не подключает.
            vision: false,
            reasoning: true,
            role: ModelRole::Handoff,
        },
        // Qwen3.5-4B — draft-модель для speculative decoding основной 9B.
        // В диалог не включается: она нужна как «предсказатель» токенов,
        // который 9B проверяет пачками. Словарь общий с 9B (проверяется
        // по метаданным GGUF при запуске — см. `local::draft_model_for`).
        ModelSpec {
            id: "qwen3.5-4b-instruct-q4",
            file: "Qwen3.5-4B-Q4_K_M.gguf",
            parameters_b: 4.0,
            quantization: "Q4_K_M",
            ram_bytes: 3200 * 1024 * 1024,
            vram_bytes: 2900 * 1024 * 1024,
            context: 32768,
            license: "Apache-2.0",
            russian: Rating::Excellent,
            speed: Rating::Good,
            tool_calls: Rating::Excellent,
            offline: true,
            // Draft-модель: зрение ей не требуется, она только предсказывает
            // токены. То же, что и у основной модели.
            vision: false,
            reasoning: true,
            role: ModelRole::Draft,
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
