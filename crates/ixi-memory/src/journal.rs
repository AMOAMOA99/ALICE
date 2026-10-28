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

/// Шаг цепочки запроса.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalKind {
    /// Запрос: что попросили (и откуда — из доверенного канала или нет).
    Request,
    /// План: во что запрос разложен.
    Plan,
    /// Решение: что выбрано и почему (включая отказ по разрешениям).
    Decision,
    /// Действие: вызов инструмента.
    Action,
    /// Проверка: чем закончилось и совпало ли с ожиданием.
    Verify,
    /// Опыт: что стоит запомнить на будущее.
    Experience,
    /// Навык: во что опыт превратился.
    Skill,
}

impl JournalKind {
    /// Имя шага (как оно лежит в базе).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Plan => "plan",
            Self::Decision => "decision",
            Self::Action => "action",
            Self::Verify => "verify",
            Self::Experience => "experience",
            Self::Skill => "skill",
        }
    }

    /// Разбор имени шага.
    ///
    /// # Errors
    /// `DbError::Logic`, если имя неизвестно: неизвестный шаг в журнале —
    /// это не «пусто», а данные, которые нельзя прочитать правильно.
    pub fn parse(value: &str) -> Result<Self, DbError> {
        match value.trim().to_ascii_lowercase().as_str() {
            "request" => Ok(Self::Request),
            "plan" => Ok(Self::Plan),
            "decision" => Ok(Self::Decision),
            "action" => Ok(Self::Action),
            "verify" => Ok(Self::Verify),
            "experience" => Ok(Self::Experience),
            "skill" => Ok(Self::Skill),
            other => Err(DbError::Logic(format!("неизвестный шаг журнала '{other}'"))),
        }
    }

    /// Все шаги в порядке цепочки.
    pub fn all() -> [Self; 7] {
        [
            Self::Request,
            Self::Plan,
            Self::Decision,
            Self::Action,
            Self::Verify,
            Self::Experience,
            Self::Skill,
        ]
    }
}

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

/// Черновик события: что знает вызывающий.
///
/// Время и порядок в черновике не задаются — их ставит база
/// ([`MemoryDb::journal_record`]). У события в одну миллисекунду время
/// одинаковое, поэтому порядок обязан приходить от `seq`, а не от часов
/// вызывающего.
#[derive(Debug, Clone)]
pub struct JournalNote<'a> {
    /// Идентификатор цепочки: связывает все события одного запроса.
    pub correlation_id: &'a str,
    /// Шаг цепочки.
    pub kind: JournalKind,
    /// Кто: `user`, `agent`, `tool`, канал.
    pub actor: &'a str,
    /// О чём: имя инструмента, команда, файл.
    pub subject: &'a str,
    /// Чем кончилось: `ok`, `denied`, `failed`, `skipped`.
    pub status: &'a str,
    /// Происхождение данных: `trusted`, `untrusted`, `user_confirmed`.
    pub provenance: &'a str,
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
    /// # Errors
    /// `DbError::Logic`, если домен `journal` отключён пользователем, и
    /// ошибки SQLite.
    pub fn journal_record(&self, note: JournalNote<'_>) -> Result<i64, DbError> {
        self.journal_append(&JournalEntry {
            seq: 0,
            correlation_id: note.correlation_id.to_string(),
            kind: note.kind,
            at_ms: now_millis(),
            actor: note.actor.to_string(),
            subject: note.subject.to_string(),
            status: note.status.to_string(),
            provenance: note.provenance.to_string(),
            payload: note.payload,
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

    /// Черновик события для теста: цепочка, шаг и статус меняются, остальное
    /// одинаково, чтобы тест говорил о порядке, а не о данных.
    fn note<'a>(correlation: &'a str, kind: JournalKind, status: &'a str) -> JournalNote<'a> {
        JournalNote {
            correlation_id: correlation,
            kind,
            actor: "agent",
            subject: "screen.see",
            status,
            provenance: "trusted",
            payload: json!({}),
        }
    }

    #[test]
    fn a_chain_keeps_the_order_it_was_written_in() {
        let db = MemoryDb::open_in_memory().unwrap();
        let id = new_correlation_id();
        for kind in JournalKind::all() {
            db.journal_record(note(&id, kind, "ok")).unwrap();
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
        db.journal_record(note(&first, JournalKind::Request, "ok"))
            .unwrap();
        db.journal_record(note(&second, JournalKind::Request, "ok"))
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
        db.journal_record(note(&id, JournalKind::Action, "ok"))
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
        db.journal_record(note(&id, JournalKind::Request, "ok"))
            .unwrap();
        db.journal_record(note(&id, JournalKind::Action, "denied"))
            .unwrap();
        db.journal_record(note(&id, JournalKind::Verify, "failed"))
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
        db.journal_record(JournalNote {
            correlation_id: &id,
            kind: JournalKind::Decision,
            actor: "agent",
            subject: "plan",
            status: "ok",
            provenance: "trusted",
            payload: json!({"steps": 3, "note": "по правилу"}),
        })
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
            .journal_record(note(&id, JournalKind::Request, "ok"))
            .unwrap_err();
        assert!(matches!(error, DbError::Logic(_)), "{error:?}");
        assert_eq!(db.journal_len().unwrap(), 0);

        db.enable_domain(crate::db::Domain::Journal).unwrap();
        db.journal_record(note(&id, JournalKind::Request, "ok"))
            .unwrap();
        assert_eq!(db.journal_len().unwrap(), 1);
    }

    #[test]
    fn recent_returns_the_newest_first() {
        let db = MemoryDb::open_in_memory().unwrap();
        for index in 0..5 {
            db.journal_record(JournalNote {
                correlation_id: &new_correlation_id(),
                kind: JournalKind::Request,
                actor: "user",
                subject: "ask",
                status: "ok",
                provenance: "trusted",
                payload: json!({"index": index}),
            })
            .unwrap();
        }
        let recent = db.journal_recent(3).unwrap();
        assert_eq!(recent.len(), 3);
        assert!(recent.windows(2).all(|pair| pair[0].seq > pair[1].seq));
    }
}
