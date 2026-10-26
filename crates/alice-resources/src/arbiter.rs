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
//! Арбитр ничего не убивает: он возвращает имена вытесненных в
//! [`Lease::evicted`], а останавливает процессы вызывающий. Решение и действие
//! разделены намеренно — арбитр не знает, как устроен конкретный компонент.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// Приоритет держателя VRAM.
///
/// Порядок значим: `Background < Voice < Interactive`. Вытесняется тот, чей
/// приоритет меньше приоритета запроса.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Фоновая работа: обучение, индексация, обслуживание.
    Background,
    /// Голос: распознавание и синтез речи.
    Voice,
    /// Интерактивный диалог: пользователь ждёт ответа.
    Interactive,
}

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

/// Запрос на VRAM.
#[derive(Debug, Clone)]
pub struct LeaseRequest {
    /// Имя компонента (для журнала и списка вытеснения).
    pub owner: String,
    /// Приоритет держателя.
    pub priority: Priority,
    /// Сколько VRAM нужно, байт.
    pub vram_bytes: u64,
    /// Можно ли вытеснить этого держателя ради более приоритетного.
    pub evictable: bool,
}

impl LeaseRequest {
    /// Запрос на `vram_bytes` с приоритетом; вытесняемый по умолчанию.
    pub fn new(owner: impl Into<String>, priority: Priority, vram_bytes: u64) -> Self {
        Self {
            owner: owner.into(),
            priority,
            vram_bytes,
            evictable: true,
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
#[derive(Debug, Clone)]
struct LeaseRecord {
    owner: String,
    priority: Priority,
    vram_bytes: u64,
    evictable: bool,
    /// Порядковый номер выдачи: меньше — выдан раньше.
    seq: u64,
    /// Подтвердил ли компонент загрузку.
    loaded: bool,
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

    /// Расход VRAM процессами вне ALICE (не вытесняется).
    pub fn external_used(&self) -> u64 {
        self.lock().external_used
    }

    /// Учесть расход VRAM процессами вне ALICE.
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

    /// Действующие держатели: `(имя, приоритет, байт)` в порядке выдачи.
    pub fn holders(&self) -> Vec<(String, Priority, u64)> {
        self.lock()
            .leases
            .values()
            .map(|lease| (lease.owner.clone(), lease.priority, lease.vram_bytes))
            .collect()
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
    /// нужное. Имена вытесненных попадают в [`Lease::evicted`].
    ///
    /// # Errors
    /// `Denied`, если даже полное вытеснение безопасных держателей не даёт
    /// нужного объёма. Тогда не вытесняется никто: отказ не должен оставлять
    /// систему в худшем состоянии, чем до запроса.
    pub fn acquire(&self, request: &LeaseRequest) -> Result<Lease<'_>, Denied> {
        let mut inner = self.lock();

        let available = inner.available();
        if available >= request.vram_bytes {
            return Ok(self.grant(&mut inner, request, Vec::new()));
        }

        // Кандидаты: строго ниже по приоритету и вытесняемые.
        // Порядок — сначала самый низкий приоритет, затем самый ранний.
        let mut candidates: Vec<(Priority, u64, u64, String)> = inner
            .leases
            .iter()
            .filter(|(_, lease)| lease.evictable && lease.priority < request.priority)
            .map(|(id, lease)| (lease.priority, lease.seq, *id, lease.owner.clone()))
            .collect();
        candidates.sort_by_key(|(priority, seq, _, _)| (*priority, *seq));

        // Полный объём безопасно вытесняемого — для честного сообщения об
        // отказе, даже если для решения хватило бы части.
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
        for (id, owner) in planned {
            inner.leases.remove(&id);
            evicted.push(owner);
        }
        Ok(self.grant(&mut inner, request, evicted))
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
            },
        );
        Lease {
            arbiter: self,
            id,
            owner: request.owner.clone(),
            vram_bytes: request.vram_bytes,
            priority: request.priority,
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
}

/// Держатель VRAM. Освобождает занятое при уничтожении.
#[derive(Debug)]
pub struct Lease<'a> {
    arbiter: &'a VramArbiter,
    id: u64,
    owner: String,
    vram_bytes: u64,
    priority: Priority,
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

    /// Приоритет держателя.
    pub fn priority(&self) -> Priority {
        self.priority
    }

    /// Кого пришлось вытеснить, чтобы выдать эту лизу.
    ///
    /// Процессы останавливает вызывающий: арбитр только ведёт учёт.
    pub fn evicted(&self) -> &[String] {
        &self.evicted
    }

    /// Подтвердить, что компонент действительно загрузился.
    pub fn mark_loaded(&self) {
        self.arbiter.mark_loaded(self.id);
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
/// первого обращения — до того, как ALICE что-либо загрузила, поэтому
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
        drop(low);
        assert_eq!(
            arbiter.reserved(),
            8 * GIB,
            "освобождение вытесненной лизы не должно трогать чужую запись"
        );
    }
}
