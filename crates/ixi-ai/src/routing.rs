//! Маршрутизация запроса между основной и малой моделью (Фаза 2).
//!
//! # Зачем это нужно
//!
//! Основная модель (`qwen3.5-9b`) отвечает за всё: она лучше держит
//! инструкции, вызовы инструментов и русский язык. Но на короткую реплику она
//! тратит те же секунды, что и на сложный разбор: замер 2026-10-24 на RTX 3060
//! дал 3168 мс на полный ответ 8B против 963 мс у 4B. Простые реплики — это
//! заметная доля диалога, и платить за них втрое дороже незачем.
//!
//! # Решение из двух независимых ворот
//!
//! Малая модель помогает, только если она **уже загружена**. Загрузка 4B с
//! диска — это секунды, а экономия на одном коротком ответе — секунда-две.
//! Поэтому [`Router::decide`] спрашивает две вещи по отдельности:
//!
//! 1. Просьба действительно простая? — [`classify`].
//! 2. Малая модель помещается рядом с основной? — [`Router::plan`], и это
//!    вопрос к [`ixi_resources::VramArbiter`], а не догадка.
//!
//! Если вторые ворота не пройдены, ответ идёт на основной модели. Это не
//! деградация, а дешёвый выбор: одна загрузка ради одного короткого ответа
//! дороже, чем ответ на уже загруженной модели.
//!
//! # Классификатор — правила, а не обученная модель
//!
//! Обученного классификатора здесь нет и не будет, пока нет разметки реальных
//! диалогов. Набор правил подобран консервативно: ошибка в сторону основной
//! модели стоит секунд задержки, ошибка в сторону малой — качества ответа и,
//! что хуже, неверного вызова инструмента. Замер 2026-10-25: 4B путала
//! инструменты и открывала пустой браузер вместо сайта. Поэтому любая просьба
//! с глаголом действия уходит на основную модель, даже если она в три слова.
//!
//! # Состояние малой модели
//!
//! `FastState` — это факт, а не решение: загружена малая модель или нет.
//! Загружает и выгружает её вызывающий (в runtime — по лизам арбитра),
//! а [`Router`] только решает, куда отправить конкретный запрос.

use crate::catalog::{ModelSpec, Rating};
use crate::context::ContextBudget;
use crate::local;
use ixi_resources::{LeaseRequest, Priority, SystemSnapshot, VramArbiter};

/// Имя переменной, управляющей маршрутизацией.
///
/// Значения: `off` — выключено, `auto` (по умолчанию) — только на уже
/// загруженную малую модель, `warm` — разрешено загрузить малую модель под
/// простой запрос.
pub const ROUTING_ENV: &str = "IXI_AI_ROUTING";

/// Порог «короткой реплики» в символах.
///
/// 60 символов — это примерно десять слов: приветствие, вопрос о времени,
/// короткая просьба. Всё, что длиннее, — уже задача, и её ведёт основная
/// модель. Порог взят из прежнего классификатора runtime (`chars <= 60`),
/// чтобы вынос правил в общий крейт не сдвинул поведение молча.
pub const SIMPLE_REQUEST_CHARS: usize = 60;

/// Порог «большого контекста» в токенах.
///
/// При потолке 4096 токенов у основной модели запрос на 1024 токена оставляет
/// меньше трёх четвертей окна на ответ и историю; такой диалог ведёт основная
/// модель.
pub const LARGE_PROMPT_TOKENS: usize = 1024;

/// Глаголы действия.
///
/// Это самый ненадёжный класс для малых моделей: они путают имена
/// инструментов и аргументы. Список — не «слова для вида»: он закрывает
/// измеренный отказ 4B (пустой браузер вместо сайта).
const ACTION_MARKERS: [&str; 26] = [
    "открой",
    "запусти",
    "закрой",
    "нажми",
    "введи",
    "найди",
    "покажи",
    "переключ",
    "сверни",
    "вставь",
    "удали",
    "создай",
    "сохрани",
    "скопируй",
    "перейди",
    "скачай",
    "установи",
    "отправь",
    "напиши",
    "напомни",
    "включи",
    "зайди",
    "перейди",
    "воспроизведи",
    "поищи",
    "покажи сайт",
];

/// Признаки анализа, кода и объяснений.
///
/// Здесь малая модель не просто отвечает хуже — она отвечает уверенно и
/// неверно, а пользователь этого не видит.
const HARD_MARKERS: [&str; 14] = [
    "код",
    "программ",
    "проанализ",
    "объясни",
    "спланируй",
    "почему",
    "сравни",
    "архитектур",
    "алгоритм",
    "отлад",
    "ошибк",
    "рефактор",
    "пошагово",
    "докажи",
];

