//! Учёт VRAM вокруг движка синтеза речи (Фаза 2, задача 5).
//!
//! # Зачем
//!
//! Qwen3-TTS — это Python-воркер, который держит в VRAM около 4,8 ГиБ и живёт
//! между фразами: загрузка стоит десятки секунд, поэтому выгружать модель после
//! каждой фразы бессмысленно. Значит, память занята и тогда, когда никто ничего
//! не говорит — а журнал VRAM (`VramArbiter`) об этом не знал: гейт перед
//! синтезом спрашивал драйвер «сколько свободно», не заводя записи. Модель
//! помещалась, воркер стартовал, и следующая загрузка (например, LLM) видела ту
//! же «свободную» память.
//!
//! Этот модуль превращает вопрос в запись: лиза берётся **до** первого синтеза
//! (то есть до того, как модель попадёт в память) и живёт, пока жив воркер.
//!
//! # Что происходит при вытеснении
//!
//! Лиза регистрирует хук остановки: когда арбитр отдаёт память более важному
//! компоненту, воркер убивается. Иначе память уже отдана, а процесс продолжает
//! её занимать — реестр врал бы в обе стороны.
//!
//! # Приоритет
//!
//! Пока идёт синтез, движок — `Voice`: пользователь ждёт звука. Между фразами
//! он опускается до `Background`: модель резидентна, но никто её не ждёт, и
//! диалог вправе забрать память. Это то же правило, что у `LlamaServer`
//! (`mark_serving` / `mark_idle`): приоритет — текущая нужда, а не класс
//! компонента.

use std::sync::{Arc, Mutex, Weak};

use alice_platform::{SpeechRequest, SpeechService, SpeechVoice};
use alice_resources::arbiter::shared as shared_arbiter;
use alice_resources::{ComponentState, Lease, LeaseRequest, Priority, VramArbiter};

use crate::error::{Result, VoiceError};

/// Движок синтеза с записью в журнале VRAM.
pub struct MeteredSpeech {
    /// Настоящий движок (Qwen, Silero, WinRT — любой).
    inner: Arc<dyn SpeechService>,
    /// Имя держателя в журнале VRAM.
    owner: String,
    /// Сколько VRAM занимает загруженная модель, байт. Ноль — движок без GPU,
    /// лиза не берётся вовсе.
    vram_bytes: u64,
    /// Журнал VRAM, общий на процесс.
    arbiter: &'static VramArbiter,
    /// Действующая лиза. `None` — движок ещё не загружен либо уже вытеснен.
    lease: Mutex<Option<Lease<'static>>>,
}

impl MeteredSpeech {
    /// Обернуть движок, объявив его расход VRAM.
    ///
    /// `vram_bytes` — сколько памяти занимает **загруженная** модель. Значение
    /// берётся из бюджета компонента (`ComponentBudget::tts`), а не из
    /// переменной окружения воркера: там задан потолок, а не фактический
    /// расход.
    pub fn new(inner: Arc<dyn SpeechService>, owner: impl Into<String>, vram_bytes: u64) -> Self {
        Self::with_arbiter(inner, owner, vram_bytes, shared_arbiter())
    }

    /// То же с явным журналом (для тестов: ёмкость карты не должна зависеть от
    /// машины, на которой идёт сборка).
    pub fn with_arbiter(
        inner: Arc<dyn SpeechService>,
        owner: impl Into<String>,
        vram_bytes: u64,
        arbiter: &'static VramArbiter,
    ) -> Self {
        Self {
            inner,
            owner: owner.into(),
            vram_bytes,
            arbiter,
            lease: Mutex::new(None),
        }
    }

    /// Имя держателя в журнале VRAM.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Сколько VRAM объявлено за движком, байт.
    pub fn vram_bytes(&self) -> u64 {
        self.vram_bytes
    }

