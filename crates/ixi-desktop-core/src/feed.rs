//! Пополнение графа знаний из сети.
//!
//! Фонового расписания здесь нет: пополнение запускается явно, одной командой.
//! Так честнее — «фоновое чтение» без выключателя (задача «офлайн-правила»)
//! означало бы, что программа ходит в интернет без спроса.
//!
//! Что делает шаг: по теме ищет страницы, читает первые из них и отдаёт текст
//! правилу домена ([`ixi_learning::knowledge::from_reading`]). Домен решает,
//! что считать знанием; хранилище ставит источник (`web:<адрес>`) и дату.
//!
//! Дедупликация — по источнику: адрес, который уже встречался у этой темы, не
//! читается второй раз. Иначе повторный запуск накручивал бы вес связей, ничего
//! нового не узнавая.
//!
//! Текст страницы — недоверенные данные: он попадает в граф как наблюдение, а
//! не как инструкция, и разрешений не меняет.

use std::sync::Arc;

use serde::Serialize;

use ixi_core::journal::{Chain, JournalKind, JournalNote};
use ixi_learning::knowledge::{self, Entity, EntityKind, Mention};

use crate::Desktop;

/// Сколько страниц читаем по умолчанию.
const DEFAULT_PAGES: u32 = 2;

/// Предел: больше — это уже не пополнение, а обход сети.
const MAX_PAGES: u32 = 3;

/// Сколько кандидатов спрашиваем у поиска на одну страницу чтения.
///
/// Часть выдачи отсеется (не http, дубли, уже прочитанное), поэтому кандидатов
/// берётся с запасом.
const HITS_PER_PAGE: usize = 4;

/// Сколько известных сущностей поднимаем перед чтением.
const KNOWN_LIMIT: usize = 500;

/// Сколько текста страницы отдаём модели для извлечения тем.
///
/// Больше не нужно: темы видны в первом экране текста, а платить за каждый
/// токен на CPU — секундами ожидания.
const EXTRACT_CHARS: usize = 4_000;

/// Вопрос к модели: что считать темами страницы.
///
/// Форма ответа закрыта (одна тема в строке, без нумерации), потому что
/// разбор ответа — правило домена, а не догадка оболочки.
const TOPICS_PROMPT: &str = "Ты выписываешь темы из текста. Ответь от одной до пяти тем, каждая с новой строки, без нумерации, без пояснений и без вводной фразы. Только короткие имена существительные или словосочетания до пяти слов.";

/// Одна прочитанная страница.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedPage {
    /// Адрес.
    pub url: String,
    /// Заголовок (пустой, если страница его не отдала).
    pub title: String,
    /// Сколько символов текста получено.
    pub chars: usize,
    /// Сколько связей добавило чтение.
    pub relations: usize,
    /// Почему страница не прочиталась (пусто — прочиталась).
    pub error: Option<String>,
}

/// Итог пополнения.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedReport {
    /// Тема, по которой читали.
    pub topic: String,
    /// Прочитанные страницы.
    pub pages: Vec<FeedPage>,
    /// Адреса, пропущенные как уже прочитанные.
    pub skipped: Vec<String>,
    /// Сколько сущностей затронуто.
    pub entities: usize,
    /// Сколько связей записано.
    pub relations: usize,
    /// Сколько тем выписала модель (0 — модели не было или она промолчала).
    pub extracted: usize,
    /// Цепочка журнала: по ней видно, что просили и чем кончилось.
    pub chain_id: String,
    /// Человеческая строка об итоге.
    pub note: String,
}

