//! Хранилище фактов личной памяти (GraphRAG-lite).
//!
//! Этот граф отделён от `knowledge_entities`: последний описывает инструменты,
//! навыки и темы, тогда как здесь хранятся отношения о пользователе и его
//! предметной области с возвратом к исходной записи и provenance.

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

use crate::db::{now_millis, DbError, MemoryDb};

/// Факт-связь в личном графе.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalFact {
    /// Уникальный идентификатор связи.
    pub id: i64,
    /// Канонический субъект.
    pub subject: String,
    /// Тип субъекта.
    pub subject_kind: String,
    /// Отношение субъекта к объекту.
    pub predicate: String,
    /// Связанный объект-сущность, если есть.
    pub object_entity: Option<String>,
    /// Литеральное значение, если есть.
    pub object_value: Option<String>,
    /// ID исходной записи памяти.
    pub source_entry_id: Option<i64>,
    /// Домен исходной записи.
    pub source_domain: String,
    /// Ключ исходной записи.
    pub source_key: String,
    /// Происхождение факта.
    pub provenance: String,
    /// Уверенность в диапазоне 0…1.
    pub confidence: f64,
    /// Время создания, Unix ms.
    pub created_ms: i64,
}

/// Ссылка на запись, из которой извлечён/сохранён факт.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FactSource {
    /// ID исходной записи; положительное значение обязательно для индексации.
    pub entry_id: i64,
    /// Домен исходной записи памяти.
    pub domain: String,
    /// Ключ исходной записи памяти.
    pub key: String,
}

fn normalized(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Извлечь только узкие, детерминированные факты с сильными маркерами.
/// Слабые сопоставления и свободное угадывание намеренно не включены.
pub fn extract_tier1(text: &str) -> Vec<(String, String, String, f64)> {
    let mut facts = Vec::new();
    static PATTERNS: OnceLock<Vec<(regex::Regex, &'static str)>> = OnceLock::new();
    let patterns = PATTERNS.get_or_init(|| {
        [
            (r"(?iu)(?:у\s+)?([\p{L}][\p{L} .'-]{0,60}?)\s+(?:телефон|номер)\s*(?:[:=—-]|\s+is\s+|\s+)?(\+?[0-9][0-9 ()-]{6,24})", "has_phone"),
            (r"(?iu)([\p{L}][\p{L} .'-]{0,60}?)\s+(?:работает|работаю)\s+(?:в|на)\s+([\p{L}][\p{L}0-9 .'-]{1,80})", "works_at"),
            (r"(?iu)([\p{L}][\p{L} .'-]{0,60}?)\s+(?:живёт|живу|проживает)\s+(?:в|на)\s+([\p{L}][\p{L}0-9 .'-]{1,80})", "lives_in"),
            (r"(?iu)([\p{L}][\p{L} .'-]{0,60}?)\s+(?:—|=|это)\s+([\p{L}][\p{L}0-9 .'-]{1,80})", "is"),
        ]
        .into_iter()
        .filter_map(|(pattern, predicate)| {
            regex::Regex::new(pattern)
                .ok()
                .map(|compiled| (compiled, predicate))
        })
        .collect()
    });
    for (regex, predicate) in patterns {
        for captures in regex.captures_iter(text).take(20) {
            let subject = captures
                .get(1)
                .map(|value| {
                    value
                        .as_str()
                        .trim()
                        .trim_matches([' ', ',', '.', ';', ':'])
                })
                .unwrap_or_default();
            let object = captures
                .get(2)
                .map(|value| {
                    value
                        .as_str()
                        .trim()
                        .trim_matches([' ', ',', '.', ';', ':'])
                })
                .unwrap_or_default();
            if subject.len() < 2 || object.len() < 2 || subject.eq_ignore_ascii_case(object) {
                continue;
            }
            facts.push((
                subject.to_string(),
                predicate.to_string(),
                object.to_string(),
                0.90_f64,
            ));
        }
    }
    facts.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(a.2.cmp(&b.2))
            .then(a.3.total_cmp(&b.3))
    });
    facts.dedup();
    facts
}

fn checked_text(field: &str, value: &str, max_chars: usize) -> Result<String, DbError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(DbError::Logic(format!("поле факта «{field}» пустое")));
    }
    if value.chars().count() > max_chars {
        return Err(DbError::Logic(format!(
            "поле факта «{field}» длиннее {max_chars} символов"
        )));
    }
    Ok(value.to_string())
}

