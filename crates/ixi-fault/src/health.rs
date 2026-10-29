//! Проверки состояния компонентов (Шаг 7.2 спеки).
//!
//! Каждый компонент сообщает: готов ли он, отвечает ли на запросы,
//! выполняет ли задачи, сколько занимает обработка, есть ли ошибки,
//! доступен ли резервный вариант.
//!
//! Ключевое различение спеки: «живой процесс» (`alive`) и «действительно
//! работающий сервис» (`serving`) — это РАЗНЫЕ состояния. Зависший
//! процесс жив, но не отвечает: такой компонент считается неработающим.

use std::time::Duration;

/// Отчёт о состоянии компонента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    /// Имя компонента.
    pub component: String,
    /// Жив ли процесс (не аварийно завершён).
    pub alive: bool,
    /// Действительно ли работает сервис (отмечает запросы).
    pub serving: bool,
    /// Выполняется ли сейчас полезная задача.
    pub busy: bool,
    /// Время последней обработки (замер; None — ещё не было запросов).
    pub last_processing_time: Option<Duration>,
    /// Число ошибок с момента последней успешной работы.
    pub recent_errors: u32,
    /// Доступен ли резервный вариант на случай отказа основного.
    pub fallback_available: bool,
}

impl HealthReport {
    /// Проверка: компонент действительно работоспособен.
    /// Живой, но не отвечающий процесс НЕ считается работающим.
    pub fn is_healthy(&self) -> bool {
        self.alive && self.serving
    }

    /// Заготовка отчёта для тестов и шаблонов.
    pub fn dummy(component: &str) -> Self {
        Self {
            component: component.to_string(),
            alive: false,
            serving: false,
            busy: false,
            last_processing_time: None,
            recent_errors: 0,
            fallback_available: false,
        }
    }
}

/// Сводное состояние компонента с точки зрения менеджера отказов.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthVerdict {
    /// Работает: жив и отвечает.
    Healthy,
    /// Живой процесс, но не отвечает (зависание — кандидат на резерв).
    AliveButNotServing,
    /// Процесс мертв (авария, не запущен).
    Dead,
    /// Запускать нечего: движок или модель не установлены, голос не настроен.
    ///
    /// Отличается от [`HealthVerdict::Dead`] тем, что перезапуск не поможет —
    /// нужен другой ответ («докачать»). Отчёт [`HealthReport`] такого вердикта
    /// не даёт: отчёт описывает процесс, который существует.
    Missing,
}

impl HealthVerdict {
    /// Имя вердикта для интерфейса и JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "ok",
            Self::AliveButNotServing => "degraded",
            Self::Dead => "failed",
            Self::Missing => "missing",
        }
    }

    /// Всё в порядке.
    pub fn is_ok(self) -> bool {
        self == Self::Healthy
    }

    /// Без этого компонента основная работа не идёт.
    pub fn is_blocking(self) -> bool {
        matches!(self, Self::Dead | Self::Missing)
    }

    /// Место в порядке тяжести: больше — хуже.
    ///
    /// «Отсутствует» тяжелее, чем «упал»: упавшее можно поднять, а
    /// отсутствующее нужно сначала скачать. Сравнение числом, а не по
    /// алфавиту: алфавит поставил бы `degraded` после `failed`.
    pub fn severity(self) -> u8 {
        match self {
            Self::Healthy => 0,
            Self::AliveButNotServing => 1,
            Self::Dead => 2,
            Self::Missing => 3,
        }
    }
}

/// Худший вердикт набора — сводка по компонентам.
///
/// Пустой набор — «в порядке»: о поломках ничего не известно, и выдумывать
/// тревогу не из чего.
pub fn worst(verdicts: impl IntoIterator<Item = HealthVerdict>) -> HealthVerdict {
    verdicts
        .into_iter()
        .max_by_key(|verdict| verdict.severity())
        .unwrap_or(HealthVerdict::Healthy)
}

/// Классификация отчёта в вердикт.
///
/// [`HealthVerdict::Missing`] здесь не появляется: отчёт приходит от того, что
/// уже существует.
pub fn verdict(report: &HealthReport) -> HealthVerdict {
    match (report.alive, report.serving) {
        (true, true) => HealthVerdict::Healthy,
        (true, false) => HealthVerdict::AliveButNotServing,
        (false, _) => HealthVerdict::Dead,
    }
}

/// Источник здоровья: замеряемое или заявленное компонентом.
#[derive(Debug, Default)]
pub struct HealthLedger {
    reports: std::sync::Mutex<Vec<HealthReport>>,
}

