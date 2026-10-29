//! Супервизор воркеров: перезапуск с нарастающей паузой.
//!
//! Зачем отдельный механизм. Тяжёлый воркер (локальная модель, OCR, синтез)
//! падает по причинам, которые снаружи не видны: нет памяти, битый файл
//! модели, драйвер. Пока падение не отличено от «ещё не запускали», каждый
//! следующий запрос платит полную цену неудачного запуска — а это десятки
//! секунд, — и человек ждёт впустую, не понимая, что происходит.
//!
//! Правило простое: **пауза между попытками растёт, а после серии неудач
//! перестаёт расти**. Попытки не прекращаются навсегда (иначе сбой драйвера
//! убил бы модель до перезапуска приложения), но и не повторяются в цикле:
//! потолок паузы — это и есть бюджет частоты. На вопрос «сколько раз уже
//! пробовали» отвечает [`WorkerSupervisor::attempts`], чтобы вызывающий мог
//! сказать это человеку, а не молчать.
//!
//! Время передаётся параметром, а не берётся внутри: иначе паузы проверялись
//! бы сном в тестах, а такие тесты либо медленные, либо мигающие.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Пауза перед первой повторной попыткой.
pub const BASE_DELAY: Duration = Duration::from_secs(1);

/// Потолок паузы: после него частота попыток больше не снижается.
pub const MAX_DELAY: Duration = Duration::from_secs(60);

/// После скольких неудач подряд пауза перестаёт расти.
pub const ATTEMPTS_BEFORE_CAP: u32 = 6;

/// Можно ли пробовать запуск прямо сейчас.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    /// Пробовать можно.
    Now,
    /// Рано: следующая попытка не раньше чем через `delay`.
    ///
    /// `attempt` — сколько неудач подряд уже было, включая последнюю. По нему
    /// видно, что это не первый сбой, и человеку можно сказать правду.
    Wait {
        /// Сколько осталось до следующей попытки.
        delay: Duration,
        /// Неудач подряд на момент решения.
        attempt: u32,
    },
}

/// Учёт перезапусков по именам воркеров.
#[derive(Debug)]
pub struct WorkerSupervisor {
    base: Duration,
    max_delay: Duration,
    attempts_before_cap: u32,
    workers: HashMap<String, Worker>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Worker {
    /// Неудач подряд.
    attempts: u32,
    /// Когда можно пробовать снова.
    next_at: Option<Instant>,
}

impl Default for WorkerSupervisor {
    fn default() -> Self {
        Self::with_policy(BASE_DELAY, MAX_DELAY, ATTEMPTS_BEFORE_CAP)
    }
}

impl WorkerSupervisor {
    /// Супервизор с политикой по умолчанию (1 с → 60 с, шесть ступеней).
    pub fn new() -> Self {
        Self::default()
    }

    /// Супервизор с явной политикой.
    ///
    /// `attempts_before_cap` не «сколько попыток разрешено», а «после скольких
    /// пауза перестаёт расти»: жёсткого предела попыток нет намеренно — сбой
    /// драйвера не должен отключать модель до перезапуска приложения.
    pub fn with_policy(base: Duration, max_delay: Duration, attempts_before_cap: u32) -> Self {
        let base = if base.is_zero() { BASE_DELAY } else { base };
        let max_delay = max_delay.max(base);
        Self {
            base,
            max_delay,
            attempts_before_cap: attempts_before_cap.max(1),
            workers: HashMap::new(),
        }
    }

    /// Можно ли пробовать запуск сейчас.
    pub fn allow(&self, name: &str, now: Instant) -> Restart {
        let Some(worker) = self.workers.get(name) else {
            return Restart::Now;
        };
        match worker.next_at {
            Some(at) if now < at => Restart::Wait {
                delay: at.saturating_duration_since(now),
                attempt: worker.attempts,
            },
            _ => Restart::Now,
        }
    }

    /// Попытка запуска провалилась: посчитать и сказать, когда следующая.
    pub fn record_failure(&mut self, name: &str, now: Instant) -> Restart {
        let worker = self.workers.entry(name.to_string()).or_default();
        worker.attempts = worker.attempts.saturating_add(1);
        let attempts = worker.attempts;
        let delay = self.delay_for(attempts);
        if let Some(worker) = self.workers.get_mut(name) {
            worker.next_at = Some(now + delay);
        }
        Restart::Wait {
            delay,
            attempt: attempts,
        }
    }

