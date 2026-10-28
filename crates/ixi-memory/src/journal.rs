//! Единый журнал запроса (фаза 4): append-only цепочка событий.
//!
//! Зачем. До журнала «что произошло» было разбросано по таблицам:
//! `task_history` — итог задачи, `tool_results` — вызовы инструментов,
//! `learning_experience` — наблюдения. Свести один запрос в одно целое из них
//! нельзя: общего идентификатора нет, общего порядка нет, а часть шагов
//! (план, решение, проверка) не сохранялась вовсе. Значит «почему Икси
//! сделала именно это» можно было восстановить только догадкой.
//!
//! Журнал — одна таблица на весь продукт. Каждое событие — одна строка;
//! `correlation_id` связывает все события одного запроса, `seq` задаёт
//! порядок. Порядок шагов предсказуем:
//!
//! ```text
//! запрос → план → решение → действие → проверка → опыт → навык
//! ```
//!
//! Что важно в устройстве:
//!
//! * **только добавление.** Изменить или удалить строку нельзя даже из SQL —
//!   это делает триггер, а не договорённость. Разбор инцидента иначе
//!   опирался бы на переписанную историю;
//! * **порядок задаёт база**, а не вызывающий: `seq` — `AUTOINCREMENT`, то
//!   есть монотонный и не повторно используемый. Расставить события по
//!   времени нельзя — у двух событий в одну миллисекунду время одинаковое;
//! * **чтение — отдельная проекция.** Запросы не ходят в журнал за каждой
//!   мелочью: `chain` собирает состояние одной цепочки. Это и есть разделение
//!   записи и чтения (CQRS) — без него журнал превращается в таблицу, которую
//!   все читают и все обязаны понимать.

use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

use crate::db::{now_millis, DbError, MemoryDb};

/// Словарь и порт журнала объявлены в слое 0 (`ixi-core`): ими пользуются
/// слои, которые не должны знать, где именно лежит база. Здесь — реализация
/// порта: запись в SQLite.
pub use ixi_core::journal::{JournalError, JournalKind, JournalNote, JournalSink};

/// Событие журнала.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalEntry {
    /// Порядковый номер (монотонный, задаётся базой).
    pub seq: i64,
    /// Идентификатор цепочки: связывает все события одного запроса.
    pub correlation_id: String,
    /// Шаг цепочки.
    pub kind: JournalKind,
    /// Время события, мс с эпохи.
    pub at_ms: i64,
    /// Кто: `user`, `agent`, `tool`, канал.
    pub actor: String,
    /// О чём: имя инструмента, команда, файл.
    pub subject: String,
    /// Чем кончилось: `ok`, `denied`, `failed`, `skipped`.
    pub status: String,
    /// Происхождение данных: `trusted`, `untrusted`, `user_confirmed`.
    pub provenance: String,
    /// Детали шага (JSON).
    pub payload: Value,
}

/// Состояние одной цепочки — проекция журнала для чтения.
#[derive(Debug, Clone, PartialEq)]
pub struct JournalChain {
    /// Идентификатор цепочки.
    pub correlation_id: String,
    /// События в порядке записи.
    pub entries: Vec<JournalEntry>,
}

impl JournalChain {
    /// События одного шага.
    pub fn of_kind(&self, kind: JournalKind) -> Vec<&JournalEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.kind == kind)
            .collect()
    }

    /// Последний статус шага, если шаг был.
    pub fn status_of(&self, kind: JournalKind) -> Option<&str> {
        self.of_kind(kind).last().map(|entry| entry.status.as_str())
    }

    /// Цепочка доведена до конца: есть проверка, и она удачная.
    pub fn verified(&self) -> bool {
        self.status_of(JournalKind::Verify) == Some("ok")
    }

    /// Был ли отказ по разрешениям.
    pub fn was_denied(&self) -> bool {
        self.entries.iter().any(|entry| entry.status == "denied")
    }
}

/// Счётчик для уникальности `correlation_id` внутри процесса.
static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Новый идентификатор цепочки.
///
/// Идентификатор должен быть уникальным, но не секретным: он связывает
/// события одного запроса, а не защищает доступ. Время плюс счётчик —
/// достаточно, и это не требует внешних зависимостей.
pub fn new_correlation_id() -> String {
    let tick = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}", now_millis() as u64, tick)
}