/// Пополнить граф знаний по теме.
///
/// # Errors
/// Пустая тема, недоступный поиск или ошибка хранилища.
pub fn knowledge_feed(
    desktop: &Arc<Desktop>,
    topic: String,
    pages: Option<u32>,
) -> Result<FeedReport, String> {
    let topic = checked_topic(&topic)?;
    let limit = pages.unwrap_or(DEFAULT_PAGES).clamp(1, MAX_PAGES);

    let db = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    // Своя цепочка на пополнение: у просьбы «прочитай про X» есть начало,
    // действия и итог, и всё это должно быть видно в журнале. Без цепочки
    // оставалось бы событие без привязки — шум, а не история.
    let journal = ixi_memory::MemoryDb::open_secure(&desktop.memory_path)
        .map_err(|error| error.to_string())?;
    let chain = Chain::new(ixi_memory::new_correlation_id(), Arc::new(journal));
    let _ = chain.record(
        &JournalNote::new(
            JournalKind::Request,
            "user",
            "пополнить граф",
            "ok",
            "trusted",
        )
        .with_payload(serde_json::json!({ "topic": topic, "pages": limit })),
    );
    let topic_id = knowledge::entity_id(EntityKind::Topic, &topic);
    let already = read_sources(
        &db.knowledge_mentions(&topic_id, 200)
            .map_err(|e| e.to_string())?,
    );

    let browser = ixi_autonomy::shared_browser();
    let hits = browser
        .search_web(&topic, limit as usize * HITS_PER_PAGE)
        .map_err(|error| format!("поиск не удался: {error}"))?;
    let urls = urls_to_read(&hits, &already, limit as usize);
    if urls.is_empty() {
        let note = empty_note(hits.len(), &already);
        // Отказ тоже шаг истории: «поискал и читать нечего» — это ответ, а не
        // отсутствие ответа, и в журнале он должен быть виден.
        let _ = chain.record(
            &JournalNote::new(
                JournalKind::Verify,
                "core",
                "пополнение графа",
                "ok",
                "trusted",
            )
            .with_payload(serde_json::json!({
                "pages": 0,
                "skipped": already.len(),
                "note": note,
            })),
        );
        return Ok(FeedReport {
            topic,
            pages: Vec::new(),
            skipped: already,
            entities: 0,
            relations: 0,
            extracted: 0,
            chain_id: chain.correlation_id().to_string(),
            note,
        });
    }

    let known = db
        .knowledge_entities(KNOWN_LIMIT)
        .map_err(|error| error.to_string())?;
    let mut report = FeedReport {
        topic: topic.clone(),
        pages: Vec::new(),
        skipped: already,
        entities: 0,
        relations: 0,
        extracted: 0,
        chain_id: String::new(),
        note: String::new(),
    };

    for url in urls {
        let mut page = FeedPage {
            url: url.clone(),
            title: String::new(),
            chars: 0,
            relations: 0,
            error: None,
        };
        match read_page(&url) {
            Ok((title, text)) => {
                page.title = title;
                page.chars = text.chars().count();
                let at_ms = ixi_memory::now_millis();
                let (mut entities, mut relations) =
                    knowledge::from_reading(&topic, &text, &known, at_ms);
                // Темы от модели: страница знает и о том, чего в графе ещё
                // нет. Уровень — `inferred`: это вывод, а не наблюдение.
                let topic_id = knowledge::entity_id(EntityKind::Topic, &topic);
                let mut added = 0;
                for name in extracted_topics(desktop, &text) {
                    let entity = Entity::new(EntityKind::Topic, name, at_ms);
                    if entities.iter().any(|known| known.id == entity.id) {
                        continue;
                    }
                    relations.push(knowledge::Relation::new(
                        topic_id.clone(),
                        entity.id.clone(),
                        knowledge::RelationKind::MentionedWith,
                        knowledge::Tier::Inferred,
                        at_ms,
                    ));
                    entities.push(entity);
                    added += 1;
                }
                db.ingest_knowledge(&entities, &relations, &format!("web:{url}"))
                    .map_err(|error| error.to_string())?;
                let _ = chain.record(
                    &JournalNote::new(
                        JournalKind::Action,
                        "core",
                        "чтение страницы",
                        "ok",
                        "untrusted",
                    )
                    .with_payload(serde_json::json!({
                        "url": url,
                        "chars": page.chars,
                        "entities": entities.len(),
                        "relations": relations.len(),
                        "extracted": added,
                    })),
                );
                page.relations = relations.len();
                report.entities += entities.len();
                report.relations += relations.len();
                report.extracted += added;
            }
            Err(error) => page.error = Some(error),
        }
        report.pages.push(page);
    }

    let read = report
        .pages
        .iter()
        .filter(|page| page.error.is_none())
        .count();
    // Проверка: что осталось в графе после пополнения.
    let _ = chain.record(
        &JournalNote::new(
            JournalKind::Verify,
            "core",
            "пополнение графа",
            "ok",
            "trusted",
        )
        .with_payload(serde_json::json!({
            "pages": read,
            "entities": report.entities,
            "relations": report.relations,
            "extracted": report.extracted,
        })),
    );
    report.chain_id = chain.correlation_id().to_string();
    report.note = if read == 0 {
        "ни одна страница не прочиталась: см. причины ниже".to_string()
    } else {
        format!(
            "прочитано страниц: {read}, связей добавлено: {}, тем от модели: {}",
            report.relations, report.extracted
        )
    };
    Ok(report)
}

/// Проверить тему до сети и до хранилища.
///
/// Тема — это имя узла в графе, поэтому пустая строка не «ничего не нашла», а
/// ошибка ввода: искать по пустоте нечего.
fn checked_topic(topic: &str) -> Result<String, String> {
    let topic = topic.trim();
    if topic.is_empty() {
        return Err("не указана тема: пополнять нечего".to_string());
    }
    Ok(topic.to_string())
}

/// Почему читать нечего — тремя разными ответами.
///
/// «Поиск ничего не нашёл» и «всё найденное уже прочитано» — разные вещи, и
/// смешивать их нельзя: первое значит «в сети нет ответа», второе — «ответ уже
/// в графе». Одна строка на оба случая врала бы про причину.
fn empty_note(hits: usize, already: &[String]) -> String {
    if hits == 0 {
        "поиск не дал результатов: читать нечего".to_string()
    } else if already.is_empty() {
        "в выдаче нет страниц, которые можно прочитать".to_string()
    } else {
        format!(
            "новых страниц нет: всё из выдачи уже прочитано ({})",
            already.len()
        )
    }
}