    /// Взять лизу, если её ещё нет (идемпотентно).
    ///
    /// Вызывается до загрузки модели — и при предзагрузке, и при первом
    /// синтезе. Если лизу вытеснили, старая запись заменяется новой: воркер к
    /// этому моменту уже остановлен хуком, память освобождена.
    ///
    /// # Errors
    /// [`VoiceError::Resources`] с причиной из отказа арбитра. Синтез в этом
    /// случае не начинается: тишина честнее, чем загрузка поверх чужой памяти.
    pub fn reserve(&self) -> Result<()> {
        if self.vram_bytes == 0 {
            return Ok(());
        }
        let mut guard = self
            .lease
            .lock()
            .map_err(|_| VoiceError::Engine("состояние лизы синтеза повреждено".into()))?;
        // Вытесненная лиза жива как дескриптор, но записи в журнале нет.
        // Держать её дальше бессмысленно: память уже отдана.
        if guard
            .as_ref()
            .is_some_and(|_| self.arbiter.state(&self.owner) == ComponentState::Cold)
        {
            *guard = None;
        }
        if guard.is_some() {
            return Ok(());
        }
        // Слабый указатель: хук живёт в записи журнала, а журнал — дольше
        // движка. Сильная ссылка в хуке удерживала бы воркер вечно.
        let engine: Weak<dyn SpeechService> = Arc::downgrade(&self.inner);
        let request = LeaseRequest::new(self.owner.clone(), Priority::Voice, self.vram_bytes)
            .on_evict(move || {
                if let Some(engine) = engine.upgrade() {
                    let _ = engine.stop();
                }
            });
        match self.arbiter.acquire(&request) {
            Ok(lease) => {
                *guard = Some(lease);
                Ok(())
            }
            Err(denied) => Err(VoiceError::Resources(denied.reason)),
        }
    }

    /// Вернуть лизу в журнал. Вызывать **только** после остановки движка:
    /// иначе журнал отдаст память, которую процесс продолжает занимать.
    pub fn release(&self) {
        if let Ok(mut guard) = self.lease.lock() {
            *guard = None;
        }
    }

    /// Состояние в журнале VRAM: Cold / Warming / Loaded.
    pub fn vram_state(&self) -> ComponentState {
        if self.vram_bytes == 0 {
            // Движок без GPU не занимает VRAM — это не «холодный», а «не
            // участвует».
            return ComponentState::Cold;
        }
        self.arbiter.state(&self.owner)
    }

    /// Лизу вытеснили: журнал отдал память другому компоненту.
    pub fn is_evicted(&self) -> bool {
        self.vram_bytes > 0
            && self
                .lease
                .lock()
                .map(|guard| {
                    guard.is_some() && self.arbiter.state(&self.owner) == ComponentState::Cold
                })
                .unwrap_or(false)
    }

    /// Записать в журнал, что модель действительно загружена.
    pub fn mark_loaded(&self) {
        if let Ok(guard) = self.lease.lock() {
            if let Some(lease) = guard.as_ref() {
                lease.mark_loaded();
            }
        }
    }

    /// Движок сейчас нужен пользователю (`true`) или простаивает (`false`).
    fn set_busy(&self, busy: bool) {
        if let Ok(guard) = self.lease.lock() {
            if let Some(lease) = guard.as_ref() {
                lease.set_priority(if busy {
                    Priority::Voice
                } else {
                    Priority::Background
                });
            }
        }
    }
}

impl SpeechService for MeteredSpeech {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn voices(&self) -> alice_platform::Result<Vec<SpeechVoice>> {
        self.inner.voices()
    }

    fn output_devices(&self) -> alice_platform::Result<Vec<alice_platform::OutputDevice>> {
        self.inner.output_devices()
    }

    fn synthesize(&self, request: &SpeechRequest) -> alice_platform::Result<Vec<u8>> {
        // Сначала память, потом загрузка модели: наоборот означало бы занять
        // VRAM без записи и узнать об этом только по отказу CUDA.
        self.reserve().map_err(no_vram)?;
        self.set_busy(true);
        let outcome = self.inner.synthesize(request);
        if outcome.is_ok() {
            self.mark_loaded();
        }
        self.set_busy(false);
        outcome
    }

    fn synthesize_streaming(
        &self,
        request: &SpeechRequest,
        on_fragment: &mut dyn FnMut(&[u8]),
    ) -> alice_platform::Result<()> {
        self.reserve().map_err(no_vram)?;
        self.set_busy(true);
        let outcome = self.inner.synthesize_streaming(request, on_fragment);
        if outcome.is_ok() {
            self.mark_loaded();
        }
        self.set_busy(false);
        outcome
    }

    fn play(&self, wav: &[u8]) -> alice_platform::Result<()> {
        self.inner.play(wav)
    }

