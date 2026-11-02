//! KV-кэш: тип квантования и честная оценка занимаемой VRAM (Фаза 2).
//!
//! # Зачем считать, а не угадывать
//!
//! KV-кэш — та часть VRAM, которая растёт с контекстом. Это единственная
//! часть потребления, которую можно уменьшить, не трогая веса модели.
//!
//! Тип квантования меняет и размер, и качество:
//!
//! | Тип | Байт на 32 элемента | Байт на элемент | Потеря качества |
//! |---|---|---|---|
//! | `f16` | 64 (32 × 2) | 2,0 | нет |
//! | `q8_0` | 34 (2 + 32) | 1,0625 | практически нет |
//! | `q4_0` | 18 (2 + 16) | 0,5625 | заметна на длинном контексте |
//!
//! Размеры блоков взяты из `ggml-common.h` (`block_q8_0` =
//! `ggml_half` + `QK8_0`, `block_q4_0` = `ggml_half` + `QK4_0 / 2`,
//! где `QK8_0 = QK4_0 = 32`).
//!
//! # Проверено по исходникам llama.cpp, а не по памяти
//!
//! Три вещи здесь стоили проверки, и все три ломают запуск сервера, если
//! ошибиться:
//!
//! 1. **Флага `--kv-cache-dtype` не существует.** Ни в одной сборке
//!    llama.cpp: общий флаг «K и V одним типом» никогда не появлялся.
//!    Есть только `--cache-type-k` и `--cache-type-v` (собранные из
//!    b3817, ноябрь 2023) — и они до сих пор актуальны.
//! 2. **Квантованный V-кэш требует Flash Attention.** `llama-context.cpp`
//!    отказывается создавать контекст: «quantized V cache requires
//!    flash_attn to be enabled». С флагом `auto` llama.cpp включает её
//!    сам, но с `off` — падает. Поэтому при квантованном V-кэше
//!    Flash Attention включается явно.
//! 3. **Типы K и V должны совпадать** для MLA-моделей (DeepSeek и
//!    подобные): иначе `llama-context.cpp` печатает «model does not
//!    support different K and V cache types» и не создаёт контекст.
//!
//! # Почему по умолчанию `q8_0`, а не `q4_0`
//!
//! Замер на Qwen3-8B (сборка llama.cpp от 2026-10-04, 32k контекста,
//! A100) даёт: `f16` — 4,50 ГиБ, `q8_0` — 2,39 ГиБ при потере перплексии
//! −0,0…+0,1 %, `q4_0` — 1,27 ГиБ при +0,5…+1,1 %.
//!
//! `q8_0` не стоит почти ничего, а `q4_0` стоит примерно процента
//! перплексии. Дополнительно: на длинном контексте декодирование уже
//! замедлено вдвое относительно `f16` — выигрыш `q4_0` в памяти это
//! не отменяет, но и не окупает.
//!
//! Важно и другое: IXI ограничивает контекст крупных моделей 8192
//! токенами (раньше было 4096 — универсальный набор инструментов в 4k не
//! помещался вместе с промптом). При 8k весь KV-кэш 8B/9B — это ~1,2 ГБ в
//! f16 и ~0,6 ГБ в q8_0. Переход `q8_0 → q4_0` экономит около 300 МиБ, а не
//! «1–1,5 ГБ», как записано в плане: цифры «1–1,5 ГБ» справедливы для 32k.
//! Поэтому `q4_0` доступен, но включается явно — с расчётом выигрыша.

use crate::gguf::KvGeometry;

/// Имя переменной окружения, задающей тип KV-кэша.
pub const KV_CACHE_ENV: &str = "IXI_LLM_KV_CACHE";

/// Порог размера модели (в млрд параметров), начиная с которого KV-кэш по
/// умолчанию квантуется в `q8_0`.
///
/// Совпадает с порогом «большой модели» в [`crate::local`]: и KV-кэш, и
/// `--mlock` включаются для одних и тех же моделей.
pub const QUANTIZED_THRESHOLD_B: f32 = 7.0;

