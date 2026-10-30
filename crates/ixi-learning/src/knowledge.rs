//! Граф знаний: сущности, отношения, упоминания (фаза 4).
//!
//! Зачем отдельный граф. До него связи между вещами жили врозь: навык знал
//! свои шаги, опыт — повторяющиеся последовательности, журнал — что было
//! вызвано. Ответить на вопрос «чем эта штука связана с той» можно было
//! только чтением трёх таблиц и догадкой. Граф сводит связи в одно место и
//! хранит **основание** каждой: откуда она взялась и насколько ей верить.
//!
//! Здесь нет SQL: правила — что считать одной сущностью, что значит «на два
//! шага», как соединяются алиасы — решаются без базы. Хранение в `ixi-memory`.
//!
//! Что важно в устройстве:
//!
//! * **сущность — это идентификатор, а не строка текста.** `tool:ui.type` и
//!   `ui.type` — одна сущность; «UI.Type» — тоже она, но упомянута иначе.
//!   Иначе один инструмент распался бы на три узла с разной историей;
//! * **у каждой связи есть уровень добычи** ([`Tier`]). Точное имя
//!   инструмента и догадка модели — не одно и то же знание, и смешивать их в
//!   одну «уверенность 0.7» значит терять разницу между фактом и выводом;
//! * **упоминание — не связь.** Оно говорит, где сущность встретилась
//!   (`chain:…`, `skill:…`), но не утверждает, что она с чем-то связана;
//! * **обход ограничен по глубине и не зацикливается.** Граф растёт из
//!   наблюдений, а наблюдения повторяются: без ограничения обход возвращался
//!   бы по кругу и «отвечал» бесконечностью.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Вид сущности.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntityKind {
    /// Инструмент ядра (`window.focus`, `ui.type`).
    Tool,
    /// Навык.
    Skill,
    /// Приложение или окно.
    App,
    /// Тема, понятие из источников знаний.
    Topic,
}

impl EntityKind {
    /// Префикс идентификатора: по нему видно вид, не открывая строку.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Tool => "tool",
            Self::Skill => "skill",
            Self::App => "app",
            Self::Topic => "topic",
        }
    }

    /// Разбор префикса идентификатора.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tool" => Some(Self::Tool),
            "skill" => Some(Self::Skill),
            "app" => Some(Self::App),
            "topic" => Some(Self::Topic),
            _ => None,
        }
    }
}

/// Уровень добычи знания.
///
/// Порядок важен: `Exact < Normalized < Inferred`. Догадка не должна
/// вытеснять факт при слиянии — иначе повторный вывод модели переписывал бы
/// то, что видно в данных.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// Точное имя из реестра: инструмент, навык, поле журнала.
    Exact,
    /// После нормализации или по алиасу.
    Normalized,
    /// Выведено моделью или по слабым признакам.
    Inferred,
}

impl Tier {
    /// Имя для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Normalized => "normalized",
            Self::Inferred => "inferred",
        }
    }

    /// Разбор сохранённого значения.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "exact" => Some(Self::Exact),
            "normalized" => Some(Self::Normalized),
            "inferred" => Some(Self::Inferred),
            other => {
                // Допускаем и числовую запись: Tier1-3 — как это называют в
                // плане. Иначе документ и код разошлись бы в словах.
                match other {
                    "1" | "tier1" => Some(Self::Exact),
                    "2" | "tier2" => Some(Self::Normalized),
                    "3" | "tier3" => Some(Self::Inferred),
                    _ => None,
                }
            }
        }
    }
}

/// Вид связи.
///
/// Видов ровно столько, сколько есть производителей: `followed_by` пишет
/// [`from_actions`], `requires` — вывод навыка из повторённой
/// последовательности, `mentioned_with` — чтение страницы в сети
/// ([`from_reading`]). Объявленный вид без единого писателя — это словарь,
/// который выглядит полным, но ничего не значит.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RelationKind {
    /// Одно действие шло следом за другим (порядок в последовательности).
    FollowedBy,
    /// Навык требует инструмент: без него шаг не выполнить.
    Requires,
    /// Две темы встретились в одном источнике (соупоминание на странице).
    MentionedWith,
}

impl RelationKind {
    /// Имя для хранения.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FollowedBy => "followed_by",
            Self::Requires => "requires",
            Self::MentionedWith => "mentioned_with",
        }
    }

    /// Разбор сохранённого значения.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "followed_by" => Some(Self::FollowedBy),
            "requires" => Some(Self::Requires),
            "mentioned_with" => Some(Self::MentionedWith),
            _ => None,
        }
    }
}

/// Сущность графа.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entity {
    /// Идентификатор вида `tool:ui.type` (вид + нормализованное имя).
    pub id: String,
    /// Вид.
    pub kind: EntityKind,
    /// Как показывать человеку.
    pub name: String,
    /// Другие написания, ведущие к этой сущности.
    pub aliases: Vec<String>,
    /// Сколько раз встретилась.
    pub mentions: u32,
    /// Первое и последнее упоминание, мс с эпохи.
    pub first_seen_ms: i64,
    /// Последнее упоминание.
    pub last_seen_ms: i64,
}

