//! Хранилище навыков, экспериментов и источников (Фаза 4).
//!
//! SQL остаётся в `ixi-memory`: база — его дело. Домен (что такое навык,
//! когда он опубликован, как режется текст) живёт в `ixi-learning`, и здесь
//! хранилище только пишет и читает строки.

use crate::corrections::CorrectionStatus;
use crate::db::{now_millis, DbError, MemoryDb};
use ixi_learning::evaluation::{ControlCase, RollbackOutcome};
use ixi_learning::skill::{
    looks_sensitive, Experiment, ExperimentDecision, Skill, SkillStatus, TrainingCandidate,
    TrainingSample, Trust,
};
use ixi_learning::source::{chunk_text, LearningChunk, LearningSource, SourceIndexReport};
use rusqlite::OptionalExtension;

/// Колонки источника в том порядке, в котором их читает `source_from_row`.
///
/// Список живёт здесь, а не в домене: это форма запроса, а не свойство
/// источника. Число фрагментов считается подзапросом, чтобы реестр не врал
/// после удаления чанков.
const SOURCE_COLUMNS: &str = "s.id, s.uri, s.kind, s.title, s.license, s.trust, \
     s.checksum, s.status, s.added_at_ms, s.last_indexed_at_ms, \
     (SELECT COUNT(*) FROM learning_chunks c WHERE c.source_id = s.id)";