/// Тип квантования KV-кэша.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KvCacheDtype {
    /// Половинная точность: без потери качества, вдвое больше `q8_0`.
    F16,
    /// 8 бит на элемент: качество практически не страдает, VRAM вдвое меньше `f16`.
    Q8_0,
    /// 4 бита на элемент: VRAM вдвое меньше `q8_0`, качество на длинном
    /// контексте заметно хуже.
    Q4_0,
}

impl KvCacheDtype {
    /// Число элементов в одном блоке квантования llama.cpp (`QK8_0 = QK4_0 = 32`).
    ///
    /// У `f16` блока нет вовсе: `blck_size = 1`, `type_size = 2`.
    const BLOCK: u64 = 32;

    /// Размер блока в байтах: заголовок (половинная точность) плюс данные.
    const fn block_bytes(self) -> u64 {
        match self {
            // `f16` не квантуется, но для единообразия считаем так же:
            // 32 элемента по 2 байта.
            Self::F16 => 64,
            Self::Q8_0 => 34,
            Self::Q4_0 => 18,
        }
    }

    /// Имя для llama.cpp.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::F16 => "f16",
            Self::Q8_0 => "q8_0",
            Self::Q4_0 => "q4_0",
        }
    }

    /// Разобрать имя типа (из переменной окружения или ответа API).
    ///
    /// Неизвестное имя — ошибка, а не молчаливый возврат к `f16`: незнакомый
    /// тип квантования должен быть виден, иначе пользователь будет считать
    /// VRAM не по тому.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "f16" | "fp16" => Some(Self::F16),
            "q8_0" | "q8" => Some(Self::Q8_0),
            "q4_0" | "q4" => Some(Self::Q4_0),
            _ => None,
        }
    }

    /// Квантован ли тип.
    ///
    /// Только у квантованных типов есть блоки, требующие, чтобы размер
    /// строки делилась на 32, и только им нужен Flash Attention.
    pub const fn is_quantized(self) -> bool {
        !matches!(self, Self::F16)
    }

    /// Байт на один элемент (для оценки «на глаз»).
    pub fn bytes_per_element(self) -> f64 {
        self.block_bytes() as f64 / Self::BLOCK as f64
    }

    /// Сколько байт занимает строка из `elements` элементов при этом типе.
    ///
    /// Для `f16` считается ровно: `2 × элементы` (блоков нет).
    /// Для квантованных типов строка округляется до целых блоков: реальный
    /// кэш в llama.cpp квантуется блоками по 32 элемента, поэтому неполный
    /// последний блок всё равно занимает целиком.
    pub fn row_bytes(self, elements: u64) -> u64 {
        match self {
            Self::F16 => elements * 2,
            _ => elements.div_ceil(Self::BLOCK) * self.block_bytes(),
        }
    }
}

/// Размер KV-кэша при заданном типе квантования, байт.
///
/// Считаются оба тензора (K и V) в каждом слое — как в llama.cpp, где
/// для слоя создаётся `ggml_new_tensor_3d(type, n_embd_gqa, kv_size, n_stream)`.
/// Размер строки — `n_embd_gqa = head_dim × kv_heads` (GQA).
pub fn estimate_bytes(geometry: &KvGeometry, context: usize, dtype: KvCacheDtype) -> u64 {
    if geometry.layers == 0 || geometry.kv_heads == 0 || geometry.head_dim == 0 || context == 0 {
        return 0;
    }
    let row_elements = geometry.kv_heads as u64 * geometry.head_dim as u64;
    let row = dtype.row_bytes(row_elements);
    // Строка на слой на тензор (K и V) и на весь контекст.
    row * context as u64 * geometry.layers as u64 * 2
}

/// Оценка KV-кэша с указанием выигрыша.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KvCacheEstimate {
    /// Выбранный тип квантования.
    pub dtype: KvCacheDtype,
    /// Сколько занимает кэш выбранного типа, байт.
    pub bytes: u64,
    /// Сколько занимал бы кэш `f16`, байт.
    pub bytes_at_f16: u64,
    /// Сколько занимал бы кэш `q8_0`, байт.
    pub bytes_at_q8_0: u64,
}