impl Entity {
    /// Сущность с одним именем и без алиасов.
    pub fn new(kind: EntityKind, name: impl Into<String>, at_ms: i64) -> Self {
        let name = name.into();
        Self {
            id: entity_id(kind, &name),
            kind,
            name,
            aliases: Vec::new(),
            mentions: 1,
            first_seen_ms: at_ms,
            last_seen_ms: at_ms,
        }
    }

    /// Совпадает ли написание с сущностью (имя, алиас или идентификатор).
    ///
    /// Написание с префиксом вида сверяется по виду: `skill:ui.type` — не
    /// инструмент, даже если имя совпало.
    pub fn matches(&self, written: &str) -> bool {
        let (kind, probe) = match parse_entity_id(written.trim()) {
            Some((kind, rest)) => (Some(kind), normalize(rest)),
            None => (None, normalize(written)),
        };
        if probe.is_empty() {
            return false;
        }
        if kind.is_some_and(|kind| kind != self.kind) {
            return false;
        }
        normalize(&self.name) == probe || self.aliases.iter().any(|alias| normalize(alias) == probe)
    }
}

/// Связь между сущностями.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    /// Откуда.
    pub from: String,
    /// Куда.
    pub to: String,
    /// Вид связи.
    pub kind: RelationKind,
    /// Сколько раз наблюдалась.
    pub weight: u32,
    /// Чем добыта (лучшая из встреченных).
    pub tier: Tier,
    /// Когда наблюдалась в последний раз, мс с эпохи.
    pub last_seen_ms: i64,
}

impl Relation {
    /// Новая связь с одним наблюдением.
    pub fn new(
        from: impl Into<String>,
        to: impl Into<String>,
        kind: RelationKind,
        tier: Tier,
        at_ms: i64,
    ) -> Self {
        Self {
            from: from.into(),
            to: to.into(),
            kind,
            weight: 1,
            tier,
            last_seen_ms: at_ms,
        }
    }
}

/// Упоминание сущности в источнике.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    /// Какая сущность.
    pub entity: String,
    /// Где: `chain:<id>`, `skill:<id>`, `chunk:<id>`.
    pub source: String,
    /// Когда, мс с эпохи.
    pub at_ms: i64,
}

/// Нормализовать написание для сравнения.
///
/// Приводится только то, что не меняет смысла: регистр и лишние пробелы.
/// Точки и подчёркивания остаются — `ui.type` и `uitype` разные инструменты,
/// и «починить» это нормализацией значило бы склеить разные вещи.
pub fn normalize(written: &str) -> String {
    written
        .trim()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Идентификатор сущности: вид и нормализованное имя.
pub fn entity_id(kind: EntityKind, name: &str) -> String {
    format!("{}:{}", kind.prefix(), normalize(name))
}

/// Имя без префикса вида.
fn strip_prefix(id: &str) -> &str {
    match id.split_once(':') {
        Some((prefix, rest)) if EntityKind::parse(prefix).is_some() => rest,
        _ => id,
    }
}

/// Разобрать идентификатор: вид и имя.
pub fn parse_entity_id(id: &str) -> Option<(EntityKind, &str)> {
    let (prefix, _) = id.split_once(':')?;
    let kind = EntityKind::parse(prefix)?;
    let rest = strip_prefix(id);
    if rest.trim().is_empty() {
        return None;
    }
    Some((kind, rest))
}

/// Найденное в тексте упоминание.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Идентификатор сущности.
    pub entity: String,
    /// Чем найдено: точным именем или алиасом.
    pub tier: Tier,
}

/// Найти в тексте известные сущности.
///
/// Это Tier 1 и Tier 2 сразу: точное имя даёт [`Tier::Exact`], алиас —
/// [`Tier::Normalized`]. Догадок здесь нет и быть не может — словарь
/// известных сущностей конечен, а текст произволен. Модель (Tier 3) сюда не
/// подмешана намеренно: её вывод должен приходить отдельно и помечаться
/// [`Tier::Inferred`], иначе отличить «видно в тексте» от «показалось» будет
/// нельзя.
///
/// Поиск идёт по границам слов: `ui.type` не находится внутри `ui.typewriter`,
/// иначе одна сущность притягивала бы к себе чужие упоминания.
pub fn extract(text: &str, known: &[Entity]) -> Vec<Found> {
    let haystack = normalize(text);
    if haystack.is_empty() {
        return Vec::new();
    }
    let mut found: BTreeMap<String, Tier> = BTreeMap::new();
    for entity in known {
        let exact = normalize(&entity.name);
        let mut tier = None;
        if !exact.is_empty() && contains_word(&haystack, &exact) {
            tier = Some(Tier::Exact);
        }
        if tier.is_none()
            && entity
                .aliases
                .iter()
                .map(|alias| normalize(alias))
                .any(|alias| !alias.is_empty() && contains_word(&haystack, &alias))
        {
            tier = Some(Tier::Normalized);
        }
        if let Some(tier) = tier {
            // Лучший уровень побеждает: если имя совпало точно, алиас уже
            // неважен.
            found
                .entry(entity.id.clone())
                .and_modify(|current| {
                    if tier < *current {
                        *current = tier;
                    }
                })
                .or_insert(tier);
        }
    }
    found
        .into_iter()
        .map(|(entity, tier)| Found { entity, tier })
        .collect()
}

