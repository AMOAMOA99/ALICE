//! Prefetch-кольцо снимков: последний снимок готов к тому моменту, когда его
//! спросят.
//!
//! # Зачем
//!
//! Снимок экрана с распознаванием на настоящем столе стоит 2,6–4,3 с и
//! упирается в OCR, а не в захват (замер: `screen_ocr_probe`). Если человек
//! спрашивает «что на экране» несколько раз подряд, каждый вопрос заново
//! оплачивает ту же работу, хотя экран мог не измениться. Кольцо снимает в
//! фоне, а вызывающий читает последний готовый снимок.
//!
//! # Честные ограничения
//!
//! * **Частота — цель, а не обещание.** Неизменившийся кадр берётся из кэша за
//!   единицы миллисекунд, и тогда 3 Гц достижимы. Изменившийся кадр стоит
//!   секунды, и кольцо честно опускается до ~0,3 Гц, считая промахи в
//!   `overruns`. Очередь не строится: пропущенный кадр — это пропущенный кадр,
//!   а не долг.
//! * **Кольцо живёт, пока его читают.** Если `latest`/`fresh` не звали `idle`,
//!   поток выходит. Постоянный фоновый захват экрана — это не «оптимизация», а
//!   наблюдение за человеком; включать его навсегда нельзя. Поэтому `idle`
//!   короткий: серия вопросов длится секунды, а не полминуты.
//! * **Устаревший снимок не отдаётся как свежий.** `fresh` сверяет возраст;
//!   вызывающий решает, устраивает ли его задержка, а не кольцо.
//! * **Ждущий читатель не снимает сам.** `await_fresh` ждёт кадр от кольца
//!   вместо того, чтобы сделать второй захват параллельно: два снимка одного
//!   экрана — это вдвое больше работы, а не вдвое быстрее (замер: 3,3 с и 6,9 с
//!   вместо 0,4 с, когда кольцо и вызывающий распознавали одновременно).
//!
//! # Почему источник — замыкание
//!
//! Кольцу не нужен `Platform`: ему нужен способ получить снимок. Это делает
//! механизм проверяемым без экрана — в тестах источник синтетический, — и
//! избавляет от второй копии логики захвата.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::snapshot::ScreenSnapshot;

/// Шаг опроса, пока читатель ждёт кадр.
///
/// Мелкий шаг, а не «уснуть до конца периода»: кадр может появиться в любой
/// момент, и ждать его лишние 200 мс незачем.
const POLL_STEP: Duration = Duration::from_millis(20);

/// Как часто снимать и когда сдаваться.
#[derive(Clone, Debug)]
pub struct PrefetchConfig {
    /// Целевой период между началами снимков.
    pub interval: Duration,
    /// Сколько ждать читателя, прежде чем остановиться.
    pub idle: Duration,
}

impl Default for PrefetchConfig {
    fn default() -> Self {
        Self {
            // Три снимка в секунду — верхняя граница. Держится она только на
            // неподвижном экране: там кэш точного кадра отдаёт текст без
            // распознавания. На изменившемся экране один кадр стоит секунды
            // (замер: 2,6–5,0 с), и кольцо опускается до ~0,2–0,4 Гц, сообщая
            // об этом в `overruns`.
            interval: Duration::from_millis(300),
            // Чуть больше одного кадра при нынешней цене распознавания.
            // Меньше — и кольцо умирает между шагами задачи, а следующий
            // вопрос снова платит полный кадр; больше — и после последнего
            // чтения оно молотит OCR «на всякий случай», что уже наблюдение,
            // а не ускорение. Число связано с замером: если распознавание
            // станет быстрым, его надо пересмотреть, а не оставлять навсегда.
            idle: Duration::from_secs(6),
        }
    }
}

/// Что произошло с кольцом.
#[derive(Clone, Debug, Default)]
pub struct PrefetchStats {
    /// Сколько снимков сделано.
    pub frames: u64,
    /// Сколько раз снимок занял больше целевого периода.
    pub overruns: u64,
    /// Поток уже вышел.
    pub stopped: bool,
    /// Сколько занял последний снимок.
    pub last_elapsed: Duration,
    /// Возраст последнего снимка.
    pub age: Option<Duration>,
}

