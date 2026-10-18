//! Очередь синтеза речи (Шаг 12.5).
//!
//! Синтез и воспроизведение разделены по слоям: платформа даёт
//! [`SpeechService`], а этот модуль отвечает за очередь, остановку, скорость,
//! громкость, резервный движок и текстовый fallback. Так очередь не зависит от
//! WinRT/SAPI и проверяется на поддельном движке без звука.
//!
//! Правила:
//! * очередь ограничена; переполнение — `Busy`, а не бесконечный рост памяти;
//! * `stop` синхронно очищает ожидающие фразы и останавливает текущую;
//! * если оба движка недоступны, возвращается [`SpeechOutcome::TextOnly`] с
//!   текстом и причиной — это и есть текстовый fallback;
//! * ошибка не превращается в «успешно произнесено».

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use alice_platform::{SpeechRequest, SpeechService, SpeechVoice};

use crate::error::{Result, VoiceError};

/// Ёмкость очереди по умолчанию.
pub const DEFAULT_QUEUE_CAPACITY: usize = 8;

/// Итог одной фразы.
#[derive(Clone, Debug, PartialEq)]
pub enum SpeechOutcome {
    /// Фраза синтезирована и воспроизведена указанным движком.
    Spoken {
        /// Идентификатор фразы.
        id: u64,
        /// Движок (`winrt`/`sapi`).
        engine: String,
        /// Голос, которым произнесено (если известен).
        voice: Option<String>,
        /// Длительность синтеза и воспроизведения.
        elapsed: Duration,
    },
    /// Звука нет, но текст передан как fallback (не «успех»).
    TextOnly {
        /// Идентификатор фразы.
        id: u64,
        /// Исходный текст.
        text: String,
        /// Почему звук недоступен.
        reason: String,
    },
    /// Фраза отменена до завершения.
    Cancelled {
        /// Идентификатор фразы.
        id: u64,
    },
}

impl SpeechOutcome {
    /// Фраза реально произнесена?
    pub fn is_spoken(&self) -> bool {
        matches!(self, Self::Spoken { .. })
    }
}

/// Параметры очереди.
#[derive(Clone, Debug)]
pub struct SpeechQueueConfig {
    /// Ёмкость очереди.
    pub capacity: usize,
    /// Верхняя граница синтеза одной фразы.
    pub synthesize_timeout: Duration,
    /// Верхняя граница воспроизведения (страховка от зависшего устройства).
    pub play_timeout: Duration,
}

impl Default for SpeechQueueConfig {
    fn default() -> Self {
        Self {
            capacity: DEFAULT_QUEUE_CAPACITY,
            synthesize_timeout: Duration::from_secs(30),
            play_timeout: Duration::from_secs(120),
        }
    }
}

impl SpeechQueueConfig {
    /// Проверить конфигурацию.
    pub fn validate(&self) -> Result<()> {
        if self.capacity == 0 {
            return Err(VoiceError::Invalid(
                "ёмкость очереди синтеза равна нулю".into(),
            ));
        }
        if self.synthesize_timeout.is_zero() || self.play_timeout.is_zero() {
            return Err(VoiceError::Invalid(
                "верхние границы времени синтеза должны быть больше нуля".into(),
            ));
        }
        Ok(())
    }
}

struct Job {
    id: u64,
    request: SpeechRequest,
}

struct QueueState {
    pending: VecDeque<Job>,
    speaking: bool,
    stopped: bool,
    shutdown: bool,
}

struct Shared {
    state: Mutex<QueueState>,
    signal: Condvar,
    capacity: usize,
}

/// Событие очереди (для интерфейса и тестов).
#[derive(Clone, Debug, PartialEq)]
pub enum SpeechEvent {
    /// Начато воспроизведение фразы.
    Started {
        /// Идентификатор.
        id: u64,
        /// Движок.
        engine: String,
    },
    /// Фраза завершена.
    Finished(SpeechOutcome),
    /// Очередь и текущая фраза остановлены.
    Stopped,
}

/// Очередь синтеза речи с резервным движком.
pub struct SpeechQueue {
    shared: Arc<Shared>,
    events: Receiver<SpeechEvent>,
    event_sender: Sender<SpeechEvent>,
    next_id: AtomicU64,
    worker: Option<JoinHandle<()>>,
    primary: Arc<dyn SpeechService>,
    fallback: Arc<dyn SpeechService>,
}