impl MemoryDb {
    /// Добавить событие в журнал. Возвращает его `seq`.
    ///
    /// # Errors
    /// `DbError::Logic`, если домен `journal` отключён пользователем (иначе
    /// переключатель в управлении памятью врал бы), и ошибки SQLite.
    pub fn journal_append(&self, entry: &JournalEntry) -> Result<i64, DbError> {
        self.ensure_domain_enabled(crate::db::Domain::Journal)?;
        let conn = self.lock();
        conn.execute(
            "INSERT INTO journal (correlation_id, kind, at_ms, actor, subject, status, \
             provenance, payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                entry.correlation_id,
                entry.kind.as_str(),
                entry.at_ms,
                entry.actor,
                entry.subject,
                entry.status,
                entry.provenance,
                entry.payload.to_string(),
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Добавить событие, поставив текущее время. Возвращает его `seq`.
    ///
    /// `chain` — идентификатор цепочки запроса: он связывает события одного
    /// запроса. Время и порядок ставит база ([`JournalEntry::seq`]): у событий
    /// в одну миллисекунду время одинаковое, поэтому порядок обязан приходить
    /// от `seq`, а не от часов вызывающего.
    ///
    /// # Errors
    /// `DbError::Logic`, если домен `journal` отключён пользователем, и
    /// ошибки SQLite.
    pub fn journal_record(&self, chain: &str, note: &JournalNote<'_>) -> Result<i64, DbError> {
        self.journal_append(&JournalEntry {
            seq: 0,
            correlation_id: chain.to_string(),
            kind: note.kind,
            at_ms: now_millis(),
            actor: note.actor.to_string(),
            subject: note.subject.to_string(),
            status: note.status.to_string(),
            provenance: note.provenance.to_string(),
            payload: note.payload.clone(),
        })
    }

    /// Все события одной цепочки в порядке записи.
    ///
    /// # Errors
    /// Ошибки SQLite и неизвестный шаг в базе.
    pub fn journal_chain(&self, correlation_id: &str) -> Result<JournalChain, DbError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT seq, correlation_id, kind, at_ms, actor, subject, status, provenance, payload \
             FROM journal WHERE correlation_id = ?1 ORDER BY seq",
        )?;
        let rows = statement
            .query_map([correlation_id], |row| {
                Ok(JournalEntry {
                    seq: row.get(0)?,
                    correlation_id: row.get(1)?,
                    kind: JournalKind::parse(&row.get::<_, String>(2)?).map_err(|error| {
                        rusqlite::Error::InvalidParameterName(error.to_string())
                    })?,
                    at_ms: row.get(3)?,
                    actor: row.get(4)?,
                    subject: row.get(5)?,
                    status: row.get(6)?,
                    provenance: row.get(7)?,
                    payload: serde_json::from_str(&row.get::<_, String>(8)?).unwrap_or(Value::Null),
                })
            })?
            .collect::<Result<Vec<_>, rusqlite::Error>>()?;
        Ok(JournalChain {
            correlation_id: correlation_id.to_string(),
            entries: rows,
        })
    }

    /// Последние события журнала (для разбора: что было недавно).
    ///
    /// # Errors
    /// Ошибки SQLite и неизвестный шаг в базе.
    pub fn journal_recent(&self, limit: usize) -> Result<Vec<JournalEntry>, DbError> {
        let conn = self.lock();
        let mut statement = conn.prepare(
            "SELECT seq, correlation_id, kind, at_ms, actor, subject, status, provenance, payload \
             FROM journal ORDER BY seq DESC LIMIT ?1",
        )?;
        let rows = statement
            .query_map([limit as i64], |row| {
                Ok(JournalEntry {
                    seq: row.get(0)?,
                    correlation_id: row.get(1)?,
                    kind: JournalKind::parse(&row.get::<_, String>(2)?).map_err(|error| {
                        rusqlite::Error::InvalidParameterName(error.to_string())
                    })?,
                    at_ms: row.get(3)?,
                    actor: row.get(4)?,
                    subject: row.get(5)?,
                    status: row.get(6)?,
                    provenance: row.get(7)?,
                    payload: serde_json::from_str(&row.get::<_, String>(8)?).unwrap_or(Value::Null),
                })
            })?
            .collect::<Result<Vec<_>, rusqlite::Error>>()?;
        Ok(rows)
    }

    /// Число событий в журнале.
    ///
    /// # Errors
    /// Ошибки SQLite.
    pub fn journal_len(&self) -> Result<i64, DbError> {
        let conn = self.lock();
        Ok(conn.query_row("SELECT COUNT(*) FROM journal", [], |row| row.get(0))?)
    }