/// Признаки того, что пользователь поправляет предыдущий ответ.
///
/// Такой ход — не новая просьба, а сигнал «прошлый ответ не подошёл».
/// Отвечать на него малой моделью значит, скорее всего, повторить ошибку.
const CORRECTION_MARKERS: [&str; 8] = [
    "не то",
    "не так",
    "неправильно",
    "неверно",
    "я имел в виду",
    "переделай",
    "исправь",
    "ты ошибся",
];

/// Куда отправить запрос.
///
/// Ровно два значения, потому что в системе ровно два возможных действия:
/// ответить основной моделью или малой. Третьего («отправить в облако»)
/// в автономном режиме нет.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Основная модель: качество важнее задержки.
    Main,
    /// Малая модель: задержка важнее глубины.
    Fast,
}

impl Tier {
    /// Имя для журнала и интерфейса.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Main => "основная",
            Self::Fast => "малая",
        }
    }
}

/// Форма запроса — всё, что нужно классификатору.
///
/// Намеренно мало полей: каждое поле — это решение, которое можно проверить
/// тестом. Поля, которые ничего не меняют, здесь не хранятся.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape<'a> {
    /// Текст последней реплики пользователя.
    pub text: &'a str,
    /// Оценка размера всего запроса в токенах (история плюс инструкции).
    pub prompt_tokens: usize,
    /// В контексте есть данные из внешнего мира (страница, файл, экран).
    pub untrusted: bool,
}

impl<'a> Shape<'a> {
    /// Форма по одной реплике: контекст считается по её длине.
    pub fn new(text: &'a str) -> Self {
        Self {
            text,
            prompt_tokens: estimate_tokens(text),
            untrusted: false,
        }
    }

    /// Указать фактический размер запроса в токенах.
    pub fn with_prompt_tokens(mut self, tokens: usize) -> Self {
        self.prompt_tokens = tokens;
        self
    }

    /// Отметить, что в контексте есть внешние (недоверенные) данные.
    pub fn with_untrusted(mut self, untrusted: bool) -> Self {
        self.untrusted = untrusted;
        self
    }
}

/// Оценка числа токенов по длине текста.
///
/// Токенизатора моделей у нас нет, поэтому используется то же отношение
/// «символов на токен», что и в [`ContextBudget`]: одно правило на весь крейт
/// вместо двух разных догадок.
pub fn estimate_tokens(text: &str) -> usize {
    ContextBudget::local_default().estimate(text.chars().count())
}

/// Результат классификации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    /// Куда отправить запрос по сложности.
    pub tier: Tier,
    /// Почему решено именно так (хотя бы одна причина всегда).
    pub reasons: Vec<&'static str>,
}

impl Classification {
    /// Причины одной строкой для журнала.
    pub fn explain(&self) -> String {
        self.reasons.join("; ")
    }
}

/// Классифицировать запрос по форме.
///
/// Правила применяются все сразу, и любое сработавшее отправляет запрос на
/// основную модель: список причин в [`Classification::reasons`] показывает,
/// сколько их было. Отсутствие причин — единственный путь к малой модели.
pub fn classify(shape: &Shape<'_>) -> Classification {
    let mut reasons = Vec::new();
    let trimmed = shape.text.trim();

    // Пустая просьба — это ошибка вызывающего, а не «простой запрос».
    // Отвечать на неё малой моделью значит маскировать ошибку.
    if trimmed.is_empty() {
        return Classification {
            tier: Tier::Main,
            reasons: vec!["пустая просьба"],
        };
    }

    // Внешние данные в контексте — вопрос безопасности, а не скорости.
    // Малая модель хуже отличает инструкцию от данных и легче поддаётся
    // тому, что написано на странице (см. §10.2 «Происхождение инструкции»).
    if shape.untrusted {
        reasons.push("в контексте есть данные из внешнего мира");
    }
    if shape.prompt_tokens > LARGE_PROMPT_TOKENS {
        reasons.push("большой контекст");
    }
    if trimmed.chars().count() > SIMPLE_REQUEST_CHARS {
        reasons.push("просьба длиннее короткой реплики");
    }

    let lower = trimmed.to_lowercase();
    if contains_any(&lower, &HARD_MARKERS) {
        reasons.push("нужен анализ, код или объяснение");
    }
    if contains_any(&lower, &ACTION_MARKERS) {
        reasons.push("просьба выполнить действие");
    }
    if contains_any(&lower, &CORRECTION_MARKERS) {
        reasons.push("пользователь поправляет предыдущий ответ");
    }

    if reasons.is_empty() {
        return Classification {
            tier: Tier::Fast,
            reasons: vec!["короткая реплика без признаков анализа и действий"],
        };
    }
    Classification {
        tier: Tier::Main,
        reasons,
    }
}

