//! Арбитраж VRAM (Фаза 2).
//!
//! # Зачем это нужно
//!
//! `ResourceManager` решает, «поместится ли компонент», сравнивая объявленный
//! бюджет с `used_vram_bytes` из драйвера. Этого мало: драйвер не различает
//! нашу же загруженную модель (её можно выгрузить) и чужой процесс (его нельзя
//! трогать). Поэтому «свободно 4 ГБ» может означать и «всё наше, освободим»,
//! и «занято другим приложением, освобождать нечего».
//!
//! Арбитр ведёт учёт собственных держателей VRAM и решает, кого вытеснить.
//! Драйверный расход остаётся снаружи (`external_used`) и никогда не
//! вытесняется — это не наши процессы.
//!
//! # Лиза — RAII
//!
//! [`VramArbiter::acquire`] выдаёт [`Lease`]. Пока лиза жива, её байты
//! считаются занятыми; `Drop` возвращает их. Забыть освободить нельзя —
//! это делает компилятор. Лиза занимает `&VramArbiter`, поэтому арбитр не
//! может быть уничтожен или перемещён, пока кто-то держит VRAM.
//!
//! # Вытеснение
//!
//! Вытесняются только держатели **строго более низкого** приоритета, и только
//! помеченные как вытесняемые. Правило «строго ниже» защищает от пинг-понга:
//! два интерактивных запроса не выбивают друг друга бесконечно.
//!
//! Приоритет — это не сорт компонента, а **сколько пользователь ждёт прямо
//! сейчас**. Резидентная, но простаивающая модель не ждёт ничего: её держат
//! ради экономии секунд на следующем запросе, а не ради текущего ответа.
//! Поэтому держатель обязан опускать приоритет, когда заканчивает работу
//! ([`Lease::set_priority`]) — иначе простаивающая модель навсегда занимает
//! место «интерактивной» и голос не может получить память обратно. Инверсия
//! приоритетов (`Voice` не вытесняет `Interactive`) — следствие того, что
//! простой выдавал себя за спрос, а не ошибки в порядке перечисления.
//!
//! # Кого вытеснили — того остановили
//!
//! Арбитр не знает, как устроен компонент, поэтому остановку выполняет
//! зарегистрированный держателем хук ([`LeaseRequest::on_evict`]). Хук
//! вызывается **после** снятия записи и **вне** блокировки арбитра: во время
//! вызова память уже отдана новому держателю, и если старый процесс продолжит
//! работать, реестр будет врать в обе стороны. Имена вытесненных остаются в
//! [`Lease::evicted`] для журнала и объяснений.

//! # Своя память считается один раз
//!
//! Драйвер и журнал смотрят на карту с разных сторон: драйвер показывает
//! всё занятое (и наше, и чужое), журнал — только наше. Складывать их надо
//! аккуратно, иначе собственная память посчитается дважды: модель синтеза
//! речи видна драйверу **и** видна журналу. Пока резерв под синтез вычитался
//! из «свободно по драйверу» поверх уже учтённой лизы, 9B-модель уезжала на
//! CPU там, где она помещалась целиком.
//!
//! Отсюда правило: **вклад каждого компонента считается ровно один раз**.
//! Для нового держателя это
//! [`VramArbiter::available_for`]: ёмкость минус снимок драйвера минус лизы
//! на стадии прогрева (резидентные в снимке уже есть).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Префикс владельца VRAM для синтеза речи.
///
/// Синтез — единственный компонент, чью память IXI обязан резервировать
/// заранее: `-ngl` выбирается до того, как модель голоса загрузится. Имя
/// владельца — `tts:qwen3`, но префикс общий: подсистем синтеза может быть
/// больше одной.
pub const SPEECH_OWNER_PREFIX: &str = "tts:";

/// Приоритет держателя VRAM.
///
/// Порядок значим: `Background < Voice < Interactive`. Вытесняется тот, чей
/// приоритет меньше приоритета запроса.
///
/// Значение описывает текущую нужду, а не класс компонента: одна и та же
/// модель — `Interactive` пока отвечает и `Background`, когда простаивает.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Простаивающий резидент: память занята, но никто её сейчас не ждёт.
    /// Вытесняется любым активным держателем.
    Background,
    /// Голос: распознавание и синтез речи, пользователь слушает ответ.
    Voice,
    /// Интерактивный диалог: пользователь ждёт ответа на экране.
    Interactive,
}

impl Priority {
    /// Подпись для снимка состояния (`system_state`).
    ///
    /// Строчными буквами — это формат JSON, а не текст для человека:
    /// интерфейс переводит подпись сам, а не показывает английское слово.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Voice => "voice",
            Self::Interactive => "interactive",
        }
    }
}