/// Что даёт чтение одной страницы по теме.
///
/// Правило домена, а не оболочки: что именно считать знанием из прочитанного.
/// Возвращает сущности и связи для [`crate::knowledge`]-хранилища; источник
/// (`web:<адрес>`) и дату хранилище проставит само.
///
/// Три решения, которые здесь видны:
///
/// - **Тема создаётся всегда**, даже если на странице нет ни одного известного
///   имени. Иначе граф никогда не завёлся бы: у первой страницы нет «известных»
///   сущностей, и «ничего не нашли» навсегда осталось бы пустотой. Прочитанная
///   страница — уже знание: тема существует, источник назван, дата есть.
/// - **Связи только по соупоминанию** и только [`Tier::Inferred`]: страница
///   говорит, что две темы встретились вместе, но не что между ними есть связь
///   по смыслу. Выдавать соупоминание за факт — та самая ошибка, из-за которой
///   догадка вытесняет наблюдение.
/// - **Тема не связывается сама с собой**: упоминание своего имени на своей же
///   странице ничего не сообщает о мире.
pub fn from_reading(
    topic: &str,
    text: &str,
    known: &[Entity],
    at_ms: i64,
) -> (Vec<Entity>, Vec<Relation>) {
    let topic = topic.trim();
    if topic.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let topic_entity = Entity::new(EntityKind::Topic, topic, at_ms);
    let mut candidates: Vec<Entity> = known.to_vec();
    candidates.push(topic_entity.clone());

    let mut entities = vec![topic_entity.clone()];
    let mut relations = Vec::new();
    for hit in extract(text, &candidates) {
        if hit.entity == topic_entity.id {
            continue;
        }
        let Some(entity) = known.iter().find(|entity| entity.id == hit.entity) else {
            continue;
        };
        relations.push(Relation::new(
            topic_entity.id.clone(),
            entity.id.clone(),
            RelationKind::MentionedWith,
            Tier::Inferred,
            at_ms,
        ));
        entities.push(entity.clone());
    }
    (entities, relations)
}

/// Темы, которые модель выписала из текста.
///
/// Правило домена: что считать темой из ответа модели. Модель отвечает
/// списком, но список бывает с нумерацией, маркерами, кавычками и целыми
/// предложениями вместо тем. Здесь всё это приводится к одному виду, а
/// мусор отбрасывается — иначе в граф попали бы строки вроде «Вот пять тем:».
///
/// Уровень доверия у таких тем — [`Tier::Inferred`]: это вывод модели, а не
/// точное имя из реестра. Связь, построенная на нём, не должна вытеснять
/// наблюдение.
pub fn topics_from_answer(answer: &str) -> Vec<String> {
    let mut topics: Vec<String> = Vec::new();
    for line in answer.lines() {
        let Some(topic) = clean_topic(line) else {
            continue;
        };
        let lowered = topic.to_lowercase();
        if topics.iter().any(|known| known.to_lowercase() == lowered) {
            continue;
        }
        topics.push(topic);
        if topics.len() >= MAX_TOPICS {
            break;
        }
    }
    topics
}

/// Сколько тем берём из одного ответа модели.
const MAX_TOPICS: usize = 5;

/// Длина темы, дальше которой это уже предложение, а не тема.
const MAX_TOPIC_CHARS: usize = 60;

/// Одна строка ответа → тема (или ничего).
fn clean_topic(line: &str) -> Option<String> {
    let mut text = line.trim();
    // Маркеры и нумерация: «- тема», «* тема», «• тема», «1. тема», «1) тема».
    for marker in ["- ", "* ", "• ", "— "] {
        if let Some(rest) = text.strip_prefix(marker) {
            text = rest.trim();
            break;
        }
    }
    let numbered = text
        .split_once(['.', ')'])
        .filter(|(head, _)| !head.is_empty() && head.chars().all(|ch| ch.is_ascii_digit()))
        .map(|(_, rest)| rest.trim());
    if let Some(rest) = numbered {
        text = rest;
    }
    // Строка с двоеточием на конце — заголовок списка («Вот пять тем:»), а не
    // тема. Отбрасывается до чистки, иначе кавычки и пробелы спрятали бы
    // двоеточие и заголовок стал бы темой.
    if text.ends_with(':') {
        return None;
    }
    let text = text.trim_matches(|ch: char| ch == '"' || ch == '«' || ch == '»' || ch == '`');
    let text = text.trim();
    if text.is_empty() || text.chars().count() > MAX_TOPIC_CHARS {
        return None;
    }
    // Строка без букв — не тема (осталась пунктуация или цифры).
    if !text.chars().any(char::is_alphabetic) {
        return None;
    }
    Some(text.to_string())
}