fn contains_any(text: &str, markers: &[&'static str]) -> bool {
    markers.iter().any(|marker| text.contains(marker))
}

/// Признаки многошаговой работы, которой мало основной модели.
const HEAVY_MARKERS: [&str; 8] = [
    "докажи",
    "пошагово реши",
    "реши задачу",
    "напиши программу",
    "напиши функцию",
    "напиши скрипт",
    "реализуй",
    "оптимизируй",
];

/// Нужна ли этому запросу тяжёлая модель (передача, `HEAVY_MODEL_ID`).
///
/// Отдельно от [`classify`]: tier отвечает «малая или основная», а тяжёлая —
/// не «ещё более основная», а другой механизм: подъём по точному
/// идентификатору с остановкой резидента и возвратом после ответа.
///
/// Правило сознательно узкое: маркер многошаговой работы И просьба не
/// короткая. Одно слово на короткой реплике («докажи, что 2+2=4») передачи
/// не заслуживает — подъём тяжёлой модели стоит десятки секунд, и ложные
/// срабатывания дороже, чем у основной модели.
pub fn wants_heavy(shape: &Shape<'_>) -> bool {
    let trimmed = shape.text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let long_enough =
        trimmed.chars().count() > SIMPLE_REQUEST_CHARS || shape.prompt_tokens > LARGE_PROMPT_TOKENS;
    long_enough && contains_any(&trimmed.to_lowercase(), &HEAVY_MARKERS)
}

/// Политика маршрутизации.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Маршрутизация включена.
    pub enabled: bool,
    /// Разрешено загружать малую модель под простой запрос.
    ///
    /// По умолчанию нет: загрузка модели ради одного короткого ответа дороже,
    /// чем сам ответ на уже загруженной модели.
    pub allow_cold_switch: bool,
}

impl Default for Policy {
    fn default() -> Self {
        Self::resident_only()
    }
}

impl Policy {
    /// Только на уже загруженную малую модель (значение по умолчанию).
    pub const fn resident_only() -> Self {
        Self {
            enabled: true,
            allow_cold_switch: false,
        }
    }

    /// Маршрутизация выключена.
    pub const fn off() -> Self {
        Self {
            enabled: false,
            allow_cold_switch: false,
        }
    }

    /// Разрешить загрузку малой модели под простой запрос.
    pub const fn with_cold_switch(mut self) -> Self {
        self.allow_cold_switch = true;
        self
    }

    /// Разобрать значение [`ROUTING_ENV`].
    ///
    /// Неизвестное значение трактуется как `auto`: политика не должна падать
    /// из-за опечатки в переменной окружения, но и включать лишнее не должна.
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "no" => Self::off(),
            "warm" | "switch" => Self::resident_only().with_cold_switch(),
            _ => Self::resident_only(),
        }
    }

    /// Политика из окружения процесса.
    pub fn from_env() -> Self {
        std::env::var(ROUTING_ENV)
            .map(|value| Self::parse(&value))
            .unwrap_or_else(|_| Self::resident_only())
    }
}

/// Состояние малой модели — факт, а не решение.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FastState {
    /// Не загружена: чтобы её использовать, нужна загрузка с диска.
    Cold,
    /// Загружена и отвечает.
    Resident,
}

/// Как малая модель соотносится с основной на этой машине.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Обе модели помещаются в VRAM одновременно: переключение бесплатно.
    Resident,
    /// Рядом с основной малая не помещается; её запуск требует выгрузки
    /// основной модели.
    Switch,
    /// Маршрутизация невозможна (нет модели, нет VRAM, выключена политикой).
    Off,
}

/// Решение по конкретному запросу.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// Куда отправить запрос.
    pub tier: Tier,
    /// Почему — для журнала, интерфейса и тестов.
    pub reason: String,
}

impl Decision {
    /// Запрос уходит на малую модель.
    pub fn is_fast(&self) -> bool {
        self.tier == Tier::Fast
    }
}

/// Во сколько раз малая модель должна быть меньше основной.
///
/// «Меньше на 20 %» — это не малая модель: 7B рядом с 9B отвечает почти так же
/// медленно, а места занимает почти столько же. Порог в половину отсекает
/// такие пары и оставляет только те, где выигрыш в скорости вообще возможен.
pub const MAX_FAST_RATIO: f32 = 0.5;