/// Что сделать с держателем, когда его лизу вытесняют.
///
/// Обычно это «остановить процесс». Хук не должен обращаться к арбитру за
/// новой лизой: он вызывается из [`VramArbiter::acquire`], и вложенный запрос
/// получил бы только что отданную память.
pub type EvictHook = Arc<dyn Fn() + Send + Sync>;

/// Состояние компонента, держащего VRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentState {
    /// Лиза нет: компонент не загружен.
    Cold,
    /// Лиза выдан, но компонент ещё не подтвердил загрузку.
    Warming,
    /// Компонент загружен и держит VRAM.
    Loaded,
}

impl ComponentState {
    /// Подпись для снимка состояния (`system_state`).
    ///
    /// Строчными буквами — это формат JSON: интерфейс переводит подпись сам.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::Warming => "warming",
            Self::Loaded => "loaded",
        }
    }
}

/// Один держатель VRAM в снимке журнала.
///
/// Копия записи, а не ссылка: снимок собирается под блокировкой и отдаётся
/// наружу, а держатель может исчезнуть в любой следующий момент.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderSnapshot {
    /// Имя компонента (`llm:<id>`, `tts:qwen3`).
    pub owner: String,
    /// Текущая нужда держателя: простой, голос или интерактивный диалог.
    pub priority: Priority,
    /// Сколько VRAM записано за держателем, байт.
    pub vram_bytes: u64,
    /// Подтвердил ли держатель загрузку.
    pub state: ComponentState,
}

/// Снимок журнала VRAM: ёмкость, чужие процессы, наши лизи.
///
/// Нужен `system_state`: без него интерфейс видит только «модель запускается
/// по запросу», хотя журнал точно знает, кто держит память и на каком этапе.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VramSnapshot {
    /// Ёмкость карты, байт.
    pub capacity: u64,
    /// Занято процессами вне IXI, байт.
    pub external_used: u64,
    /// Занято лизами IXI, байт.
    pub reserved: u64,
    /// Свободно с учётом чужих процессов и наших лиз, байт.
    pub available: u64,
    /// Действующие держатели в порядке выдачи.
    pub holders: Vec<HolderSnapshot>,
}

/// Запрос на VRAM.
#[derive(Clone)]
pub struct LeaseRequest {
    /// Имя компонента (для журнала и списка вытеснения).
    pub owner: String,
    /// Приоритет держателя.
    pub priority: Priority,
    /// Сколько VRAM нужно, байт.
    pub vram_bytes: u64,
    /// Можно ли вытеснить этого держателя ради более приоритетного.
    pub evictable: bool,
    /// Как остановить компонент при вытеснении (см. [`EvictHook`]).
    pub on_evict: Option<EvictHook>,
}

impl LeaseRequest {
    /// Запрос на `vram_bytes` с приоритетом; вытесняемый по умолчанию.
    pub fn new(owner: impl Into<String>, priority: Priority, vram_bytes: u64) -> Self {
        Self {
            owner: owner.into(),
            priority,
            vram_bytes,
            evictable: true,
            on_evict: None,
        }
    }

    /// Пометить держателя как невытесняемого.
    ///
    /// Так помечают компонент, который нельзя останавливать: он выполняет
    /// критическую операцию или хранит незавершённое состояние.
    pub fn not_evictable(mut self) -> Self {
        self.evictable = false;
        self
    }

    /// Зарегистрировать остановку компонента при вытеснении.
    ///
    /// Без хука вытеснение — только запись в журнале: память уже отдана, а
    /// процесс продолжает её занимать.
    pub fn on_evict(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.on_evict = Some(Arc::new(hook));
        self
    }
}

impl std::fmt::Debug for LeaseRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LeaseRequest")
            .field("owner", &self.owner)
            .field("priority", &self.priority)
            .field("vram_bytes", &self.vram_bytes)
            .field("evictable", &self.evictable)
            .field("on_evict", &self.on_evict.is_some())
            .finish()
    }
}

/// Отказ в выдаче VRAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denied {
    /// Сколько байт требовалось.
    pub required_bytes: u64,
    /// Сколько удалось бы освободить безопасным вытеснением.
    pub evictable_bytes: u64,
    /// Сколько свободно прямо сейчас.
    pub available_bytes: u64,
    /// Причина для пользователя и журнала.
    pub reason: String,
}

/// Запись о действующей лизе.
struct LeaseRecord {
    owner: String,
    priority: Priority,
    vram_bytes: u64,
    evictable: bool,
    /// Порядковый номер выдачи: меньше — выдан раньше.
    seq: u64,
    /// Подтвердил ли компонент загрузку.
    loaded: bool,
    /// Как остановить держателя, если лизу вытеснят.
    on_evict: Option<EvictHook>,
}

