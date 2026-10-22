//! Базовые измерения показателей (Шаг 6.6 спеки).
//!
//! Измеряются и сохраняются фактические показатели: RAM процесса (наш
//! резидентный объём), доступная и общая RAM системы, в точках:
//! запуск (startup), покой (idle), голосовой ввод (voice), активная модель
//! (model), несколько параллельных задач (multi-task).
//!
//! Правило спеки: конфигурационные бюджеты и реальные измерения хранятся
//! отдельно; никаких универсальных лимитов RAM не изобретается — числа
//! либо измерены (зафиксированы), либо помечены приблизительными.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Вид точки измерения (по списку Шага 6.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasurePointKind {
    /// Сразу после запуска системы.
    Startup,
    /// В покое (без активных задач).
    Idle,
    /// Во время голосового ввода (Этап 12; в v1 голос не активен —
    /// точка всё равно фиксируется, чтобы база была сопоставимой).
    VoiceInput,
    /// Активная тяжёлая модель.
    ModelActive,
    /// Несколько задач одновременно.
    MultiTask,
}

impl MeasurePointKind {
    /// Стабильное имя (для журналов и сравнения между запусками).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Startup => "startup",
            Self::Idle => "idle",
            Self::VoiceInput => "voice",
            Self::ModelActive => "model",
            Self::MultiTask => "multi-task",
        }
    }
}

/// Одна точка измерения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeasurePoint {
    /// Вид точки.
    pub kind: MeasurePointKind,
    /// Момент (мс Unix).
    pub at_millis: u64,
    /// Резидентная память нашего процесса (байты; измерено, sysinfo).
    pub process_ram_bytes: u64,
    /// Доступная RAM системы (байты; измерено).
    pub system_available_ram_bytes: u64,
    /// Общая RAM системы (байты; измерено).
    pub system_total_ram_bytes: u64,
}

impl MeasurePoint {
    /// Реальное измерение в текущий момент.
    pub fn measure_now(kind: MeasurePointKind) -> Self {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let pid = sysinfo::Pid::from_u32(std::process::id());
        sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::Some(&[pid]),
            true,
            sysinfo::ProcessRefreshKind::everything().without_cpu(),
        );
        let process_ram = sys.process(pid).map(|p| p.memory()).unwrap_or(0);
        Self {
            kind,
            at_millis: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            process_ram_bytes: process_ram,
            system_available_ram_bytes: sys.available_memory(),
            system_total_ram_bytes: sys.total_memory(),
        }
    }
}

/// Книга измерений: копит точки за все запуски сессии.
#[derive(Default)]
pub struct MetricsLedger {
    points: Mutex<Vec<MeasurePoint>>,
}

impl MetricsLedger {
    /// Предел числа точек: книга не растёт бесконечно за долгую сессию.
    pub const MAX_POINTS: usize = 512;

    /// Пустая книга.
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<MeasurePoint>> {
        self.points
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Записать реальное измерение точки.
    ///
    /// При переполнении удаляются самые старые точки (ограниченная память).
    pub fn record(&self, kind: MeasurePointKind) -> MeasurePoint {
        let p = MeasurePoint::measure_now(kind);
        let mut points = self.lock();
        if points.len() >= Self::MAX_POINTS {
            points.remove(0);
        }
        points.push(p.clone());
        p
    }

    /// Пик резидентной памяти процесса по зафиксированным точкам.
    pub fn peak_process_ram(&self) -> u64 {
        self.lock()
            .iter()
            .map(|p| p.process_ram_bytes)
            .max()
            .unwrap_or(0)
    }

    /// Средняя доступная RAM по точкам (сводка для Шага 6.4.7).
    pub fn average_available_ram(&self) -> Option<u64> {
        let guard = self.lock();
        if guard.is_empty() {
            return None;
        }
        let sum: u128 = guard
            .iter()
            .map(|p| u128::from(p.system_available_ram_bytes))
            .sum();
        Some(u64::try_from(sum / guard.len() as u128).unwrap_or(u64::MAX))
    }

    /// Все точки (для отчёта Шага 6.6).
    pub fn snapshot(&self) -> Vec<MeasurePoint> {
        self.lock().clone()
    }

    /// Число зафиксированных точек.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Пуста ли книга.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn measure_point_is_real() {
        let p = MeasurePoint::measure_now(MeasurePointKind::Startup);
        assert!(p.at_millis > 0);
        assert!(p.system_total_ram_bytes > 0, "RAM машины определена");
        assert!(p.system_available_ram_bytes <= p.system_total_ram_bytes);
        // Резидентная память нашего процесса строго измерена и ненулевая.
        assert!(p.process_ram_bytes > 0);
        assert_eq!(p.kind.as_str(), "startup");
    }

    #[test]
    fn ledger_accumulates_and_aggregates() {
        let ledger = MetricsLedger::new();
        assert!(ledger.is_empty());
        ledger.record(MeasurePointKind::Startup);
        ledger.record(MeasurePointKind::Idle);
        ledger.record(MeasurePointKind::MultiTask);
        assert_eq!(ledger.len(), 3);
        assert!(ledger.peak_process_ram() > 0);
        assert!(ledger.average_available_ram().is_some());
        let pts = ledger.snapshot();
        assert_eq!(pts[0].kind, MeasurePointKind::Startup);
        assert_eq!(pts[2].kind, MeasurePointKind::MultiTask);
    }

    #[test]
    fn ledger_is_bounded_for_long_sessions() {
        let ledger = MetricsLedger::new();
        for index in 0..MetricsLedger::MAX_POINTS + 8 {
            ledger.record(if index % 2 == 0 {
                MeasurePointKind::Idle
            } else {
                MeasurePointKind::VoiceInput
            });
        }
        assert_eq!(ledger.len(), MetricsLedger::MAX_POINTS);
        // Последняя запись остаётся в книге, самые старые вытесняются.
        assert_eq!(
            ledger.snapshot().last().map(|point| point.kind),
            Some(MeasurePointKind::VoiceInput)
        );
    }

    #[test]
    fn all_kinds_have_stable_names() {
        assert_eq!(MeasurePointKind::VoiceInput.as_str(), "voice");
        assert_eq!(MeasurePointKind::ModelActive.as_str(), "model");
        assert_ne!(
            MeasurePointKind::VoiceInput.as_str(),
            MeasurePointKind::ModelActive.as_str()
        );
    }
}