/// Контрольная сумма содержимого (FNV-1a, 64 бита).
///
/// Нужна, чтобы отличить «файл тот же» от «файл изменился» без хранения
/// копии: сравнение по сумме дешевле сравнения по тексту.
fn checksum_hex(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn json_list(value: &[String]) -> Result<String, DbError> {
    serde_json::to_string(value).map_err(|error| DbError::Logic(error.to_string()))
}

fn parse_list(value: &str) -> Result<Vec<String>, DbError> {
    serde_json::from_str(value).map_err(|error| DbError::Logic(error.to_string()))
}

impl MemoryDb {
    /// Сохранить навык (вставка или обновление по id).
    ///
    /// # Errors
    /// Ошибка SQLite или сериализации шагов/разрешений.
    pub fn save_skill(&self, skill: &Skill) -> Result<(), DbError> {
        let steps = json_list(&skill.steps)?;
        let permissions = json_list(&skill.permissions)?;
        let now = now_millis();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO learning_skill_history
                 (skill_id, purpose, steps, permissions, verification, version, status, saved_at_ms)
                 SELECT id, purpose, steps, permissions, verification, version, status, ?2
                 FROM learning_skills WHERE id = ?1",
                rusqlite::params![skill.id, now],
            )?;
            conn.execute(
                "INSERT INTO learning_skills
                 (id, purpose, steps, permissions, verification, version, status, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET
                   purpose = excluded.purpose,
                   steps = excluded.steps,
                   permissions = excluded.permissions,
                   verification = excluded.verification,
                   version = excluded.version,
                   status = excluded.status,
                   updated_at_ms = excluded.updated_at_ms",
                rusqlite::params![
                    skill.id,
                    skill.purpose,
                    steps,
                    permissions,
                    skill.verification,
                    skill.version,
                    skill.status.as_str(),
                    now,
                ],
            )?;
            Ok(())
        })
    }

    /// Навыки, свежие сверху.
    ///
    /// # Errors
    /// Ошибка SQLite или повреждённые JSON-поля.
    pub fn list_skills(&self) -> Result<Vec<Skill>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, purpose, steps, permissions, verification, version, status
                 FROM learning_skills ORDER BY updated_at_ms DESC, id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, u32>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })?;
            let mut skills = Vec::new();
            for row in rows {
                let (id, purpose, steps, permissions, verification, version, status) = row?;
                let status = SkillStatus::parse(&status).ok_or_else(|| {
                    DbError::Logic(format!("неизвестный статус навыка: {status}"))
                })?;
                skills.push(Skill {
                    id,
                    purpose,
                    steps: parse_list(&steps)?,
                    permissions: parse_list(&permissions)?,
                    verification,
                    version,
                    status,
                });
            }
            Ok(skills)
        })
    }

    /// Навык по идентификатору.
    ///
    /// # Errors
    /// Ошибка SQLite или навык не найден.
    pub fn skill(&self, id: &str) -> Result<Skill, DbError> {
        self.list_skills()?
            .into_iter()
            .find(|skill| skill.id == id)
            .ok_or_else(|| DbError::Logic(format!("навык не найден: {id}")))
    }

    /// Сколько сохранённых версий есть у навыка.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn skill_history_count(&self, id: &str) -> Result<u32, DbError> {
        self.with_conn(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM learning_skill_history WHERE skill_id = ?1",
                [id],
                |row| row.get(0),
            )?;
            Ok(u32::try_from(count).unwrap_or(u32::MAX))
        })
    }

    /// Откатить навык к предыдущей сохранённой версии.
    ///
    /// Текущее состояние уходит в историю, поэтому откат обратим.
    ///
    /// # Errors
    /// Ошибка SQLite или истории нет.
    pub fn rollback_skill(&self, id: &str) -> Result<Skill, DbError> {
        let restored = self.with_conn(|conn| {
            let row = conn
                .query_row(
                    "SELECT purpose, steps, permissions, verification, version, status
                     FROM learning_skill_history WHERE skill_id = ?1
                     ORDER BY history_id DESC LIMIT 1",
                    [id],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                            row.get::<_, String>(3)?,
                            row.get::<_, u32>(4)?,
                            row.get::<_, String>(5)?,
                        ))
                    },
                )
                .optional()?;
            let (purpose, steps, permissions, verification, version, status) =
                row.ok_or_else(|| DbError::Logic(format!("нет сохранённых версий навыка: {id}")))?;
            let status = SkillStatus::parse(&status)
                .ok_or_else(|| DbError::Logic(format!("неизвестный статус навыка: {status}")))?;
            conn.execute(
                "DELETE FROM learning_skill_history
                 WHERE history_id = (
                     SELECT history_id FROM learning_skill_history
                     WHERE skill_id = ?1 ORDER BY history_id DESC LIMIT 1
                 )",
                [id],
            )?;
            Ok(Skill {
                id: id.to_string(),
                purpose,
                steps: parse_list(&steps)?,
                permissions: parse_list(&permissions)?,
                verification,
                version,
                status,
            })
        })?;
        self.save_skill(&restored)?;
        Ok(restored)
    }

    /// Оценить активную версию правила на реальных исправлениях пользователя
    /// и записать эксперимент. При ухудшении правило откатывается, а
    /// эксперимент получает решение `Rejected`.
    ///
    /// # Errors
    /// Нет активной версии, нет исправлений в области правила или ошибка SQLite.
    pub fn evaluate_rule_from_corrections(
        &self,
        name: &str,
    ) -> Result<(RollbackOutcome, Experiment), DbError> {
        let active = self
            .active_rule(name)?
            .ok_or_else(|| DbError::Logic(format!("правило '{name}' не активно")))?;
        let cases: Vec<ControlCase> = self
            .corrections(Some(&active.scope))?
            .into_iter()
            .filter(|correction| {
                matches!(
                    CorrectionStatus::parse(&correction.status),
                    Ok(CorrectionStatus::Proposed | CorrectionStatus::Active)
                )
            })
            .map(|correction| ControlCase::new(correction.original, correction.corrected))
            .collect();
        if cases.is_empty() {
            return Err(DbError::Logic(format!(
                "нет исправлений для оценки правила '{name}'"
            )));
        }
        let outcome = self.evaluate_and_maybe_rollback(name, &cases)?;
        let baseline = outcome
            .comparison
            .previous
            .as_ref()
            .map_or(0.0, |evaluation| evaluation.accuracy);
        let candidate = outcome.comparison.new.accuracy;
        let mut experiment = Experiment::new(
            format!("eval-{name}-{}", now_millis()),
            format!(
                "версия {} правила «{name}» не хуже предыдущей",
                outcome.comparison.new_version
            ),
            "accuracy",
            baseline,
            candidate,
            true,
            0.0,
        );
        experiment.decision = if outcome.comparison.worse {
            ExperimentDecision::Rejected
        } else {
            ExperimentDecision::Accepted
        };
        self.save_experiment(&experiment)?;
        Ok((outcome, experiment))
    }

    /// Сохранить эксперимент (вставка или обновление по id).
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn save_experiment(&self, experiment: &Experiment) -> Result<(), DbError> {
        let now = now_millis();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO learning_experiments
                 (id, hypothesis, metric, baseline, candidate, higher_is_better,
                  min_gain, decision, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   hypothesis = excluded.hypothesis,
                   metric = excluded.metric,
                   baseline = excluded.baseline,
                   candidate = excluded.candidate,
                   higher_is_better = excluded.higher_is_better,
                   min_gain = excluded.min_gain,
                   decision = excluded.decision",
                rusqlite::params![
                    experiment.id,
                    experiment.hypothesis,
                    experiment.metric,
                    experiment.baseline,
                    experiment.candidate,
                    i64::from(experiment.higher_is_better),
                    experiment.min_gain,
                    experiment.decision.as_str(),
                    now,
                ],
            )?;
            Ok(())
        })
    }

    /// Эксперименты, свежие сверху.
    ///
    /// # Errors
    /// Ошибка SQLite или неизвестное решение.
    pub fn list_experiments(&self) -> Result<Vec<Experiment>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, hypothesis, metric, baseline, candidate, higher_is_better,
                        min_gain, decision
                 FROM learning_experiments ORDER BY created_at_ms DESC, id",
            )?;
            let rows = stmt.query_map([], |row| {
                let decision: String = row.get(7)?;
                let decision = ExperimentDecision::parse(&decision).ok_or_else(|| {
                    rusqlite::Error::FromSqlConversionFailure(
                        7,
                        rusqlite::types::Type::Text,
                        Box::new(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("неизвестное решение: {decision}"),
                        )),
                    )
                })?;
                Ok(Experiment {
                    id: row.get(0)?,
                    hypothesis: row.get(1)?,
                    metric: row.get(2)?,
                    baseline: row.get(3)?,
                    candidate: row.get(4)?,
                    higher_is_better: row.get::<_, i64>(5)? != 0,
                    min_gain: row.get(6)?,
                    decision,
                })
            })?;
            let mut experiments = Vec::new();
            for row in rows {
                experiments.push(row?);
            }
            Ok(experiments)
        })
    }
}