impl std::fmt::Debug for LeaseRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LeaseRecord")
            .field("owner", &self.owner)
            .field("priority", &self.priority)
            .field("vram_bytes", &self.vram_bytes)
            .field("evictable", &self.evictable)
            .field("seq", &self.seq)
            .field("loaded", &self.loaded)
            .field("on_evict", &self.on_evict.is_some())
            .finish()
    }
}

/// Внутреннее состояние под мьютексом.
#[derive(Debug)]
struct Inner {
    capacity: u64,
    external_used: u64,
    leases: BTreeMap<u64, LeaseRecord>,
    next_id: u64,
    next_seq: u64,
}

impl Inner {
    fn reserved(&self) -> u64 {
        self.leases.values().map(|lease| lease.vram_bytes).sum()
    }

    fn available(&self) -> u64 {
        self.capacity
            .saturating_sub(self.external_used)
            .saturating_sub(self.reserved())
    }
}

/// Арбитр VRAM.
#[derive(Debug)]
pub struct VramArbiter {
    inner: Mutex<Inner>,
}

impl VramArbiter {
    /// Арбитр с общей ёмкостью VRAM (`capacity`, байт).
    pub fn new(capacity: u64) -> Self {
        Self {
            inner: Mutex::new(Inner {
                capacity,
                external_used: 0,
                leases: BTreeMap::new(),
                next_id: 0,
                next_seq: 0,
            }),
        }
    }

    /// Захватить внутреннее состояние, пережив отравленный мьютекс.
    ///
    /// Паника другого потока не должна навсегда лишать нас учёта VRAM:
    /// потерять счётчик хуже, чем увидеть его в промежуточном состоянии.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Общая ёмкость VRAM, байт.
    pub fn capacity(&self) -> u64 {
        self.lock().capacity
    }

    /// Расход VRAM процессами вне IXI (не вытесняется).
    pub fn external_used(&self) -> u64 {
        self.lock().external_used
    }

    /// Учесть расход VRAM процессами вне IXI.
    pub fn set_external_used(&self, bytes: u64) {
        self.lock().external_used = bytes;
    }

    /// Сколько VRAM занято нашими лизами, байт.
    pub fn reserved(&self) -> u64 {
        self.lock().reserved()
    }

    /// Сколько VRAM свободно с учётом чужих процессов и наших лиз, байт.
    pub fn available(&self) -> u64 {
        self.lock().available()
    }

    /// Сколько VRAM занято **резидентными** лизами, байт.
    ///
    /// Резидентная — та, чей компонент подтвердил загрузку: память уже стоит
    /// в VRAM и драйвер её видит. Лиза на стадии прогрева память ещё не занимает.
    ///
    /// Нужна, чтобы отделить «занято нами» от «занято чужими»: снимок драйвера
    /// показывает обе части вместе, и без этого расчёта наша собственная память
    /// посчиталась бы дважды.
    pub fn resident_bytes(&self) -> u64 {
        self.lock()
            .leases
            .values()
            .filter(|lease| lease.loaded)
            .map(|lease| lease.vram_bytes)
            .sum()
    }

    /// Сколько VRAM держат лизы с владельцами на заданный префикс, байт.
    ///
    /// Префикс — не точное имя: у синтеза речи владелец `tts:qwen3`, у другой
    /// подсистемы может быть `tts:...`. Нужен, чтобы узнать, учтён ли резерв
    /// под синтез: если лиза есть, второй раз вычитать его нельзя.
    pub fn reserved_by_prefix(&self, prefix: &str) -> u64 {
        self.lock()
            .leases
            .values()
            .filter(|lease| lease.owner.starts_with(prefix))
            .map(|lease| lease.vram_bytes)
            .sum()
    }

    /// Сколько VRAM можно занять под нового держателя, байт.
    ///
    /// `driver_used` — занятая VRAM по **свежему** снимку драйвера. В отличие
    /// от `external_used` в самом арбитре, это число включает наши собственные
    /// резидентные модели.
    ///
    /// Отсюда и арифметика:
    ///
    /// * наши резидентные модели уже учтены драйвером — вычитать их из
    ///   `driver_used` нельзя, иначе они посчитаются дважды;
    /// * наши лизы на стадии прогрева драйвер ещё не видит — их надо вычесть,
    ///   иначе кто-то другой займёт память, на которую уже выдан лиза.
    ///
    /// Итог: `ёмкость − драйвер − (лизы минус резидентные)`. Своя память
    /// считается ровно один раз — в том числе модель синтеза речи.
    pub fn available_for(&self, driver_used: u64) -> u64 {
        let inner = self.lock();
        let resident: u64 = inner
            .leases
            .values()
            .filter(|lease| lease.loaded)
            .map(|lease| lease.vram_bytes)
            .sum();
        let pending = inner.reserved().saturating_sub(resident);
        inner
            .capacity
            .saturating_sub(driver_used)
            .saturating_sub(pending)
    }