/// Встречается ли фрагмент в тексте отдельным словом.
fn contains_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(offset) = haystack[start..].find(needle) {
        let begin = start + offset;
        let end = begin + needle.len();
        let before_ok = begin == 0 || !is_word_byte(bytes[begin - 1]);
        let after_ok = end >= bytes.len() || !is_word_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        // Ищем дальше от начала найденного фрагмента, иначе зациклимся.
        start = begin + needle.len().max(1);
        if start >= haystack.len() {
            break;
        }
    }
    false
}

/// Байт, который считается частью слова.
fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Сущности и связи из последовательности выполненных действий.
///
/// Это Tier 1 в чистом виде: имена берутся из действий как есть — это
/// идентификаторы инструментов из реестра, а не догадка о тексте. Поэтому
/// [`Tier::Exact`], а не [`Tier::Inferred`].
///
/// Порядок сохраняется: связь «одно шло следом за другим» без порядка
/// превратилась бы в «эти инструменты где-то рядом», и по графу нельзя было
/// бы восстановить последовательность. Повтор подряд (`a`, `a`) связи `a → a`
/// не даёт: она ничего не сообщает и только раздувала бы вес.
pub fn from_actions(actions: &[String], at_ms: i64) -> (Vec<Entity>, Vec<Relation>) {
    let names = action_tools(actions);
    let mut entities: BTreeMap<String, Entity> = BTreeMap::new();
    for name in &names {
        let entity = Entity::new(EntityKind::Tool, name.clone(), at_ms);
        entities.entry(entity.id.clone()).or_insert(entity);
    }
    let mut relations = Vec::new();
    for pair in names.windows(2) {
        relations.push(Relation::new(
            entity_id(EntityKind::Tool, &pair[0]),
            entity_id(EntityKind::Tool, &pair[1]),
            RelationKind::FollowedBy,
            Tier::Exact,
            at_ms,
        ));
    }
    (entities.into_values().collect(), relations)
}

/// Навык и его требования: узел навыка и связи `requires` к его шагам.
///
/// Связь идёт **от навыка к инструменту**, а не наоборот: «этот навык не
/// выполнить без этого инструмента» — утверждение о навыке. Обратное
/// направление читалось бы как «инструмент требует навык», то есть как будто
/// инструмент существует ради него.
pub fn requires_of_skill(skill: &crate::skill::Skill, at_ms: i64) -> (Entity, Vec<Relation>) {
    let entity = Entity::new(EntityKind::Skill, skill.id.clone(), at_ms);
    let relations = skill
        .steps
        .iter()
        .map(|step| {
            Relation::new(
                entity.id.clone(),
                entity_id(EntityKind::Tool, step),
                RelationKind::Requires,
                // Шаг навыка — имя инструмента из реестра, а не догадка.
                Tier::Exact,
                at_ms,
            )
        })
        .collect();
    (entity, relations)
}

/// Инструменты из записей действий — в порядке выполнения.
///
/// Одно правило на три потребителя: граф знаний (узлы и связи), опыт
/// (`task_sequence`) и вывод навыка (шаги). Раньше их было два, и они
/// расходились: граф брал имя до первого пробела, а опыт — до двоеточия,
/// поэтому `ui.click по (12, 34)` попадал в опыт вместе с координатами.
///
/// Повтор подряд схлопывается: `a`, `a` — это одно действие, и связь `a → a`
/// ничего не сообщает, а в шагах навыка была бы мусорной ступенью.
pub fn action_tools(actions: &[String]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for action in actions {
        let Some(name) = tool_name(action) else {
            continue;
        };
        if names.last().map(String::as_str) == Some(name) {
            continue;
        }
        names.push(name.to_string());
    }
    names
}

/// Имя инструмента в начале записи действия.
///
/// Записи действий не однородны: `ui.type: ok`, `ui.click по (12, 34)`,
/// «заголовок окна изменился — переход подтверждён». Идентификатор — первое
/// слово, и он всегда вида `слово.слово`, как в реестре инструментов. Поэтому
/// прозаическая запись узлом не становится: иначе в графе появился бы
/// инструмент «заголовок», которого никто не вызывал.
fn tool_name(action: &str) -> Option<&str> {
    let token = action
        .trim()
        .split(|symbol: char| symbol == ':' || symbol.is_whitespace())
        .next()?
        .trim();
    if token.contains('.') && !token.starts_with('.') && !token.ends_with('.') {
        Some(token)
    } else {
        None
    }
}

/// Шаг обхода: куда дошли и как.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    /// Идентификатор сущности, до которой дошли.
    pub entity: String,
    /// На сколько шагов от начала.
    pub depth: usize,
    /// Из какой сущности пришли.
    pub from: String,
    /// По какой связи.
    pub kind: RelationKind,
}