    /// Последние цепочки: по одной на просьбу, свежие сверху.
    ///
    /// Читается двумя запросами: сначала идентификаторы (по последнему
    /// событию цепочки), потом сами цепочки. Один запрос с оконной функцией
    /// вернул бы строки, а не цепочки, и собирать их всё равно пришлось бы
    /// здесь же — только с риском потерять шаг на границе выборки.
    ///
    /// # Errors
    /// Ошибки SQLite и неизвестный шаг в базе.
    pub fn journal_recent_chains(&self, limit: usize) -> Result<Vec<JournalChain>, DbError> {
        let limit = limit.clamp(1, 50);
        let ids: Vec<String> = self.with_conn(|conn| {
            let mut statement = conn.prepare(
                "SELECT correlation_id FROM journal
                 GROUP BY correlation_id ORDER BY MAX(seq) DESC LIMIT ?1",
            )?;
            let rows = statement.query_map([limit as i64], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
        })?;
        let mut chains = Vec::with_capacity(ids.len());
        for id in ids {
            chains.push(self.journal_chain(&id)?);
        }
        Ok(chains)
    }
}

/// Реализация порта журнала: запись в SQLite.
///
/// Ошибки хранилища не подменяются успехом: вызывающий решает, что с ними
/// делать. Но домен, отключённый пользователем, отличается от сбоя базы —
/// это отдельная ошибка, а не «не повезло».
impl JournalSink for MemoryDb {
    fn record(&self, chain: &str, note: &JournalNote<'_>) -> Result<(), JournalError> {
        self.ensure_domain_enabled(crate::db::Domain::Journal)
            .map_err(|_| JournalError::Disabled)?;
        self.journal_record(chain, note)
            .map(|_| ())
            .map_err(|error| JournalError::Storage(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    fn entry(seq: i64, correlation: &str, kind: JournalKind, at_ms: i64) -> JournalEntry {
        JournalEntry {
            seq,
            correlation_id: correlation.to_string(),
            kind,
            at_ms,
            actor: "agent".to_string(),
            subject: "screen.see".to_string(),
            status: "ok".to_string(),
            provenance: "trusted".to_string(),
            payload: json!({"step": kind.as_str()}),
        }
    }

    /// Черновик события для теста: шаг и статус меняются, остальное
    /// одинаково, чтобы тест говорил о порядке, а не о данных.
    fn note<'a>(kind: JournalKind, status: &'a str) -> JournalNote<'a> {
        JournalNote::new(kind, "agent", "screen.see", status, "trusted").with_payload(json!({}))
    }

    #[test]
    fn a_chain_keeps_the_order_it_was_written_in() {
        let db = MemoryDb::open_in_memory().unwrap();
        let id = new_correlation_id();
        for kind in JournalKind::all() {
            db.journal_record(&id, &note(kind, "ok")).unwrap();
        }
        let chain = db.journal_chain(&id).unwrap();
        let kinds: Vec<JournalKind> = chain.entries.iter().map(|entry| entry.kind).collect();
        assert_eq!(kinds, JournalKind::all().to_vec());
        // Порядок задаёт база, а не вызывающий: seq растёт.
        let seqs: Vec<i64> = chain.entries.iter().map(|entry| entry.seq).collect();
        assert!(seqs.windows(2).all(|pair| pair[0] < pair[1]), "{seqs:?}");
    }

    #[test]
    fn two_chains_do_not_mix() {
        let db = MemoryDb::open_in_memory().unwrap();
        let first = new_correlation_id();
        let second = new_correlation_id();
        db.journal_record(&first, &note(JournalKind::Request, "ok"))
            .unwrap();
        db.journal_record(&second, &note(JournalKind::Request, "ok"))
            .unwrap();
        assert_eq!(db.journal_chain(&first).unwrap().entries.len(), 1);
        assert_eq!(db.journal_chain(&second).unwrap().entries.len(), 1);
        assert_eq!(db.journal_len().unwrap(), 2);
    }

    #[test]
    fn the_journal_cannot_be_rewritten_or_deleted() {
        // Append-only держится на триггере, а не на договорённости: иначе
        // «что произошло» стало бы тем, что кому-то удобнее.
        let db = MemoryDb::open_in_memory().unwrap();
        let id = new_correlation_id();
        db.journal_record(&id, &note(JournalKind::Action, "ok"))
            .unwrap();

        let conn = db.lock();
        assert!(conn
            .execute("UPDATE journal SET status = 'ok'", [])
            .is_err());
        assert!(conn.execute("DELETE FROM journal", []).is_err());
        drop(conn);
        assert_eq!(db.journal_len().unwrap(), 1);
    }

    #[test]
    fn a_projection_answers_what_the_chain_came_to() {
        let db = MemoryDb::open_in_memory().unwrap();
        let id = new_correlation_id();
        db.journal_record(&id, &note(JournalKind::Request, "ok"))
            .unwrap();
        db.journal_record(&id, &note(JournalKind::Action, "denied"))
            .unwrap();
        db.journal_record(&id, &note(JournalKind::Verify, "failed"))
            .unwrap();

        let chain = db.journal_chain(&id).unwrap();
        assert!(chain.was_denied());
        assert!(!chain.verified());
        assert_eq!(chain.status_of(JournalKind::Verify), Some("failed"));
        assert_eq!(chain.status_of(JournalKind::Plan), None);
        assert_eq!(chain.of_kind(JournalKind::Action).len(), 1);
    }

    #[test]
    fn a_payload_survives_the_roundtrip() {
        let db = MemoryDb::open_in_memory().unwrap();
        let id = new_correlation_id();
        db.journal_record(
            &id,
            &JournalNote::new(JournalKind::Decision, "agent", "plan", "ok", "trusted")
                .with_payload(json!({"steps": 3, "note": "по правилу"})),
        )
        .unwrap();
        let chain = db.journal_chain(&id).unwrap();
        assert_eq!(chain.entries[0].payload["steps"], 3);
        assert_eq!(chain.entries[0].payload["note"], "по правилу");
    }

    #[test]
    fn correlation_ids_are_unique_within_a_process() {
        let ids: std::collections::BTreeSet<String> =
            (0..1000).map(|_| new_correlation_id()).collect();
        assert_eq!(ids.len(), 1000);
    }

    #[test]
    fn an_unknown_kind_is_an_error_not_a_default() {
        assert!(JournalKind::parse("request").is_ok());
        assert!(JournalKind::parse("whatever").is_err());
        assert_eq!(entry(1, "x", JournalKind::Plan, 0).kind, JournalKind::Plan);
    }

    #[test]
    fn a_disabled_journal_rejects_writes() {
        // Переключатель в управлении памятью должен работать: домен
        // показан в сводке, значит его отключение обязано останавливать
        // запись, а не существовать для вида.
        let db = MemoryDb::open_in_memory().unwrap();
        db.disable_domain(crate::db::Domain::Journal).unwrap();
        let id = new_correlation_id();
        let error = db
            .journal_record(&id, &note(JournalKind::Request, "ok"))
            .unwrap_err();
        assert!(matches!(error, DbError::Logic(_)), "{error:?}");
        assert_eq!(db.journal_len().unwrap(), 0);

        db.enable_domain(crate::db::Domain::Journal).unwrap();
        db.journal_record(&id, &note(JournalKind::Request, "ok"))
            .unwrap();
        assert_eq!(db.journal_len().unwrap(), 1);
    }

    #[test]
    fn recent_returns_the_newest_first() {
        let db = MemoryDb::open_in_memory().unwrap();
        for index in 0..5 {
            db.journal_record(
                &new_correlation_id(),
                &JournalNote::new(JournalKind::Request, "user", "ask", "ok", "trusted")
                    .with_payload(json!({"index": index})),
            )
            .unwrap();
        }
        let recent = db.journal_recent(3).unwrap();
        assert_eq!(recent.len(), 3);
        assert!(recent.windows(2).all(|pair| pair[0].seq > pair[1].seq));
    }

    #[test]
    fn the_sink_writes_into_the_named_chain() {
        // Порт — это то, чем пользуются верхние слои: им не нужен доступ к
        // базе, нужен приёмник.
        let db = MemoryDb::open_in_memory().unwrap();
        let id = new_correlation_id();
        JournalSink::record(&db, &id, &note(JournalKind::Request, "ok")).unwrap();
        assert_eq!(db.journal_chain(&id).unwrap().entries.len(), 1);
    }

    /// Список цепочек — это цепочки, а не строки: свежие сверху, шаги
    /// внутри в порядке записи.
    ///
    /// Плоский список событий пришлось бы группировать в интерфейсе, и там
    /// же пришлось бы решать, что считать одной просьбой. Решение остаётся
    /// за проекцией.
    #[test]
    fn recent_chains_are_grouped_newest_first() {
        let db = MemoryDb::open_in_memory().unwrap();
        let first = new_correlation_id();
        let second = new_correlation_id();
        db.journal_record(&first, &note(JournalKind::Request, "ok"))
            .unwrap();
        db.journal_record(&first, &note(JournalKind::Plan, "ok"))
            .unwrap();
        db.journal_record(&second, &note(JournalKind::Request, "ok"))
            .unwrap();

        let chains = db.journal_recent_chains(10).unwrap();
        assert_eq!(chains.len(), 2, "две просьбы — две цепочки");
        assert_eq!(chains[0].correlation_id, second, "свежая сверху");
        assert_eq!(chains[1].entries.len(), 2);
        assert_eq!(chains[1].entries[0].kind, JournalKind::Request);
        assert_eq!(chains[1].entries[1].kind, JournalKind::Plan);

        assert_eq!(db.journal_recent_chains(1).unwrap().len(), 1);
    }

    #[test]
    fn a_disabled_journal_is_reported_as_disabled() {
        // Отключённый домен отличается от сбоя базы: пользовательский
        // переключатель и поломка хранилища — разные вещи.
        let db = MemoryDb::open_in_memory().unwrap();
        db.disable_domain(crate::db::Domain::Journal).unwrap();
        let error = JournalSink::record(
            &db,
            &new_correlation_id(),
            &note(JournalKind::Request, "ok"),
        )
        .unwrap_err();
        assert_eq!(error, JournalError::Disabled);
    }
}