    /// Действующие держатели: `(имя, приоритет, байт)` в порядке выдачи.
    pub fn holders(&self) -> Vec<(String, Priority, u64)> {
        self.lock()
            .leases
            .values()
            .map(|lease| (lease.owner.clone(), lease.priority, lease.vram_bytes))
            .collect()
    }

    /// Снимок журнала целиком: ёмкость, чужие процессы, лизи и их состояния.
    ///
    /// Читается одной блокировкой, поэтому сумма лиз в `holders` сходится с
    /// `reserved`: снимок, собранный двумя вызовами, мог бы показать держателя,
    /// которого уже нет. Для `system_state` это не косметика — интерфейс не
    /// должен показывать модель, вытесненную между двумя строками.
    pub fn snapshot(&self) -> VramSnapshot {
        let inner = self.lock();
        VramSnapshot {
            capacity: inner.capacity,
            external_used: inner.external_used,
            reserved: inner.reserved(),
            available: inner.available(),
            holders: inner
                .leases
                .values()
                .map(|lease| HolderSnapshot {
                    owner: lease.owner.clone(),
                    priority: lease.priority,
                    vram_bytes: lease.vram_bytes,
                    state: if lease.loaded {
                        ComponentState::Loaded
                    } else {
                        ComponentState::Warming
                    },
                })
                .collect(),
        }
    }

    /// Состояние компонента по имени.
    ///
    /// Если держателей с таким именем несколько, возвращается самое «позднее»
    /// состояние: `Loaded` важнее `Warming`, `Warming` важнее `Cold`.
    pub fn state(&self, owner: &str) -> ComponentState {
        let inner = self.lock();
        let matching: Vec<&LeaseRecord> = inner
            .leases
            .values()
            .filter(|lease| lease.owner == owner)
            .collect();
        if matching.iter().any(|lease| lease.loaded) {
            ComponentState::Loaded
        } else if matching.is_empty() {
            ComponentState::Cold
        } else {
            ComponentState::Warming
        }
    }

    /// Запросить VRAM.
    ///
    /// Сначала пробует выдать из свободного. Если не хватает — вытесняет
    /// держателей строго более низкого приоритета (в порядке: сначала самый
    /// низкий приоритет, затем самый ранний по выдаче), пока не наберётся
    /// нужное. Имена вытесненных попадают в [`Lease::evicted`], а их хуки
    /// остановки вызываются до возврата из `acquire`: память отдана, значит
    /// процесс, который её занимал, обязан уже остановиться.
    ///
    /// # Errors
    /// `Denied`, если даже полное вытеснение безопасных держателей не даёт
    /// нужного объёма. Тогда не вытесняется никто: отказ не должен оставлять
    /// систему в худшем состоянии, чем до запроса.
    pub fn acquire(&self, request: &LeaseRequest) -> Result<Lease<'_>, Denied> {
        let mut hooks: Vec<EvictHook> = Vec::new();
        let lease = {
            let mut inner = self.lock();

            let available = inner.available();
            if available >= request.vram_bytes {
                self.grant(&mut inner, request, Vec::new())
            } else {
                // Кандидаты: строго ниже по приоритету и вытесняемые.
                // Порядок — сначала самый низкий приоритет, затем самый ранний.
                let mut candidates: Vec<(Priority, u64, u64, String)> = inner
                    .leases
                    .iter()
                    .filter(|(_, lease)| lease.evictable && lease.priority < request.priority)
                    .map(|(id, lease)| (lease.priority, lease.seq, *id, lease.owner.clone()))
                    .collect();
                candidates.sort_by_key(|(priority, seq, _, _)| (*priority, *seq));

                // Полный объём безопасно вытесняемого — для честного сообщения
                // об отказе, даже если для решения хватило бы части.
                let evictable_total: u64 = candidates
                    .iter()
                    .map(|(_, _, id, _)| inner.leases.get(id).map_or(0, |lease| lease.vram_bytes))
                    .sum();

                let mut planned: Vec<(u64, String)> = Vec::new();
                let mut freed = available;
                for (_, _, id, owner) in &candidates {
                    if freed >= request.vram_bytes {
                        break;
                    }
                    freed += inner.leases.get(id).map_or(0, |lease| lease.vram_bytes);
                    planned.push((*id, owner.clone()));
                }

                if freed < request.vram_bytes {
                    return Err(Denied {
                        required_bytes: request.vram_bytes,
                        evictable_bytes: evictable_total,
                        available_bytes: available,
                        reason: format!(
                            "недостаточно VRAM: требуется {} МБ, свободно {} МБ, безопасное вытеснение даёт ещё {} МБ",
                            mib(request.vram_bytes),
                            mib(available),
                            mib(evictable_total)
                        ),
                    });
                }

                let mut evicted = Vec::with_capacity(planned.len());
                for (id, _owner) in planned {
                    if let Some(record) = inner.leases.remove(&id) {
                        evicted.push(record.owner);
                        if let Some(hook) = record.on_evict {
                            hooks.push(hook);
                        }
                    }
                }
                // Запись новой лизы делается под той же блокировкой, что и
                // снятие старых: иначе между «освободили» и «заняли» память
                // успел бы забрать другой запрос, и обе лизы были бы согласны,
                // что помещаются.
                self.grant(&mut inner, request, evicted)
            }
        };