impl MemoryDb {
    /// Кандидаты в обучающую выборку из активных записей памяти.
    ///
    /// Значения не возвращаются: решение о пригодности принимается по
    /// источнику и признакам чувствительности, а не по содержимому.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn training_candidates(&self) -> Result<Vec<TrainingCandidate>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, domain, key, value, source
                 FROM memory_entries WHERE disabled = 0 ORDER BY domain, key",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?;
            let mut candidates = Vec::new();
            for row in rows {
                let (id, category, key, value, source) = row?;
                let trust = if source.starts_with("user") {
                    Trust::Fact
                } else {
                    Trust::Hypothesis
                };
                candidates.push(TrainingCandidate {
                    id,
                    category,
                    key: key.clone(),
                    sensitive: looks_sensitive(&key) || looks_sensitive(&value),
                    source,
                    trust,
                });
            }
            Ok(candidates)
        })
    }
}

fn source_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearningSource> {
    let trust: String = row.get(5)?;
    Ok(LearningSource {
        id: row.get(0)?,
        uri: row.get(1)?,
        kind: row.get(2)?,
        title: row.get(3)?,
        license: row.get(4)?,
        trust: Trust::parse(&trust).unwrap_or(Trust::Hypothesis),
        checksum: row.get(6)?,
        status: row.get(7)?,
        added_at_ms: row.get(8)?,
        last_indexed_at_ms: row.get(9)?,
        chunks: row.get(10)?,
    })
}

fn chunk_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<LearningChunk> {
    Ok(LearningChunk {
        id: row.get(0)?,
        source_id: row.get(1)?,
        ordinal: row.get(2)?,
        text: row.get(3)?,
        checksum: row.get(4)?,
        created_at_ms: row.get(5)?,
    })
}