/// Граф знаний для чтения: узлы и связи.
///
/// Хранится как два списка, а не как «узел со списком детей»: так его можно
/// собрать из таблиц, не зная, в каком порядке они вернулись.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnowledgeGraph {
    entities: BTreeMap<String, Entity>,
    outgoing: BTreeMap<String, Vec<Relation>>,
}

impl KnowledgeGraph {
    /// Собрать граф из сущностей и связей.
    ///
    /// Связь, ссылающаяся на неизвестную сущность, отбрасывается: она
    /// говорит о вещи, которой в графе нет, и обход по ней привёл бы в
    /// пустоту. Хранилище такой случай не создаёт, но граф собирается и из
    /// снимка, а снимок мог прийти из другой версии.
    pub fn build(entities: Vec<Entity>, relations: Vec<Relation>) -> Self {
        let entities: BTreeMap<String, Entity> = entities
            .into_iter()
            .map(|entity| (entity.id.clone(), entity))
            .collect();
        let mut outgoing: BTreeMap<String, Vec<Relation>> = BTreeMap::new();
        for relation in relations {
            if !entities.contains_key(&relation.from) || !entities.contains_key(&relation.to) {
                continue;
            }
            outgoing
                .entry(relation.from.clone())
                .or_default()
                .push(relation);
        }
        for relations in outgoing.values_mut() {
            relations.sort_by(|left, right| {
                right
                    .weight
                    .cmp(&left.weight)
                    .then_with(|| left.to.cmp(&right.to))
            });
        }
        Self { entities, outgoing }
    }

    /// Сущность по идентификатору.
    pub fn get(&self, id: &str) -> Option<&Entity> {
        self.entities.get(id)
    }

    /// Все сущности.
    pub fn entities(&self) -> Vec<&Entity> {
        self.entities.values().collect()
    }

    /// Исходящие связи сущности.
    pub fn relations_of(&self, id: &str) -> Vec<&Relation> {
        self.outgoing
            .get(id)
            .map(|relations| relations.iter().collect())
            .unwrap_or_default()
    }

    /// Сколько сущностей в графе.
    pub fn len(&self) -> usize {
        self.entities.len()
    }

    /// Пуст ли граф.
    pub fn is_empty(&self) -> bool {
        self.entities.is_empty()
    }

    /// Обход в ширину до `depth` шагов.
    ///
    /// Начало в результат не входит: «с чем связана сущность» — это про
    /// соседей, а не про неё саму. Ближние шаги идут раньше дальних, поэтому
    /// первые `n` записей — самое близкое окружение.
    pub fn multi_hop(&self, start: &str, depth: usize) -> Vec<Hop> {
        if depth == 0 || !self.entities.contains_key(start) {
            return Vec::new();
        }
        let mut seen: BTreeSet<String> = BTreeSet::from([start.to_string()]);
        let mut queue: VecDeque<(String, usize)> = VecDeque::from([(start.to_string(), 0)]);
        let mut hops = Vec::new();
        while let Some((current, level)) = queue.pop_front() {
            if level >= depth {
                continue;
            }
            for relation in self.outgoing.get(&current).into_iter().flatten() {
                if !seen.insert(relation.to.clone()) {
                    continue;
                }
                hops.push(Hop {
                    entity: relation.to.clone(),
                    depth: level + 1,
                    from: current.clone(),
                    kind: relation.kind,
                });
                queue.push_back((relation.to.clone(), level + 1));
            }
        }
        hops
    }

