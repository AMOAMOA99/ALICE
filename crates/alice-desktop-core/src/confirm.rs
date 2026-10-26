//! Запрос подтверждения у пользователя (Фаза 0, PDP).
//!
//! Проверка разрешений отвечает на вопрос «можно ли выполнять действие».
//! Здесь — второй вопрос: «а человек это видел и согласился?». Ответ
//! пользователя меняет происхождение действия на [`Provenance::UserConfirmed`]:
//! после этого действие считается осознанным, а не выросшим из чужого текста.
//!
//! Поток устроен так:
//!
//! 1. Ядро обнаруживает, что действие требует подтверждения, и кладёт
//!    запрос в очередь (`PendingConfirmation`).
//! 2. Интерфейс показывает человеку, что именно произойдёт, и откуда
//!    это взялось (просьба пользователя или внешние данные).
//! 3. Человек отвечает: `permission_answer`.
//! 4. Подтверждение доставляется ожидающему вызову, и действие выполняется
//!    — либо отменяется, если человек сказал «нет».
//!
//! Очередь ограничена по размеру: подтверждения не копятся, если
//! интерфейс не отвечает. Иначе накопленные запросы превратились бы в
//! очередь опасных действий, которые выполнятся позже и без контекста.

use std::sync::{Arc, Condvar, Mutex};

use alice_security::Provenance;

/// Запрос подтверждения, ожидающий ответа пользователя.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingConfirmation {
    /// Идентификатор запроса (для ответа пользователя).
    pub id: u64,
    /// Что именно собираются сделать (описание действия).
    pub description: String,
    /// Почему требуется подтверждение.
    pub reason: String,
    /// Имя инструмента.
    pub action: String,
    /// Класс риска: `safe`, `significant`, `dangerous`.
    pub risk: String,
    /// Происхождение инструкции: `trusted` или `untrusted`.
    ///
    /// Интерфейс показывает это явно: если действие выросло из веб-страницы,
    /// человек должен знать, что подтверждает чужой текст, а не его просьбу.
    pub provenance: String,
    /// Время запроса (мс Unix).
    pub at_ms: i64,
}

/// Ответ пользователя на запрос подтверждения.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmationAnswer {
    /// Пользователь разрешил действие.
    Allow,
    /// Пользователь отказал.
    Deny,
}

/// Внутреннее состояние одного ожидающего подтверждения.
#[derive(Debug, Clone)]
struct Waiter {
    id: u64,
    description: String,
    reason: String,
    action: String,
    risk: String,
    provenance: Provenance,
    at_ms: i64,
    /// Ответ пользователя: `None` — ждём.
    answer: Option<ConfirmationAnswer>,
}

/// Очередь подтверждений: ядро просит, интерфейс отвечает.
#[derive(Debug)]
pub struct Confirmations {
    /// Ожидающие подтверждения и ответы на них.
    waiters: Mutex<Vec<Waiter>>,
    /// Сигнал ожидания: ответ меняет состояние очереди.
    signal: Condvar,
    /// Следующий идентификатор запроса.
    next_id: Mutex<u64>,
    /// Поток, ожидающий ответа (для опроса из интерфейса).
    waiting: Mutex<Option<Arc<Waiter>>>,
}

impl Default for Confirmations {
    fn default() -> Self {
        Self::new()
    }
}

/// Максимум ожидающих подтверждений: больше — значит интерфейс не отвечает.
const MAX_PENDING: usize = 8;

impl Confirmations {
    /// Новая очередь подтверждений.
    pub fn new() -> Self {
        Self {
            waiters: Mutex::new(Vec::new()),
            signal: Condvar::new(),
            next_id: Mutex::new(1),
            waiting: Mutex::new(None),
        }
    }

    /// Ждёт ответа пользователя по действию.
    ///
    /// Возвращает `None`, если ответ не пришёл за `timeout` — тогда действие
    /// не выполняется. Молчаливое ожидание без границы означало бы, что
    /// программа зависнет навечно.
    pub fn await_answer(
        &self,
        action: &str,
        risk: &str,
        provenance: Provenance,
        reason: &str,
        description: &str,
        timeout: std::time::Duration,
    ) -> Option<ConfirmationAnswer> {
        let id = {
            let mut next = self.next_id.lock().unwrap_or_else(|e| e.into_inner());
            let id = *next;
            *next += 1;
            id
        };
        let waiter = Arc::new(Waiter {
            id,
            description: description.to_string(),
            reason: reason.to_string(),
            action: action.to_string(),
            risk: risk.to_string(),
            provenance,
            at_ms: now_ms(),
            answer: None,
        });
        {
            let mut waiters = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
            // Очередь переполнена: интерфейс не отвечает, отвечаем отказом.
            if waiters.len() >= MAX_PENDING {
                return None;
            }
            waiters.push((*waiter).clone());
        }
        *self.waiting.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::clone(&waiter));

