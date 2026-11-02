//! Контракт команд ядра IXI: один реестр на всё (Фаза 1).
//!
//! # Зачем
//!
//! Список команд ядра раньше жил в трёх местах: в диспетчере (`dispatch.rs`),
//! в TypeScript-контракте Electron (`core-contract.ts`) и — числом — в
//! документации и в тесте паритета. Любое расхождение между ними означало
//! либо команду, которую интерфейс не может вызвать, либо команду, о которой
//! ядро не знает, а интерфейс думает, что знает.
//!
//! Теперь источник правды один — реестр [`COMMANDS`]. Из него генерируются:
//!
//! * TypeScript-whitelist для Electron;
//! * JSON Schema для вызовов;
//! * числа в документации (тест сверки, см. `tests/doc_lint.rs`).
//!
//! Диспетчер по-прежнему описывает каждую команду руками — это честно:
//! тест паритета проверяет, что в диспетчере обработано ровно то, что в
//! реестре, и ни одной лишней. Реестр отвечает на вопрос «что вообще бывает»,
//! диспетчер — «как именно».
//!
//! # Правила именования
//!
//! * Имя команды — `snake_case`.
//! * Имена аргументов — `camelCase`: их присылает React.
//! * Обязательный аргумент не может быть `null` — иначе вызов падает с
//!   непонятной ошибкой десериализации вместо внятной.

use serde::Serialize;

pub mod generate;

pub use generate::{command_schema, json_schema, numeric_types, typescript_contract};

/// Тип аргумента команды.
///
/// Типы описаны в терминах JSON, а не Rust: контракт нужен и интерфейсу, и
/// валидации на границе.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ArgType {
    /// Строка.
    String,
    /// Целое число.
    Integer,
    /// Число с дробной частью.
    Number,
    /// Логическое значение.
    Boolean,
    /// Массив строк.
    StringArray,
    /// Произвольный JSON-объект.
    Object,
}

impl ArgType {
    /// Имя типа в TypeScript.
    pub fn ts_type(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "number",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::StringArray => "string[]",
            Self::Object => "Record<string, unknown>",
        }
    }

    /// Имя типа в JSON Schema.
    pub fn json_schema_type(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::Integer => "integer",
            Self::Number => "number",
            Self::Boolean => "boolean",
            Self::StringArray => "array",
            Self::Object => "object",
        }
    }
}

/// Описание аргумента команды.
///
/// Сериализуется, но не десериализуется: поля — статические строки и слайсы,
/// а читать контракт извне незачем. Источник правды — код.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ArgSpec {
    /// Имя аргумента (`camelCase`).
    pub name: &'static str,
    /// Тип значения.
    #[serde(rename = "type")]
    pub arg_type: ArgType,
    /// Обязателен ли аргумент.
    pub required: bool,
    /// Что означает аргумент — для JSON Schema и подсказок.
    pub doc: &'static str,
}

impl ArgSpec {
    /// Обязательный аргумент.
    pub const fn required(name: &'static str, arg_type: ArgType, doc: &'static str) -> Self {
        Self {
            name,
            arg_type,
            required: true,
            doc,
        }
    }

    /// Необязательный аргумент.
    pub const fn optional(name: &'static str, arg_type: ArgType, doc: &'static str) -> Self {
        Self {
            name,
            arg_type,
            required: false,
            doc,
        }
    }
}

/// Группа команд — по назначению, а не по реализации.
///
/// Группа нужна интерфейсу: по ней строятся разделы и правила доступа
/// (например, `Memory` и `Learning` меняют данные, `System` — только
/// читает).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CommandGroup {
    /// Состояние, телеметрия, события, задачи.
    System,
    /// Диалог и голос.
    Voice,
    /// Память: записи, поиск, импорт, обслуживание.
    Memory,
    /// Разрешения, подтверждения, защитный контур.
    Security,
    /// Sentinel: события, целостность, политика.
    Sentinel,
    /// Обучение: навыки, правила, эксперименты, источники.
    Learning,
    /// Внешний мир: медиа, погода, обновления.
    World,
}

impl CommandGroup {
    /// Имя группы в интерфейсе.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Voice => "voice",
            Self::Memory => "memory",
            Self::Security => "security",
            Self::Sentinel => "sentinel",
            Self::Learning => "learning",
            Self::World => "world",
        }
    }
}

/// Описание команды ядра.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandSpec {
    /// Имя команды (`snake_case`).
    pub name: &'static str,
    /// Группа команд.
    pub group: CommandGroup,
    /// Что команда делает — для JSON Schema и подсказок.
    pub doc: &'static str,
    /// Аргументы команды.
    pub args: &'static [ArgSpec],
    /// Команда меняет состояние (и потому требует подтверждения в UI).
    pub mutating: bool,
}

impl CommandSpec {
    /// Обязательные аргументы.
    pub fn required_args(&self) -> impl Iterator<Item = &ArgSpec> {
        self.args.iter().filter(|arg| arg.required)
    }
}

/// Версия схемы контракта.
///
/// Растёт, когда меняется форма ответа или набор аргументов. Интерфейс
/// показывает её в панели состояния: несовпадение видно сразу, а не
/// проявляется как «что-то перестало работать».
pub const SCHEMA_VERSION: u32 = 1;