    /// Кратчайший путь от одной сущности к другой.
    ///
    /// Возвращает цепочку идентификаторов вместе с началом и концом; `None`,
    /// если пути нет в пределах `max_depth`. Путь, а не просто «да»: вопрос
    /// «как это связано» без пути остаётся без ответа.
    pub fn path(&self, from: &str, to: &str, max_depth: usize) -> Option<Vec<String>> {
        if !self.entities.contains_key(from) || !self.entities.contains_key(to) {
            return None;
        }
        if from == to {
            return Some(vec![from.to_string()]);
        }
        let mut came_from: BTreeMap<String, String> = BTreeMap::new();
        let mut seen: BTreeSet<String> = BTreeSet::from([from.to_string()]);
        let mut queue: VecDeque<(String, usize)> = VecDeque::from([(from.to_string(), 0)]);
        while let Some((current, level)) = queue.pop_front() {
            if level >= max_depth {
                continue;
            }
            for relation in self.outgoing.get(&current).into_iter().flatten() {
                if !seen.insert(relation.to.clone()) {
                    continue;
                }
                came_from.insert(relation.to.clone(), current.clone());
                if relation.to == to {
                    let mut chain = vec![to.to_string()];
                    let mut cursor = to.to_string();
                    while let Some(previous) = came_from.get(&cursor) {
                        chain.push(previous.clone());
                        cursor = previous.clone();
                    }
                    chain.reverse();
                    return Some(chain);
                }
                queue.push_back((relation.to.clone(), level + 1));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000_000;

    fn tool(name: &str) -> Entity {
        Entity::new(EntityKind::Tool, name, NOW)
    }

    /// Один и тот же инструмент, написанный по-разному, — одна сущность.
    ///
    /// Иначе история одного действия распадалась бы на узлы `ui.type`,
    /// `UI.Type` и `ui. type`, и «с чем связан инструмент» зависело бы от
    /// того, как его записали в конкретный раз.
    #[test]
    fn a_name_is_one_entity_however_it_is_written() {
        let entity = tool("ui.type");
        assert!(entity.matches("UI.Type"));
        assert!(entity.matches("  ui.type  "));
        assert!(entity.matches("tool:ui.type"));
        assert!(!entity.matches("ui.typist"));

        assert_eq!(entity_id(EntityKind::Tool, "UI.Type"), "tool:ui.type");
        assert_eq!(
            parse_entity_id("skill:open-app"),
            Some((EntityKind::Skill, "open-app"))
        );
        assert!(parse_entity_id("выдумка:x").is_none());
    }

    /// Точки и подчёркивания нормализация не трогает: это разные имена, а не
    /// опечатки одного.
    #[test]
    fn normalization_keeps_the_parts_that_carry_meaning() {
        assert_eq!(normalize("  UI. Type  "), "ui. type");
        assert_ne!(normalize("ui.type"), normalize("uitype"));
        assert_ne!(normalize("ui_type"), normalize("ui.type"));
    }

    /// Уровень добычи читается и в словесной, и в числовой записи.
    ///
    /// В плане это называют Tier1-3, в базе лежит словом. Две записи одного
    /// понятия разошлись бы, если бы разбор понимал только одну.
    #[test]
    fn a_tier_is_read_back_by_name_and_by_number() {
        for tier in [Tier::Exact, Tier::Normalized, Tier::Inferred] {
            assert_eq!(Tier::parse(tier.as_str()), Some(tier));
        }
        assert_eq!(Tier::parse("tier1"), Some(Tier::Exact));
        assert_eq!(Tier::parse("3"), Some(Tier::Inferred));
        assert!(Tier::parse("догадка").is_none());
        // Догадка не вытесняет факт: порядок уровней — часть правила слияния.
        assert!(Tier::Exact < Tier::Normalized && Tier::Normalized < Tier::Inferred);
    }

    /// Извлечение находит имя словом, а не подстрокой.
    ///
    /// `ui.type` внутри `ui.typewriter` — другое действие; если считать это
    /// упоминанием, граф притянет к инструменту чужие связи.
    #[test]
    fn extraction_matches_whole_words_only() {
        let known = vec![tool("ui.type")];
        let found = extract("вызван ui.type и всё", &known);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tier, Tier::Exact);

        assert!(extract("ui.typewriter не то", &known).is_empty());
        assert!(extract("", &known).is_empty());
    }

    /// Алиас даёт нормализованное упоминание, а не точное.
    ///
    /// Разница нужна при слиянии: если позже встретится точное имя, связь
    /// должна усилиться, а не остаться «примерно такой».
    #[test]
    fn an_alias_is_found_but_with_a_weaker_tier() {
        let mut browser = Entity::new(EntityKind::App, "браузер", NOW);
        browser.aliases = vec!["firefox".to_string(), "лиса".to_string()];
        let found = extract("открой Firefox", std::slice::from_ref(&browser));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tier, Tier::Normalized);

        let exact = extract("открой браузер", &[browser]);
        assert_eq!(exact[0].tier, Tier::Exact);
    }

    /// Обход возвращает ближних раньше дальних и не ходит по кругу.
    ///
    /// Граф растёт из повторяющихся наблюдений, поэтому круги в нём — норма,
    /// а не ошибка данных. Без защиты обход не закончился бы.
    #[test]
    fn multi_hop_walks_outwards_and_stops_at_the_limit() {
        let entities = vec![
            tool("a"),
            tool("b"),
            tool("c"),
            Entity::new(EntityKind::Skill, "open-app", NOW),
        ];
        let relations = vec![
            Relation::new(
                "tool:a",
                "tool:b",
                RelationKind::FollowedBy,
                Tier::Exact,
                NOW,
            ),
            Relation::new(
                "tool:b",
                "tool:c",
                RelationKind::FollowedBy,
                Tier::Exact,
                NOW,
            ),
            // Обратная связь: без защиты обход вернулся бы в `a`.
            Relation::new(
                "tool:c",
                "tool:a",
                RelationKind::FollowedBy,
                Tier::Exact,
                NOW,
            ),
            Relation::new(
                "skill:open-app",
                "tool:a",
                RelationKind::FollowedBy,
                Tier::Exact,
                NOW,
            ),
        ];
        let graph = KnowledgeGraph::build(entities, relations);

        let one = graph.multi_hop("tool:a", 1);
        assert_eq!(one.len(), 1, "на шаге один только сосед");
        assert_eq!(one[0].entity, "tool:b");

        let two = graph.multi_hop("tool:a", 2);
        assert_eq!(two.len(), 2, "дальше — `c`, а `a` уже виден");
        assert_eq!(two[0].entity, "tool:b");
        assert_eq!(two[1].entity, "tool:c");
        assert_eq!(two[1].depth, 2);

        assert!(graph.multi_hop("tool:a", 0).is_empty());
        assert!(graph.multi_hop("tool:нет", 3).is_empty());
    }

    /// Путь отвечает «как связано», а не только «связано ли».
    #[test]
    fn a_path_names_the_way_it_took() {
        let entities = vec![
            Entity::new(EntityKind::Skill, "open-app", NOW),
            tool("window.focus"),
            tool("ui.type"),
        ];
        let relations = vec![
            Relation::new(
                "skill:open-app",
                "tool:window.focus",
                RelationKind::FollowedBy,
                Tier::Exact,
                NOW,
            ),
            Relation::new(
                "tool:window.focus",
                "tool:ui.type",
                RelationKind::FollowedBy,
                Tier::Exact,
                NOW,
            ),
        ];
        let graph = KnowledgeGraph::build(entities, relations);

        assert_eq!(
            graph.path("skill:open-app", "tool:ui.type", 2),
            Some(vec![
                "skill:open-app".to_string(),
                "tool:window.focus".to_string(),
                "tool:ui.type".to_string()
            ])
        );
        // Глубины не хватает — честный отказ, а не «примерно так».
        assert_eq!(graph.path("skill:open-app", "tool:ui.type", 1), None);
        assert_eq!(graph.path("tool:ui.type", "skill:open-app", 3), None);
    }

    /// Связь на несуществующую сущность отбрасывается.
    ///
    /// Снимок мог прийти из другой версии: обход по связи в пустоту вернул бы
    /// соседа, которого нельзя показать.
    #[test]
    fn a_relation_to_an_unknown_entity_is_dropped() {
        let graph = KnowledgeGraph::build(
            vec![tool("a")],
            vec![Relation::new(
                "tool:a",
                "tool:призрак",
                RelationKind::FollowedBy,
                Tier::Inferred,
                NOW,
            )],
        );
        assert_eq!(graph.len(), 1);
        assert!(graph.relations_of("tool:a").is_empty());
        assert!(graph.multi_hop("tool:a", 3).is_empty());
    }

    /// Связи сортируются по весу: частые важнее редких.
    #[test]
    fn the_heaviest_relations_come_first() {
        let entities = vec![tool("a"), tool("b"), tool("c")];
        let mut heavy = Relation::new(
            "tool:a",
            "tool:c",
            RelationKind::FollowedBy,
            Tier::Exact,
            NOW,
        );
        heavy.weight = 9;
        let graph = KnowledgeGraph::build(
            entities,
            vec![
                Relation::new(
                    "tool:a",
                    "tool:b",
                    RelationKind::FollowedBy,
                    Tier::Exact,
                    NOW,
                ),
                heavy,
            ],
        );
        let relations = graph.relations_of("tool:a");
        assert_eq!(relations[0].to, "tool:c");
        assert_eq!(relations[0].weight, 9);
    }

    /// Действия дают узлы-инструменты и связи в исходном порядке.
    ///
    /// Порядок — это и есть знание: «сначала навели фокус, потом набрали» и
    /// «набрали, потом навели фокус» — разные вещи, и сортировка уничтожила
    /// бы разницу.
    #[test]
    fn actions_become_entities_and_ordered_relations() {
        let actions = vec![
            "window.focus: ok".to_string(),
            "ui.type: ok".to_string(),
            "ui.type: ok".to_string(),
            "ui.click по (12, 34)".to_string(),
            // Прозаическая запись — не инструмент.
            "заголовок окна изменился — переход подтверждён".to_string(),
        ];
        let (entities, relations) = from_actions(&actions, NOW);
        assert_eq!(entities.len(), 3, "три инструмента, проза отброшена");
        assert!(entities.iter().any(|e| e.id == "tool:window.focus"));
        assert!(entities.iter().any(|e| e.id == "tool:ui.click"));
        assert_eq!(relations.len(), 2, "повтор подряд связи не даёт");
        assert_eq!(relations[0].from, "tool:window.focus");
        assert_eq!(relations[0].to, "tool:ui.type");
        assert_eq!(relations[1].to, "tool:ui.click");
        assert_eq!(relations[0].tier, Tier::Exact);

        assert!(from_actions(&[], NOW).0.is_empty());
    }

    /// Имя инструмента берётся до первого пробела, а не до двоеточия.
    ///
    /// Это правило одно на три потребителя (граф, опыт, вывод навыка). Пока
    /// их было два, опыт брал строку до двоеточия, и `ui.click по (12, 34)`
    /// попадал в опыт вместе с координатами — то есть координаты клика
    /// становились частью «повторяющейся последовательности».
    #[test]
    fn the_tool_name_ends_at_the_first_space_not_at_the_colon() {
        let actions = vec![
            "url.open (поиск): Rust".to_string(),
            "ui.click по (12, 34)".to_string(),
            "ui.type: привет".to_string(),
        ];
        assert_eq!(
            action_tools(&actions),
            vec![
                "url.open".to_string(),
                "ui.click".to_string(),
                "ui.type".to_string()
            ]
        );
    }

    /// Навык требует свои инструменты, а не наоборот.
    #[test]
    fn a_skill_requires_the_tools_it_calls() {
        let mut skill = crate::skill::Skill::draft("seq:ui.find>ui.click", "повторять");
        skill.steps = vec!["ui.find".to_string(), "ui.click".to_string()];
        let (entity, relations) = requires_of_skill(&skill, NOW);

        assert_eq!(entity.id, "skill:seq:ui.find>ui.click");
        assert_eq!(entity.kind, EntityKind::Skill);
        assert_eq!(relations.len(), 2);
        assert_eq!(relations[0].from, entity.id);
        assert_eq!(relations[0].to, "tool:ui.find");
        assert_eq!(relations[0].kind, RelationKind::Requires);
        // Имя шага — из реестра, а не догадка: поэтому `exact`.
        assert_eq!(relations[0].tier, Tier::Exact);
        assert_eq!(relations[1].to, "tool:ui.click");
    }

    /// Прочитанная страница заводит тему, даже если знакомых имён на ней нет.
    ///
    /// Без этого граф не завёлся бы никогда: у первой страницы ещё нет
    /// «известных» сущностей, и «ничего не нашли» осталось бы пустотой.
    #[test]
    fn reading_a_page_creates_the_topic_it_was_about() {
        let (entities, relations) =
            from_reading("SQLCipher", "страница без знакомых имён", &[], NOW);
        assert_eq!(entities.len(), 1);
        assert_eq!(entities[0].id, "topic:sqlcipher");
        assert_eq!(entities[0].kind, EntityKind::Topic);
        assert!(relations.is_empty());
    }

    /// Соупоминание связывает тему со знакомой сущностью — и только как догадку.
    #[test]
    fn a_page_that_names_a_known_entity_links_it_to_the_topic() {
        let known = vec![Entity::new(EntityKind::Tool, "ui.type", NOW)];
        let (entities, relations) =
            from_reading("автоматизация", "нажмите ui.type и подождите", &known, NOW);

        assert_eq!(entities.len(), 2, "тема и найденная сущность");
        assert_eq!(relations.len(), 1);
        assert_eq!(relations[0].from, "topic:автоматизация");
        assert_eq!(relations[0].to, "tool:ui.type");
        assert_eq!(relations[0].kind, RelationKind::MentionedWith);
        // Страница говорит «встретились вместе», а не «связаны по смыслу».
        assert_eq!(relations[0].tier, Tier::Inferred);
    }

    /// Тема не связывается сама с собой: своё имя на своей странице — не факт.
    #[test]
    fn the_topic_is_not_linked_to_itself() {
        let (_entities, relations) =
            from_reading("SQLCipher", "SQLCipher — это шифрование SQLite", &[], NOW);
        assert!(relations.is_empty(), "{relations:?}");
    }

    /// Пустая тема — не знание: запрос без темы ничего не сообщает.
    #[test]
    fn an_empty_topic_learns_nothing() {
        let (entities, relations) = from_reading("   ", "текст", &[], NOW);
        assert!(entities.is_empty());
        assert!(relations.is_empty());
    }

    /// Одно написание — одна связь, даже если имя встретилось трижды.
    #[test]
    fn a_repeated_name_makes_one_relation() {
        let known = vec![Entity::new(EntityKind::Tool, "ui.click", NOW)];
        let (_entities, relations) = from_reading(
            "клики",
            "ui.click, ещё раз ui.click и снова ui.click",
            &known,
            NOW,
        );
        assert_eq!(relations.len(), 1, "{relations:?}");
    }

    /// Модель отвечает списком с маркерами и нумерацией — темы очищаются.
    #[test]
    fn a_model_list_becomes_clean_topics() {
        let answer = "1. SQLCipher\n2) шифрование SQLite\n- ключи\n* миграция базы";
        assert_eq!(
            topics_from_answer(answer),
            vec![
                "SQLCipher".to_string(),
                "шифрование SQLite".to_string(),
                "ключи".to_string(),
                "миграция базы".to_string()
            ]
        );
    }

    /// Повторы и пустые строки не превращаются в отдельные темы.
    #[test]
    fn repeats_and_blank_lines_are_dropped() {
        let answer = "SQLCipher\n\n  \nsqlcipher\nSQLCipher";
        assert_eq!(topics_from_answer(answer), vec!["SQLCipher".to_string()]);
    }

    /// Предложение вместо темы и строка без букв отбрасываются.
    #[test]
    fn sentences_and_noise_are_not_topics() {
        let answer = format!(
            "{}\n12345\nВот пять тем:",
            "очень длинное предложение ".repeat(5)
        );
        assert!(topics_from_answer(&answer).is_empty(), "{answer}");
    }

    /// Тем берётся не больше пяти: ответ модели не должен раздувать граф.
    #[test]
    fn at_most_five_topics_are_taken() {
        let answer = (1..=9)
            .map(|n| format!("тема {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(topics_from_answer(&answer).len(), 5);
    }
}