impl MemoryDb {
    /// Добавить точную пользовательскую связь в граф.
    ///
    /// Объект задаётся ровно одним способом: либо именем сущности, либо
    /// литералом. Источник не обязателен для ручного факта, но рекомендуется
    /// всегда передавать его для объяснимости и последующего удаления.
    #[allow(clippy::too_many_arguments)]
    pub fn record_personal_fact(
        &self,
        subject: &str,
        subject_kind: &str,
        predicate: &str,
        object_entity: Option<&str>,
        object_value: Option<&str>,
        source: Option<&FactSource>,
        provenance: &str,
        confidence: f64,
    ) -> Result<i64, DbError> {
        let subject = checked_text("subject", subject, 256)?;
        let subject_kind = checked_text("subject_kind", subject_kind, 32)?;
        let predicate = checked_text("predicate", predicate, 96)?;
        let provenance = checked_text("provenance", provenance, 64)?;
        if object_entity.is_some() == object_value.is_some() {
            return Err(DbError::Logic(
                "факт должен иметь ровно один объект: сущность или значение".to_string(),
            ));
        }
        if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
            return Err(DbError::Logic(
                "уверенность факта должна быть в диапазоне 0…1".to_string(),
            ));
        }
        let object_entity = object_entity
            .map(|value| checked_text("object_entity", value, 256))
            .transpose()?;
        let object_value = object_value
            .map(|value| checked_text("object_value", value, 2048))
            .transpose()?;
        if object_entity
            .as_deref()
            .is_some_and(|name| normalized(name) == normalized(&subject))
        {
            return Err(DbError::Logic(
                "объект факта не может быть тем же субъектом".to_string(),
            ));
        }
        if source.is_some_and(|source| {
            source.entry_id < 0
                || (source.entry_id > 0
                    && (source.domain.trim().is_empty() || source.key.trim().is_empty()))
        }) {
            return Err(DbError::Logic(
                "ссылка на источник должна содержать domain и key".to_string(),
            ));
        }
        let source = source.cloned().unwrap_or(FactSource {
            entry_id: 0,
            domain: String::new(),
            key: String::new(),
        });
        if source.entry_id < 0 {
            return Err(DbError::Logic(
                "source entry id не может быть отрицательным".to_string(),
            ));
        }
        let at_ms = now_millis();
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            if source.entry_id > 0 {
                let source_exists: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM memory_entries WHERE id = ?1 AND domain = ?2 AND key = ?3)",
                    params![source.entry_id, source.domain, source.key],
                    |row| row.get(0),
                )?;
                if !source_exists {
                    return Err(DbError::Logic(format!("исходная запись памяти #{} не найдена", source.entry_id)));
                }
            }
            let subject_id = touch_fact_entity(&tx, &subject, &subject_kind, at_ms)?;
            let object_id = object_entity
                .as_deref()
                .map(|name| touch_fact_entity(&tx, name, "other", at_ms))
                .transpose()?;
            let existing: Option<i64> = if source.entry_id > 0 {
                tx.query_row(
                    "SELECT id FROM fact_relations
                     WHERE subject_id = ?1 AND lower(trim(predicate)) = lower(trim(?2))
                       AND object_id IS ?3 AND object_value IS ?4 AND source_entry_id = ?5
                       AND source_domain = ?6 AND source_key = ?7 AND provenance = ?8",
                    params![subject_id, predicate, object_id, object_value,
                        source.entry_id, source.domain, source.key, provenance],
                    |row| row.get(0),
                ).optional()?
            } else {
                None
            };
            if let Some(relation_id) = existing {
                tx.commit()?;
                return Ok(relation_id);
            }
            tx.execute(
                "INSERT INTO fact_relations
                    (subject_id, predicate, object_id, object_value, source_entry_id,
                     source_domain, source_key, provenance, confidence, created_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    subject_id,
                    predicate,
                    object_id,
                    object_value,
                    (source.entry_id > 0).then_some(source.entry_id),
                    source.domain,
                    source.key,
                    provenance,
                    confidence,
                    at_ms,
                ],
            )?;
            let relation_id = tx.last_insert_rowid();
            if let Some(entry_id) = (source.entry_id > 0).then_some(source.entry_id) {
                tx.execute(
                    "INSERT OR IGNORE INTO fact_mentions(entity_id, source_entry_id, source_domain)
                     VALUES (?1, ?2, ?3)",
                    params![subject_id, entry_id, source.domain],
                )?;
                if let Some(object_id) = object_id {
                    tx.execute(
                        "INSERT OR IGNORE INTO fact_mentions(entity_id, source_entry_id, source_domain)
                         VALUES (?1, ?2, ?3)",
                        params![object_id, entry_id, source.domain],
                    )?;
                }
            }
            tx.commit()?;
            Ok(relation_id)
        })
    }

    /// Связать факт с конкретной существующей записью памяти.
    ///
    /// Вызывается после `remember`: entry id/domain/key становятся источником
    /// для объяснимости, экспорта и последующего удаления фактов этой записи.
    pub fn link_personal_fact_source(
        &self,
        relation_id: i64,
        source: &FactSource,
    ) -> Result<(), DbError> {
        if relation_id <= 0 || source.entry_id <= 0 {
            return Err(DbError::Logic(
                "id факта и записи должны быть положительными".to_string(),
            ));
        }
        if source.domain.trim().is_empty() || source.key.trim().is_empty() {
            return Err(DbError::Logic(
                "ссылка на источник должна содержать domain и key".to_string(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let source_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM memory_entries WHERE id = ?1 AND domain = ?2 AND key = ?3)",
                params![source.entry_id, source.domain, source.key],
                |row| row.get(0),
            )?;
            if !source_exists {
                return Err(DbError::Logic(format!("исходная запись памяти #{} не найдена", source.entry_id)));
            }
            let changed = tx.execute(
                "UPDATE fact_relations
                 SET source_entry_id = ?1, source_domain = ?2, source_key = ?3
                 WHERE id = ?4",
                params![source.entry_id, source.domain, source.key, relation_id],
            )?;
            if changed == 0 {
                return Err(DbError::Logic(format!("факт id={relation_id} не найден")));
            }
            let (subject_id, object_id): (i64, Option<i64>) = tx.query_row(
                "SELECT subject_id, object_id FROM fact_relations WHERE id = ?1",
                [relation_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO fact_mentions(entity_id, source_entry_id, source_domain)
                 VALUES (?1, ?2, ?3)",
                params![subject_id, source.entry_id, source.domain],
            )?;
            if let Some(object_id) = object_id {
                tx.execute(
                    "INSERT OR IGNORE INTO fact_mentions(entity_id, source_entry_id, source_domain)
                     VALUES (?1, ?2, ?3)",
                    params![object_id, source.entry_id, source.domain],
                )?;
            }
            tx.execute(
                "DELETE FROM fact_mentions WHERE source_entry_id = ?1 AND source_domain = ?2
                 AND NOT EXISTS (
                   SELECT 1 FROM fact_relations r
                   WHERE r.source_entry_id = fact_mentions.source_entry_id
                     AND r.source_domain = fact_mentions.source_domain
                 )",
                params![source.entry_id, source.domain],
            )?;
            tx.commit()?;
            Ok(())
        })
    }

    /// Найти факты по имени сущности и необязательному predicate.
    ///
    /// Сущность ищется по каноническому имени или JSON-алиасу; выдача сначала
    /// включает прямые факты, а при `max_hops > 1` обходит только связи, где
    /// объектом является другая сущность. Глубина ограничена тремя переходами.
    pub fn query_personal_facts(
        &self,
        subject: &str,
        predicate: Option<&str>,
        max_hops: usize,
        limit: usize,
    ) -> Result<Vec<PersonalFact>, DbError> {
        let subject = normalized(&checked_text("subject", subject, 256)?);
        let predicate = predicate.map(|value| normalized(value.trim()));
        let max_hops = max_hops.clamp(1, 3);
        let limit = limit.clamp(1, 200);
        self.with_conn(|conn| {
            let mut entity_stmt = conn.prepare(
                "SELECT id FROM fact_entities
                 WHERE normalized = ?1 OR EXISTS (
                    SELECT 1 FROM json_each(fact_entities.aliases)
                    WHERE lower(trim(value)) = ?1
                  ) OR EXISTS (
                     SELECT 1 FROM fact_entity_aliases a
                     WHERE a.entity_id = fact_entities.id AND a.normalized_alias = ?1
                  ) OR EXISTS (
                     SELECT 1 FROM fact_relations r
                     JOIN memory_entries me ON me.id = r.source_entry_id
                     WHERE r.object_id = fact_entities.id AND me.disabled = 0
                       AND lower(trim(me.key)) = ?1
                  ) ORDER BY id",
            )?;
            let roots = entity_stmt
                .query_map([&subject], |row| row.get::<_, i64>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(entity_stmt);
            if roots.is_empty() {
                return Ok(Vec::new());
            }

            let mut seen = roots
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>();
            let mut frontier = roots;
            let mut found = Vec::new();
            for hop in 0..max_hops {
                if frontier.is_empty() || found.len() >= limit {
                    break;
                }
                let mut next = Vec::new();
                for entity_id in std::mem::take(&mut frontier) {
                    let records = {
                        let mut stmt = conn.prepare(
                            "SELECT r.id, s.name, s.kind, r.predicate, o.name, r.object_value,
                                r.source_entry_id, r.source_domain, r.source_key,
                                r.provenance, r.confidence, r.created_ms, r.object_id
                         FROM fact_relations r
                         JOIN fact_entities s ON s.id = r.subject_id
                         LEFT JOIN fact_entities o ON o.id = r.object_id
             WHERE r.subject_id = ?1
              AND (?3 IS NULL OR lower(trim(r.predicate)) = ?3)
                            AND (r.source_entry_id IS NULL OR EXISTS (
                               SELECT 1 FROM memory_entries me
                               WHERE me.id = r.source_entry_id AND me.disabled = 0
                           ))
                         ORDER BY r.created_ms DESC, r.id DESC LIMIT ?2",
                        )?;
                        let rows = stmt.query_map(
                            params![
                                entity_id,
                                (limit.saturating_sub(found.len()).max(1)) as i64,
                                predicate
                            ],
                            |row| {
                                Ok((
                                    PersonalFact {
                                        id: row.get(0)?,
                                        subject: row.get(1)?,
                                        subject_kind: row.get(2)?,
                                        predicate: row.get(3)?,
                                        object_entity: row.get(4)?,
                                        object_value: row.get(5)?,
                                        source_entry_id: row.get(6)?,
                                        source_domain: row.get(7)?,
                                        source_key: row.get(8)?,
                                        provenance: row.get(9)?,
                                        confidence: row.get(10)?,
                                        created_ms: row.get(11)?,
                                    },
                                    row.get::<_, Option<i64>>(12)?,
                                ))
                            },
                        )?;
                        rows.collect::<Result<Vec<_>, _>>()?
                    };
                    for (fact, object_id) in records {
                        if hop + 1 < max_hops {
                            if let Some(object_id) = object_id {
                                if seen.insert(object_id) {
                                    next.push(object_id);
                                }
                            }
                        }
                        found.push(fact);
                        if found.len() >= limit {
                            break;
                        }
                    }
                }
                frontier = next;
            }
            Ok(found)
        })
    }

    /// Источники записи, связанные с личными графовыми фактами.
    pub fn personal_fact_sources(&self, entry_id: i64) -> Result<Vec<FactSource>, DbError> {
        if entry_id <= 0 {
            return Err(DbError::Logic(
                "entry id должен быть положительным".to_string(),
            ));
        }
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT r.source_entry_id, r.source_domain, r.source_key
                 FROM fact_relations r
                 JOIN memory_entries me ON me.id = r.source_entry_id
                 WHERE r.source_entry_id = ?1
                 UNION
                 SELECT DISTINCT m.source_entry_id, m.source_domain, me.key
                 FROM fact_mentions m JOIN memory_entries me ON me.id = m.source_entry_id
                 WHERE m.source_entry_id = ?1
                 ORDER BY 2, 3",
            )?;
            let rows = stmt.query_map([entry_id], |row| {
                Ok(FactSource {
                    entry_id: row.get(0)?,
                    domain: row.get(1)?,
                    key: row.get(2)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Заменить явный пользовательский факт для той же пары subject/predicate.
    /// Старое утверждение удаляется, а новая версия получает свежую ссылку
    /// источника; не создаются противоречащие друг другу «текущие» значения.
    pub fn replace_personal_fact(
        &self,
        subject: &str,
        subject_kind: &str,
        predicate: &str,
        object_entity: Option<&str>,
        object_value: Option<&str>,
        source: &FactSource,
    ) -> Result<i64, DbError> {
        let subject = checked_text("subject", subject, 256)?;
        let subject_normalized = normalized(&subject);
        let subject_kind = checked_text("subject_kind", subject_kind, 32)?;
        let predicate = checked_text("predicate", predicate, 96)?;
        let predicate_normalized = normalized(&predicate);
        let provenance = "explicit-user";
        if object_entity.is_some() == object_value.is_some() {
            return Err(DbError::Logic(
                "факт должен иметь ровно один объект: сущность или значение".to_string(),
            ));
        }
        let object_entity = object_entity
            .map(|value| checked_text("object_entity", value, 256))
            .transpose()?;
        let object_value = object_value
            .map(|value| checked_text("object_value", value, 2048))
            .transpose()?;
        if object_entity
            .as_deref()
            .is_some_and(|name| normalized(name) == subject_normalized)
        {
            return Err(DbError::Logic(
                "объект факта не может быть тем же субъектом".to_string(),
            ));
        }
        if source.entry_id <= 0 {
            return Err(DbError::Logic(
                "для замены факта требуется существующая исходная запись".to_string(),
            ));
        }
        if source.domain.trim().is_empty() || source.key.trim().is_empty() {
            return Err(DbError::Logic(
                "ссылка на источник должна содержать domain и key".to_string(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let source_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM memory_entries WHERE id = ?1 AND domain = ?2 AND key = ?3)",
                params![source.entry_id, source.domain, source.key],
                |row| row.get(0),
            )?;
            if !source_exists {
                return Err(DbError::Logic(format!("исходная запись памяти #{} не найдена", source.entry_id)));
            }
            let existing_subject_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM fact_entities WHERE normalized = ?1 AND kind = ?2",
                    params![subject_normalized, subject_kind],
                    |row| row.get(0),
                )
                .ok();
            let at_ms = now_millis();
            if let Some(subject_id) = existing_subject_id {
                tx.execute(
                    "DELETE FROM fact_relations
                     WHERE subject_id = ?1 AND lower(trim(predicate)) = ?2
                       AND source_entry_id = ?3 AND source_domain = ?4 AND source_key = ?5",
                    params![subject_id, predicate_normalized, source.entry_id, source.domain, source.key],
                )?;
                tx.execute(
                    "DELETE FROM fact_mentions WHERE source_entry_id = ?1 AND source_domain = ?2
                     AND entity_id NOT IN (
                       SELECT subject_id FROM fact_relations WHERE source_entry_id = ?1 AND source_domain = ?2
                       UNION SELECT object_id FROM fact_relations WHERE source_entry_id = ?1 AND source_domain = ?2 AND object_id IS NOT NULL
                     )",
                    params![source.entry_id, source.domain],
                )?;
            }
            let subject_id = touch_fact_entity(&tx, &subject, &subject_kind, at_ms)?;
            let object_id = object_entity
                .as_deref()
                .map(|name| touch_fact_entity(&tx, name, "other", at_ms))
                .transpose()?;
            tx.execute(
                "INSERT INTO fact_relations
                    (subject_id, predicate, object_id, object_value, source_entry_id,
                     source_domain, source_key, provenance, confidence, created_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1.0, ?9)",
                params![
                    subject_id,
                    predicate,
                    object_id,
                    object_value,
                    source.entry_id,
                    source.domain,
                    source.key,
                    provenance,
                    at_ms,
                ],
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO fact_mentions(entity_id, source_entry_id, source_domain)
                 VALUES (?1, ?2, ?3)",
                params![subject_id, source.entry_id, source.domain],
            )?;
            if let Some(object_id) = object_id {
                tx.execute(
                    "INSERT OR IGNORE INTO fact_mentions(entity_id, source_entry_id, source_domain)
                     VALUES (?1, ?2, ?3)",
                    params![object_id, source.entry_id, source.domain],
                )?;
            }
            tx.execute(
                "DELETE FROM fact_mentions WHERE source_entry_id = ?1 AND source_domain = ?2
                 AND entity_id NOT IN (
                   SELECT subject_id FROM fact_relations
                   WHERE source_entry_id = ?1 AND source_domain = ?2
                   UNION SELECT object_id FROM fact_relations
                   WHERE source_entry_id = ?1 AND source_domain = ?2 AND object_id IS NOT NULL
                 )",
                params![source.entry_id, source.domain],
            )?;
            let id = tx.last_insert_rowid();
            tx.commit()?;
            Ok(id)
        })
    }

    /// Добавить или обновить факт только для заданной исходной записи.
    /// Не удаляет одноимённые утверждения, принадлежащие другим источникам.
    #[allow(clippy::too_many_arguments)]
    pub fn upsert_indexed_personal_fact(
        &self,
        subject: &str,
        subject_kind: &str,
        predicate: &str,
        object_value: &str,
        source: &FactSource,
        provenance: &str,
        confidence: f64,
    ) -> Result<bool, DbError> {
        let subject = checked_text("subject", subject, 256)?;
        let subject_kind = checked_text("subject_kind", subject_kind, 32)?;
        let predicate = checked_text("predicate", predicate, 96)?;
        let object_value = checked_text("object_value", object_value, 2048)?;
        let provenance = checked_text("provenance", provenance, 64)?;
        if !confidence.is_finite() || !(0.0..=1.0).contains(&confidence) {
            return Err(DbError::Logic(
                "уверенность факта должна быть в диапазоне 0…1".to_string(),
            ));
        }
        if normalized(&subject) == normalized(&object_value) {
            return Err(DbError::Logic(
                "объект факта не может совпадать с субъектом".to_string(),
            ));
        }
        let source = source.clone();
        if source.entry_id <= 0 || source.domain.trim().is_empty() || source.key.trim().is_empty() {
            return Err(DbError::Logic(
                "индексация требует положительную ссылку на запись памяти".to_string(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let source_exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM memory_entries WHERE id = ?1 AND domain = ?2 AND key = ?3)",
                params![source.entry_id, source.domain, source.key],
                |row| row.get(0),
            )?;
            if !source_exists {
                return Err(DbError::Logic(format!("исходная запись памяти #{} не найдена", source.entry_id)));
            }
            let subject_id = touch_fact_entity(&tx, &subject, &subject_kind, now_millis())?;
            let existing: Option<(i64, Option<String>)> = tx.query_row(
                "SELECT id, object_value FROM fact_relations
                 WHERE subject_id = ?1 AND lower(trim(predicate)) = lower(trim(?2))
                   AND source_entry_id = ?3 AND source_domain = ?4 AND source_key = ?5
                 ORDER BY id DESC LIMIT 1",
                params![subject_id, predicate, source.entry_id, source.domain, source.key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            let changed = match existing {
                Some((id, Some(previous))) if previous == object_value => {
                    tx.execute(
                        "UPDATE fact_relations SET provenance = ?1, confidence = ?2 WHERE id = ?3",
                        params![provenance, confidence, id],
                    )?;
                    false
                }
                Some((id, _)) => {
                    let object_id: Option<i64> = tx.query_row(
                        "SELECT object_id FROM fact_relations WHERE id = ?1",
                        [id],
                        |row| row.get(0),
                    )?;
                    tx.execute(
                        "DELETE FROM fact_mentions
                         WHERE source_entry_id = ?1 AND source_domain = ?2
                           AND entity_id = ?3
                           AND NOT EXISTS (
                              SELECT 1 FROM fact_relations r
                              WHERE r.source_entry_id = ?1 AND r.source_domain = ?2
                                AND (r.subject_id = fact_mentions.entity_id OR r.object_id = fact_mentions.entity_id)
                                AND r.id <> ?4
                            )",
                         params![source.entry_id, source.domain, object_id, id],
                    )?;
                    tx.execute(
                        "UPDATE fact_relations SET object_id = NULL, object_value = ?1,
                           provenance = ?2, confidence = ?3, created_ms = ?4 WHERE id = ?5",
                        params![object_value, provenance, confidence, now_millis(), id],
                    )?;
                    true
                }
                None => {
                    tx.execute(
                        "INSERT INTO fact_relations
                           (subject_id, predicate, object_value, source_entry_id, source_domain,
                            source_key, provenance, confidence, created_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![subject_id, predicate, object_value, source.entry_id,
                            source.domain, source.key, provenance, confidence, now_millis()],
                    )?;
                    tx.execute(
                        "INSERT OR IGNORE INTO fact_mentions(entity_id, source_entry_id, source_domain)
                         VALUES (?1, ?2, ?3)",
                        params![subject_id, source.entry_id, source.domain],
                    )?;
                    true
                }
            };
            if changed {
                tx.execute(
                    "DELETE FROM fact_mentions WHERE source_entry_id = ?1 AND source_domain = ?2
                     AND entity_id NOT IN (
                       SELECT subject_id FROM fact_relations WHERE source_entry_id = ?1 AND source_domain = ?2
                       UNION SELECT object_id FROM fact_relations WHERE source_entry_id = ?1 AND source_domain = ?2 AND object_id IS NOT NULL
                     )",
                    params![source.entry_id, source.domain],
                )?;
            }
            tx.commit()?;
            Ok(changed)
        })
    }

    /// Добавить уникальный алиас существующей сущности.
    pub fn add_personal_fact_alias(
        &self,
        canonical_name: &str,
        alias: &str,
        kind: &str,
    ) -> Result<bool, DbError> {
        let canonical = normalized(&checked_text("entity", canonical_name, 256)?);
        let kind = checked_text("kind", kind, 32)?;
        let alias = checked_text("alias", alias, 256)?;
        let normalized_alias = normalized(&alias);
        if canonical == normalized_alias {
            return Ok(false);
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let alias_owner: Option<i64> = tx.query_row(
                "SELECT entity_id FROM fact_entity_aliases WHERE normalized_alias = ?1 LIMIT 1",
                [&normalized_alias],
                |row| row.get(0),
            ).optional()?;
            if alias_owner.is_some() {
                tx.commit()?;
                return Ok(false);
            }
            let entity_id: Option<i64> = tx.query_row(
                "SELECT id FROM fact_entities WHERE normalized = ?1 AND kind = ?2
                 AND (?3 IS NULL OR ?3 = fact_entities.id)",
                params![canonical, kind, alias_owner],
                |row| row.get(0),
            ).optional()?;
            let Some(entity_id) = entity_id else { return Ok(false); };
            let canonical_collision: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM fact_entities WHERE normalized = ?1 AND id <> ?2)",
                params![normalized_alias, entity_id],
                |row| row.get(0),
            )?;
            if canonical_collision {
                tx.commit()?;
                return Ok(false);
            }
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO fact_entity_aliases(entity_id, normalized_alias, alias) VALUES (?1, ?2, ?3)",
                params![entity_id, normalized_alias, alias],
            )?;
            tx.commit()?;
            Ok(inserted > 0)
        })
    }

    /// Вернуть число web-источников и число источников без связанных сущностей.
    pub fn knowledge_feed_empty_entity_coverage(&self) -> Result<(usize, usize), DbError> {
        self.with_conn(|conn| {
            let (total, empty): (i64, i64) = conn.query_row(
                "SELECT COUNT(*), SUM(CASE WHEN NOT EXISTS (
                    SELECT 1 FROM knowledge_mentions m
                    JOIN knowledge_entities e ON e.id = m.entity_id
                    WHERE m.source = km.source AND e.kind <> 'topic'
                 ) THEN 1 ELSE 0 END) FROM (
                   SELECT DISTINCT source FROM knowledge_mentions WHERE source LIKE 'web:%'
                 ) km",
                [],
                |row| Ok((row.get(0)?, row.get(1).unwrap_or(0))),
            )?;
            Ok((
                usize::try_from(total.max(0)).unwrap_or(0),
                usize::try_from(empty.max(0)).unwrap_or(0),
            ))
        })
    }

    /// Удалить факт графа; исходная пользовательская запись памяти остаётся.
    pub fn forget_personal_fact(&self, relation_id: i64) -> Result<bool, DbError> {
        if relation_id <= 0 {
            return Err(DbError::Logic(
                "id факта должен быть положительным".to_string(),
            ));
        }
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let source: Option<(Option<i64>, String)> = tx.query_row(
                "SELECT source_entry_id, source_domain FROM fact_relations WHERE id = ?1",
                [relation_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            ).optional()?;
            let changed = tx.execute("DELETE FROM fact_relations WHERE id = ?1", [relation_id])?;
            if let Some((Some(entry_id), domain)) = source {
                tx.execute(
                    "DELETE FROM fact_mentions WHERE source_entry_id = ?1 AND source_domain = ?2
                     AND NOT EXISTS (SELECT 1 FROM fact_relations r WHERE r.source_entry_id = ?1 AND r.source_domain = ?2)",
                    params![entry_id, domain],
                )?;
                tx.execute(
                    "DELETE FROM fact_mentions WHERE source_entry_id = ?1 AND source_domain = ?2
                     AND entity_id NOT IN (
                       SELECT subject_id FROM fact_relations WHERE source_entry_id = ?1 AND source_domain = ?2
                       UNION SELECT object_id FROM fact_relations WHERE source_entry_id = ?1 AND source_domain = ?2 AND object_id IS NOT NULL
                     )",
                    params![entry_id, domain],
                )?;
            }
            tx.commit()?;
            Ok(changed > 0)
        })
    }
}

