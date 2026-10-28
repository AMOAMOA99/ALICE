//! Хранилище графа знаний (фаза 4).
//!
//! SQL остаётся здесь: таблицы, слияние повторов, чтение. Правила — что
//! считать одной сущностью, что значит «на два шага», как соединять алиасы —
//! в `ixi-learning::knowledge`. Поэтому обход графа здесь не написан: он
//! вернул бы соседей, но не объяснил бы, почему именно их.
//!
//! Слияние повторов — единственное место, где хранилище принимает решение, и
//! оно арифметическое: повтор увеличивает вес связи, а не создаёт вторую.

use ixi_learning::knowledge::{
    Entity, EntityKind, KnowledgeGraph, Mention, Relation, RelationKind, Tier,
};

use crate::db::{now_millis, DbError, MemoryDb};

fn parse_list(raw: &str) -> Result<Vec<String>, DbError> {
    serde_json::from_str(raw)
        .map_err(|error| DbError::Logic(format!("список алиасов не читается: {error}")))
}

fn entity_from_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(String, String, String, String, i64, i64, i64)> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
    ))
}

fn build_entity(
    id: String,
    kind: String,
    name: String,
    aliases: String,
    mentions: i64,
    first_seen_ms: i64,
    last_seen_ms: i64,
) -> Result<Entity, DbError> {
    let kind = EntityKind::parse(&kind)
        .ok_or_else(|| DbError::Logic(format!("неизвестный вид сущности: {kind}")))?;
    Ok(Entity {
        id,
        kind,
        name,
        aliases: parse_list(&aliases)?,
        mentions: u32::try_from(mentions.max(0)).unwrap_or(0),
        first_seen_ms,
        last_seen_ms,
    })
}

/// Числовой вес уровня для сравнения в SQL: чем меньше, тем достовернее.
///
/// Сравнивать строки нельзя: по алфавиту `inferred` стоит раньше
/// `normalized`, и догадка вытеснила бы нормализованное имя.
const TIER_RANK: &str = "CASE {column} WHEN 'exact' THEN 1 WHEN 'normalized' THEN 2 ELSE 3 END";