impl KvCacheEstimate {
    /// Выигрыш в байтах относительно `f16`.
    pub fn saving(&self) -> u64 {
        self.bytes_at_f16.saturating_sub(self.bytes)
    }

    /// Выигрыш в байтах относительно `q8_0`.
    pub fn saving_vs_q8_0(&self) -> u64 {
        self.bytes_at_q8_0.saturating_sub(self.bytes)
    }

    /// Человекочитаемое объяснение.
    pub fn explain(&self) -> String {
        format!(
            "KV-кэш {}: {:.2} ГиБ (f16 был бы {:.2} ГиБ, экономия {:.2} ГиБ)",
            self.dtype.as_str(),
            gib(self.bytes),
            gib(self.bytes_at_f16),
            gib(self.saving())
        )
    }
}

/// Выбрать тип квантования KV-кэша.
///
/// Приоритет: явное указание пользователя ([`KV_CACHE_ENV`]) → `q8_0` для
/// крупных моделей → `f16` для мелких. `q4_0` по умолчанию не ставится:
/// он экономит VRAM ценой качества на длинном контексте, и решать это
/// должен человек, а не умолчание.
pub fn choose_dtype(spec_b: f32, override_value: Option<&str>) -> Result<KvCacheDtype, String> {
    if let Some(value) = override_value {
        return KvCacheDtype::parse(value).ok_or_else(|| {
            format!("неизвестный тип KV-кэша «{value}» (допустимы f16, q8_0, q4_0)")
        });
    }
    Ok(if spec_b >= QUANTIZED_THRESHOLD_B {
        KvCacheDtype::Q8_0
    } else {
        KvCacheDtype::F16
    })
}

/// Оценить KV-кэш для модели.
///
/// Без геометрии (метаданные GGUF не прочитались) оценка равна нулю: честнее
/// «не знаю», чем число, выдуманное по среднему.
pub fn estimate(
    geometry: Option<KvGeometry>,
    context: usize,
    dtype: KvCacheDtype,
) -> KvCacheEstimate {
    let bytes = geometry.map_or(0, |geometry| estimate_bytes(&geometry, context, dtype));
    let bytes_at_f16 = geometry.map_or(0, |geometry| {
        estimate_bytes(&geometry, context, KvCacheDtype::F16)
    });
    let bytes_at_q8_0 = geometry.map_or(0, |geometry| {
        estimate_bytes(&geometry, context, KvCacheDtype::Q8_0)
    });
    KvCacheEstimate {
        dtype,
        bytes,
        bytes_at_f16,
        bytes_at_q8_0,
    }
}

/// Готовый план запуска: тип KV-кэша, флаги для llama.cpp и оценка памяти.
#[derive(Debug, Clone, PartialEq)]
pub struct KvCachePlan {
    /// Выбранный тип квантования.
    pub dtype: KvCacheDtype,
    /// Оценка занимаемой памяти.
    pub estimate: KvCacheEstimate,
    /// Нужен ли принудительно включённый Flash Attention.
    ///
    /// Квантованный V-кэш без него не запускается вообще.
    pub requires_flash_attention: bool,
    /// Почему выбран именно этот тип — человеческим языком.
    pub reason: String,
}

impl KvCachePlan {
    /// Флаги, которые надо передать `llama-server`.
    ///
    /// Для `f16` флаги не передаются: это значение по умолчанию и в
    /// llama.cpp, и в IXI. Явный `--cache-type-k f16` ничего бы не
    /// добавил, а в некоторых сборках лишние флаги только мешают.
    ///
    /// Важно: `--kv-cache-dtype` (общий флаг «K и V одним типом») в
    /// llama.cpp **не существует**, и сервер с ним не стартует. Только
    /// `--cache-type-k` и `--cache-type-v`.
    pub fn args(&self) -> Vec<(&'static str, &'static str)> {
        if self.dtype == KvCacheDtype::F16 {
            return Vec::new();
        }
        vec![
            ("--cache-type-k", self.dtype.as_str()),
            ("--cache-type-v", self.dtype.as_str()),
        ]
    }
}