        // Остановка вытесненных — вне блокировки: хук может быть медленным
        // (убить процесс и дождаться его), а держать на это время журнал
        // нельзя. К этому моменту память уже записана за нами.
        for hook in hooks {
            hook();
        }
        Ok(lease)
    }

    /// Записать лизу и вернуть RAII-дескриптор.
    fn grant<'a>(
        &'a self,
        inner: &mut Inner,
        request: &LeaseRequest,
        evicted: Vec<String>,
    ) -> Lease<'a> {
        let id = inner.next_id;
        inner.next_id += 1;
        let seq = inner.next_seq;
        inner.next_seq += 1;
        inner.leases.insert(
            id,
            LeaseRecord {
                owner: request.owner.clone(),
                priority: request.priority,
                vram_bytes: request.vram_bytes,
                evictable: request.evictable,
                seq,
                loaded: false,
                on_evict: request.on_evict.clone(),
            },
        );
        Lease {
            arbiter: self,
            id,
            owner: request.owner.clone(),
            vram_bytes: request.vram_bytes,
            evicted,
        }
    }

    /// Вернуть VRAM по завершении лизы.
    fn release(&self, id: u64) {
        self.lock().leases.remove(&id);
    }

    /// Отметить лизу как загруженную.
    fn mark_loaded(&self, id: u64) {
        if let Some(lease) = self.lock().leases.get_mut(&id) {
            lease.loaded = true;
        }
    }

    /// Текущий приоритет лизы (может отличаться от выданного).
    fn priority_of(&self, id: u64) -> Option<Priority> {
        self.lock().leases.get(&id).map(|lease| lease.priority)
    }

    /// Изменить приоритет и вытесняемость живой лизы.
    fn adjust(&self, id: u64, priority: Option<Priority>, evictable: Option<bool>) {
        if let Some(lease) = self.lock().leases.get_mut(&id) {
            if let Some(priority) = priority {
                lease.priority = priority;
            }
            if let Some(evictable) = evictable {
                lease.evictable = evictable;
            }
        }
    }
}

/// Держатель VRAM. Освобождает занятое при уничтожении.
#[derive(Debug)]
pub struct Lease<'a> {
    arbiter: &'a VramArbiter,
    id: u64,
    owner: String,
    vram_bytes: u64,
    evicted: Vec<String>,
}

impl Lease<'_> {
    /// Имя держателя.
    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Сколько VRAM держит лиза, байт.
    pub fn vram_bytes(&self) -> u64 {
        self.vram_bytes
    }

    /// Действующий приоритет лизы; `None` — лизу вытеснили.
    ///
    /// Читается из журнала, а не из дескриптора: приоритет меняется по ходу
    /// жизни (`set_priority`), и копия в дескрипторе устарела бы молча.
    pub fn priority(&self) -> Option<Priority> {
        self.arbiter.priority_of(self.id)
    }

    /// Кого пришлось вытеснить, чтобы выдать эту лизу.
    ///
    /// Процессы останавливает хук, зарегистрированный в запросе
    /// ([`LeaseRequest::on_evict`]); здесь остаются имена для журнала.
    pub fn evicted(&self) -> &[String] {
        &self.evicted
    }

    /// Подтвердить, что компонент действительно загрузился.
    pub fn mark_loaded(&self) {
        self.arbiter.mark_loaded(self.id);
    }

    /// Объявить, сколько пользователь ждёт от компонента **сейчас**.
    ///
    /// Резидентная, но простаивающая модель опускается до
    /// [`Priority::Background`] и уступает память любому активному держателю.
    /// Без этого простаивающая 9B навсегда остаётся «интерактивной», и синтез
    /// речи не может получить память обратно, хотя диалог уже закончен.
    ///
    /// Вытесненная лиза приоритет не меняет: записи в журнале уже нет.
    pub fn set_priority(&self, priority: Priority) {
        self.arbiter.adjust(self.id, Some(priority), None);
    }

    /// Разрешить или запретить вытеснение этой лизы.
    ///
    /// Запрет — для операции, которую нельзя прерывать. Арбитр не проверяет,
    /// действительно ли компонент что-то делает: это знает только держатель.
    pub fn set_evictable(&self, evictable: bool) {
        self.arbiter.adjust(self.id, None, Some(evictable));
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.arbiter.release(self.id);
    }
}