impl MemoryDb {
    /// Записать сущность, встреченную в момент `at_ms`.
    ///
    /// Повторное упоминание обновляет имя и время, но не сбрасывает первое
    /// появление: «когда впервые» — факт, который нельзя пересчитать.
    ///
    /// # Errors
    /// Неизвестный вид или ошибка SQLite.
    pub fn touch_entity(&self, entity: &Entity, at_ms: i64) -> Result<Entity, DbError> {
        let aliases = serde_json::to_string(&entity.aliases)
            .map_err(|error| DbError::Logic(format!("алиасы не сериализуются: {error}")))?;
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO knowledge_entities
                    (id, kind, name, aliases, mentions, first_seen_ms, last_seen_ms)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5, ?5)
                 ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    aliases = excluded.aliases,
                    last_seen_ms = excluded.last_seen_ms",
                rusqlite::params![entity.id, entity.kind.prefix(), entity.name, aliases, at_ms],
            )?;
            let row = conn.query_row(
                "SELECT id, kind, name, aliases, mentions, first_seen_ms, last_seen_ms
                 FROM knowledge_entities WHERE id = ?1",
                [&entity.id],
                entity_from_row,
            )?;
            build_entity(row.0, row.1, row.2, row.3, row.4, row.5, row.6)
        })
    }

    /// Записать упоминание сущности в источнике.
    ///
    /// Возвращает `true`, если упоминание новое. Повтор из того же источника
    /// счётчик не увеличивает: сущность «встретилась в цепочке» — это факт,
    /// а не количество прочитанных строк.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn record_mention(
        &self,
        entity_id: &str,
        source: &str,
        at_ms: i64,
    ) -> Result<bool, DbError> {
        if entity_id.trim().is_empty() || source.trim().is_empty() {
            return Err(DbError::Logic(
                "упоминание требует сущность и источник".to_string(),
            ));
        }
        self.with_conn(|conn| {
            let inserted = conn.execute(
                "INSERT INTO knowledge_mentions (entity_id, source, at_ms)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(entity_id, source) DO NOTHING",
                rusqlite::params![entity_id, source, at_ms],
            )?;
            if inserted > 0 {
                conn.execute(
                    "UPDATE knowledge_entities SET mentions = mentions + 1 WHERE id = ?1",
                    [entity_id],
                )?;
            }
            Ok(inserted > 0)
        })
    }

    /// Записать связь: повтор увеличивает вес, лучший уровень сохраняется.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn record_relation(
        &self,
        from: &str,
        to: &str,
        kind: RelationKind,
        tier: Tier,
        at_ms: i64,
    ) -> Result<(), DbError> {
        if from.trim().is_empty() || to.trim().is_empty() || from == to {
            return Err(DbError::Logic(
                "связь требует две разные сущности".to_string(),
            ));
        }
        let existing = TIER_RANK.replace("{column}", "knowledge_relations.tier");
        let incoming = TIER_RANK.replace("{column}", "excluded.tier");
        let sql = format!(
            "INSERT INTO knowledge_relations (from_id, to_id, kind, weight, tier, last_seen_ms)
             VALUES (?1, ?2, ?3, 1, ?4, ?5)
             ON CONFLICT(from_id, to_id, kind) DO UPDATE SET
                weight = weight + 1,
                tier = CASE WHEN {incoming} < {existing} THEN excluded.tier ELSE knowledge_relations.tier END,
                last_seen_ms = excluded.last_seen_ms"
        );
        self.with_conn(|conn| {
            conn.execute(
                &sql,
                rusqlite::params![from, to, kind.as_str(), tier.as_str(), at_ms],
            )?;
            Ok(())
        })
    }

    /// Сущности по убыванию числа упоминаний.
    ///
    /// # Errors
    /// Повреждённый список алиасов или ошибка SQLite.
    pub fn knowledge_entities(&self, limit: usize) -> Result<Vec<Entity>, DbError> {
        let limit = limit.clamp(1, 500);
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, kind, name, aliases, mentions, first_seen_ms, last_seen_ms
                 FROM knowledge_entities
                 ORDER BY mentions DESC, last_seen_ms DESC, id
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit as i64], entity_from_row)?;
            let mut entities = Vec::new();
            for row in rows {
                let row = row?;
                entities.push(build_entity(
                    row.0, row.1, row.2, row.3, row.4, row.5, row.6,
                )?);
            }
            Ok(entities)
        })
    }

    /// Связи по убыванию веса.
    ///
    /// # Errors
    /// Неизвестный вид связи или уровня, ошибка SQLite.
    pub fn knowledge_relations(&self, limit: usize) -> Result<Vec<Relation>, DbError> {
        let limit = limit.clamp(1, 2000);
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT from_id, to_id, kind, weight, tier, last_seen_ms
                 FROM knowledge_relations
                 ORDER BY weight DESC, last_seen_ms DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map([limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            let mut relations = Vec::new();
            for row in rows {
                let (from, to, kind, weight, tier, last_seen) = row?;
                let kind = RelationKind::parse(&kind)
                    .ok_or_else(|| DbError::Logic(format!("неизвестный вид связи: {kind}")))?;
                let tier = Tier::parse(&tier)
                    .ok_or_else(|| DbError::Logic(format!("неизвестный уровень: {tier}")))?;
                relations.push(Relation {
                    from,
                    to,
                    kind,
                    weight: u32::try_from(weight.max(0)).unwrap_or(0),
                    tier,
                    last_seen_ms: last_seen,
                });
            }
            Ok(relations)
        })
    }

    /// Упоминания сущности, свежие сверху.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn knowledge_mentions(
        &self,
        entity_id: &str,
        limit: usize,
    ) -> Result<Vec<Mention>, DbError> {
        let limit = limit.clamp(1, 200);
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT entity_id, source, at_ms FROM knowledge_mentions
                 WHERE entity_id = ?1 ORDER BY at_ms DESC, id DESC LIMIT ?2",
            )?;
            let rows = stmt.query_map(rusqlite::params![entity_id, limit as i64], |row| {
                Ok(Mention {
                    entity: row.get(0)?,
                    source: row.get(1)?,
                    at_ms: row.get(2)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })
    }

    /// Собрать граф из хранилища для обхода.
    ///
    /// Читается целиком, потому что обход по частям не работает: сосед
    /// второго шага лежит вне первой выборки. Ограничения — сверху, чтобы
    /// граф не рос в памяти бесконечно.
    ///
    /// # Errors
    /// Ошибки чтения сущностей или связей.
    pub fn knowledge_graph(
        &self,
        entity_limit: usize,
        relation_limit: usize,
    ) -> Result<KnowledgeGraph, DbError> {
        let entities = self.knowledge_entities(entity_limit)?;
        let relations = self.knowledge_relations(relation_limit)?;
        Ok(KnowledgeGraph::build(entities, relations))
    }

    /// Записать разом сущности и связи, добытые из действий.
    ///
    /// Best-effort по смыслу: вызывающий решает, что делать с ошибкой.
    ///
    /// # Errors
    /// Ошибка SQLite при записи.
    pub fn ingest_knowledge(
        &self,
        entities: &[Entity],
        relations: &[Relation],
        source: &str,
    ) -> Result<(), DbError> {
        let at_ms = now_millis();
        for entity in entities {
            self.touch_entity(entity, at_ms)?;
            self.record_mention(&entity.id, source, at_ms)?;
        }
        for relation in relations {
            self.record_relation(
                &relation.from,
                &relation.to,
                relation.kind,
                relation.tier,
                at_ms,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000_000;

    fn tool(name: &str) -> Entity {
        Entity::new(EntityKind::Tool, name, NOW)
    }

    /// Повтор связи увеличивает вес, а не создаёт вторую строку.
    ///
    /// Иначе «сколько раз это было» зависело бы от числа строк, и граф
    /// состоял бы из дублей одной и той же связи.
    #[test]
    fn a_repeated_relation_gains_weight_instead_of_a_twin() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.touch_entity(&tool("a"), NOW).unwrap();
        db.touch_entity(&tool("b"), NOW).unwrap();

        db.record_relation(
            "tool:a",
            "tool:b",
            RelationKind::FollowedBy,
            Tier::Exact,
            NOW,
        )
        .unwrap();
        db.record_relation(
            "tool:a",
            "tool:b",
            RelationKind::FollowedBy,
            Tier::Exact,
            NOW + 1,
        )
        .unwrap();

        let relations = db.knowledge_relations(10).unwrap();
        assert_eq!(relations.len(), 1);
        assert_eq!(relations[0].weight, 2);
        assert_eq!(relations[0].last_seen_ms, NOW + 1);
    }

    /// Точное знание не понижается догадкой: уровень связи — лучший из
    /// встреченных.
    ///
    /// Сравнение строк дало бы обратный результат — по алфавиту `inferred`
    /// раньше `normalized`, — поэтому ранг считается числом.
    #[test]
    fn a_better_tier_is_not_overwritten_by_a_guess() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.touch_entity(&tool("a"), NOW).unwrap();
        db.touch_entity(&tool("b"), NOW).unwrap();

        db.record_relation(
            "tool:a",
            "tool:b",
            RelationKind::FollowedBy,
            Tier::Exact,
            NOW,
        )
        .unwrap();
        db.record_relation(
            "tool:a",
            "tool:b",
            RelationKind::FollowedBy,
            Tier::Inferred,
            NOW + 1,
        )
        .unwrap();
        db.record_relation(
            "tool:a",
            "tool:b",
            RelationKind::FollowedBy,
            Tier::Normalized,
            NOW + 2,
        )
        .unwrap();

        let relations = db.knowledge_relations(10).unwrap();
        assert_eq!(relations[0].tier, Tier::Exact);
        assert_eq!(relations[0].weight, 3);
    }

    /// Упоминание из одного источника считается один раз.
    ///
    /// Иначе повторное чтение той же цепочки делало бы сущность «важнее»,
    /// хотя ничего нового о ней не узнали.
    #[test]
    fn the_same_source_counts_as_one_mention() {
        let db = MemoryDb::open_in_memory().unwrap();
        let entity = db.touch_entity(&tool("ui.type"), NOW).unwrap();
        assert_eq!(entity.mentions, 0, "сущность без упоминаний");

        assert!(db.record_mention("tool:ui.type", "chain:1", NOW).unwrap());
        assert!(!db
            .record_mention("tool:ui.type", "chain:1", NOW + 1)
            .unwrap());
        assert!(db
            .record_mention("tool:ui.type", "chain:2", NOW + 2)
            .unwrap());

        let entities = db.knowledge_entities(10).unwrap();
        assert_eq!(entities[0].mentions, 2);
        assert_eq!(
            entities[0].first_seen_ms, NOW,
            "первое появление не сдвигается"
        );

        let mentions = db.knowledge_mentions("tool:ui.type", 10).unwrap();
        assert_eq!(mentions.len(), 2);
        assert_eq!(mentions[0].source, "chain:2", "свежие сверху");
    }

    /// Связь сущности с самой собой отклоняется: она ничего не сообщает.
    #[test]
    fn a_self_relation_is_refused() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db
            .record_relation(
                "tool:a",
                "tool:a",
                RelationKind::FollowedBy,
                Tier::Exact,
                NOW
            )
            .is_err());
        assert!(db.record_mention("", "chain:1", NOW).is_err());
        assert!(db.record_mention("tool:a", "", NOW).is_err());
    }

    /// Граф собирается из хранилища и отвечает на вопрос об отношениях.
    ///
    /// Это и есть выход фазы: не «связи лежат в таблице», а «на вопрос, чем
    /// одно связано с другим, есть ответ с путём».
    #[test]
    fn the_stored_graph_answers_how_two_things_are_connected() {
        let db = MemoryDb::open_in_memory().unwrap();
        let (entities, relations) = ixi_learning::knowledge::from_actions(
            &[
                "window.focus: ok".to_string(),
                "ui.type: ok".to_string(),
                "key.press: ok".to_string(),
            ],
            NOW,
        );
        db.ingest_knowledge(&entities, &relations, "chain:7")
            .unwrap();

        let graph = db.knowledge_graph(100, 100).unwrap();
        assert_eq!(graph.len(), 3);

        assert_eq!(
            graph.path("tool:window.focus", "tool:key.press", 2),
            Some(vec![
                "tool:window.focus".to_string(),
                "tool:ui.type".to_string(),
                "tool:key.press".to_string()
            ])
        );
        // На один шаг — только сосед, а не конец цепочки.
        let hops = graph.multi_hop("tool:window.focus", 1);
        assert_eq!(hops.len(), 1);
        assert_eq!(hops[0].entity, "tool:ui.type");
        assert_eq!(hops[0].kind, RelationKind::FollowedBy);
    }
}