/// Определить реестр команд.
///
/// Макрос порождает сразу два массива — описания команд и их имена. Один
/// список в одном месте: добавили команду в реестр — она автоматически
/// появилась и в whitelist, и в проверке паритета. Ручная копия имён
/// разъезжалась бы с описаниями при первой же правке.
macro_rules! command_registry {
    ($(
        $name:literal => $group:ident, $doc:literal,
        [$($arg:expr),* $(,)?],
        $mutating:literal;
    )*) => {
        /// Все команды ядра.
        ///
        /// Порядок совпадает с порядком в диспетчере и в TypeScript-контракте:
        /// один список — один порядок.
        pub const COMMANDS: &[CommandSpec] = &[
            $(CommandSpec {
                name: $name,
                group: CommandGroup::$group,
                doc: $doc,
                args: &[$($arg),*],
                mutating: $mutating,
            },)*
        ];

        /// Имена команд — тот же порядок, что и у [`COMMANDS`].
        pub const COMMAND_NAMES: &[&str] = &[$($name),*];
    };
}

command_registry! {
    // ─── Система ───────────────────────────────────────────────────────────
    "system_state" => System, "Текущее состояние системы: режим, модели, голос, устройства.",
        [],
        false;
    "telemetry" => System, "Счётчики телеметрии за текущую сессию.",
        [],
        false;
    "events" => System, "Последние события оболочки.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько событий вернуть.")],
        false;
    "journal_recent" => System, "Последние цепочки журнала запросов: одна просьба — одна цепочка.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько цепочек вернуть.")],
        false;
    "journal_chain" => System, "Цепочка журнала по идентификатору: что попросили и чем кончилось.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор цепочки (correlation_id).")],
        false;
    "tasks" => System, "Снимок задач: план, статус, прогресс.",
        [],
        false;
    "health" => System, "Состояние компонентов: что работает, что отвалилось, чего не хватает.",
        [],
        false;
    "health_fix" => System, "Действие по кнопке «исправить»: загрузить компоненты ИИ или снять паузу после неудачных запусков модели.",
        [ArgSpec::required("id", ArgType::String, "Действие из строки состояния.")],
        true;
    "onboarding" => System, "Мастер первого запуска: видеокарта, профиль, модели, референс голоса.",
        [],
        false;
    "onboarding_profile" => System, "Сменить профиль ресурсов: Eco, Balanced или Performance.",
        [ArgSpec::required("name", ArgType::String, "Имя профиля.")],
        true;
    "onboarding_models" => System, "Скачать модели одним нажатием: установщик докачивает с места обрыва.",
        [ArgSpec::required("model", ArgType::String, "Идентификатор модели из каталога.")],
        true;

    "knowledge_feed" => System, "Пополнить граф знаний по теме: поиск, чтение страниц, связи с источником и датой.",
        [ArgSpec::required("topic", ArgType::String, "Тема, по которой читать."),
         ArgSpec::optional("pages", ArgType::Integer, "Сколько страниц прочитать (1–3).")],
        true;

    "background_reading" => System, "Фоновое чтение: включить или выключить походы в сеть без просьбы.",
        [ArgSpec::optional("enabled", ArgType::Boolean, "Включить (true) или выключить (false); без аргумента — состояние.")],
        true;

    "errors_recent" => System, "Ошибки запросов, которые запомнились: повторяемость и последний текст.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько ошибок вернуть.")],
        false;

    "error_help" => System, "Поискать решение по ошибке: без аргумента — по последней; локальные пути в запрос не уходят.",
        [ArgSpec::optional("error", ArgType::String, "Текст ошибки; по умолчанию — последняя запомненная.")],
        false;

    "error_fix" => System, "Предложить исправление ошибки: модель выбирает одно действие из закрытого списка; выполнения нет.",
        [ArgSpec::optional("error", ArgType::String, "Текст ошибки; по умолчанию — последняя запомненная.")],
        false;

    "error_apply" => System, "Применить предложенное исправление: только одно из закрытого списка, по названию.",
        [ArgSpec::required("action", ArgType::String, "Действие: retry_model, install_ai, components_report, background_off."),
         ArgSpec::optional("error", ArgType::String, "Текст ошибки, к которой относится исправление.")],
        true;

    "error_confirm" => System, "Подтвердить, что исправление помогло: очки за подтверждённое улучшение, не за факт поиска.",
        [ArgSpec::optional("error", ArgType::String, "Текст ошибки; по умолчанию — последняя запомненная.")],
        true;

    "components_report" => System, "Состав компонентов: движок, модели, битые файлы и лишние GGUF на диске.",
        [],
        false;

    "models_update" => System, "Проверить по models.json последнего релиза, какие модели новее или отсутствуют.",
        [],
        false;

    // ─── Голос и диалог ─────────────────────────────────────────────────────
    "send_command" => Voice, "Передать команду модели; вернуть ответ и выполненные действия.",
        [
            ArgSpec::required("text", ArgType::String, "Текст обращения к модели."),
            ArgSpec::optional("voice", ArgType::Boolean, "Ответить голосом."),
        ],
        false;
    "synthesize_speech" => Voice, "Озвучить текст заданным голосом.",
        [
            ArgSpec::required("text", ArgType::String, "Что произнести."),
            ArgSpec::optional("voice", ArgType::String, "Имя голоса."),
        ],
        false;
    "transcribe_audio" => Voice, "Распознать переданный PCM.",
        [ArgSpec::required("pcm", ArgType::String, "PCM в base64.")],
        false;
    "voice_stream" => Voice, "Подать звук в потоковое распознавание: гипотеза, её зрелость и готовый ответ без модели.",
        [
            ArgSpec::required("pcm", ArgType::String, "PCM16 моно 16 кГц в base64 (≈250 мс звука)."),
            ArgSpec::optional("final", ArgType::Boolean, "Закрыть реплику и получить итоговый текст."),
            ArgSpec::optional("reset", ArgType::Boolean, "Начать реплику заново, отбросив прошлую."),
        ],
        false;
    "stop_speech" => Voice, "Остановить текущую озвучку.",
        [],
        false;
    "warm_voice" => Voice, "Прогреть голосовую модель в фоне.",
        [],
        false;
    "voice_settings" => Voice, "Настройки голоса: профиль, скорость, устройство.",
        [],
        false;
    "set_voice_setting" => Voice, "Изменить одну настройку голоса.",
        [
            ArgSpec::required("key", ArgType::String, "Имя настройки."),
            ArgSpec::required("value", ArgType::String, "Новое значение."),
        ],
        true;

    // ─── Память ─────────────────────────────────────────────────────────────
    "memory_entries" => Memory, "Записи памяти с фильтрами по запросу и категории.",
        [
            ArgSpec::optional("query", ArgType::String, "Подстрока для поиска."),
            ArgSpec::optional("category", ArgType::String, "Категория записей."),
            ArgSpec::optional("includeDisabled", ArgType::Boolean, "Включить отключённые записи."),
            ArgSpec::optional("limit", ArgType::Integer, "Сколько записей вернуть."),
        ],
        false;
    "memory_similar" => Memory, "Похожие записи по локальному hashing-поиску.",
        [
            ArgSpec::required("query", ArgType::String, "Что ищем."),
            ArgSpec::optional("limit", ArgType::Integer, "Сколько совпадений вернуть."),
        ],
        false;
    "memory_remember" => Memory, "Запомнить факт.",
        [
            ArgSpec::required("category", ArgType::String, "Категория."),
            ArgSpec::required("key", ArgType::String, "Ключ."),
            ArgSpec::required("value", ArgType::String, "Значение."),
        ],
        true;
    "memory_forget" => Memory, "Удалить запись памяти.",
        [ArgSpec::required("id", ArgType::Integer, "Идентификатор записи.")],
        true;
    "memory_set_entry_disabled" => Memory, "Включить или отключить отдельную запись.",
        [
            ArgSpec::required("id", ArgType::Integer, "Идентификатор записи."),
            ArgSpec::required("disabled", ArgType::Boolean, "Отключить ли запись."),
        ],
        true;
    "memory_set_domain" => Memory, "Включить или отключить домен памяти.",
        [
            ArgSpec::required("domain", ArgType::String, "Имя домена."),
            ArgSpec::required("enabled", ArgType::Boolean, "Включён ли домен."),
        ],
        true;
    "memory_import_json" => Memory, "Импортировать память из JSON.",
        [
            ArgSpec::required("json", ArgType::String, "JSON с записями."),
            ArgSpec::required("replace", ArgType::Boolean, "Заменить ли текущую память."),
            ArgSpec::required(
                "confirmReplace",
                ArgType::Boolean,
                "Подтверждение замены: без него replace не выполняется.",
            ),
        ],
        true;
    "memory_prune" => Memory, "Удалить старые записи памяти.",
        [ArgSpec::required("days", ArgType::Integer, "Сколько дней считать старыми.")],
        true;
    "memory_export_json" => Memory, "Выгрузить память в JSON.",
        [],
        false;
    "memory_duplicates" => Memory, "Найти дубликаты записей памяти.",
        [],
        false;

    // ─── Разрешения ─────────────────────────────────────────────────────────
    "permission_history" => Security, "Журнал решений по разрешениям.",
        [],
        false;
    "permission_clear" => Security, "Очистить журнал решений.",
        [],
        true;
    "permission_pending" => Security, "Запросы подтверждения, ожидающие ответа пользователя.",
        [],
        false;
    "permission_answer" => Security, "Ответить на запрос подтверждения.",
        [
            ArgSpec::required("id", ArgType::Integer, "Идентификатор запроса."),
            ArgSpec::required("allow", ArgType::Boolean, "Разрешить ли действие."),
        ],
        true;
    "guard_metrics" => Security, "Метрики защитного контура: срабатывания и ложные срабатывания.",
        [],
        false;
    "guard_classify" => Security, "Отметить срабатывание защиты как ложное или подтверждённое.",
        [
            ArgSpec::required("verdict", ArgType::String, "Вердикт: false_positive или confirmed."),
        ],
        true;

    // ─── Sentinel ───────────────────────────────────────────────────────────
    "sentinel_history" => Sentinel, "История событий Sentinel.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько событий вернуть.")],
        false;
    "sentinel_integrity" => Sentinel, "Эталоны целостности и результат их проверки.",
        [],
        false;
    "sentinel_defender" => Sentinel, "Состояние Защитника Windows.",
        [],
        false;
    "sentinel_policy" => Sentinel, "Политика защитного контура.",
        [],
        false;

    // ─── Обучение ───────────────────────────────────────────────────────────
    "learning_skills" => Learning, "Навыки: освоенные, одобренные, отключённые.",
        [],
        false;
    "learning_experiments" => Learning, "Записанные эксперименты обучения.",
        [],
        false;
    "learning_candidates" => Learning, "Кандидаты на обучение из накопленного опыта.",
        [],
        false;
    "evolution_snapshot" => Learning, "Снимок эволюции: уровень, опыт, прогресс.",
        [],
        false;
    "learning_dataset" => Learning, "Обучающая выборка для переобучения.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько примеров вернуть.")],
        false;
    "learning_skill_transition" => Learning, "Перевести навык в новое состояние: test, approve, disable.",
        [
            ArgSpec::required("id", ArgType::String, "Идентификатор навыка."),
            ArgSpec::required("action", ArgType::String, "Действие над навыком."),
        ],
        true;
    "learning_skill_rollback" => Learning, "Откатить навык к предыдущей версии.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор навыка.")],
        true;
    "feedback_record" => Learning, "Оценить ответ: up (верно) или down (неверно).",
        [
            ArgSpec::required("chainId", ArgType::String, "Цепочка запроса из ответа."),
            ArgSpec::required("verdict", ArgType::String, "Оценка: up или down."),
            ArgSpec::optional("comment", ArgType::String, "Пояснение человека."),
        ],
        true;
    "feedback_recent" => Learning, "Последние отзывы на ответы.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько отзывов вернуть.")],
        false;
    "learning_rules" => Learning, "Правила обучения.",
        [],
        false;
    "learning_evaluate_rule" => Learning, "Проверить правило на накопленных исправлениях.",
        [ArgSpec::required("name", ArgType::String, "Имя правила.")],
        false;
    "performance_metrics" => Learning, "Метрики качества обучения.",
        [],
        false;
    "learning_record_experiment" => Learning, "Записать эксперимент и оценить выигрыш по порогу.",
        [
            ArgSpec::required("hypothesis", ArgType::String, "Гипотеза."),
            ArgSpec::required("metric", ArgType::String, "Метрика."),
            ArgSpec::required("baseline", ArgType::Number, "Значение до изменения."),
            ArgSpec::required("candidate", ArgType::Number, "Значение после изменения."),
            ArgSpec::optional("higherIsBetter", ArgType::Boolean, "Больше — лучше (по умолчанию true)."),
            ArgSpec::optional("minGain", ArgType::Number, "Минимальный выигрыш."),
        ],
        true;
    "learning_sources" => Learning, "Источники знаний для обучения.",
        [],
        false;
    "learning_source_add" => Learning, "Добавить источник знаний.",
        [
            ArgSpec::required("uri", ArgType::String, "Адрес источника."),
            ArgSpec::required("kind", ArgType::String, "Тип источника."),
            ArgSpec::optional("title", ArgType::String, "Заголовок."),
            ArgSpec::optional("license", ArgType::String, "Лицензия."),
            ArgSpec::optional("trust", ArgType::String, "Уровень доверия: fact, hypothesis, inference."),
        ],
        true;
    "learning_source_remove" => Learning, "Удалить источник знаний.",
        [ArgSpec::required("id", ArgType::Integer, "Идентификатор источника.")],
        true;
    "learning_source_set_status" => Learning, "Изменить статус источника знаний.",
        [
            ArgSpec::required("id", ArgType::Integer, "Идентификатор источника."),
            ArgSpec::required("status", ArgType::String, "Новый статус."),
        ],
        true;
    "learning_index_source" => Learning, "Проиндексировать локальный источник.",
        [
            ArgSpec::required("id", ArgType::Integer, "Идентификатор источника."),
            ArgSpec::optional("maxBytes", ArgType::Integer, "Сколько байт читать."),
        ],
        true;
    "learning_search" => Learning, "Поиск по индексу источников обучения.",
        [
            ArgSpec::required("query", ArgType::String, "Что ищем."),
            ArgSpec::optional("limit", ArgType::Integer, "Сколько фрагментов вернуть."),
        ],
        false;
    "learning_experience" => Learning, "Сводка по накопленному опыту.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько событий учесть.")],
        false;
    "learning_idle_maintenance" => Learning, "Обслуживание в простое: опыт и черновики навыков из повторённых последовательностей.",
        [],
        true;
    "knowledge_graph" => Learning, "Граф знаний: сущности и связи между ними.",
        [ArgSpec::optional("limit", ArgType::Integer, "Сколько сущностей вернуть.")],
        false;
    "knowledge_path" => Learning, "Как связаны две сущности графа знаний.",
        [
            ArgSpec::required("from", ArgType::String, "Откуда идти (идентификатор сущности)."),
            ArgSpec::required("to", ArgType::String, "Куда идти (идентификатор сущности)."),
            ArgSpec::optional("depth", ArgType::Integer, "Сколько шагов разрешено."),
        ],
        false;
    "memory_graph_query" => Memory, "Ответить на вопрос по явным фактам личного графа; неизвестные факты не додумываются.",
        [
            ArgSpec::required("subject", ArgType::String, "Имя сущности."),
            ArgSpec::optional("predicate", ArgType::String, "Тип отношения для фильтрации."),
            ArgSpec::optional("depth", ArgType::Integer, "Глубина обхода, не более трёх связей."),
        ],
        false;
    "memory_graph_alias" => Memory, "Добавить проверенный пользователем алиас к канонической сущности.",
        [
            ArgSpec::required("canonicalName", ArgType::String, "Каноническое имя."),
            ArgSpec::required("alias", ArgType::String, "Падежная форма или псевдоним."),
            ArgSpec::optional("kind", ArgType::String, "Тип сущности."),
        ],
        true;
    "memory_entry_update" => Memory, "Изменить значение сохранённой записи памяти с сохранением истории; для graph:* фактов синхронизируется источник.",
        [ArgSpec::required("id", ArgType::Integer, "Идентификатор записи."),
         ArgSpec::required("value", ArgType::String, "Новое значение.")],
        true;
    "memory_graph_coverage" => Memory, "Метрика полноты извлечения сущностей из knowledge_feed; tier 2 не включается автоматически.",
        [],
        false;
    "memory_graph_remember" => Memory, "Явно сохранить пользовательский факт с provenance и ссылкой на запись памяти.",
        [
            ArgSpec::required("subject", ArgType::String, "Сущность-субъект."),
            ArgSpec::required("predicate", ArgType::String, "Короткое имя отношения."),
            ArgSpec::required("object", ArgType::String, "Литерал или имя сущности-объекта."),
            ArgSpec::optional("objectIsEntity", ArgType::Boolean, "Считать объект сущностью графа."),
        ],
        true;
    "memory_graph_forget" => Memory, "Удалить отношение из личного графа, сохранив исходную запись памяти.",
        [ArgSpec::required("relationId", ArgType::Integer, "Идентификатор связи графа.")],
        true;
    "memory_graph_reindex" => Memory, "Переиндексировать только явно сохранённые graph:* записи в личный граф.",
        [],
        true;
    "memory_history_search" => Memory, "Полнотекстовый поиск по локальной истории диалогов и команд с фильтром времени.",
        [
            ArgSpec::required("query", ArgType::String, "Поисковый запрос."),
            ArgSpec::optional("sinceMs", ArgType::Integer, "Начало периода в Unix ms."),
            ArgSpec::optional("untilMs", ArgType::Integer, "Конец периода в Unix ms."),
            ArgSpec::optional("limit", ArgType::Integer, "Максимум совпадений."),
        ],
        false;
    "memory_history_forget" => Memory, "Удалить одну реплику из поискового индекса истории.",
        [ArgSpec::required("id", ArgType::Integer, "Идентификатор записи истории.")],
        true;
    "memory_history_settings" => Memory, "Включить или выключить локальную историю; выключение очищает накопленные реплики.",
        [ArgSpec::required("enabled", ArgType::Boolean, "Включить сбор истории; false выключает и очищает индекс.")],
        true;
    "memory_history_status" => Memory, "Состояние opt-in настройки, число реплик и сохранённый срок хранения локальной истории диалогов.",
        [],
        false;
    "memory_history_clear" => Memory, "Полностью очистить локальную историю диалогов.",
        [],
        true;
    "memory_history_retention" => Memory, "Удалить записи диалогов старше заданного числа дней.",
        [ArgSpec::required("days", ArgType::Integer, "Срок хранения 1–3650 дней.")],
        true;
    "memory_wiki_search" => Memory, "Искать явные локальные wiki-страницы и backlinks по заголовку и содержимому.",
        [ArgSpec::required("query", ArgType::String, "Искомые слова."),
         ArgSpec::optional("limit", ArgType::Integer, "Максимум страниц.")],
        false;
    "memory_wiki_page" => Memory, "Прочитать страницу личной wiki с исходной provenance.",
        [ArgSpec::required("slug", ArgType::String, "Стабильный slug страницы.")],
        false;
    "memory_wiki_save" => Memory, "Создать или обновить явную wiki-страницу и ссылки из [[slug]].",
        [ArgSpec::required("title", ArgType::String, "Заголовок страницы."),
         ArgSpec::required("body", ArgType::String, "Markdown-текст страницы."),
         ArgSpec::optional("source", ArgType::String, "Provenance источника, например user или memory:42.")],
        true;
    "memory_wiki_delete" => Memory, "Удалить wiki-страницу; исходные записи памяти и графовые факты не затрагиваются.",
        [ArgSpec::required("slug", ArgType::String, "Стабильный slug страницы.")],
        true;
    "clipboard_history_status" => Memory, "Состояние истории буфера обмена и privacy settings.",
        [],
        false;
    "clipboard_history_settings" => Memory, "Включить/выключить opt-in историю буфера и retention limits.",
        [
            ArgSpec::required("enabled", ArgType::Boolean, "Включить сбор (false отключает и удаляет незакреплённое)."),
            ArgSpec::optional("retentionDays", ArgType::Integer, "Срок хранения от 1 до 90 дней."),
            ArgSpec::optional("maxItems", ArgType::Integer, "Лимит записей от 10 до 5000."),
        ],
        true;
    "clipboard_history_search" => Memory, "Найти текстовые фрагменты в локальной истории буфера.",
        [
            ArgSpec::required("query", ArgType::String, "Поисковый запрос."),
            ArgSpec::optional("limit", ArgType::Integer, "Максимум совпадений."),
        ],
        false;
    "clipboard_history_capture" => Memory, "По команде пользователя сохранить текущий текст буфера (opt-in).",
        [],
        true;
    "clipboard_history_pin" => Memory, "Закрепить или открепить фрагмент буфера.",
        [
            ArgSpec::required("id", ArgType::Integer, "Идентификатор фрагмента."),
            ArgSpec::required("pinned", ArgType::Boolean, "Закрепить фрагмент."),
        ],
        true;
    "clipboard_history_forget" => Memory, "Удалить один фрагмент буфера.",
        [ArgSpec::required("id", ArgType::Integer, "Идентификатор фрагмента.")],
        true;
    "clipboard_history_exclude" => Memory, "Добавить или удалить приложение в privacy-исключениях буфера.",
        [
            ArgSpec::required("executable", ArgType::String, "Имя executable без пути."),
            ArgSpec::required("excluded", ArgType::Boolean, "Исключить приложение."),
        ],
        true;
    "clipboard_history_clear" => Memory, "Очистить всю историю буфера, включая закреплённые элементы.",
        [],
        true;
    "clipboard_history_exclusions" => Memory, "Список исключённых приложений для истории буфера.",
        [],
        false;
    "clipboard_history_auto_capture" => Memory, "Включить opt-in автоматический опрос буфера; требуется history enabled.",
        [
            ArgSpec::required("enabled", ArgType::Boolean, "Включить авто-сбор."),
            ArgSpec::optional("pollMs", ArgType::Integer, "Интервал опроса 500–10000 мс."),
        ],
        true;
    "clipboard_history_auto_status" => Memory, "Состояние авто-сбора истории буфера.",
        [],
        false;
    "system_processes" => System, "Список процессов с фактическими PID и потреблением памяти.",
        [ArgSpec::optional("query", ArgType::String, "Фильтр по имени процесса.")],
        false;
    "system_windows" => System, "Список реальных окон и активного окна.",
        [],
        false;
    "system_services" => System, "Список системных служб и их состояния (read-only).",
        [],
        false;
    "system_process_terminate" => System, "Завершить подтверждённый пользователем процесс по PID; системные процессы запрещены.",
        [
            ArgSpec::required("pid", ArgType::Integer, "PID процесса."),
            ArgSpec::required("confirm", ArgType::Boolean, "Явное подтверждение пользователя; без него ядро откажет."),
            ArgSpec::optional("force", ArgType::Boolean, "Принудительное завершение после подтверждения."),
        ],
        true;
    "filesystem_roots" => System, "Список явно разрешённых корней файлового индекса.",
        [],
        false;
    "filesystem_root_set" => System, "Добавить или убрать разрешённый корень файлового индекса.",
        [
            ArgSpec::required("path", ArgType::String, "Канонический каталог."),
            ArgSpec::required("enabled", ArgType::Boolean, "Разрешить индексирование этого каталога."),
        ],
        true;
    "filesystem_index" => System, "Индексировать имена и метаданные файлов только в выбранном корне.",
        [
            ArgSpec::required("root", ArgType::String, "Один из заранее разрешённых корней."),
            ArgSpec::optional("maxFiles", ArgType::Integer, "Не более 100000 файлов за проход."),
        ],
        true;
    "filesystem_search" => System, "Найти файлы по локальному индексу имени, расширению и времени изменения.",
        [
            ArgSpec::required("query", ArgType::String, "Искомые слова в имени/пути."),
            ArgSpec::optional("extension", ArgType::String, "Например pdf."),
            ArgSpec::optional("modifiedAfterMs", ArgType::Integer, "Минимальное время изменения в Unix ms."),
            ArgSpec::optional("limit", ArgType::Integer, "Максимум результатов."),
        ],
        false;
    "filesystem_move_preview" => System, "Показать список файлов для переноса и подготовить короткоживущий preview token.",
        [
            ArgSpec::required("paths", ArgType::String, "JSON-массив абсолютных путей."),
            ArgSpec::required("target", ArgType::String, "Каталог назначения внутри того же разрешённого корня."),
        ],
        true;
    "filesystem_move_commit" => System, "Переместить ранее подтверждённый список файлов в выбранный каталог внутри разрешённого корня; операция журналируется и обратима.",
        [
            ArgSpec::required("token", ArgType::String, "Короткоживущий токен preview."),
            ArgSpec::required("confirm", ArgType::Boolean, "Явное подтверждение пользователя."),
        ],
        true;
    "file_recover" => System, "Отменить последнее перемещение файлов, пока обратная операция безопасна.",
        [ArgSpec::required("token", ArgType::String, "Токен выполненного перемещения.")],
        true;
    "window_layouts" => System, "Список сохранённых раскладок окон.",
        [],
        false;
    "window_layout_save" => System, "Сохранить текущие видимые окна как именованную раскладку.",
        [ArgSpec::required("name", ArgType::String, "Название раскладки.")],
        true;
    "window_layout_apply" => System, "Применить сохранённую раскладку к найденным окнам.",
        [ArgSpec::required("name", ArgType::String, "Название раскладки.")],
        true;
    "power_schedule_list" => System, "Legacy: пустой список, так как автоматический исполнитель сна/гибернации не подключён.",
        [],
        false;
    "power_schedule_add" => System, "Legacy: fail-closed отказ, так как автоматический исполнитель сна/гибернации не подключён.",
        [
            ArgSpec::required("action", ArgType::String, "sleep или hibernate."),
            ArgSpec::required("atMs", ArgType::Integer, "Unix timestamp в миллисекундах."),
        ],
        true;
    "power_schedule_remove" => System, "Legacy: отказ, поскольку эта версия не создаёт расписания питания.",
        [ArgSpec::required("id", ArgType::Integer, "Идентификатор расписания.")],
        true;
    "system_temperature" => System, "Показать температуру, только если платформа предоставляет реальные датчики.",
        [],
        false;
    "macro_save" => Learning, "Сохранить проверенную последовательность разрешённых инструментов как выключенный по умолчанию черновик.",
        [
            ArgSpec::required("name", ArgType::String, "Название макроса."),
            ArgSpec::required("stepsJson", ArgType::String, "JSON-массив разрешённых шагов."),
        ],
        true;
    "macro_list" => Learning, "Список пользовательских макросов и их состояния.",
        [],
        false;
    "macro_set_enabled" => Learning, "Включить или отключить черновик макроса.",
        [
            ArgSpec::required("id", ArgType::String, "Идентификатор макроса."),
            ArgSpec::required("enabled", ArgType::Boolean, "Включить макрос."),
        ],
        true;
    "macro_preview" => Learning, "Показать точные шаги макроса без исполнения.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор макроса.")],
        false;
    "macro_run" => Learning, "Запустить макрос после отдельного подтверждения и валидации каждого шага.",
        [
            ArgSpec::required("id", ArgType::String, "Идентификатор макроса."),
            ArgSpec::required("confirm", ArgType::Boolean, "Явное подтверждение пользователя."),
        ],
        true;
    "macro_delete" => Learning, "Удалить сохранённый черновик макроса.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор макроса.")],
        true;
    "prompt_eval_runs" => Learning, "Список сохранённых воспроизводимых сравнений prompt/model вариантов.",
        [ArgSpec::optional("limit", ArgType::Integer, "Максимум прогонов.")],
        false;
    "prompt_eval_save" => Learning, "Сохранить завершённый сравнимый прогон двух вариантов и его метрики.",
        [
            ArgSpec::required("datasetId", ArgType::String, "Версия фиксированного набора запросов."),
            ArgSpec::required("candidateA", ArgType::String, "Конфигурация варианта A."),
            ArgSpec::required("candidateB", ArgType::String, "Конфигурация варианта B."),
            ArgSpec::required("metricsJson", ArgType::String, "JSON-метрики обеих сторон."),
            ArgSpec::required("seed", ArgType::Integer, "Фиксированный seed прогона."),
        ],
        true;
    "evolution_schedule" => Learning, "Сформировать явный черновик расписания для уже сохранённого макроса/задачи; автоматически не исполнять.",
        [
            ArgSpec::required("name", ArgType::String, "Название черновика."),
            ArgSpec::required("specification", ArgType::String, "JSON-триггер и безопасное действие."),
        ],
        true;
    "evolution_schedule_list" => Learning, "Просмотреть черновики расписаний.",
        [],
        false;
    "evolution_schedule_set" => Learning, "Включить или отключить черновик расписания.",
        [
            ArgSpec::required("id", ArgType::String, "Идентификатор расписания."),
            ArgSpec::required("enabled", ArgType::Boolean, "Включить расписание."),
        ],
        true;
    "evolution_schedule_delete" => Learning, "Удалить выключенный черновик расписания.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор расписания.")],
        true;
    "smarthome_devices" => World, "Список устройств, настроенных в локальном Home Assistant/MQTT адаптере.",
        [],
        false;
    "smarthome_state" => World, "Прочитать состояние устройства из подключённой локальной интеграции.",
        [ArgSpec::required("deviceId", ArgType::String, "Идентификатор разрешённого устройства.")],
        false;
    "smarthome_command" => World, "Команда локальному устройству; требует отдельного подтверждения.",
        [
            ArgSpec::required("deviceId", ArgType::String, "Идентификатор устройства."),
            ArgSpec::required("action", ArgType::String, "Разрешённая команда."),
            ArgSpec::required("confirm", ArgType::Boolean, "Явное подтверждение пользователя."),
        ],
        true;
    "mobile_pairing_status" => World, "Список спаренных мобильных устройств и статус отзыва ключей.",
        [],
        false;
    "mobile_pairing_revoke" => World, "Отозвать ключ мобильного устройства.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор pairing.")],
        true;
    "calendar_events" => World, "Прочитать события локально подключённого CalDAV календаря.",
        [
            ArgSpec::required("fromMs", ArgType::Integer, "Начало периода."),
            ArgSpec::required("toMs", ArgType::Integer, "Конец периода."),
        ],
        false;
    "mail_search" => World, "Искать письма в локально подключённом IMAP аккаунте.",
        [ArgSpec::required("query", ArgType::String, "Поисковый запрос.")],
        false;
    "mail_draft" => World, "Создать локальный черновик ответа; отправки не выполняет.",
        [
            ArgSpec::required("messageId", ArgType::String, "Идентификатор письма."),
            ArgSpec::required("body", ArgType::String, "Текст черновика."),
        ],
        true;
    "mail_draft_list" => World, "Список сохранённых локальных черновиков писем; отправка не выполняется.",
        [],
        false;
    "media_playlist" => World, "Список поддерживаемых локальных media playlists.",
        [],
        false;
    "media_queue_add" => World, "Добавить известный локальный медиа-трек в очередь.",
        [ArgSpec::required("itemId", ArgType::String, "Идентификатор трека из каталога.")],
        true;
    "media_library_add" => World, "Добавить локальный media URI после проверки доступного пути.",
        [
            ArgSpec::required("uri", ArgType::String, "Локальный путь к медиафайлу."),
            ArgSpec::required("title", ArgType::String, "Название для локальной библиотеки."),
            ArgSpec::required("kind", ArgType::String, "audio или video."),
        ],
        true;
    "media_queue_list" => World, "Локальная очередь/библиотека медиа.",
        [],
        false;
    "media_queue_remove" => World, "Удалить локальный элемент из очереди воспроизведения.",
        [ArgSpec::required("position", ArgType::Integer, "Позиция queue item.")],
        true;
    "media_queue_play_next" => World, "Удалить первый элемент очереди и передать выбранный локальный файл системному media player.",
        [],
        true;
    "integration_list" => World, "Локальные интеграции и их фактическое состояние подключения.",
        [],
        false;
    "integration_configure" => World, "Настроить адрес IMAP/CalDAV/MQTT endpoint без записи пароля в журнал.",
        [
            ArgSpec::required("kind", ArgType::String, "imap, caldav или mqtt."),
            ArgSpec::required("endpoint", ArgType::String, "Локальный или явно указанный endpoint."),
            ArgSpec::optional("enabled", ArgType::Boolean, "Разрешить использование интеграции."),
        ],
        true;
    "integration_test" => World, "Проверить подключение и TLS сертификат явно настроенной интеграции.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор интеграции.")],
        false;
    "integration_remove" => World, "Отключить интеграцию и удалить её конфигурацию/локальный токен.",
        [ArgSpec::required("id", ArgType::String, "Идентификатор интеграции.")],
        true;
    "mobile_pairing_enable" => World, "Включить только локальный pairing listener на выбранном порту.",
        [ArgSpec::required("port", ArgType::Integer, "Локальный TCP-порт 1024–65535.")],
        true;
    "mobile_pairing_disable" => World, "Выключить pairing listener и запретить новые мобильные сессии.",
        [],
        true;

    // ─── Внешний мир ────────────────────────────────────────────────────────
    "media_now_playing" => World, "Что сейчас играет.",
        [],
        false;
    "weather" => World, "Погода в текущей точке.",
        [],
        false;
    "update_check" => World, "Проверить наличие новой версии (с проверкой подписи).",
        [],
        false;
    "update_install" => World, "Скачать и установить обновление (с проверкой подписи).",
        [ArgSpec::optional("version", ArgType::String, "Какую версию ставить.")],
        true;
}