    /// Запуск удался: счётчик и пауза снимаются.
    ///
    /// Успех стирает историю, а не уменьшает её: «падал три раза, потом
    /// заработал» — это уже не проблема, и следующая пауза должна начинаться
    /// с базовой, а не с четвёртой ступени.
    pub fn record_success(&mut self, name: &str) {
        self.workers.remove(name);
    }

    /// Сколько неудач подряд у воркера.
    pub fn attempts(&self, name: &str) -> u32 {
        self.workers.get(name).map(|w| w.attempts).unwrap_or(0)
    }

    /// Пауза перед попыткой номер `attempt` (1 — первая повторная).
    fn delay_for(&self, attempt: u32) -> Duration {
        let step = attempt.min(self.attempts_before_cap).saturating_sub(1);
        // `checked_mul` вместо `<<`: при большом `step` сдвиг переполнился бы
        // молча, и пауза стала бы крошечной — то есть политика превратилась
        // бы в свою противоположность.
        let factor = 1u32.checked_shl(step).unwrap_or(u32::MAX);
        self.base
            .checked_mul(factor)
            .unwrap_or(self.max_delay)
            .min(self.max_delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: Duration = Duration::from_millis(100);
    const MAX: Duration = Duration::from_millis(800);

    fn supervisor() -> WorkerSupervisor {
        WorkerSupervisor::with_policy(BASE, MAX, 4)
    }

    /// Пауза растёт и упирается в потолок, а не растёт бесконечно.
    #[test]
    fn the_delay_grows_and_then_stops_growing() {
        let mut supervisor = supervisor();
        let now = Instant::now();
        let mut delays = Vec::new();
        for _ in 0..6 {
            if let Restart::Wait { delay, .. } = supervisor.record_failure("model", now) {
                delays.push(delay);
            }
        }
        assert_eq!(
            delays,
            vec![
                Duration::from_millis(100),
                Duration::from_millis(200),
                Duration::from_millis(400),
                Duration::from_millis(800),
                Duration::from_millis(800),
                Duration::from_millis(800),
            ],
            "растёт до потолка и остаётся на нём"
        );
    }

    /// До истечения паузы запуск не разрешается.
    #[test]
    fn a_restart_waits_for_its_pause() {
        let mut supervisor = supervisor();
        let now = Instant::now();
        assert_eq!(supervisor.allow("model", now), Restart::Now);
        supervisor.record_failure("model", now);

        let early = now + Duration::from_millis(50);
        assert!(matches!(
            supervisor.allow("model", early),
            Restart::Wait { .. }
        ));
        let after = now + Duration::from_millis(100);
        assert_eq!(supervisor.allow("model", after), Restart::Now);
    }

    /// Успех стирает историю: следующая пауза снова базовая.
    #[test]
    fn a_success_forgets_the_failures() {
        let mut supervisor = supervisor();
        let now = Instant::now();
        supervisor.record_failure("model", now);
        supervisor.record_failure("model", now);
        assert_eq!(supervisor.attempts("model"), 2);

        supervisor.record_success("model");
        assert_eq!(supervisor.attempts("model"), 0);
        assert_eq!(supervisor.allow("model", now), Restart::Now);
        assert_eq!(
            supervisor.record_failure("model", now),
            Restart::Wait {
                delay: BASE,
                attempt: 1
            },
            "после успеха счёт начинается заново"
        );
    }

    /// Воркеры не мешают друг другу: падение модели не блокирует распознавание.
    #[test]
    fn one_worker_does_not_block_another() {
        let mut supervisor = supervisor();
        let now = Instant::now();
        for _ in 0..3 {
            supervisor.record_failure("model", now);
        }
        assert!(matches!(
            supervisor.allow("model", now),
            Restart::Wait { .. }
        ));
        assert_eq!(supervisor.allow("ocr", now), Restart::Now);
    }

    /// Пауза не переполняется: большое число ступеней не даёт нулевую задержку.
    #[test]
    fn a_huge_attempt_count_still_yields_the_cap() {
        let supervisor = WorkerSupervisor::with_policy(BASE, MAX, u32::MAX);
        assert_eq!(supervisor.delay_for(u32::MAX), MAX);
    }
}