struct Shared {
    snapshot: Mutex<Option<(ScreenSnapshot, Instant)>>,
    last_read: Mutex<Instant>,
    stop: AtomicBool,
    stopped: AtomicBool,
    frames: AtomicU64,
    overruns: AtomicU64,
    last_elapsed_ms: AtomicU64,
}

impl Shared {
    fn touch(&self) {
        if let Ok(mut guard) = self.last_read.lock() {
            *guard = Instant::now();
        }
    }

    fn idle_for(&self) -> Duration {
        match self.last_read.lock() {
            Ok(guard) => guard.elapsed(),
            Err(poisoned) => poisoned.into_inner().elapsed(),
        }
    }

    fn read(&self) -> Option<(ScreenSnapshot, Duration)> {
        self.touch();
        let guard = match self.snapshot.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard
            .as_ref()
            .map(|(snapshot, at)| (snapshot.clone(), at.elapsed()))
    }
}

/// Фоновое кольцо снимков.
///
/// `Drop` останавливает поток, но не ждёт его: один снимок может идти сотни
/// миллисекунд, и блокировать выход из-за этого нельзя. Поток проверит флаг на
/// ближайшей итерации.
pub struct SnapshotRing {
    shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
    config: PrefetchConfig,
}

impl std::fmt::Debug for SnapshotRing {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SnapshotRing")
            .field("config", &self.config)
            .field("frames", &self.shared.frames.load(Ordering::Relaxed))
            .finish()
    }
}