impl HealthLedger {
    /// Пустой журнал.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<HealthReport>> {
        self.reports
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Зафиксировать свежий отчёт компонента (замещает прежний).
    pub fn update(&self, report: HealthReport) {
        let mut guard = self.lock();
        if let Some(slot) = guard.iter_mut().find(|r| r.component == report.component) {
            *slot = report;
        } else {
            guard.push(report);
        }
    }

    /// Последний отчёт компонента.
    pub fn latest(&self, component: &str) -> Option<HealthReport> {
        self.lock()
            .iter()
            .find(|r| r.component == component)
            .cloned()
    }

    /// Вердикт по последнему отчёту (None — компонент неизвестен).
    pub fn verdict_of(&self, component: &str) -> Option<HealthVerdict> {
        self.latest(component).as_ref().map(verdict)
    }

    /// Список компонентов с их вердиктами.
    pub fn all(&self) -> Vec<(String, HealthVerdict)> {
        self.lock()
            .iter()
            .map(|r| (r.component.clone(), verdict(r)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    fn report(alive: bool, serving: bool) -> HealthReport {
        HealthReport {
            component: "recognizer".to_string(),
            alive,
            serving,
            busy: alg_helper(),
            last_processing_time: Some(Duration::from_millis(20)),
            recent_errors: 0,
            fallback_available: true,
        }
    }

    fn alg_helper() -> bool {
        false
    }

    #[test]
    fn alive_but_not_serving_is_not_healthy() {
        // Ключевое различение спеки 7.2: живой процесс ≠ работающий сервис.
        assert!(verdict(&report(true, true)) == HealthVerdict::Healthy);
        assert!(verdict(&report(true, false)) == HealthVerdict::AliveButNotServing);
        assert!(!report(true, false).is_healthy());
        assert!(verdict(&report(false, false)) == HealthVerdict::Dead);
    }

    /// «Отсутствует» тяжелее «упал»: упавшее можно поднять, отсутствующее
    /// нужно сначала скачать. Сводка берёт худшее, а не первое.
    #[test]
    fn the_worst_verdict_wins() {
        assert_eq!(
            worst([
                HealthVerdict::Healthy,
                HealthVerdict::AliveButNotServing,
                HealthVerdict::Dead,
            ]),
            HealthVerdict::Dead
        );
        assert_eq!(
            worst([HealthVerdict::Dead, HealthVerdict::Missing]),
            HealthVerdict::Missing
        );
        assert_eq!(
            worst([HealthVerdict::Healthy, HealthVerdict::Healthy]),
            HealthVerdict::Healthy
        );
        // Пустой набор — не тревога: о поломках ничего не известно.
        assert_eq!(worst([]), HealthVerdict::Healthy);
    }

    /// Сравнение по числу, а не по алфавиту: имена вердиктов для интерфейса
    /// (`degraded` < `failed`) по алфавиту шли бы не в том порядке.
    #[test]
    fn severity_grows_with_trouble() {
        assert!(HealthVerdict::Healthy.severity() < HealthVerdict::AliveButNotServing.severity());
        assert!(HealthVerdict::AliveButNotServing.severity() < HealthVerdict::Dead.severity());
        assert!(HealthVerdict::Dead.severity() < HealthVerdict::Missing.severity());
        assert!(HealthVerdict::Healthy.is_ok());
        assert!(!HealthVerdict::Missing.is_ok());
        assert!(HealthVerdict::Missing.is_blocking());
        assert!(!HealthVerdict::AliveButNotServing.is_blocking());
    }

    #[test]
    fn verdicts_have_names_for_the_interface() {
        assert_eq!(HealthVerdict::Healthy.as_str(), "ok");
        assert_eq!(HealthVerdict::AliveButNotServing.as_str(), "degraded");
        assert_eq!(HealthVerdict::Dead.as_str(), "failed");
        assert_eq!(HealthVerdict::Missing.as_str(), "missing");
    }

    #[test]
    fn ledger_keeps_latest_per_component() {
        let ledger = HealthLedger::new();
        ledger.update(report(true, false));
        ledger.update({
            let mut r = report(true, true);
            r.component = "other".to_string();
            r
        });
        assert_eq!(
            ledger.verdict_of("recognizer"),
            Some(HealthVerdict::AliveButNotServing)
        );
        assert_eq!(ledger.verdict_of("other"), Some(HealthVerdict::Healthy));
        assert_eq!(ledger.verdict_of("unknown"), None);
        // Замена того же компонента — вердикт обновляется.
        ledger.update(report(true, true));
        assert_eq!(
            ledger.verdict_of("recognizer"),
            Some(HealthVerdict::Healthy)
        );
    }
}