fn touch_fact_entity(
    tx: &rusqlite::Transaction<'_>,
    name: &str,
    kind: &str,
    at_ms: i64,
) -> Result<i64, DbError> {
    let name = checked_text("entity", name, 256)?;
    let normalized = normalized(&name);
    let kind = checked_text("entity kind", kind, 32)?;
    if let Some(id) = tx
        .query_row(
            "SELECT id FROM fact_entities WHERE normalized = ?1 ORDER BY id LIMIT 1",
            [&normalized],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
    {
        tx.execute(
            "UPDATE fact_entities SET name = ?1, last_seen_ms = ?2 WHERE id = ?3",
            params![name, at_ms, id],
        )?;
        return Ok(id);
    }
    tx.execute(
        "INSERT INTO fact_entities(name, normalized, kind, created_ms, last_seen_ms)
         VALUES (?1, ?2, ?3, ?4, ?4)
         ON CONFLICT(normalized, kind) DO UPDATE SET
            name = excluded.name,
            last_seen_ms = excluded.last_seen_ms",
        params![name, normalized, kind, at_ms],
    )?;
    tx.query_row(
        "SELECT id FROM fact_entities WHERE normalized = ?1 AND kind = ?2",
        params![normalized, kind],
        |row| row.get(0),
    )
    .map_err(DbError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier1_extraction_requires_explicit_relation_patterns() {
        let facts = extract_tier1("У Ивана телефон +7 900 000-00-00. Мария работает в Яндексе.");
        assert!(facts
            .iter()
            .any(|fact| fact.1 == "has_phone" && fact.2.contains("+7")));
        assert!(facts
            .iter()
            .any(|fact| fact.1 == "works_at" && fact.2.contains("Яндексе")));
        assert!(extract_tier1("Иван видел телефон на столе").is_empty());
    }

    #[test]
    fn explicit_literal_fact_roundtrips_with_source() {
        let db = MemoryDb::open_in_memory().unwrap();
        let entry_id = db
            .remember(
                "preferences",
                "graph:Иван:телефон",
                "+7 900 000-00-00",
                "user",
            )
            .unwrap();
        let source = FactSource {
            entry_id,
            domain: "preferences".to_string(),
            key: "graph:Иван:телефон".to_string(),
        };
        let id = db
            .record_personal_fact(
                "Иван",
                "person",
                "телефон",
                None,
                Some("+7 900 000-00-00"),
                Some(&source),
                "explicit-user",
                1.0,
            )
            .unwrap();
        let facts = db
            .query_personal_facts(" иван ", Some("ТЕЛЕФОН"), 1, 10)
            .unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].id, id);
        assert_eq!(facts[0].object_value.as_deref(), Some("+7 900 000-00-00"));
        assert_eq!(facts[0].source_entry_id, Some(entry_id));
        assert_eq!(facts[0].provenance, "explicit-user");
    }

    #[test]
    fn personal_graph_traversal_is_bounded_and_skips_cycles() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_personal_fact(
            "Иван",
            "person",
            "spouse",
            Some("Мария"),
            None,
            None,
            "explicit-user",
            1.0,
        )
        .unwrap();
        db.record_personal_fact(
            "Мария",
            "person",
            "works_at",
            Some("IXI"),
            None,
            None,
            "explicit-user",
            1.0,
        )
        .unwrap();
        db.record_personal_fact(
            "IXI",
            "org",
            "located_in",
            None,
            Some("Earth"),
            None,
            "explicit-user",
            1.0,
        )
        .unwrap();
        db.record_personal_fact(
            "IXI",
            "org",
            "related_to",
            Some("Иван"),
            None,
            None,
            "explicit-user",
            1.0,
        )
        .unwrap();

        let one_hop = db.query_personal_facts("Иван", None, 1, 20).unwrap();
        assert_eq!(one_hop.len(), 1);
        assert_eq!(one_hop[0].predicate, "spouse");

        let three_hops = db.query_personal_facts("Иван", None, 3, 20).unwrap();
        assert!(three_hops.iter().any(|fact| fact.predicate == "works_at"));
        assert!(three_hops.iter().any(|fact| fact.predicate == "located_in"));
        assert!(
            three_hops.len() < 10,
            "cycle must not create unbounded results"
        );
    }

    #[test]
    fn invalid_fact_shape_and_confidence_are_rejected() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db
            .record_personal_fact("x", "other", "p", None, None, None, "user", 1.0)
            .is_err());
        assert!(db
            .record_personal_fact("x", "other", "p", Some("y"), Some("z"), None, "user", 1.0)
            .is_err());
        assert!(db
            .record_personal_fact("x", "other", "p", None, Some("z"), None, "user", f64::NAN)
            .is_err());
    }

    #[test]
    fn forgetting_fact_keeps_source_memory_entry() {
        let db = MemoryDb::open_in_memory().unwrap();
        let entry_id = db
            .remember("preferences", "graph:Иван:город", "Казань", "user")
            .unwrap();
        let id = db
            .record_personal_fact(
                "Иван",
                "person",
                "lives_in",
                None,
                Some("Казань"),
                None,
                "explicit-user",
                1.0,
            )
            .unwrap();
        let source = FactSource {
            entry_id,
            domain: "preferences".to_string(),
            key: "graph:Иван:город".to_string(),
        };
        db.link_personal_fact_source(id, &source).unwrap();
        assert!(db.forget_personal_fact(id).unwrap());
        assert!(db
            .query_personal_facts("Иван", None, 1, 10)
            .unwrap()
            .is_empty());
        assert!(db
            .recall("preferences", "graph:Иван:город")
            .unwrap()
            .is_some());
    }
}