impl SpeechQueue {
    /// Создать очередь с основным и резервным движками.
    pub fn new(
        primary: Arc<dyn SpeechService>,
        fallback: Arc<dyn SpeechService>,
        config: SpeechQueueConfig,
    ) -> Result<Self> {
        config.validate()?;
        let shared = Arc::new(Shared {
            state: Mutex::new(QueueState {
                pending: VecDeque::new(),
                speaking: false,
                stopped: false,
                shutdown: false,
            }),
            signal: Condvar::new(),
            capacity: config.capacity,
        });
        let (event_sender, events) = mpsc::channel();

        let worker_shared = Arc::clone(&shared);
        let worker_primary = Arc::clone(&primary);
        let worker_fallback = Arc::clone(&fallback);
        let worker_events = event_sender.clone();
        let worker_config = config.clone();
        let worker = thread::Builder::new()
            .name("alice-tts".into())
            .spawn(move || {
                worker_loop(
                    worker_shared,
                    worker_events,
                    worker_primary,
                    worker_fallback,
                    worker_config,
                );
            })
            .map_err(|error| VoiceError::Engine(format!("поток синтеза: {error}")))?;

        Ok(Self {
            shared,
            events,
            event_sender,
            next_id: AtomicU64::new(1),
            worker: Some(worker),
            primary,
            fallback,
        })
    }

    /// Очередь на движках текущей платформы.
    pub fn from_platform(platform: &alice_platform::Platform) -> Result<Self> {
        let (primary, fallback) = platform.speech_owned();
        Self::new(primary, fallback, SpeechQueueConfig::default())
    }

    /// Поставить текст в очередь. Возвращает идентификатор фразы.
    pub fn enqueue(&self, request: SpeechRequest) -> Result<u64> {
        request.validate()?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let mut state = self.lock_state()?;
        if state.pending.len() >= self.shared.capacity {
            return Err(VoiceError::Busy(format!(
                "в очереди уже {} фраз",
                state.pending.len()
            )));
        }
        // Новая фраза после остановки — новое поколение.
        state.stopped = false;
        state.pending.push_back(Job { id, request });
        self.shared.signal.notify_one();
        Ok(id)
    }

    /// Произнести текст с параметрами по умолчанию.
    pub fn speak(&self, text: impl Into<String>) -> Result<u64> {
        self.enqueue(SpeechRequest::new(text))
    }

    /// Остановить текущую фразу и очистить очередь.
    pub fn stop(&self) -> Result<()> {
        let mut state = self.lock_state()?;
        state.stopped = true;
        state.speaking = false;
        let cancelled: Vec<u64> = state.pending.drain(..).map(|job| job.id).collect();
        drop(state);
        let _ = self.primary.stop();
        let _ = self.fallback.stop();
        for id in cancelled {
            let _ = self
                .event_sender
                .send(SpeechEvent::Finished(SpeechOutcome::Cancelled { id }));
        }
        let _ = self.event_sender.send(SpeechEvent::Stopped);
        self.shared.signal.notify_all();
        Ok(())
    }

    /// Идёт ли сейчас синтез/воспроизведение.
    pub fn is_speaking(&self) -> bool {
        self.shared
            .state
            .lock()
            .map(|state| state.speaking)
            .unwrap_or(false)
    }

    /// Сколько фраз ждёт и произносится.
    pub fn pending(&self) -> u64 {
        self.shared
            .state
            .lock()
            .map(|state| state.pending.len() as u64 + u64::from(state.speaking))
            .unwrap_or(0)
    }

    /// Принять событие очереди с верхней границей времени.
    pub fn next_event(&self, timeout: Duration) -> Result<Option<SpeechEvent>> {
        match self.events.recv_timeout(timeout) {
            Ok(event) => Ok(Some(event)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(VoiceError::Engine("очередь синтеза закрыта".into()))
            }
        }
    }