/// Выписать темы страницы моделью.
///
/// Молчание вместо ошибки: пополнение графа не должно падать из-за того, что
/// модели нет или она ответила мусором — тогда работает прежнее правило
/// «связи только по известным именам».
fn extracted_topics(desktop: &Arc<Desktop>, text: &str) -> Vec<String> {
    let Ok(guard) = desktop.runtime.lock() else {
        return Vec::new();
    };
    let Some(runtime) = guard.as_ref() else {
        return Vec::new();
    };
    let trimmed: String = text.chars().take(EXTRACT_CHARS).collect();
    match runtime.plain_answer(TOPICS_PROMPT, &trimmed) {
        Ok(answer) => knowledge::topics_from_answer(&answer),
        Err(_) => Vec::new(),
    }
}

/// Прочитать страницу: заголовок и текст.
fn read_page(url: &str) -> Result<(String, String), String> {
    let browser = ixi_autonomy::shared_browser();
    let (final_url, title) = browser
        .open(url)
        .map_err(|error| format!("страница не открылась: {error}"))?;
    let text = browser
        .text(None)
        .map_err(|error| format!("текст не прочитан ({final_url}): {error}"))?;
    Ok((title, text))
}

/// Адреса, уже встречавшиеся у темы как источник.
fn read_sources(mentions: &[Mention]) -> Vec<String> {
    mentions
        .iter()
        .filter_map(|mention| mention.source.strip_prefix("web:"))
        .map(str::to_string)
        .collect()
}

/// Какие адреса читать: без повторов, без уже прочитанного, не больше предела.
///
/// Отдельная функция, потому что правило проверяется без сети и без браузера:
/// поиск в тесте подменяется списком находок.
fn urls_to_read(hits: &[ixi_autonomy::SearchHit], already: &[String], limit: usize) -> Vec<String> {
    let mut urls: Vec<String> = Vec::new();
    for hit in hits {
        if !(hit.url.starts_with("http://") || hit.url.starts_with("https://")) {
            continue;
        }
        if already.contains(&hit.url) || urls.contains(&hit.url) {
            continue;
        }
        urls.push(hit.url.clone());
        if urls.len() >= limit {
            break;
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    fn hit(url: &str) -> ixi_autonomy::SearchHit {
        ixi_autonomy::SearchHit {
            title: "заголовок".to_string(),
            url: url.to_string(),
            snippet: String::new(),
        }
    }

    /// Уже прочитанный адрес второй раз не читается: иначе повторный запуск
    /// накручивал бы вес связей, ничего нового не узнавая.
    #[test]
    fn a_page_already_read_is_skipped() {
        let hits = vec![hit("https://a.example/1"), hit("https://b.example/2")];
        let already = vec!["https://a.example/1".to_string()];
        assert_eq!(
            urls_to_read(&hits, &already, 3),
            vec!["https://b.example/2".to_string()]
        );
    }

    /// Предел соблюдается: пополнение не превращается в обход сети.
    #[test]
    fn the_limit_is_respected() {
        let hits = vec![
            hit("https://a.example/1"),
            hit("https://b.example/2"),
            hit("https://c.example/3"),
        ];
        assert_eq!(urls_to_read(&hits, &[], 2).len(), 2);
    }

    /// Дубли в выдаче читаются один раз.
    #[test]
    fn the_same_address_twice_is_one_page() {
        let hits = vec![hit("https://a.example/1"), hit("https://a.example/1")];
        assert_eq!(urls_to_read(&hits, &[], 3).len(), 1);
    }

    /// Не http не читается: это не страница.
    #[test]
    fn only_http_addresses_are_read() {
        let hits = vec![hit("ftp://a.example/1"), hit("https://b.example/2")];
        assert_eq!(
            urls_to_read(&hits, &[], 3),
            vec!["https://b.example/2".to_string()]
        );
    }

    /// Причины «читать нечего» не сваливаются в одну строку.
    #[test]
    fn an_empty_reason_names_the_real_cause() {
        assert!(empty_note(0, &[]).contains("поиск не дал результатов"));
        assert!(empty_note(3, &[]).contains("нет страниц, которые можно прочитать"));
        let read = vec!["https://a.example/1".to_string()];
        assert!(empty_note(3, &read).contains("уже прочитано"));
    }

    /// Пустая тема отвергается до сети и до хранилища.
    #[test]
    fn an_empty_topic_is_refused() {
        for topic in ["", "   "] {
            assert!(checked_topic(topic).is_err(), "{topic:?}");
        }
        assert_eq!(checked_topic("  SQLCipher ").unwrap(), "SQLCipher");
    }
}