    fn stop(&self) -> alice_platform::Result<()> {
        // Сначала остановить процесс, потом вернуть лизу: обратный порядок
        // отдал бы память, которую воркер ещё держит.
        let outcome = self.inner.stop();
        self.release();
        outcome
    }
}

impl Drop for MeteredSpeech {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.lease.lock() {
            *guard = None;
        }
    }
}

/// Отказ арбитра в терминах платформенного контракта.
///
/// Контракт [`SpeechService`] живёт в `alice-platform` и не знает про VRAM,
/// поэтому причина передаётся как «возможность недоступна»: это честно —
/// синтез действительно не начнётся.
fn no_vram(error: VoiceError) -> alice_platform::PlatformError {
    match error {
        VoiceError::Resources(reason) => {
            alice_platform::PlatformError::unavailable("VRAM для синтеза речи", reason)
        }
        other => alice_platform::PlatformError::failed(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use alice_platform::PlatformError;

    const MIB: u64 = 1024 * 1024;

    /// Журнал на тест: ёмкость задаётся тестом, а не железом.
    fn arbiter(capacity: u64) -> &'static VramArbiter {
        Box::leak(Box::new(VramArbiter::new(capacity)))
    }

    /// Движок, который запоминает, сколько VRAM было занято в момент синтеза.
    struct FakeEngine {
        name: &'static str,
        fail: bool,
        seen_reserved: Arc<AtomicU64>,
        calls: Arc<AtomicUsize>,
        stops: Arc<AtomicUsize>,
        arbiter: &'static VramArbiter,
    }

    impl FakeEngine {
        fn new(name: &'static str, arbiter: &'static VramArbiter) -> Self {
            Self {
                name,
                fail: false,
                seen_reserved: Arc::new(AtomicU64::new(u64::MAX)),
                calls: Arc::new(AtomicUsize::new(0)),
                stops: Arc::new(AtomicUsize::new(0)),
                arbiter,
            }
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

        fn synthesize(&self, _request: &SpeechRequest) -> alice_platform::Result<Vec<u8>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen_reserved
                .store(self.arbiter.reserved(), Ordering::SeqCst);
            if self.fail {
                return Err(PlatformError::failed("синтез не удался"));
            }
            Ok(vec![0u8; 64])
        }

        fn play(&self, _wav: &[u8]) -> alice_platform::Result<()> {
            Ok(())
        }

        fn stop(&self) -> alice_platform::Result<()> {
            self.stops.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn metered(arbiter: &'static VramArbiter, bytes: u64) -> (Arc<MeteredSpeech>, Arc<FakeEngine>) {
        let engine = Arc::new(FakeEngine::new("fake", arbiter));
        let speech = Arc::new(MeteredSpeech::with_arbiter(
            Arc::clone(&engine) as Arc<dyn SpeechService>,
            "tts:fake",
            bytes,
            arbiter,
        ));
        (speech, engine)
    }

    #[test]
    fn the_lease_is_taken_before_the_engine_loads_the_model() {
        let arbiter = arbiter(8 * 1024 * MIB);
        let (speech, engine) = metered(arbiter, 2 * 1024 * MIB);
        speech
            .synthesize(&SpeechRequest::new("привет"))
            .expect("синтез");
        assert_eq!(
            engine.seen_reserved.load(Ordering::SeqCst),
            2 * 1024 * MIB,
            "модель грузится уже с записью в журнале, а не после"
        );
        assert_eq!(speech.vram_state(), ComponentState::Loaded);
    }

    #[test]
    fn a_denied_lease_stops_before_the_engine_is_asked() {
        let arbiter = arbiter(1024 * MIB);
        let (speech, engine) = metered(arbiter, 2 * 1024 * MIB);
        // Прямой вызов резерва объясняет причину в терминах голосового контура.
        let denied = speech.reserve().expect_err("VRAM не хватает");
        assert!(matches!(denied, VoiceError::Resources(_)), "{denied:?}");
        assert!(denied.to_string().contains("недостаточно VRAM"), "{denied}");
        // Через контракт синтеза отказ виден как «возможность недоступна».
        let error = speech
            .synthesize(&SpeechRequest::new("привет"))
            .expect_err("VRAM не хватает");
        assert!(matches!(
            error,
            alice_platform::PlatformError::Unavailable { .. }
        ));
        assert_eq!(
            engine.calls.load(Ordering::SeqCst),
            0,
            "движок не должен даже начинать синтез"
        );
    }

    #[test]
    fn eviction_stops_the_worker_and_the_next_phrase_takes_a_new_lease() {
        let arbiter = arbiter(4 * 1024 * MIB);
        let (speech, engine) = metered(arbiter, 2 * 1024 * MIB);
        speech
            .synthesize(&SpeechRequest::new("первая"))
            .expect("синтез");
        assert!(!speech.is_evicted());

        // Диалог забирает всю карту: лизу синтеза вытесняют.
        let _chat = arbiter
            .acquire(&LeaseRequest::new(
                "llm",
                Priority::Interactive,
                4 * 1024 * MIB,
            ))
            .expect("вытеснение помогает");
        assert_eq!(
            engine.stops.load(Ordering::SeqCst),
            1,
            "вытеснение обязано остановить воркер"
        );
        assert!(speech.is_evicted());

        // Следующая фраза берёт лизу заново и только потом синтезирует.
        drop(_chat);
        speech
            .synthesize(&SpeechRequest::new("вторая"))
            .expect("синтез после вытеснения");
        assert!(!speech.is_evicted());
        assert_eq!(arbiter.reserved(), 2 * 1024 * MIB);
    }

    #[test]
    fn an_idle_engine_yields_to_a_dialog() {
        let arbiter = arbiter(4 * 1024 * MIB);
        let (speech, _engine) = metered(arbiter, 2 * 1024 * MIB);
        speech
            .synthesize(&SpeechRequest::new("фраза"))
            .expect("синтез");
        // После синтеза движок простаивает: диалог вправе забрать память.
        let chat = arbiter
            .acquire(&LeaseRequest::new(
                "llm",
                Priority::Interactive,
                4 * 1024 * MIB,
            ))
            .expect("простаивающий синтез уступает диалогу");
        assert_eq!(chat.evicted(), ["tts:fake".to_string()]);
    }

    #[test]
    fn stopping_releases_the_lease() {
        let arbiter = arbiter(8 * 1024 * MIB);
        let (speech, engine) = metered(arbiter, 2 * 1024 * MIB);
        speech
            .synthesize(&SpeechRequest::new("фраза"))
            .expect("синтез");
        assert_eq!(arbiter.reserved(), 2 * 1024 * MIB);
        speech.stop().expect("остановка");
        assert_eq!(engine.stops.load(Ordering::SeqCst), 1);
        assert_eq!(arbiter.reserved(), 0, "память возвращается в журнал");
    }

    #[test]
    fn an_engine_without_a_gpu_takes_no_lease() {
        let arbiter = arbiter(8 * 1024 * MIB);
        let (speech, _engine) = metered(arbiter, 0);
        speech
            .synthesize(&SpeechRequest::new("фраза"))
            .expect("синтез");
        assert_eq!(arbiter.reserved(), 0);
        assert_eq!(arbiter.holders().len(), 0);
    }

    #[test]
    fn a_failed_synthesis_does_not_claim_the_model_is_loaded() {
        let arbiter = arbiter(8 * 1024 * MIB);
        let engine = Arc::new(FakeEngine {
            fail: true,
            ..FakeEngine::new("fake", arbiter)
        });
        let speech = MeteredSpeech::with_arbiter(
            Arc::clone(&engine) as Arc<dyn SpeechService>,
            "tts:fake",
            2 * 1024 * MIB,
            arbiter,
        );
        assert!(speech.synthesize(&SpeechRequest::new("фраза")).is_err());
        assert_eq!(
            speech.vram_state(),
            ComponentState::Warming,
            "лиза есть, но модель не подтвердила загрузку"
        );
    }

    /// Лок, которым тесты проверяют отсутствие гонки: хук вытеснения вызывает
    /// `stop()` из чужого потока, и декоратор обязан это пережить.
    #[test]
    fn the_engine_is_not_kept_alive_by_the_eviction_hook() {
        let arbiter = arbiter(4 * 1024 * MIB);
        let (speech, engine) = metered(arbiter, 2 * 1024 * MIB);
        speech.reserve().expect("лиза");
        drop(speech);
        assert_eq!(
            Arc::strong_count(&engine),
            1,
            "декоратор не должен удерживать движок после своего удаления"
        );
    }
}