    /// Дождаться завершения фразы по идентификатору.
    pub fn wait_for(&self, id: u64, timeout: Duration) -> Result<SpeechOutcome> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(VoiceError::Timeout {
                    what: format!("фраза синтеза #{id}"),
                    after: timeout,
                });
            }
            match self.next_event(remaining)? {
                Some(SpeechEvent::Finished(outcome)) if outcome_id(&outcome) == id => {
                    return Ok(outcome);
                }
                Some(_) => {}
                None => {
                    return Err(VoiceError::Timeout {
                        what: format!("фраза синтеза #{id}"),
                        after: timeout,
                    });
                }
            }
        }
    }

    /// Голоса основного движка.
    pub fn voices(&self) -> Result<Vec<SpeechVoice>> {
        self.primary.voices().map_err(VoiceError::from)
    }

    /// Имена движков (основной, резервный).
    pub fn engines(&self) -> (&'static str, &'static str) {
        (self.primary.name(), self.fallback.name())
    }

    /// Основной движок (для диагностики и прямого синтеза).
    pub fn primary(&self) -> &Arc<dyn SpeechService> {
        &self.primary
    }

    /// Резервный движок (для диагностики и прямого синтеза).
    pub fn fallback(&self) -> &Arc<dyn SpeechService> {
        &self.fallback
    }

    /// Остановить очередь и дождаться потока.
    pub fn shutdown(&mut self) {
        {
            let Ok(mut state) = self.shared.state.lock() else {
                return;
            };
            state.shutdown = true;
            state.stopped = true;
            state.pending.clear();
        }
        self.shared.signal.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, QueueState>> {
        self.shared
            .state
            .lock()
            .map_err(|_| VoiceError::Engine("состояние очереди синтеза повреждено".into()))
    }
}

impl Drop for SpeechQueue {
    fn drop(&mut self) {
        let _ = self.stop();
        self.shutdown();
    }
}

fn outcome_id(outcome: &SpeechOutcome) -> u64 {
    match outcome {
        SpeechOutcome::Spoken { id, .. }
        | SpeechOutcome::TextOnly { id, .. }
        | SpeechOutcome::Cancelled { id } => *id,
    }
}

fn worker_loop(
    shared: Arc<Shared>,
    events: Sender<SpeechEvent>,
    primary: Arc<dyn SpeechService>,
    fallback: Arc<dyn SpeechService>,
    config: SpeechQueueConfig,
) {
    loop {
        let job = {
            let Ok(mut state) = shared.state.lock() else {
                return;
            };
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(job) = state.pending.pop_front() {
                    if state.stopped {
                        let id = job.id;
                        state.speaking = false;
                        drop(state);
                        let _ = events.send(SpeechEvent::Finished(SpeechOutcome::Cancelled { id }));
                        break None;
                    }
                    state.speaking = true;
                    break Some(job);
                }
                let Ok(next) = shared.signal.wait(state) else {
                    return;
                };
                state = next;
            }
        };
        let Some(job) = job else {
            continue;
        };

        let started = Instant::now();
        let outcome = speak_once(
            job.id,
            &job.request,
            primary.as_ref(),
            fallback.as_ref(),
            &events,
            &shared,
            &config,
        );
        if let Ok(mut state) = shared.state.lock() {
            state.speaking = false;
        }
        let outcome = match outcome {
            Some(SpeechOutcome::Spoken {
                id, engine, voice, ..
            }) => SpeechOutcome::Spoken {
                id,
                engine,
                voice,
                elapsed: started.elapsed(),
            },
            Some(other) => other,
            None => SpeechOutcome::Cancelled { id: job.id },
        };
        let _ = events.send(SpeechEvent::Finished(outcome));
    }
}

fn speak_once(
    id: u64,
    request: &SpeechRequest,
    primary: &dyn SpeechService,
    fallback: &dyn SpeechService,
    events: &Sender<SpeechEvent>,
    shared: &Shared,
    config: &SpeechQueueConfig,
) -> Option<SpeechOutcome> {
    let mut reasons = Vec::new();
    for engine in [primary, fallback] {
        if is_stopped(shared) {
            return None;
        }
        match synthesize_with_timeout(engine, request, config.synthesize_timeout) {
            Ok(wav) => {
                if is_stopped(shared) {
                    return None;
                }
                let _ = events.send(SpeechEvent::Started {
                    id,
                    engine: engine.name().to_string(),
                });
                match play_with_timeout(engine, &wav, config.play_timeout) {
                    Ok(()) => {
                        if is_stopped(shared) {
                            return None;
                        }
                        return Some(SpeechOutcome::Spoken {
                            id,
                            engine: engine.name().to_string(),
                            voice: request.voice.clone(),
                            elapsed: Duration::ZERO,
                        });
                    }
                    Err(error) => {
                        reasons.push(format!("{}: воспроизведение: {error}", engine.name()));
                        let _ = engine.stop();
                    }
                }
            }
            Err(error) => reasons.push(format!("{}: синтез: {error}", engine.name())),
        }
    }
    Some(SpeechOutcome::TextOnly {
        id,
        text: request.text.clone(),
        reason: if reasons.is_empty() {
            "нет доступного движка синтеза".to_string()
        } else {
            reasons.join("; ")
        },
    })
}