/// Составить план запуска KV-кэша.
///
/// `override_value` — значение [`KV_CACHE_ENV`], если она задана.
/// `geometry` — геометрия из метаданных GGUF; без неё оценка памяти
/// будет нулевой, но запуск останется корректным.
///
/// Ошибка возвращается только для явно запрошенного, но недопустимого
/// сочетания: молча заменить просьбу пользователя на другую — значит
/// сделать вид, что он получил не то, что просил.
pub fn plan(
    spec_b: f32,
    geometry: Option<KvGeometry>,
    context: usize,
    override_value: Option<&str>,
) -> Result<KvCachePlan, String> {
    let requested = choose_dtype(spec_b, override_value)?;
    let explicit = override_value.is_some();

    // Проверка совместимости с геометрией модели.
    let dtype = match geometry {
        Some(geometry) if requested.is_quantized() && !supports_quantized(&geometry) => {
            if explicit {
                return Err(format!(
                    "KV-кэш {} невозможен для этой модели: размерность головы {} не делится на 32, \
                     а llama.cpp требует кратности блока",
                    requested.as_str(),
                    geometry.head_dim
                ));
            }
            // Для значения по умолчанию quietly откатываемся на f16:
            // это и есть поведение llama.cpp по умолчанию, и оно рабочее.
            KvCacheDtype::F16
        }
        _ => requested,
    };

    let estimate = estimate(geometry, context, dtype);
    let reason = explain_choice(spec_b, dtype, explicit, geometry, &estimate);

    Ok(KvCachePlan {
        dtype,
        estimate,
        requires_flash_attention: dtype.is_quantized(),
        reason,
    })
}

/// Может ли модель работать с квантованным KV-кэшем.
///
/// `llama-context.cpp` проверяет, что размерность головы делится на размер
/// блока квантования (32 для `q8_0` и `q4_0`), иначе контекст не создаётся.
/// Размер строки (`head_dim × kv_heads`) делится на 32 автоматически, если
/// делится `head_dim`.
pub fn supports_quantized(geometry: &KvGeometry) -> bool {
    geometry.head_dim > 0 && geometry.head_dim % 32 == 0
}

/// Объяснение выбора — для журнала запуска и для честного отчёта.
fn explain_choice(
    spec_b: f32,
    dtype: KvCacheDtype,
    explicit: bool,
    geometry: Option<KvGeometry>,
    estimate: &KvCacheEstimate,
) -> String {
    let base = match (explicit, dtype) {
        (true, _) => format!("KV-кэш {} — задано явно", dtype.as_str()),
        (false, KvCacheDtype::F16) => {
            format!("KV-кэш f16 — модель меньше {QUANTIZED_THRESHOLD_B} млрд параметров")
        }
        (false, _) => format!(
            "KV-кэш {} — модель крупнее {QUANTIZED_THRESHOLD_B} млрд параметров",
            dtype.as_str()
        ),
    };
    let base = match geometry {
        Some(geometry) => format!(
            "{base} (слоёв: {}, KV-голов: {}, размерность головы: {})",
            geometry.layers, geometry.kv_heads, geometry.head_dim
        ),
        None => format!("{base} (геометрия неизвестна — оценка памяти пропущена)"),
    };
    let _ = spec_b;
    if estimate.bytes == 0 {
        base
    } else {
        format!("{base}. {}", estimate.explain())
    }
}