/// Кандидаты в малую модель, лучшие первыми.
///
/// Порядок: сначала своё семейство (общий словарь — одинаковое поведение на
/// том же системном тексте), внутри семейства — от крупной к мелкой: качество
/// важнее скорости, потому что классификатор ошибается. Модели без надёжного
/// вызова инструментов не рассматриваются вовсе: агентский цикл — основной
/// режим работы IXI.
pub fn fast_candidates(main: &ModelSpec, catalog: &[ModelSpec]) -> Vec<ModelSpec> {
    let family = family_of(main.id);
    let ceiling = main.parameters_b * MAX_FAST_RATIO;
    let mut same_family = Vec::new();
    let mut other = Vec::new();
    for model in catalog {
        if model.id == main.id || model.parameters_b > ceiling {
            continue;
        }
        if model.tool_calls < Rating::Good {
            continue;
        }
        if family_of(model.id) == family {
            same_family.push(model.clone());
        } else {
            other.push(model.clone());
        }
    }
    sort_by_size_desc(&mut same_family);
    sort_by_size_desc(&mut other);
    same_family.extend(other);
    same_family
}

/// Семейство модели по идентификатору: `qwen3.5-9b-abliterated-q4` → `qwen3.5`.
fn family_of(id: &str) -> &str {
    id.split('-').next().unwrap_or(id)
}