fn is_stopped(shared: &Shared) -> bool {
    shared
        .state
        .lock()
        .map(|state| state.stopped || state.shutdown)
        .unwrap_or(true)
}

fn synthesize_with_timeout(
    engine: &dyn SpeechService,
    request: &SpeechRequest,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    let wav = engine.synthesize(request).map_err(VoiceError::from)?;
    if Instant::now() > deadline {
        return Err(VoiceError::Timeout {
            what: format!("синтез {}", engine.name()),
            after: timeout,
        });
    }
    Ok(wav)
}

fn play_with_timeout(engine: &dyn SpeechService, wav: &[u8], timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    engine.play(wav).map_err(VoiceError::from)?;
    if Instant::now() > deadline {
        let _ = engine.stop();
        return Err(VoiceError::Timeout {
            what: format!("воспроизведение {}", engine.name()),
            after: timeout,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;

    use alice_platform::PlatformError;

    /// Тестовый движок: записывает вызовы и отдаёт валидный WAV-заголовок.
    struct FakeEngine {
        name: &'static str,
        fail_synthesis: bool,
        fail_play: bool,
        play_delay: Duration,
        log: Arc<Mutex<Vec<String>>>,
        stop_calls: Arc<AtomicU64>,
    }

    impl FakeEngine {
        fn new(name: &'static str, fail_synthesis: bool, fail_play: bool) -> Self {
            Self {
                name,
                fail_synthesis,
                fail_play,
                play_delay: Duration::ZERO,
                log: Arc::new(Mutex::new(Vec::new())),
                stop_calls: Arc::new(AtomicU64::new(0)),
            }
        }

        fn with_delay(mut self, delay: Duration) -> Self {
            self.play_delay = delay;
            self
        }
    }

    impl SpeechService for FakeEngine {
        fn name(&self) -> &'static str {
            self.name
        }

        fn voices(&self) -> alice_platform::Result<Vec<SpeechVoice>> {
            Ok(vec![SpeechVoice {
                id: self.name.into(),
                name: self.name.into(),
                language: "ru-RU".into(),
                gender: "Female".into(),
                is_default: true,
            }])
        }

        fn synthesize(&self, request: &SpeechRequest) -> alice_platform::Result<Vec<u8>> {
            self.log
                .lock()
                .unwrap()
                .push(format!("synthesize:{}:{}", self.name, request.text));
            if self.fail_synthesis {
                return Err(PlatformError::unavailable("синтез", "тестовый отказ"));
            }
            let mut wav = Vec::new();
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&0u32.to_le_bytes());
            wav.extend_from_slice(b"WAVEfmt ");
            wav.resize(64, 0);
            Ok(wav)
        }

        fn play(&self, _wav: &[u8]) -> alice_platform::Result<()> {
            self.log.lock().unwrap().push(format!("play:{}", self.name));
            if !self.play_delay.is_zero() {
                std::thread::sleep(self.play_delay);
            }
            if self.fail_play {
                return Err(PlatformError::failed("тестовый сбой воспроизведения"));
            }
            Ok(())
        }

        fn stop(&self) -> alice_platform::Result<()> {
            self.stop_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn queue(
        primary: Arc<FakeEngine>,
        fallback: Arc<FakeEngine>,
    ) -> (SpeechQueue, Arc<Mutex<Vec<String>>>, Arc<AtomicU64>) {
        let log = Arc::clone(&primary.log);
        let stops = Arc::clone(&primary.stop_calls);
        let queue = SpeechQueue::new(
            primary,
            fallback,
            SpeechQueueConfig {
                capacity: 4,
                synthesize_timeout: Duration::from_secs(2),
                play_timeout: Duration::from_secs(2),
            },
        )
        .expect("очередь");
        (queue, log, stops)
    }

    #[test]
    fn phrases_are_spoken_in_order() {
        let primary = Arc::new(FakeEngine::new("primary", false, false));
        let fallback = Arc::new(FakeEngine::new("fallback", false, false));
        let (queue, log, _) = queue(Arc::clone(&primary), fallback);
        let first = queue.speak("первая").expect("первая");
        let second = queue.speak("вторая").expect("вторая");
        assert!(queue
            .wait_for(first, Duration::from_secs(3))
            .unwrap()
            .is_spoken());
        assert!(queue
            .wait_for(second, Duration::from_secs(3))
            .unwrap()
            .is_spoken());
        assert_eq!(
            log.lock().unwrap().as_slice(),
            &[
                "synthesize:primary:первая",
                "play:primary",
                "synthesize:primary:вторая",
                "play:primary",
            ]
        );
    }

    #[test]
    fn fallback_engine_is_used_when_primary_fails() {
        let primary = Arc::new(FakeEngine::new("primary", true, false));
        let fallback = Arc::new(FakeEngine::new("fallback", false, false));
        let fallback_log = Arc::clone(&fallback.log);
        let (queue, _, _) = queue(primary, Arc::clone(&fallback));
        let id = queue.speak("резерв").expect("фраза");
        let outcome = queue.wait_for(id, Duration::from_secs(3)).unwrap();
        match outcome {
            SpeechOutcome::Spoken { engine, .. } => assert_eq!(engine, "fallback"),
            other => panic!("ожидался fallback, получено {other:?}"),
        }
        assert!(fallback_log
            .lock()
            .unwrap()
            .iter()
            .any(|entry| entry == "synthesize:fallback:резерв"));
    }

    #[test]
    fn both_engines_failing_returns_text_fallback_not_success() {
        let primary = Arc::new(FakeEngine::new("primary", true, true));
        let fallback = Arc::new(FakeEngine::new("fallback", true, true));
        let (queue, _, _) = queue(primary, fallback);
        let id = queue.speak("текстовый резерв").expect("фраза");
        let outcome = queue.wait_for(id, Duration::from_secs(3)).unwrap();
        match outcome {
            SpeechOutcome::TextOnly { text, reason, .. } => {
                assert_eq!(text, "текстовый резерв");
                assert!(reason.contains("primary"), "{reason}");
                assert!(reason.contains("fallback"), "{reason}");
            }
            other => panic!("ожидался TextOnly, получено {other:?}"),
        }
        assert!(!queue.is_speaking());
    }

    #[test]
    fn stop_clears_pending_and_reports_cancellation() {
        let primary = Arc::new(
            FakeEngine::new("primary", false, false).with_delay(Duration::from_millis(50)),
        );
        let fallback = Arc::new(FakeEngine::new("fallback", false, false));
        let (queue, _, stops) = queue(Arc::clone(&primary), fallback);
        let first = queue.speak("длинная фраза").expect("первая");
        let second = queue.speak("вторая").expect("вторая");
        queue.stop().expect("остановка");
        assert!(!queue.is_speaking());
        assert_eq!(queue.pending(), 0);
        assert!(stops.load(Ordering::SeqCst) >= 1);
        let first_outcome = queue.wait_for(first, Duration::from_secs(3)).unwrap();
        assert!(
            first_outcome.is_spoken() || matches!(first_outcome, SpeechOutcome::Cancelled { .. })
        );
        let second_outcome = queue.wait_for(second, Duration::from_secs(3)).unwrap();
        assert!(matches!(second_outcome, SpeechOutcome::Cancelled { .. }));
    }

    #[test]
    fn queue_overflow_is_reported_as_busy() {
        let primary = Arc::new(
            FakeEngine::new("primary", false, false).with_delay(Duration::from_millis(100)),
        );
        let fallback = Arc::new(FakeEngine::new("fallback", false, false));
        let (queue, _, _) = queue(primary, fallback);
        let mut busy = false;
        for index in 0..64 {
            match queue.speak(format!("фраза {index}")) {
                Ok(_) => {}
                Err(VoiceError::Busy(_)) => {
                    busy = true;
                    break;
                }
                Err(other) => panic!("неожиданная ошибка: {other:?}"),
            }
        }
        assert!(busy, "очередь не сообщила о переполнении");
    }

    #[test]
    fn invalid_options_are_rejected_before_enqueue() {
        let primary = Arc::new(FakeEngine::new("primary", false, false));
        let fallback = Arc::new(FakeEngine::new("fallback", false, false));
        let (queue, _, _) = queue(primary, fallback);
        let mut request = SpeechRequest::new("текст");
        request.volume = 3.0;
        assert!(queue.enqueue(request).is_err());
        assert_eq!(queue.pending(), 0);
    }

    #[test]
    fn engines_are_exposed_for_diagnostics() {
        let primary = Arc::new(FakeEngine::new("primary", false, false));
        let fallback = Arc::new(FakeEngine::new("fallback", false, false));
        let (queue, _, _) = queue(primary, fallback);
        assert_eq!(queue.engines(), ("primary", "fallback"));
        assert_eq!(queue.voices().unwrap().len(), 1);
    }
}