/// Найти команду по имени.
pub fn find(name: &str) -> Option<&'static CommandSpec> {
    COMMANDS.iter().find(|command| command.name == name)
}

/// Имена всех команд — в порядке реестра.
pub fn command_names() -> impl Iterator<Item = &'static str> {
    COMMANDS.iter().map(|command| command.name)
}

/// Количество команд в контракте.
pub fn command_count() -> usize {
    COMMANDS.len()
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn names_are_unique() {
        let unique: BTreeSet<&str> = command_names().collect();
        assert_eq!(
            unique.len(),
            COMMANDS.len(),
            "имена команд не должны повторяться"
        );
    }

    #[test]
    fn name_list_matches_registry() {
        // Список имён порождён макросом из того же списка, что описания:
        // разойтись они не могут. Тест — страховка от правки макроса.
        assert_eq!(COMMAND_NAMES.len(), COMMANDS.len());
        for (name, command) in COMMAND_NAMES.iter().zip(COMMANDS) {
            assert_eq!(*name, command.name);
        }
    }

    #[test]
    fn names_are_snake_case() {
        for command in COMMANDS {
            assert!(
                command
                    .name
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '_'),
                "имя команды «{}» не snake_case",
                command.name
            );
            assert!(
                !command.name.starts_with('_') && !command.name.ends_with('_'),
                "имя команды «{}» не должно начинаться или кончаться подчёркиванием",
                command.name
            );
        }
    }

    #[test]
    fn argument_names_are_camel_case_and_unique() {
        for command in COMMANDS {
            let mut seen = BTreeSet::new();
            for arg in command.args {
                assert!(
                    arg.name.chars().all(|ch| ch.is_ascii_alphanumeric()),
                    "имя аргумента «{}» должно быть буквами",
                    arg.name
                );
                assert!(
                    arg.name
                        .chars()
                        .next()
                        .is_some_and(|ch| ch.is_ascii_lowercase()),
                    "имя аргумента «{}» должно начинаться со строчной",
                    arg.name
                );
                assert!(
                    seen.insert(arg.name),
                    "аргумент «{}» повторяется в команде «{}»",
                    arg.name,
                    command.name
                );
            }
        }
    }

    #[test]
    fn every_command_has_documentation() {
        for command in COMMANDS {
            assert!(
                !command.doc.trim().is_empty(),
                "у команды «{}» нет описания",
                command.name
            );
            for arg in command.args {
                assert!(
                    !arg.doc.trim().is_empty(),
                    "у аргумента «{}.{}» нет описания",
                    command.name,
                    arg.name
                );
            }
        }
    }

    #[test]
    fn find_returns_the_command() {
        assert_eq!(find("system_state").map(|c| c.name), Some("system_state"));
        assert!(find("нет_такой_команды").is_none());
    }
}