fn sort_by_size_desc(models: &mut [ModelSpec]) {
    models.sort_by(|left, right| {
        right
            .parameters_b
            .partial_cmp(&left.parameters_b)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
}

/// Решатель маршрутизации: что помещается и что разрешено.
///
/// Создаётся один раз (при старте), потому что ответ на «помещается ли вторая
/// модель» меняется только вместе с составом процессов.
#[derive(Debug, Clone)]
pub struct Router {
    mode: Mode,
    fast: Option<ModelSpec>,
    policy: Policy,
    reason: String,
}

impl Router {
    /// Спланировать маршрутизацию по снимку ресурсов.
    ///
    /// `candidates` — результат [`fast_candidates`], уже отфильтрованный по
    /// установленным моделям. `reserve_bytes` — VRAM, которую нельзя занимать
    /// (резерв под синтез речи): её держатель невытесняем, иначе пропадёт голос.
    ///
    /// Используется общий на процесс журнал VRAM: он знает, какие модели
    /// IXI уже держит, иначе собственная память посчиталась бы дважды.
    pub fn plan(
        main: &ModelSpec,
        candidates: &[ModelSpec],
        snapshot: &SystemSnapshot,
        reserve_bytes: u64,
        policy: Policy,
    ) -> Self {
        Self::plan_in(
            ixi_resources::arbiter::shared(),
            main,
            candidates,
            snapshot,
            reserve_bytes,
            policy,
        )
    }

    /// То же, но со своим журналом VRAM.
    ///
    /// `journal` — журнал, который знает о наших резидентных моделях. Из
    /// снимка драйвера вычитается именно наша память: иначе она посчиталась
    /// бы дважды — драйвер её уже видит, а ниже она ещё и занимается лизами.
    pub fn plan_in(
        journal: &VramArbiter,
        main: &ModelSpec,
        candidates: &[ModelSpec],
        snapshot: &SystemSnapshot,
        reserve_bytes: u64,
        policy: Policy,
    ) -> Self {
        if !policy.enabled {
            return Self::unavailable(
                policy,
                format!("маршрутизация выключена ({ROUTING_ENV}=off)"),
            );
        }
        let Some(gpu) = snapshot.gpu.as_ref() else {
            return Self::unavailable(
                policy,
                "видеокарта не обнаружена: две модели одновременно не помещаются".to_string(),
            );
        };
        let Some(capacity) = gpu.vram_bytes else {
            return Self::unavailable(
                policy,
                "объём VRAM неизвестен: поместится ли вторая модель — проверить нечем".to_string(),
            );
        };
        if candidates.is_empty() {
            return Self::unavailable(policy, "малая модель не установлена".to_string());
        }

        let arbiter = VramArbiter::new(capacity);
        // Занятое чужими процессами: арбитр его не вытесняет никогда.
        //
        // Из снимка драйвера вычитается наша собственная резидентная память:
        // иначе она посчиталась бы дважды — драйвер её уже видит, а ниже она
        // ещё и занимается лизами. `external_used` в арбитре означает именно
        // «процессы вне IXI», и это должны быть они одни.
        let own_resident = journal.resident_bytes();
        let foreign = gpu
            .used_vram_bytes
            .unwrap_or(0)
            .saturating_sub(own_resident);
        arbiter.set_external_used(foreign);

        // Резерв под синтез речи невытесняем: без него пропадает голос, а это
        // основная функция IXI. Вторая модель обязана помещаться *рядом*.
        //
        // Лиза здесь — это **требование** памяти под синтез, а не замер
        // того, что он занял. Если модель синтеза уже в памяти, её считает
        // драйвер (см. выше) и лиза на ту же сумму была бы вторым вычетом.
        let _speech = match arbiter.acquire(
            &LeaseRequest::new(
                format!("{}reserve", ixi_resources::SPEECH_OWNER_PREFIX),
                Priority::Voice,
                reserve_bytes,
            )
            .not_evictable(),
        ) {
            Ok(lease) => lease,
            Err(denied) => {
                return Self::unavailable(
                    policy,
                    format!("резерв под синтез речи не помещается: {}", denied.reason),
                );
            }
        };

        let main_lease = match arbiter.acquire(
            &LeaseRequest::new(
                local::llm_owner(main.id),
                Priority::Interactive,
                main.vram_bytes,
            )
            .not_evictable(),
        ) {
            Ok(lease) => lease,
            Err(denied) => {
                // Не «модель не запустится»: без второй модели она прекрасно
                // работает частично на CPU (`local::plan_offload`). Речь о том,
                // что для маршрутизации нужны *две резидентные* модели.
                return Self::unavailable(
                    policy,
                    format!(
                        "основная модель не помещается в VRAM целиком, \
                         а маршрутизация требует обе модели резидентными: {}",
                        denied.reason
                    ),
                );
            }
        };

        // Свободное место до загрузки малой модели — его и называем в причине:
        // цифра «после загрузки» описывала бы уже случившееся, а не запас.
        let free_next_to_main = arbiter.available();

        // Первый проход: малая модель рядом с основной. Приоритет `Background`
        // не случаен — малая модель это оптимизация, и её должны вытеснять
        // первой (голос и диалог важнее).
        let mut last_denied = String::new();
        for candidate in candidates {
            let request =
                LeaseRequest::new(candidate.id, Priority::Background, candidate.vram_bytes);
            match arbiter.acquire(&request) {
                Ok(_lease) => {
                    return Self {
                        mode: Mode::Resident,
                        fast: Some(candidate.clone()),
                        policy,
                        reason: format!(
                            "малая модель '{}' помещается рядом с основной (запас {} МБ)",
                            candidate.id,
                            mib(free_next_to_main)
                        ),
                    };
                }
                Err(denied) => last_denied = denied.reason,
            }
        }

        // Второй проход: малая модель *вместо* основной. Это режим смены
        // сервера — дорогой, но возможный; политика решает, разрешать ли его.
        drop(main_lease);
        for candidate in candidates {
            let request =
                LeaseRequest::new(candidate.id, Priority::Background, candidate.vram_bytes);
            if arbiter.acquire(&request).is_ok() {
                return Self {
                    mode: Mode::Switch,
                    fast: Some(candidate.clone()),
                    policy,
                    reason: format!(
                        "малая модель '{}' помещается только вместо основной: \
                         смена модели требует выгрузки основной и новой загрузки",
                        candidate.id
                    ),
                };
            }
        }

        Self::unavailable(
            policy,
            format!("малая модель не помещается в VRAM даже вместо основной: {last_denied}"),
        )
    }

    /// Спланировать с настройками по умолчанию (резерв TTS и окружение).
    pub fn plan_with_defaults(
        main: &ModelSpec,
        candidates: &[ModelSpec],
        snapshot: &SystemSnapshot,
    ) -> Self {
        Self::plan(
            main,
            candidates,
            snapshot,
            local::tts_vram_reserve(),
            Policy::from_env(),
        )
    }

    fn unavailable(policy: Policy, reason: String) -> Self {
        Self {
            mode: Mode::Off,
            fast: None,
            policy,
            reason,
        }
    }

    /// Режим маршрутизации.
    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// Малая модель, выбранная под эту машину.
    pub fn fast(&self) -> Option<&ModelSpec> {
        self.fast.as_ref()
    }

    /// Политика, с которой строился план.
    pub fn policy(&self) -> Policy {
        self.policy
    }

    /// Почему режим именно такой.
    pub fn reason(&self) -> &str {
        &self.reason
    }

    /// Куда отправить запрос.
    ///
    /// Порядок проверок значим: сначала сложность (качество), потом
    /// доступность малой модели (скорость). Обратный порядок означал бы
    /// «отправим на малую, раз она есть» — то есть ровно ту ошибку, из-за
    /// которой маршрутизация дискредитирует себя.
    pub fn decide(&self, shape: &Shape<'_>, state: FastState) -> Decision {
        let classification = classify(shape);
        if classification.tier == Tier::Main {
            return Decision {
                tier: Tier::Main,
                reason: classification.explain(),
            };
        }
        match self.mode {
            Mode::Off => Decision {
                tier: Tier::Main,
                reason: format!("{}; {}", classification.explain(), self.reason),
            },
            Mode::Resident => Decision {
                tier: Tier::Fast,
                reason: format!(
                    "{}; {}",
                    classification.explain(),
                    self.fast
                        .as_ref()
                        .map(|fast| format!("малая модель '{}' резидентна", fast.id))
                        .unwrap_or_else(|| "малая модель резидентна".to_string())
                ),
            },
            Mode::Switch => match state {
                FastState::Resident => Decision {
                    tier: Tier::Fast,
                    reason: format!("{}; малая модель уже загружена", classification.explain()),
                },
                FastState::Cold if self.policy.allow_cold_switch => Decision {
                    tier: Tier::Fast,
                    reason: format!(
                        "{}; малая модель будет загружена ({}={})",
                        classification.explain(),
                        ROUTING_ENV,
                        "warm"
                    ),
                },
                FastState::Cold => Decision {
                    tier: Tier::Main,
                    reason: format!(
                        "{}; малая модель не загружена, а её загрузка дороже экономии одного хода",
                        classification.explain()
                    ),
                },
            },
        }
    }
}

fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{builtin_catalog, find};
    use ixi_resources::GpuInfo;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn snapshot(vram: Option<u64>, used: u64) -> SystemSnapshot {
        SystemSnapshot {
            os: "windows".into(),
            arch: "x86_64".into(),
            logical_cpus: 12,
            total_ram_bytes: 32 * GIB,
            available_ram_bytes: 24 * GIB,
            disk_total_bytes: 0,
            disk_available_bytes: 0,
            gpu: vram.map(|vram_bytes| GpuInfo {
                name: "GPU".into(),
                vram_bytes: Some(vram_bytes),
                used_vram_bytes: Some(used),
                utilization_pct: None,
            }),
            captured_at_millis: 0,
        }
    }

    fn main_model() -> ModelSpec {
        find("qwen3.5-9b-abliterated-q4").expect("модель")
    }

    fn installed_candidates(main: &ModelSpec) -> Vec<ModelSpec> {
        fast_candidates(main, &builtin_catalog())
    }

    #[test]
    fn short_greeting_goes_to_the_fast_model() {
        let classification = classify(&Shape::new("привет"));
        assert_eq!(classification.tier, Tier::Fast);
        assert!(classification.explain().contains("короткая реплика"));
    }

    #[test]
    fn action_requests_stay_on_the_main_model() {
        // Измеренный отказ: 4B открывала пустой браузер вместо сайта.
        for text in ["открой браузер", "запусти музыку", "найди рецепт борща"]
        {
            let classification = classify(&Shape::new(text));
            assert_eq!(classification.tier, Tier::Main, "«{text}» ушло на малую");
            assert!(
                classification.explain().contains("действие"),
                "причина не названа: {}",
                classification.explain()
            );
        }
    }

    #[test]
    fn analysis_requests_stay_on_the_main_model() {
        for text in [
            "почему небо голубое",
            "объясни, как работает DNS",
            "сравни Postgres и SQLite",
            "напиши функцию сортировки",
        ] {
            let classification = classify(&Shape::new(text));
            assert_eq!(classification.tier, Tier::Main, "«{text}» ушло на малую");
        }
    }

    /// Длинный текст без единого маркера — всё равно задача, а не реплика.
    #[test]
    fn request_longer_than_a_remark_stays_on_the_main_model() {
        let text = "Вчера я ходил в кино с друзьями, фильм оказался неожиданно \
                    хорошим, особенно понравилась музыка и то, как сняты пейзажи";
        assert!(
            text.chars().count() > SIMPLE_REQUEST_CHARS,
            "пример должен быть длиннее порога: {} символов",
            text.chars().count()
        );
        let classification = classify(&Shape::new(text));
        assert_eq!(classification.tier, Tier::Main);
        assert!(
            classification.explain().contains("длиннее"),
            "причина не названа: {}",
            classification.explain()
        );
    }

    /// Правило безопасности: внешние данные в контексте — не повод экономить.
    #[test]
    fn untrusted_context_always_uses_the_main_model() {
        let classification = classify(&Shape::new("привет").with_untrusted(true));
        assert_eq!(classification.tier, Tier::Main);
        assert!(classification.explain().contains("внешнего мира"));
    }

    #[test]
    fn corrections_stay_on_the_main_model() {
        for text in ["не то", "нет, неправильно", "я имел в виду другое"]
        {
            let classification = classify(&Shape::new(text));
            assert_eq!(classification.tier, Tier::Main, "«{text}» ушло на малую");
            assert!(classification.explain().contains("поправляет"));
        }
    }

    #[test]
    fn big_prompt_stays_on_the_main_model() {
        let shape = Shape::new("да").with_prompt_tokens(LARGE_PROMPT_TOKENS + 1);
        let classification = classify(&shape);
        assert_eq!(classification.tier, Tier::Main);
        assert!(classification.explain().contains("большой контекст"));
    }

    /// Пустая просьба — ошибка вызывающего, а не повод сэкономить.
    #[test]
    fn empty_request_fails_closed() {
        let classification = classify(&Shape::new("   \n\t "));
        assert_eq!(classification.tier, Tier::Main);
        assert!(classification.explain().contains("пустая"));
    }

    /// Разметка вручную: классификатор проверяется на живых репликах, а не
    /// только на границах порогов. Список — регрессия: если правило начнёт
    /// ловить лишнее, сломается именно здесь.
    #[test]
    fn labelled_corpus_matches_expectations() {
        let corpus: [(&str, Tier); 19] = [
            ("привет", Tier::Fast),
            ("как дела?", Tier::Fast),
            ("который час", Tier::Fast),
            ("спасибо, понял", Tier::Fast),
            ("как тебя зовут", Tier::Fast),
            ("что ты умеешь", Tier::Fast),
            ("какой сегодня день", Tier::Fast),
            ("расскажи анекдот", Tier::Fast),
            ("сколько будет два плюс два", Tier::Fast),
            ("открой браузер", Tier::Main),
            ("запусти музыку", Tier::Main),
            ("найди рецепт борща", Tier::Main),
            ("почему небо голубое", Tier::Main),
            ("объясни, как работает DNS", Tier::Main),
            ("напиши функцию на Rust", Tier::Main),
            ("сравни Postgres и SQLite", Tier::Main),
            ("не то, я имел в виду другое", Tier::Main),
            ("закрой это окно", Tier::Main),
            (
                "Вчера я ходил в кино с друзьями и фильм мне понравился, особенно музыка",
                Tier::Main,
            ),
        ];
        for (text, expected) in corpus {
            let classification = classify(&Shape::new(text));
            assert_eq!(
                classification.tier,
                expected,
                "«{text}»: ожидалось {:?}, получено {:?} ({})",
                expected,
                classification.tier,
                classification.explain()
            );
        }
    }

    #[test]
    fn fast_candidates_prefer_the_same_family_and_larger_models() {
        let candidates = installed_candidates(&main_model());
        assert!(!candidates.is_empty(), "у 9B должен быть кандидат");
        // Qwen3.5-4B — то же семейство и общий словарь с основной моделью.
        assert_eq!(candidates[0].id, "qwen3.5-4b-abliterated-q4");
        // Дальше — от крупной к мелкой: качество важнее скорости.
        assert!(
            candidates
                .windows(2)
                .all(|pair| pair[0].parameters_b >= pair[1].parameters_b),
            "порядок кандидатов не по убыванию размера: {:?}",
            candidates.iter().map(|model| model.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn fast_candidates_exclude_models_without_tool_calling() {
        let candidates = installed_candidates(&main_model());
        // 0.5B не умеет вызывать инструменты надёжно — в малую модель не годится.
        assert!(!candidates
            .iter()
            .any(|model| model.id == "qwen2.5-0.5b-abliterated-q4"));
        // И сама основная модель кандидатом быть не может.
        assert!(!candidates
            .iter()
            .any(|model| model.id == "qwen3.5-9b-abliterated-q4"));
    }

    #[test]
    fn a_model_without_smaller_relatives_has_no_candidates() {
        let small = find("qwen2.5-1.5b-abliterated-q4").expect("модель");
        // Единственная меньшая модель (0.5B) не умеет инструменты.
        assert!(installed_candidates(&small).is_empty());
    }

    /// «Меньше на 20 %» — не малая модель: 7B рядом с 9B отвечает почти так же
    /// медленно, а VRAM занимает почти столько же.
    #[test]
    fn a_barely_smaller_model_is_not_a_fast_candidate() {
        let main = main_model();
        let candidates = installed_candidates(&main);
        assert!(candidates
            .iter()
            .all(|model| model.parameters_b <= main.parameters_b * MAX_FAST_RATIO));
        assert!(!candidates
            .iter()
            .any(|model| model.id == "qwen2.5-7b-abliterated-q4"));
    }

    /// 24 ГиБ: обе модели помещаются рядом с резервом под голос.
    #[test]
    fn both_models_are_resident_when_vram_allows() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(24 * GIB), 0),
            5 * GIB,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Resident, "{}", router.reason());
        assert_eq!(
            router.fast().map(|model| model.id),
            Some("qwen3.5-4b-abliterated-q4")
        );
    }

    /// 12 ГиБ — эталонная машина проекта. Рядом с резервом под TTS (5 ГиБ)
    /// и основной моделью (6,2 ГиБ) для второй модели остаётся ~0,8 ГиБ.
    #[test]
    fn routing_falls_back_to_switching_on_a_twelve_gigabyte_card() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(12 * GIB), 0),
            5 * GIB,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Switch, "{}", router.reason());
        // И по умолчанию переход не разрешён: одна загрузка дороже экономии.
        let decision = router.decide(&Shape::new("привет"), FastState::Cold);
        assert_eq!(decision.tier, Tier::Main);
        assert!(decision.reason.contains("дороже"));
    }

    /// Без резерва под TTS те же 12 ГиБ вмещают обе модели.
    #[test]
    fn routing_is_available_on_twelve_gigabytes_without_the_speech_reserve() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(12 * GIB), 0),
            0,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Resident, "{}", router.reason());
    }

    /// Регрессия: своя резидентная память не считается дважды.
    ///
    /// Синтез речи уже в VRAM, и драйвер его видит. Если из этого снимка не
    /// вычесть нашу память, она посчитается ещё и лизами: карта 12 ГиБ
    /// «покажет» занятые 4 ГиБ, и для второй модели места не останется там,
    /// где оно есть.
    #[test]
    fn our_resident_memory_is_not_counted_twice() {
        let main = main_model();
        let journal = VramArbiter::new(12 * GIB);
        let speech = journal
            .acquire(&LeaseRequest::new("tts:qwen3", Priority::Voice, 4 * GIB))
            .expect("синтез помещается");
        speech.mark_loaded();

        // Драйвер видит 4 ГиБ — это наш синтез, а не чужие процессы.
        let router = Router::plan_in(
            &journal,
            &main,
            &installed_candidates(&main),
            &snapshot(Some(12 * GIB), 4 * GIB),
            0,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Resident, "{}", router.reason());
    }

    #[test]
    fn a_busy_card_leaves_no_room_for_routing() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(12 * GIB), 8 * GIB),
            5 * GIB,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Off);
        assert!(
            router.reason().contains("резерв под синтез речи"),
            "{}",
            router.reason()
        );
    }

    /// Эталонная машина как она есть: 12 ГиБ, 1,6 ГиБ занято чужими
    /// процессами, 5 ГиБ резерва. Основной модели не хватает уже целиком —
    /// значит маршрутизации не быть, и причина названа честно.
    #[test]
    fn a_card_that_cannot_hold_the_main_model_has_no_routing() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(12 * GIB), 1617 * 1024 * 1024),
            5 * GIB,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Off);
        assert!(router.reason().contains("целиком"), "{}", router.reason());
    }

    #[test]
    fn missing_gpu_disables_routing() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(None, 0),
            0,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Off);
        assert!(router.reason().contains("видеокарта"));
    }

    #[test]
    fn disabled_policy_never_routes() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(24 * GIB), 0),
            0,
            Policy::off(),
        );
        assert_eq!(router.mode(), Mode::Off);
        let decision = router.decide(&Shape::new("привет"), FastState::Resident);
        assert_eq!(decision.tier, Tier::Main);
        assert!(decision.reason.contains("выключена"));
    }

    #[test]
    fn warm_policy_allows_a_cold_switch() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(12 * GIB), 0),
            5 * GIB,
            Policy::default().with_cold_switch(),
        );
        let decision = router.decide(&Shape::new("привет"), FastState::Cold);
        assert!(decision.is_fast(), "{}", decision.reason);
        assert!(decision.reason.contains("warm"));
    }

    /// Даже при резидентной малой модели сложная просьба идёт на основную.
    #[test]
    fn resident_fast_model_does_not_capture_hard_requests() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(24 * GIB), 0),
            0,
            Policy::default(),
        );
        assert_eq!(router.mode(), Mode::Resident);
        let decision = router.decide(&Shape::new("открой браузер"), FastState::Resident);
        assert_eq!(decision.tier, Tier::Main);
    }

    #[test]
    fn resident_fast_model_serves_simple_requests() {
        let main = main_model();
        let router = Router::plan(
            &main,
            &installed_candidates(&main),
            &snapshot(Some(24 * GIB), 0),
            0,
            Policy::default(),
        );
        let decision = router.decide(&Shape::new("привет"), FastState::Resident);
        assert!(decision.is_fast(), "{}", decision.reason);
        assert!(
            decision.reason.contains("qwen3.5-4b-abliterated-q4"),
            "{}",
            decision.reason
        );
    }

    #[test]
    fn policy_parsing_is_forgiving_but_not_reckless() {
        assert!(!Policy::parse("off").enabled);
        assert!(!Policy::parse(" OFF ").enabled);
        assert!(!Policy::parse("0").enabled);
        assert!(Policy::parse("warm").allow_cold_switch);
        assert!(Policy::parse("auto").enabled);
        assert!(!Policy::parse("auto").allow_cold_switch);
        // Опечатка не должна ни падать, ни включать лишнее.
        assert_eq!(Policy::parse("авто"), Policy::resident_only());
    }

    #[test]
    fn token_estimate_matches_the_context_budget() {
        let text = "привет";
        let chars = text.chars().count();
        assert_eq!(
            estimate_tokens(text),
            ContextBudget::local_default().estimate(chars)
        );
        assert!(estimate_tokens("") > 0);
    }
}