        // Ждём ответа: либо пользователь ответил, либо истекло время.
        let deadline = std::time::Instant::now() + timeout;
        let mut waiters = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if let Some(answer) = self.answer_of(&mut waiters, id) {
                self.remove_waiter(&mut waiters, id);
                *self.waiting.lock().unwrap_or_else(|e| e.into_inner()) = None;
                return Some(answer);
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                self.remove_waiter(&mut waiters, id);
                *self.waiting.lock().unwrap_or_else(|e| e.into_inner()) = None;
                return None;
            }
            let (guard, _timeout) = self
                .signal
                .wait_timeout(waiters, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            waiters = guard;
        }
    }

    /// Ответ пользователя на ожидающий запрос.
    ///
    /// `id` — идентификатор запроса. Неизвестный идентификатор — отказ:
    /// подтверждать то, чего не было запрошено, нельзя.
    pub fn answer(&self, id: u64, answer: ConfirmationAnswer) -> bool {
        let mut waiters = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        let mut found = false;
        for waiter in waiters.iter_mut() {
            if waiter.id == id && waiter.answer.is_none() {
                waiter.answer = Some(answer);
                found = true;
                break;
            }
        }
        drop(waiters);
        if found {
            // будим ожидающий поток
            self.signal.notify_all();
        }
        found
    }

    /// Ожидающие подтверждения (для интерфейса).
    pub fn pending(&self) -> Vec<PendingConfirmation> {
        let waiters = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        waiters
            .iter()
            .map(|waiter| PendingConfirmation {
                id: waiter.id,
                description: waiter.description.clone(),
                reason: waiter.reason.clone(),
                action: waiter.action.clone(),
                risk: waiter.risk.clone(),
                provenance: waiter.provenance.as_str().to_string(),
                at_ms: waiter.at_ms,
            })
            .collect()
    }

    /// Есть ли ожидающий запрос (для опроса без задержки).
    pub fn has_pending(&self) -> bool {
        !self
            .waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Найти ответ по идентификатору.
    fn answer_of(&self, waiters: &mut [Waiter], id: u64) -> Option<ConfirmationAnswer> {
        waiters
            .iter()
            .find(|waiter| waiter.id == id)
            .and_then(|waiter| waiter.answer)
    }

    /// Убрать ожидающий запрос из очереди.
    fn remove_waiter(&self, waiters: &mut Vec<Waiter>, id: u64) {
        waiters.retain(|waiter| waiter.id != id);
    }
}

/// Текущее время (мс Unix).
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;

    #[test]
    fn allow_answer_unblocks_the_waiter() {
        let confirmations = Arc::new(Confirmations::new());
        let worker = Arc::clone(&confirmations);
        let handle = std::thread::spawn(move || {
            worker.await_answer(
                "ui.click",
                "significant",
                Provenance::Untrusted,
                "внешние данные",
                "клик по ссылке",
                std::time::Duration::from_secs(5),
            )
        });
        // Ждём, пока запрос появится в очереди.
        let mut waited = 0;
        while !confirmations.has_pending() && waited < 100 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            waited += 1;
        }
        let pending = confirmations.pending();
        assert_eq!(pending.len(), 1, "запрос должен появиться в очереди");
        assert_eq!(pending[0].action, "ui.click");
        assert_eq!(pending[0].provenance, "untrusted");
        assert!(confirmations.answer(pending[0].id, ConfirmationAnswer::Allow));
        assert_eq!(
            handle.join().expect("поток"),
            Some(ConfirmationAnswer::Allow)
        );
        assert!(!confirmations.has_pending());
    }

    #[test]
    fn deny_answer_cancels_the_action() {
        let confirmations = Arc::new(Confirmations::new());
        let worker = Arc::clone(&confirmations);
        let handle = std::thread::spawn(move || {
            worker.await_answer(
                "note.create",
                "significant",
                Provenance::Trusted,
                "нужно подтверждение",
                "создать заметку",
                std::time::Duration::from_secs(5),
            )
        });
        let mut waited = 0;
        while !confirmations.has_pending() && waited < 100 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            waited += 1;
        }
        let id = confirmations.pending()[0].id;
        assert!(confirmations.answer(id, ConfirmationAnswer::Deny));
        assert_eq!(
            handle.join().expect("поток"),
            Some(ConfirmationAnswer::Deny)
        );
    }

    #[test]
    fn timeout_means_no_answer_and_no_action() {
        let confirmations = Confirmations::new();
        let answer = confirmations.await_answer(
            "ui.click",
            "significant",
            Provenance::Untrusted,
            "внешние данные",
            "клик",
            std::time::Duration::from_millis(50),
        );
        assert_eq!(answer, None, "без ответа действие не выполняется");
        assert!(!confirmations.has_pending());
    }

    #[test]
    fn unknown_id_is_not_confirmed() {
        let confirmations = Confirmations::new();
        assert!(!confirmations.answer(999, ConfirmationAnswer::Allow));
    }
}