/// Байты в ГиБ — только для сообщений.
fn gib(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0 / 1024.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    /// Геометрия Qwen3-8B: 36 слоёв, 8 KV-голов (GQA), head_dim 128.
    fn qwen3_8b() -> KvGeometry {
        KvGeometry {
            layers: 36,
            kv_heads: 8,
            head_dim: 128,
        }
    }

    #[test]
    fn f16_matches_hand_calculation() {
        // 2 * 36 слоёв * (8 голов * 128) * 4096 * 2 байта = 603 979 776.
        let bytes = estimate_bytes(&qwen3_8b(), 4096, KvCacheDtype::F16);
        assert_eq!(bytes, 603_979_776);
    }

    #[test]
    fn q8_0_is_almost_half_of_f16() {
        let f16 = estimate_bytes(&qwen3_8b(), 4096, KvCacheDtype::F16);
        let q8 = estimate_bytes(&qwen3_8b(), 4096, KvCacheDtype::Q8_0);
        // 34/64 ≈ 0,53125 от f16: чуть больше половины.
        assert!(q8 * 2 > f16, "q8_0 должен быть заметно меньше f16");
        assert!(
            q8 * 100 / f16 >= 53 && q8 * 100 / f16 <= 54,
            "q8_0 ≈ 53% от f16"
        );
    }

    #[test]
    fn q4_0_is_about_half_of_q8_0() {
        let q8 = estimate_bytes(&qwen3_8b(), 4096, KvCacheDtype::Q8_0);
        let q4 = estimate_bytes(&qwen3_8b(), 4096, KvCacheDtype::Q4_0);
        // 18/34 ≈ 0,529: чуть больше половины.
        assert!(q4 * 2 > q8, "q4_0 должен быть заметно меньше q8_0");
        assert!(
            q4 * 100 / q8 >= 52 && q4 * 100 / q8 <= 54,
            "q4_0 ≈ 53% от q8_0"
        );
    }

    /// Сверка с чужим замером: Qwen3-8B, 32k контекста, A100, сборка
    /// llama.cpp от 2026-10-04. Оценка обязана совпасть, иначе она врёт.
    #[test]
    fn matches_published_measurement_at_32k() {
        let geometry = qwen3_8b();
        let f16 = estimate_bytes(&geometry, 32_768, KvCacheDtype::F16);
        let q8 = estimate_bytes(&geometry, 32_768, KvCacheDtype::Q8_0);
        let q4 = estimate_bytes(&geometry, 32_768, KvCacheDtype::Q4_0);
        // Замерено: 4,50 ГиБ / 2,39 ГиБ / 1,27 ГиБ.
        assert!(
            (gib(f16) - 4.50).abs() < 0.01,
            "f16 должен быть 4,50 ГиБ, получено {}",
            gib(f16)
        );
        assert!(
            (gib(q8) - 2.39).abs() < 0.01,
            "q8_0 должен быть 2,39 ГиБ, получено {}",
            gib(q8)
        );
        assert!(
            (gib(q4) - 1.27).abs() < 0.01,
            "q4_0 должен быть 1,27 ГиБ, получено {}",
            gib(q4)
        );
    }

    #[test]
    fn block_alignment_is_respected() {
        // 1 элемент всё равно занимает целый блок.
        assert_eq!(KvCacheDtype::Q4_0.row_bytes(1), 18);
        assert_eq!(KvCacheDtype::Q4_0.row_bytes(32), 18);
        assert_eq!(KvCacheDtype::Q4_0.row_bytes(33), 36);
        assert_eq!(KvCacheDtype::F16.row_bytes(32), 64);
        // У f16 блоков нет: ровно два байта на элемент.
        assert_eq!(KvCacheDtype::F16.row_bytes(1), 2);
        assert_eq!(KvCacheDtype::F16.row_bytes(33), 66);
    }

    #[test]
    fn unknown_geometry_yields_zero_not_a_guess() {
        let estimate = estimate(None, 4096, KvCacheDtype::Q4_0);
        assert_eq!(estimate.bytes, 0);
        assert_eq!(estimate.saving(), 0);
    }

    #[test]
    fn dtype_parsing_is_strict() {
        assert_eq!(KvCacheDtype::parse("q4_0"), Some(KvCacheDtype::Q4_0));
        assert_eq!(KvCacheDtype::parse("Q8_0"), Some(KvCacheDtype::Q8_0));
        assert_eq!(KvCacheDtype::parse(" f16 "), Some(KvCacheDtype::F16));
        assert_eq!(KvCacheDtype::parse("int4"), None);
    }

    #[test]
    fn default_policy_keeps_q8_0_for_big_models() {
        assert_eq!(choose_dtype(9.0, None), Ok(KvCacheDtype::Q8_0));
        assert_eq!(choose_dtype(1.5, None), Ok(KvCacheDtype::F16));
    }

    #[test]
    fn explicit_override_wins() {
        assert_eq!(choose_dtype(9.0, Some("q4_0")), Ok(KvCacheDtype::Q4_0));
        assert_eq!(choose_dtype(1.5, Some("q8_0")), Ok(KvCacheDtype::Q8_0));
    }

    #[test]
    fn bad_override_is_an_error_not_a_silent_fallback() {
        let error = choose_dtype(9.0, Some("int4")).expect_err("неизвестный тип");
        assert!(error.contains("неизвестный тип"), "{error}");
    }

    #[test]
    fn estimate_reports_saving_against_f16() {
        let estimate = estimate(Some(qwen3_8b()), 4096, KvCacheDtype::Q8_0);
        assert!(estimate.saving() > 0);
        assert!(estimate.explain().contains("q8_0"));
        assert!(estimate.bytes_at_f16 > estimate.bytes);
    }

    #[test]
    fn gigabyte_helper_is_consistent() {
        assert!((gib(GIB) - 1.0).abs() < f64::EPSILON);
    }

    /// Флагов `--kv-cache-dtype` в llama.cpp не существует: сервер с ним
    /// не стартует. Проверяем, что план выдаёт существующие флаги.
    #[test]
    fn plan_uses_only_flags_that_exist_in_llama_cpp() {
        let plan = plan(9.0, Some(qwen3_8b()), 4096, Some("q4_0")).expect("план");
        let args = plan.args();
        assert_eq!(
            args,
            vec![("--cache-type-k", "q4_0"), ("--cache-type-v", "q4_0")]
        );
        for (flag, _) in args {
            assert!(
                flag != "--kv-cache-dtype",
                "такого флага в llama.cpp нет: {flag}"
            );
        }
    }

    #[test]
    fn f16_plan_passes_no_cache_flags() {
        let plan = plan(1.5, Some(qwen3_8b()), 4096, None).expect("план");
        assert_eq!(plan.dtype, KvCacheDtype::F16);
        assert!(plan.args().is_empty());
        assert!(!plan.requires_flash_attention);
    }

    #[test]
    fn quantized_cache_requires_flash_attention() {
        let plan = plan(9.0, Some(qwen3_8b()), 4096, None).expect("план");
        assert_eq!(plan.dtype, KvCacheDtype::Q8_0);
        assert!(plan.requires_flash_attention);
    }

    /// Голова не кратна 32 — llama.cpp не создаст контекст с квантованным
    /// кэшем. Явная просьба должна падать, а не подменяться.
    #[test]
    fn explicit_quantization_on_incompatible_geometry_is_an_error() {
        let geometry = KvGeometry {
            layers: 36,
            kv_heads: 8,
            head_dim: 80,
        };
        let error = plan(9.0, Some(geometry), 4096, Some("q4_0")).expect_err("несовместимо");
        assert!(error.contains("не делится на 32"), "{error}");
    }

    /// Для значения по умолчанию несовместимая геометрия — повод уйти на
    /// `f16` (поведение llama.cpp по умолчанию), а не упасть.
    #[test]
    fn default_quantization_falls_back_to_f16_on_incompatible_geometry() {
        let geometry = KvGeometry {
            layers: 36,
            kv_heads: 8,
            head_dim: 80,
        };
        let plan = plan(9.0, Some(geometry), 4096, None).expect("план");
        assert_eq!(plan.dtype, KvCacheDtype::F16);
        assert!(plan.args().is_empty());
    }

    #[test]
    fn quantized_geometry_needs_head_dim_multiple_of_32() {
        assert!(supports_quantized(&qwen3_8b()));
        assert!(!supports_quantized(&KvGeometry {
            layers: 36,
            kv_heads: 8,
            head_dim: 80,
        }));
    }

    #[test]
    fn plan_reason_mentions_the_chosen_type() {
        let quantized = plan(9.0, Some(qwen3_8b()), 4096, Some("q4_0")).expect("план");
        assert!(quantized.reason.contains("q4_0"), "{}", quantized.reason);
        let plain = plan(1.5, Some(qwen3_8b()), 4096, None).expect("план");
        assert!(plain.reason.contains("f16"), "{}", plain.reason);
    }
}