impl MemoryDb {
    /// Все источники реестра (новейшие первые).
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn list_sources(&self) -> Result<Vec<LearningSource>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {SOURCE_COLUMNS}
                 FROM learning_sources s ORDER BY s.added_at_ms DESC, s.id"
            ))?;
            let rows = stmt.query_map([], source_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Один источник по идентификатору.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn source(&self, id: i64) -> Result<Option<LearningSource>, DbError> {
        self.with_conn(|conn| {
            conn.query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM learning_sources s WHERE s.id = ?1"),
                [id],
                source_from_row,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Добавить источник в реестр (дубликат URI отклоняется).
    ///
    /// # Errors
    /// Ошибка SQLite или пустой URI.
    pub fn add_source(
        &self,
        uri: &str,
        kind: &str,
        title: &str,
        license: &str,
        trust: Trust,
    ) -> Result<LearningSource, DbError> {
        if uri.trim().is_empty() {
            return Err(DbError::Logic("источник без URI".to_string()));
        }
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO learning_sources
                   (uri, kind, title, license, trust, status, added_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'registered', ?6)",
                rusqlite::params![
                    uri.trim(),
                    kind.trim(),
                    title.trim(),
                    license.trim(),
                    trust.as_str(),
                    now_millis()
                ],
            )?;
            let id = conn.last_insert_rowid();
            conn.query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM learning_sources s WHERE s.id = ?1"),
                [id],
                source_from_row,
            )
            .map_err(DbError::from)
        })
    }

    /// Удалить источник вместе с его индексом.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn remove_source(&self, id: i64) -> Result<bool, DbError> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("DELETE FROM learning_chunks WHERE source_id = ?1", [id])?;
            let changed = tx.execute("DELETE FROM learning_sources WHERE id = ?1", [id])?;
            tx.commit()?;
            Ok(changed > 0)
        })
    }

    /// Обновить статус обработки источника.
    ///
    /// `registered` — сброс: фрагменты индекса удаляются, контрольная сумма
    /// очищается. `indexed` без фрагментов отклоняется: статус не должен
    /// опережать реальную индексацию.
    ///
    /// # Errors
    /// Ошибка SQLite, неизвестный статус или `indexed` без индекса.
    pub fn set_source_status(
        &self,
        id: i64,
        status: &str,
    ) -> Result<Option<LearningSource>, DbError> {
        if !matches!(status, "registered" | "indexing" | "indexed" | "error") {
            return Err(DbError::Logic(format!("неизвестный статус: {status}")));
        }
        self.with_conn(|conn| {
            let exists: bool = conn
                .query_row("SELECT 1 FROM learning_sources WHERE id = ?1", [id], |_| {
                    Ok(true)
                })
                .optional()?
                .unwrap_or(false);
            if !exists {
                return Ok(None);
            }
            let tx = conn.unchecked_transaction()?;
            if status == "registered" {
                tx.execute("DELETE FROM learning_chunks WHERE source_id = ?1", [id])?;
                tx.execute(
                    "UPDATE learning_sources
                        SET status = 'registered', checksum = '', last_indexed_at_ms = NULL
                      WHERE id = ?1",
                    [id],
                )?;
            } else if status == "indexed" {
                let chunks: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM learning_chunks WHERE source_id = ?1",
                    [id],
                    |row| row.get(0),
                )?;
                if chunks == 0 {
                    return Err(DbError::Logic(
                        "нечего помечать готовым: сначала проиндексируйте источник".to_string(),
                    ));
                }
                tx.execute(
                    "UPDATE learning_sources
                        SET status = 'indexed', last_indexed_at_ms = ?1
                      WHERE id = ?2",
                    rusqlite::params![now_millis(), id],
                )?;
            } else {
                tx.execute(
                    "UPDATE learning_sources SET status = ?1 WHERE id = ?2",
                    rusqlite::params![status, id],
                )?;
            }
            tx.commit()?;
            conn.query_row(
                &format!("SELECT {SOURCE_COLUMNS} FROM learning_sources s WHERE s.id = ?1"),
                [id],
                source_from_row,
            )
            .optional()
            .map_err(DbError::from)
        })
    }

    /// Фрагменты индекса источника по порядку.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn source_chunks(&self, source_id: i64) -> Result<Vec<LearningChunk>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, source_id, ordinal, text, checksum, created_at_ms
                 FROM learning_chunks WHERE source_id = ?1 ORDER BY ordinal",
            )?;
            let rows = stmt.query_map([source_id], chunk_from_row)?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
    }

    /// Поиск по проиндексированным фрагментам источников.
    ///
    /// Ищет подстроку в тексте фрагментов без учёта регистра. Фильтрация
    /// делается в Rust, а не в SQLite: `lower()` в SQLite не приводит
    /// кириллицу, поэтому регистронезависимый поиск Unicode надёжнее на
    /// стороне приложения. Это простой полнотекстовый поиск по уже
    /// проиндексированному знанию: фрагменты — это куски текста источников,
    /// а не пользовательские заметки (для них есть `search`/`memory_similar`).
    /// Пустой запрос возвращает пустой список, лимит ограничен 50 элементами.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn search_chunks(&self, query: &str, limit: usize) -> Result<Vec<LearningChunk>, DbError> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let all = self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, source_id, ordinal, text, checksum, created_at_ms
                 FROM learning_chunks ORDER BY ordinal",
            )?;
            let rows = stmt.query_map((), chunk_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })?;
        let limit = limit.clamp(1, 50);
        Ok(all
            .into_iter()
            .filter(|chunk| chunk.text.to_lowercase().contains(&needle))
            .take(limit)
            .collect())
    }

    /// Проиндексировать локальный текстовый файл.
    ///
    /// Читает только локальный файл, только UTF-8, без сети и без исполнения
    /// содержимого. Старый индекс источника заменяется атомарно. Размер
    /// ограничен `max_bytes` (1 КиБ … 8 МиБ).
    ///
    /// # Errors
    /// Источник не найден или не локальный файл; файл недоступен, двоичный,
    /// больше лимита или без текста; ошибка SQLite.
    pub fn index_source(&self, id: i64, max_bytes: usize) -> Result<SourceIndexReport, DbError> {
        let source = self
            .source(id)?
            .ok_or_else(|| DbError::Logic(format!("источник id={id} не найден")))?;
        if source.kind != "local_file" {
            return Err(DbError::Logic(format!(
                "индексация типа «{}» не поддерживается: только local_file",
                source.kind
            )));
        }
        let limit = max_bytes.clamp(1024, 8 * 1024 * 1024);
        let path = std::path::Path::new(&source.uri);
        let meta = std::fs::metadata(path)
            .map_err(|error| DbError::Logic(format!("файл недоступен: {error}")))?;
        if !meta.is_file() {
            return Err(DbError::Logic("источник не является файлом".to_string()));
        }
        if meta.len() > limit as u64 {
            return Err(DbError::Logic(format!("файл больше лимита {limit} байт")));
        }
        let bytes = std::fs::read(path)
            .map_err(|error| DbError::Logic(format!("чтение файла не удалось: {error}")))?;
        if bytes.contains(&0) {
            return Err(DbError::Logic(
                "двоичный файл: индексируются только тексты UTF-8".to_string(),
            ));
        }
        let text = String::from_utf8(bytes)
            .map_err(|error| DbError::Logic(format!("файл не UTF-8: {error}")))?;
        let chunks = chunk_text(&text, 1200);
        if chunks.is_empty() {
            return Err(DbError::Logic("в файле нет текста для индекса".to_string()));
        }
        let checksum = checksum_hex(text.as_bytes());
        let characters: usize = chunks.iter().map(|chunk| chunk.chars().count()).sum();

        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute("DELETE FROM learning_chunks WHERE source_id = ?1", [id])?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO learning_chunks
                       (source_id, ordinal, text, checksum, created_at_ms)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                )?;
                for (ordinal, chunk) in chunks.iter().enumerate() {
                    stmt.execute(rusqlite::params![
                        id,
                        ordinal as i64,
                        chunk,
                        checksum_hex(chunk.as_bytes()),
                        now_millis()
                    ])?;
                }
            }
            tx.execute(
                "UPDATE learning_sources
                    SET status = 'indexed', checksum = ?1, last_indexed_at_ms = ?2
                  WHERE id = ?3",
                rusqlite::params![checksum, now_millis(), id],
            )?;
            tx.commit()?;
            Ok(())
        })?;

        let updated = self
            .source(id)?
            .ok_or_else(|| DbError::Logic(format!("источник id={id} исчез при индексации")))?;
        Ok(SourceIndexReport {
            source: updated,
            chunks: chunks.len(),
            characters,
        })
    }
}