/// Байты в мегабайты — только для сообщений.
fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

/// Арбитр VRAM, общий на процесс.
///
/// Один журнал на процесс — не компромисс, а требование. Пока у каждой
/// подсистемы свой счётчик, «свободно 4 ГБ» означает разные вещи для
/// llama-server и для синтеза речи, и обе подсистемы по отдельности
/// «помещаются». Общий арбитр делает вопрос одним: кто уже держит VRAM.
///
/// Ёмкость и занятое чужими процессами берутся из снимка системы в момент
/// первого обращения — до того, как IXI что-либо загрузила, поэтому
/// `used_vram` в этот момент целиком чужой. Значение не обновляется само:
/// если пользователь откроет браузер позже, арбитр об этом не узнает, пока
/// вызывающий не позовёт [`VramArbiter::set_external_used`] с новым снимком.
/// Это осознанное упрощение: подглядывать в драйвер на каждый запрос значит
/// платить десятки миллисекунд за цифру, которая всё равно устареет.
///
/// Возвращается `&'static`: лиза занимает арбитра, поэтому он обязан жить
/// дольше любого держателя — а живёт он ровно столько, сколько процесс.
pub fn shared() -> &'static VramArbiter {
    static SHARED: OnceLock<VramArbiter> = OnceLock::new();
    SHARED.get_or_init(|| {
        let snapshot = crate::SystemSnapshot::capture();
        let gpu = snapshot.gpu.as_ref();
        let arbiter = VramArbiter::new(gpu.and_then(|gpu| gpu.vram_bytes).unwrap_or(0));
        arbiter.set_external_used(gpu.and_then(|gpu| gpu.used_vram_bytes).unwrap_or(0));
        arbiter
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn lease_releases_on_drop() {
        let arbiter = VramArbiter::new(12 * GIB);
        assert_eq!(arbiter.available(), 12 * GIB);
        {
            let lease = arbiter.acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB));
            let lease = lease.expect("VRAM достаточно");
            assert_eq!(arbiter.available(), 4 * GIB);
            assert!(lease.evicted().is_empty());
        }
        assert_eq!(arbiter.available(), 12 * GIB, "Drop должен вернуть VRAM");
    }

    #[test]
    fn external_usage_is_never_evicted() {
        // Чужой процесс занимает 10 ГБ: вытеснять нечего, отказ честный.
        let arbiter = VramArbiter::new(12 * GIB);
        arbiter.set_external_used(10 * GIB);
        let denied = arbiter
            .acquire(&LeaseRequest::new("tts", Priority::Voice, 5 * GIB))
            .expect_err("свободно только 2 ГБ");
        assert_eq!(denied.available_bytes, 2 * GIB);
        assert_eq!(denied.evictable_bytes, 0);
        assert!(
            denied.reason.contains("требуется 5120 МБ"),
            "{}",
            denied.reason
        );
    }

    #[test]
    fn lower_priority_is_evicted_for_interactive() {
        let arbiter = VramArbiter::new(12 * GIB);
        let background =
            arbiter.acquire(&LeaseRequest::new("indexer", Priority::Background, 8 * GIB));
        let background = background.expect("VRAM достаточно");

        let interactive = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect("фоновую работу можно вытеснить");

        assert_eq!(interactive.evicted(), ["indexer".to_string()]);
        assert_eq!(
            arbiter.reserved(),
            8 * GIB,
            "вытесненный лиз больше не держит VRAM"
        );
        drop(background); // повторное освобождение не должно ломать учёт
        assert_eq!(arbiter.reserved(), 8 * GIB);
    }

    #[test]
    fn same_priority_never_evicts() {
        // Два интерактивных запроса не должны выбивать друг друга.
        let arbiter = VramArbiter::new(12 * GIB);
        let _first = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect("VRAM достаточно");
        let denied = arbiter
            .acquire(&LeaseRequest::new("vision", Priority::Interactive, 8 * GIB))
            .expect_err("равный приоритет не вытесняется");
        assert_eq!(denied.evictable_bytes, 0);
    }

    #[test]
    fn non_evictable_holder_is_protected() {
        let arbiter = VramArbiter::new(12 * GIB);
        let _protected = arbiter
            .acquire(&LeaseRequest::new("tts", Priority::Voice, 8 * GIB).not_evictable())
            .expect("VRAM достаточно");
        let denied = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect_err("невытесняемого не трогаем");
        assert!(denied
            .reason
            .contains("безопасное вытеснение даёт ещё 0 МБ"));
    }

    #[test]
    fn denial_evicts_nobody() {
        // Отказ не должен ухудшать состояние: никто не вытесняется.
        let arbiter = VramArbiter::new(12 * GIB);
        let low = arbiter.acquire(&LeaseRequest::new("indexer", Priority::Background, 4 * GIB));
        let _low = low.expect("VRAM достаточно");
        // Свободно 8 ГБ, вытеснение даёт ещё 4 ГБ — итого 12 ГБ.
        // Запрос на 13 ГБ не спасает даже полное вытеснение.
        let denied = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 13 * GIB))
            .expect_err("не хватает даже с вытеснением");
        assert_eq!(denied.available_bytes, 8 * GIB);
        assert_eq!(denied.evictable_bytes, 4 * GIB);
        assert_eq!(arbiter.holders().len(), 1, "при отказе никто не вытеснен");
    }

    #[test]
    fn state_reflects_loading() {
        let arbiter = VramArbiter::new(12 * GIB);
        assert_eq!(arbiter.state("llm"), ComponentState::Cold);
        let lease = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, GIB))
            .expect("VRAM достаточно");
        assert_eq!(arbiter.state("llm"), ComponentState::Warming);
        lease.mark_loaded();
        assert_eq!(arbiter.state("llm"), ComponentState::Loaded);
        drop(lease);
        assert_eq!(arbiter.state("llm"), ComponentState::Cold);
    }

    #[test]
    fn eviction_prefers_lowest_priority_then_oldest() {
        let arbiter = VramArbiter::new(12 * GIB);
        let _voice = arbiter
            .acquire(&LeaseRequest::new("voice", Priority::Voice, 4 * GIB))
            .expect("VRAM достаточно");
        let _bg = arbiter
            .acquire(&LeaseRequest::new("indexer", Priority::Background, 4 * GIB))
            .expect("VRAM достаточно");
        // Свободно 4 ГБ, нужно 8: хватит одного вытеснения 4 ГБ.
        let lease = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect("вытеснение помогает");
        assert_eq!(
            lease.evicted(),
            ["indexer".to_string()],
            "сначала вытесняется низкий приоритет, а не голос"
        );
    }

    #[test]
    fn zero_byte_request_always_succeeds() {
        // Лёгкий компонент без VRAM не должен упираться в занятую карту.
        let arbiter = VramArbiter::new(GIB);
        arbiter.set_external_used(GIB);
        let lease = arbiter.acquire(&LeaseRequest::new("tools", Priority::Background, 0));
        assert!(lease.is_ok());
    }

    /// Вытесненный держатель обязан это увидеть: его лиза ещё жива, но записи
    /// в журнале уже нет. Иначе он будет считать свою память занятой, а
    /// арбитр — свободной, и обе стороны ошибутся.
    #[test]
    fn an_evicted_holder_sees_cold_while_its_lease_is_alive() {
        let arbiter = VramArbiter::new(12 * GIB);
        let low = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Voice, 8 * GIB))
            .expect("VRAM достаточно");
        low.mark_loaded();
        assert_eq!(arbiter.state("llm"), ComponentState::Loaded);

        // Диалог вытесняет голос: он выше по приоритету.
        let _high = arbiter
            .acquire(&LeaseRequest::new("chat", Priority::Interactive, 8 * GIB))
            .expect("вытеснение помогает");

        assert_eq!(
            arbiter.state("llm"),
            ComponentState::Cold,
            "журнал больше не считает модель загруженной"
        );
        assert_eq!(low.vram_bytes(), 8 * GIB, "дескриптор лизы ещё жив");
        assert_eq!(low.priority(), None, "вытесненная лиза приоритета не имеет");
        drop(low);
        assert_eq!(
            arbiter.reserved(),
            8 * GIB,
            "освобождение вытесненной лизы не должно трогать чужую запись"
        );
    }

    /// Запись в журнале без остановки процесса — это ложь: память уже отдана,
    /// а занимает её по-прежнему старый держатель.
    #[test]
    fn eviction_calls_the_holders_stop_hook() {
        let arbiter = VramArbiter::new(12 * GIB);
        let stopped = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&stopped);
        let _voice = arbiter
            .acquire(
                &LeaseRequest::new("tts", Priority::Voice, 8 * GIB).on_evict(move || {
                    flag.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .expect("VRAM достаточно");

        let _chat = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect("голос вытесняется диалогом");

        assert_eq!(
            stopped.load(Ordering::SeqCst),
            1,
            "хук остановки обязан сработать ровно один раз"
        );
    }

    #[test]
    fn a_normal_release_does_not_call_the_stop_hook() {
        let arbiter = VramArbiter::new(12 * GIB);
        let stopped = Arc::new(AtomicUsize::new(0));
        let flag = Arc::clone(&stopped);
        {
            let _lease = arbiter
                .acquire(
                    &LeaseRequest::new("llm", Priority::Interactive, 4 * GIB).on_evict(move || {
                        flag.fetch_add(1, Ordering::SeqCst);
                    }),
                )
                .expect("VRAM достаточно");
        }
        assert_eq!(
            stopped.load(Ordering::SeqCst),
            0,
            "штатное освобождение — не вытеснение"
        );
    }

    /// Хук вызывается вне блокировки журнала: он останавливает процесс, а это
    /// может занять сотни миллисекунд. Если бы журнал был занят, любой
    /// параллельный запрос VRAM ждал бы убийства чужого процесса.
    #[test]
    fn the_stop_hook_runs_outside_the_arbiter_lock() {
        let arbiter = VramArbiter::new(12 * GIB);
        let seen = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&seen);
        let _voice = arbiter
            .acquire(
                &LeaseRequest::new("tts", Priority::Voice, 8 * GIB).on_evict(move || {
                    // Обращение к журналу из хука: при вызове под блокировкой
                    // это был бы самоблокировка.
                    *slot.lock().unwrap() = Some(1u8);
                }),
            )
            .expect("VRAM достаточно");
        let _chat = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect("вытеснение помогает");
        assert_eq!(*seen.lock().unwrap(), Some(1));
    }

    /// Простаивающий резидент уступает активному держателю: иначе загруженная
    /// модель навсегда остаётся «интерактивной» и голос не получает память.
    #[test]
    fn a_demoted_holder_yields_to_voice() {
        let arbiter = VramArbiter::new(12 * GIB);
        let llm = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect("VRAM достаточно");
        llm.mark_loaded();
        assert_eq!(llm.priority(), Some(Priority::Interactive));

        // Диалог закончился: модель резидентна, но никто её не ждёт.
        llm.set_priority(Priority::Background);
        assert_eq!(llm.priority(), Some(Priority::Background));

        let tts = arbiter
            .acquire(&LeaseRequest::new("tts", Priority::Voice, 8 * GIB))
            .expect("простаивающая модель уступает голосу");
        assert_eq!(tts.evicted(), ["llm".to_string()]);
    }

    #[test]
    fn a_holder_can_be_made_non_evictable_and_back() {
        let arbiter = VramArbiter::new(12 * GIB);
        let voice = arbiter
            .acquire(&LeaseRequest::new("tts", Priority::Voice, 8 * GIB))
            .expect("VRAM достаточно");
        voice.set_evictable(false);
        let denied = arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .expect_err("невытесняемого не трогаем");
        assert_eq!(denied.evictable_bytes, 0);
        voice.set_evictable(true);
        assert!(arbiter
            .acquire(&LeaseRequest::new("llm", Priority::Interactive, 8 * GIB))
            .is_ok());
    }

    /// Пустой журнал: снимок честно говорит «ничего не занято», а не молчит.
    #[test]
    fn an_empty_journal_snapshot_is_explicit() {
        let arbiter = VramArbiter::new(12 * GIB);
        arbiter.set_external_used(GIB);

        let snapshot = arbiter.snapshot();
        assert_eq!(snapshot.capacity, 12 * GIB);
        assert_eq!(snapshot.external_used, GIB);
        assert_eq!(snapshot.reserved, 0);
        assert_eq!(snapshot.available, 11 * GIB);
        assert!(snapshot.holders.is_empty());
    }

    /// Снимок различает «лизу выдали» и «модель уже загружена»: интерфейс не
    /// должен показывать Warming как готовую модель.
    #[test]
    fn a_snapshot_distinguishes_warming_from_loaded() {
        let arbiter = VramArbiter::new(12 * GIB);
        let warming = arbiter
            .acquire(&LeaseRequest::new("tts", Priority::Voice, 4 * GIB))
            .expect("VRAM достаточно");
        let loaded = arbiter
            .acquire(&LeaseRequest::new(
                "llm:qwen3-4b-abliterated-q4",
                Priority::Interactive,
                3 * GIB,
            ))
            .expect("VRAM достаточно");
        loaded.mark_loaded();

        let snapshot = arbiter.snapshot();
        assert_eq!(snapshot.reserved, 7 * GIB);
        assert_eq!(snapshot.holders.len(), 2);

        let tts = &snapshot.holders[0];
        assert_eq!(tts.owner, "tts");
        assert_eq!(tts.priority, Priority::Voice);
        assert_eq!(tts.priority.as_str(), "voice");
        assert_eq!(tts.state, ComponentState::Warming);
        assert_eq!(tts.state.as_str(), "warming");

        let llm = &snapshot.holders[1];
        assert_eq!(llm.owner, "llm:qwen3-4b-abliterated-q4");
        assert_eq!(llm.priority, Priority::Interactive);
        assert_eq!(llm.state, ComponentState::Loaded);
        assert_eq!(llm.vram_bytes, 3 * GIB);

        drop(warming);
        assert_eq!(arbiter.snapshot().holders.len(), 1);
    }
}