impl SnapshotRing {
    /// Запустить кольцо с заданным источником снимков.
    pub fn start<F>(config: PrefetchConfig, mut source: F) -> Self
    where
        F: FnMut() -> ScreenSnapshot + Send + 'static,
    {
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(None),
            last_read: Mutex::new(Instant::now()),
            stop: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            frames: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
            last_elapsed_ms: AtomicU64::new(0),
        });
        let worker = Arc::clone(&shared);
        let interval = config.interval;
        let idle = config.idle;
        let handle = thread::Builder::new()
            .name("ixi-snapshot-ring".into())
            .spawn(move || {
                loop {
                    if worker.stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if worker.idle_for() >= idle {
                        break;
                    }
                    let started = Instant::now();
                    let snapshot = source();
                    let elapsed = started.elapsed();
                    if let Ok(mut guard) = worker.snapshot.lock() {
                        *guard = Some((snapshot, Instant::now()));
                    }
                    worker.frames.fetch_add(1, Ordering::Relaxed);
                    worker
                        .last_elapsed_ms
                        .store(elapsed.as_millis() as u64, Ordering::Relaxed);
                    if elapsed > interval {
                        worker.overruns.fetch_add(1, Ordering::Relaxed);
                    }
                    // Ждём остаток периода короткими шагами: иначе остановка
                    // ждала бы весь период, а при долгом периоде это заметно.
                    // Медленный снимок не спит вовсе — но и не живёт вечно:
                    // его останавливает `idle`, а не пауза.
                    let mut remaining = interval.saturating_sub(elapsed);
                    while !remaining.is_zero() {
                        if worker.stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let step = remaining.min(Duration::from_millis(20));
                        thread::sleep(step);
                        remaining -= step;
                    }
                }
                worker.stopped.store(true, Ordering::Relaxed);
            })
            .ok();
        Self {
            shared,
            handle,
            config,
        }
    }

    /// Последний снимок и его возраст. Отмечает, что кольцо читают.
    pub fn latest(&self) -> Option<(ScreenSnapshot, Duration)> {
        self.shared.read()
    }

    /// Последний снимок, если он не старше `max_age`.
    ///
    /// Возраст сверяется здесь, а не у вызывающего: иначе каждый вызывающий
    /// заводил бы своё правило «достаточно свежий» и они бы разошлись.
    pub fn fresh(&self, max_age: Duration) -> Option<ScreenSnapshot> {
        self.shared
            .read()
            .and_then(|(snapshot, age)| (age <= max_age).then_some(snapshot))
    }

    /// Возраст, после которого снимок считается старым.
    ///
    /// Это ровно один цикл кольца: период, если снимок укладывается в него, и
    /// длительность самого снимка, если нет. Не «период × 2» и не выдуманное
    /// число: на неподвижном экране цикл равен периоду (кадр из кэша), при
    /// медленном OCR он растёт вместе с распознаванием.
    pub fn freshness(&self) -> Duration {
        self.config.interval.max(Duration::from_millis(
            self.shared.last_elapsed_ms.load(Ordering::Relaxed),
        ))
    }

    /// Свежий снимок, при необходимости — с ожиданием следующего кадра.
    ///
    /// `None` возвращается только в двух случаях: кольцо остановилось или не
    /// успело за `timeout`. Решение «снимать самому» остаётся за вызывающим:
    /// кольцо не делает второй захват за него.
    ///
    /// Ожидание считается чтением (`fresh` отмечает его) — иначе `idle`
    /// остановил бы кольцо ровно в тот момент, когда у него просят кадр.
    pub fn await_fresh(&self, timeout: Duration) -> Option<ScreenSnapshot> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(snapshot) = self.fresh(self.freshness()) {
                return Some(snapshot);
            }
            if self.shared.stopped.load(Ordering::Relaxed) || Instant::now() >= deadline {
                return None;
            }
            thread::sleep(POLL_STEP);
        }
    }

    /// Конфигурация кольца.
    pub fn config(&self) -> &PrefetchConfig {
        &self.config
    }

    /// Статистика: сколько снято, сколько раз не успели, жив ли поток.
    pub fn stats(&self) -> PrefetchStats {
        let age = self
            .shared
            .snapshot
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(|(_, at)| at.elapsed()));
        PrefetchStats {
            frames: self.shared.frames.load(Ordering::Relaxed),
            overruns: self.shared.overruns.load(Ordering::Relaxed),
            stopped: self.shared.stopped.load(Ordering::Relaxed),
            last_elapsed: Duration::from_millis(
                self.shared.last_elapsed_ms.load(Ordering::Relaxed),
            ),
            age,
        }
    }

    /// Попросить поток выйти. Повторный вызов ничего не делает.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for SnapshotRing {
    fn drop(&mut self) {
        self.stop();
        // Не ждём: см. документацию типа. Поток не держит ничего, что нужно
        // вызывающему после выхода.
        if let Some(handle) = self.handle.take() {
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use ixi_platform::CaptureTarget;

    /// Пустой снимок: содержимое в тестах не важно, важен факт съёмки.
    fn snapshot(taken_at: u64) -> ScreenSnapshot {
        ScreenSnapshot {
            taken_at,
            elapsed: Duration::ZERO,
            monitors: Vec::new(),
            target: CaptureTarget::Primary,
            active: None,
            windows: Vec::new(),
            ocr: None,
            elements: Vec::new(),
            sources: Vec::new(),
        }
    }

    /// Конфигурация с явным периодом и простоем.
    fn config(interval_ms: u64, idle_ms: u64) -> PrefetchConfig {
        PrefetchConfig {
            interval: Duration::from_millis(interval_ms),
            idle: Duration::from_millis(idle_ms),
        }
    }

    /// Дождаться первого кадра, чтобы дальше проверять уже готовое кольцо.
    fn wait_first_frame(ring: &SnapshotRing) {
        let deadline = Instant::now() + Duration::from_secs(2);
        while ring.stats().frames == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(ring.stats().frames >= 1, "кольцо не сняло ни одного кадра");
    }

    #[test]
    fn the_ring_serves_the_last_snapshot() {
        let ring = SnapshotRing::start(config(10, 5_000), || snapshot(7));
        wait_first_frame(&ring);
        let (served, age) = ring.latest().expect("снимок");
        assert_eq!(served.taken_at, 7);
        assert!(age < Duration::from_secs(1), "возраст {age:?}");
    }

    #[test]
    fn a_stale_snapshot_is_not_offered_as_fresh() {
        let ring = SnapshotRing::start(config(10, 5_000), || snapshot(1));
        wait_first_frame(&ring);
        // Возраст строго больше нуля: «свежий на 0 мс» не бывает.
        assert!(ring.fresh(Duration::ZERO).is_none());
        assert!(ring.fresh(Duration::from_secs(5)).is_some());
    }

    /// Ждущий читатель получает кадр, а не снимает второй экран сам.
    #[test]
    fn a_caller_waits_for_the_first_frame_instead_of_capturing_itself() {
        let ring = SnapshotRing::start(config(10, 5_000), || {
            thread::sleep(Duration::from_millis(120));
            snapshot(3)
        });
        // Кадра ещё нет: `fresh` вернул бы `None`, а ждущий получает первый.
        assert!(ring.fresh(Duration::from_secs(5)).is_none());
        let served = ring.await_fresh(Duration::from_secs(2)).expect("кадр");
        assert_eq!(served.taken_at, 3);
        // Второй запрос сразу после первого ждёт уже готовый кадр.
        let started = Instant::now();
        assert!(ring.await_fresh(Duration::from_secs(2)).is_some());
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "готовый кадр ждали {:?}",
            started.elapsed()
        );
    }

    /// «Свежий» — это один цикл кольца, а не выдуманное число.
    #[test]
    fn freshness_covers_exactly_one_cycle() {
        let ring = SnapshotRing::start(config(50, 5_000), || {
            thread::sleep(Duration::from_millis(80));
            snapshot(1)
        });
        // До первого кадра цикл равен целевому периоду: обещать больше нечего.
        assert_eq!(ring.freshness(), Duration::from_millis(50));
        wait_first_frame(&ring);
        // Снимок дольше периода — цикл равен длительности снимка, а не
        // периоду: иначе «свежим» назывался бы кадр, которого не может быть.
        assert!(
            ring.freshness() >= Duration::from_millis(80),
            "цикл {:?}",
            ring.freshness()
        );
    }

    /// Остановленное кольцо не держит вызывающего: пусто — и сразу.
    #[test]
    fn a_stopped_ring_does_not_make_the_caller_wait_for_nothing() {
        let ring = SnapshotRing::start(config(10, 20), || snapshot(1));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ring.stats().stopped && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(ring.stats().stopped);
        // Снимок успел устареть, пока мы ждали остановки: свежего нет.
        thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        assert!(ring.await_fresh(Duration::from_secs(5)).is_none());
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "ждали впустую {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn the_ring_stops_when_nobody_reads_it() {
        let ring = SnapshotRing::start(config(10, 40), || snapshot(1));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ring.stats().stopped && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(ring.stats().stopped, "кольцо не остановилось без читателя");
    }

    #[test]
    fn reading_keeps_the_ring_alive() {
        let ring = SnapshotRing::start(config(10, 60), || snapshot(1));
        for _ in 0..10 {
            thread::sleep(Duration::from_millis(15));
            let _ = ring.latest();
        }
        assert!(!ring.stats().stopped, "кольцо уснуло, хотя его читали");
        assert!(ring.stats().frames >= 3, "кадров: {}", ring.stats().frames);
    }

    #[test]
    fn a_slow_source_is_reported_as_overrun() {
        let ring = SnapshotRing::start(config(5, 5_000), || {
            thread::sleep(Duration::from_millis(30));
            snapshot(1)
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while ring.stats().overruns == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        // Медленный источник — не ошибка, но и не «держим 3 Гц»: счётчик
        // существует, чтобы это было видно, а не выяснялось по ощущениям.
        assert!(ring.stats().overruns >= 1);
        assert!(ring.stats().frames >= 1);
    }

    #[test]
    fn stopping_twice_is_harmless() {
        let ring = SnapshotRing::start(config(10, 5_000), || snapshot(1));
        ring.stop();
        ring.stop();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !ring.stats().stopped && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(ring.stats().stopped);
    }
}