impl MemoryDb {
    /// Датасет из готовых кандидатов, не больше `limit` строк.
    ///
    /// Отбор тот же, что у [`MemoryDb::training_candidates`]: факт от
    /// пользователя без признаков чувствительных данных. Значения попадают
    /// только в явно запрошенный экспорт, а не в списки.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn training_dataset(&self, limit: usize) -> Result<Vec<TrainingSample>, DbError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, domain, key, value, source
                 FROM memory_entries WHERE disabled = 0 ORDER BY domain, key",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(TrainingSample {
                    id: row.get(0)?,
                    category: row.get(1)?,
                    key: row.get(2)?,
                    value: row.get(3)?,
                    source: row.get(4)?,
                })
            })?;
            let mut samples = Vec::new();
            for row in rows {
                let sample = row?;
                if samples.len() >= limit {
                    break;
                }
                if !sample.source.starts_with("user")
                    || looks_sensitive(&sample.key)
                    || looks_sensitive(&sample.value)
                {
                    continue;
                }
                samples.push(sample);
            }
            Ok(samples)
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn source_registry_roundtrips_and_rejects_empty_uri() {
        let db = MemoryDb::open_in_memory().unwrap();
        assert!(db.list_sources().unwrap().is_empty());

        let source = db
            .add_source(
                "C:/docs/guide.md",
                "local_file",
                "Руководство",
                "CC BY",
                Trust::Fact,
            )
            .unwrap();
        assert_eq!(source.uri, "C:/docs/guide.md");
        assert_eq!(source.status, "registered");
        assert_eq!(source.trust, Trust::Fact);
        assert_eq!(source.chunks, 0);

        // Дубликат URI отклоняется, как и пустой URI.
        assert!(db
            .add_source("C:/docs/guide.md", "local_file", "", "", Trust::Fact)
            .is_err());
        assert!(db
            .add_source("  ", "local_file", "", "", Trust::Fact)
            .is_err());

        // Статус «indexed» без фрагментов отклоняется: статус не врёт.
        assert!(db.set_source_status(source.id, "indexed").is_err());
        assert!(db.set_source_status(source.id, "unknown").is_err());
        let errored = db.set_source_status(source.id, "error").unwrap().unwrap();
        assert_eq!(errored.status, "error");

        // Удаление.
        assert_eq!(db.list_sources().unwrap().len(), 1);
        assert!(db.remove_source(source.id).unwrap());
        assert!(db.list_sources().unwrap().is_empty());
    }

    #[test]
    fn local_file_is_indexed_and_reset_forgets_chunks() {
        let db = MemoryDb::open_in_memory().unwrap();
        let path = std::env::temp_dir().join(format!(
            "ixi-source-{}-{}.md",
            std::process::id(),
            now_millis()
        ));
        std::fs::write(&path, "Первый абзац о памяти.\n\nВторой абзац о голосе.\n").unwrap();

        let uri = path.to_string_lossy().to_string();
        let source = db
            .add_source(&uri, "local_file", "Заметки", "", Trust::Fact)
            .unwrap();
        let report = db.index_source(source.id, 64 * 1024).unwrap();
        assert_eq!(report.source.status, "indexed");
        assert!(report.source.last_indexed_at_ms.is_some());
        assert_eq!(report.source.checksum.len(), 16);
        assert_eq!(report.chunks, 2);
        assert_eq!(report.source.chunks, 2);
        assert!(report.characters > 0);

        let chunks = db.source_chunks(source.id).unwrap();
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].ordinal, 0);
        assert!(chunks[0].text.contains("памяти"));

        // Повторная индексация заменяет фрагменты, а не дублирует их.
        let again = db.index_source(source.id, 64 * 1024).unwrap();
        assert_eq!(again.chunks, 2);
        assert_eq!(db.source_chunks(source.id).unwrap().len(), 2);

        // Сброс удаляет индекс и контрольную сумму.
        let reset = db
            .set_source_status(source.id, "registered")
            .unwrap()
            .unwrap();
        assert_eq!(reset.status, "registered");
        assert!(reset.checksum.is_empty());
        assert_eq!(db.source_chunks(source.id).unwrap().len(), 0);

        // Бинарный файл отклоняется, как и несуществующий путь.
        std::fs::write(&path, [0u8, 159, 146, 150]).unwrap();
        assert!(db.index_source(source.id, 64 * 1024).is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(db.index_source(source.id, 64 * 1024).is_err());

        assert!(db.remove_source(source.id).unwrap());
    }

    /// Регрессия: поиск по индексу источников находит проиндексированный
    /// текст без учёта регистра, а пустой/пустопорожний запрос отсекается.
    #[test]
    fn search_chunks_finds_indexed_text_ignoring_case() {
        let db = MemoryDb::open_in_memory().unwrap();
        let path = std::env::temp_dir().join(format!(
            "ixi-search-{}-{}.md",
            std::process::id(),
            now_millis()
        ));
        std::fs::write(&path, "Руководство по Word.\n\nПро VPN и подключения.\n").unwrap();
        let uri = path.to_string_lossy().to_string();
        let source = db
            .add_source(&uri, "local_file", "Документы", "", Trust::Fact)
            .unwrap();
        db.index_source(source.id, 64 * 1024).unwrap();

        let found = db.search_chunks("word", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].text.contains("Word"));

        // Регистр не важен.
        let found = db.search_chunks("ПОДКЛЮЧЕНИЯ", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].text.contains("подключения"));

        // Пустой запрос не возвращает всё подряд.
        assert!(db.search_chunks("", 10).unwrap().is_empty());
        assert!(db.search_chunks("   ", 10).unwrap().is_empty());

        // Несуществующая подстрока — пустой результат.
        assert!(db.search_chunks("такого-нет", 10).unwrap().is_empty());

        // Лимит обрезает; повторная индексация не дублирует фрагменты.
        assert!(db.search_chunks("про", 1).unwrap().len() <= 1);
        db.index_source(source.id, 64 * 1024).unwrap();
        assert!(db.search_chunks("про", 10).unwrap().len() <= 2);

        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn skills_and_experiments_roundtrip_through_sqlite() {
        let db = MemoryDb::open_in_memory().unwrap();
        let mut skill = Skill::draft("open-app", "открыть приложение").mark_tested();
        skill.steps.push("app.open".to_string());
        skill.permissions.push("app.launch".to_string());
        skill.verification = "окно появилось".to_string();
        db.save_skill(&skill).unwrap();

        let stored = db.list_skills().unwrap();
        assert_eq!(stored, vec![skill.clone()]);
        assert_eq!(db.skill("open-app").unwrap(), skill);
        assert_eq!(db.skill_history_count("open-app").unwrap(), 0);

        let mut changed = skill.clone();
        changed.purpose = "открыть приложение и показать окно".to_string();
        changed.version = 2;
        db.save_skill(&changed).unwrap();
        assert_eq!(db.skill_history_count("open-app").unwrap(), 1);
        assert_eq!(db.rollback_skill("open-app").unwrap(), skill);
        assert_eq!(db.skill("open-app").unwrap(), skill);

        let mut experiment = Experiment::new("e1", "быстрее", "ms", 100.0, 80.0, false, 5.0);
        experiment.evaluate();
        db.save_experiment(&experiment).unwrap();
        let stored = db.list_experiments().unwrap();
        assert_eq!(stored, vec![experiment]);
    }

    #[test]
    fn candidates_require_user_source_and_no_secrets() {
        use crate::long_term::{CATEGORY_APPS, CATEGORY_PREFERENCES};

        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "theme", "dark", "user")
            .unwrap();
        db.remember(CATEGORY_APPS, "browser", "firefox", "assistant:trace")
            .unwrap();
        db.remember(CATEGORY_PREFERENCES, "api_key", "secret-value", "user")
            .unwrap();

        let candidates = db.training_candidates().unwrap();
        assert_eq!(candidates.iter().filter(|c| c.ready()).count(), 1);
        let secret = candidates.iter().find(|c| c.key == "api_key").unwrap();
        assert_eq!(secret.verdict(), Err("чувствительные данные"));
        let hypothesis = candidates.iter().find(|c| c.key == "browser").unwrap();
        assert_eq!(
            hypothesis.verdict(),
            Err("источник не подтверждён пользователем")
        );

        let dataset = db.training_dataset(10).unwrap();
        assert_eq!(dataset.len(), 1);
        assert_eq!(dataset[0].key, "theme");
        assert_eq!(dataset[0].value, "dark");
        assert!(db.training_dataset(0).unwrap().is_empty());
    }

    #[test]
    fn rule_evaluation_uses_corrections_and_records_experiment() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.record_correction(None, "открыть браузер", "открыть firefox", "tools")
            .unwrap();
        let (v1, _) = db.propose_rule("r", "tools", "браузер", "firefox").unwrap();
        db.activate_rule("r", v1.version).unwrap();
        let (v2, _) = db.propose_rule("r", "tools", "браузер", "chrome").unwrap();
        db.activate_rule("r", v2.version).unwrap();

        let (outcome, experiment) = db.evaluate_rule_from_corrections("r").unwrap();
        assert!(outcome.rolled_back);
        assert_eq!(experiment.decision, ExperimentDecision::Rejected);
        assert_eq!(db.active_rule("r").unwrap().unwrap().version, v1.version);
        assert_eq!(db.list_experiments().unwrap().len(), 1);
        assert_eq!(db.rule_names().unwrap(), vec!["r".to_string()]);
    }
}
