//! Фоновый сбор телеметрии.
//!
//! Все системные вызовы (`sysinfo`, `nvidia-smi`, SMTC, перечисление окон)
//! выполняются в отдельном потоке и приходят в интерфейс готовым снимком.
//! Это главное условие плавной анимации: кадр не ждёт ни одного системного
//! запроса.
//!
//! Крейт общий для egui-интерфейса и Command Center: второй сборщик
//! телеметрии не создаётся.

use std::sync::mpsc::{self, Receiver};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use alice_platform::windows::now_playing::NowPlaying;

/// Снимок телеметрии для интерфейса.
#[derive(Clone, Debug, Default)]
pub struct Metrics {
    /// Занятая RAM в ГиБ.
    pub ram_used_gib: f64,
    /// Общая RAM в ГиБ.
    pub ram_total_gib: f64,
    /// Ядер CPU.
    pub cpu_cores: usize,
    /// Текущая загрузка CPU, 0..1.
    pub cpu_ratio: f32,
    /// Занятое место на дисках, ГиБ.
    pub disk_used_gib: f64,
    /// Общее место на дисках, ГиБ.
    pub disk_total_gib: f64,
    /// Число процессов.
    pub processes: usize,
    /// Число окон.
    pub windows: usize,
    /// Число приложений.
    pub apps: usize,
    /// Число доменов памяти.
    pub memory_domains: usize,
    /// Число записей памяти.
    pub memory_entries: i64,
    /// Название GPU.
    pub gpu: Option<String>,
    /// Объём VRAM, ГиБ.
    pub vram_gib: Option<f64>,
    /// Занятая VRAM, ГиБ.
    pub vram_used_gib: Option<f64>,
    /// Текущая загрузка GPU, 0..1.
    pub gpu_ratio: f32,
    /// Текущий медиасеанс.
    pub now_playing: Option<NowPlaying>,
    /// Время снимка (мс Unix).
    pub captured_at_ms: u64,
}

impl Metrics {
    /// Доля занятой RAM, 0..1.
    pub fn ram_ratio(&self) -> f32 {
        if self.ram_total_gib <= 0.0 {
            0.0
        } else {
            (self.ram_used_gib / self.ram_total_gib) as f32
        }
    }

    /// Доля занятого места на дисках, 0..1.
    pub fn disk_ratio(&self) -> f32 {
        if self.disk_total_gib <= 0.0 {
            0.0
        } else {
            (self.disk_used_gib / self.disk_total_gib) as f32
        }
    }

    /// Текст RAM.
    pub fn ram_text(&self) -> String {
        format!("{:.1} / {:.1} ГиБ", self.ram_used_gib, self.ram_total_gib)
    }

    /// Текст дисков.
    pub fn disk_text(&self) -> String {
        format!("{:.0} / {:.0} ГиБ", self.disk_used_gib, self.disk_total_gib)
    }

    /// Текст GPU.
    pub fn gpu_text(&self) -> String {
        self.gpu.clone().unwrap_or_else(|| "недоступен".to_string())
    }

    /// Текст VRAM: занято / всего, если драйвер сообщает занятое.
    pub fn vram_text(&self) -> String {
        match (self.vram_used_gib, self.vram_gib) {
            (Some(used), Some(total)) => format!("{used:.1} / {total:.1} ГиБ"),
            (None, Some(total)) => format!("{total:.1} ГиБ"),
            _ => "н/д".to_string(),
        }
    }
}

/// Фоновый сэмплер.
pub struct Sampler {
    receiver: Receiver<Metrics>,
    last: Mutex<Option<Metrics>>,
    _handle: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    /// Запустить сбор: первый снимок сразу, далее раз в секунду.
    pub fn start(memory_path: std::path::PathBuf) -> Self {
        let (sender, receiver) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("alice-metrics".into())
            .spawn(move || loop {
                let snapshot = collect(&memory_path);
                if sender.send(snapshot).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            })
            .ok();
        // Если поток не запустился, снимков просто не будет: интерфейс
        // покажет нули, а не выдуманные значения.
        if let Some(handle) = handle {
            Self {
                receiver,
                last: Mutex::new(None),
                _handle: Some(handle),
            }
        } else {
            Self {
                receiver,
                last: Mutex::new(None),
                _handle: None,
            }
        }
    }

    /// Забрать самый свежий снимок.
    ///
    /// Догоняем до последнего: если интерфейс отставал, старые кадры не нужны.
    /// Последний снимок сохраняется между опросами: окно, которое опрашивает
    /// чаще фонового потока, не должно на кадр показывать «данных нет».
    pub fn latest(&self) -> Option<Metrics> {
        let mut last = self
            .last
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while let Ok(snapshot) = self.receiver.try_recv() {
            *last = Some(snapshot);
        }
        last.clone()
    }
}

/// Собрать один снимок. Вызывается только из фонового потока.
fn collect(memory_path: &std::path::Path) -> Metrics {
    let mut metrics = Metrics {
        captured_at_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        ..Metrics::default()
    };
    let started = Instant::now();
    let Ok(platform) = alice_platform::Platform::current() else {
        return metrics;
    };

    if let Ok(info) = platform.system().info() {
        metrics.ram_total_gib = info.total_memory as f64 / 1024.0 / 1024.0 / 1024.0;
        let available = info.available_memory as f64 / 1024.0 / 1024.0 / 1024.0;
        metrics.ram_used_gib = (metrics.ram_total_gib - available).max(0.0);
        metrics.cpu_cores = info.cpu_count;
        metrics.cpu_ratio = info.cpu_usage_pct as f32 / 100.0;
        let total: u64 = info.disks.iter().map(|disk| disk.total).sum();
        let free: u64 = info.disks.iter().map(|disk| disk.available).sum();
        metrics.disk_total_gib = total as f64 / 1024.0 / 1024.0 / 1024.0;
        metrics.disk_used_gib = (total.saturating_sub(free)) as f64 / 1024.0 / 1024.0 / 1024.0;
    }

    metrics.processes = platform
        .processes()
        .list()
        .map(|items| items.len())
        .unwrap_or(0);
    metrics.windows = platform
        .windows()
        .list()
        .map(|items| items.len())
        .unwrap_or(0);
    metrics.apps = platform.apps().list().len();

    if let Ok(db) = alice_memory::MemoryDb::open(memory_path) {
        if let Ok(items) = db.overview() {
            metrics.memory_domains = items.len();
            metrics.memory_entries = items.iter().map(|item| item.count).sum();
        }
    }

    // GPU опрашиваем реже: `nvidia-smi` — отдельный процесс, поэтому кэшируем
    // на 3 секунды: загрузка GPU меняется быстро.
    if started.elapsed() < Duration::from_millis(400) {
        if let Some((name, total, used, ratio)) = cached_gpu() {
            metrics.gpu = Some(name);
            metrics.vram_gib = total;
            metrics.vram_used_gib = used;
            metrics.gpu_ratio = ratio;
        }
    }

    metrics.now_playing = alice_platform::windows::now_playing::now_playing();
    metrics
}

/// Кэш сведений о GPU: (название, VRAM ГиБ).
type GpuCache =
    std::sync::Mutex<Option<(Instant, Option<(String, Option<f64>, Option<f64>, f32)>)>>;

/// Прочитать GPU из кэша или опросить систему заново.
fn cached_gpu() -> Option<(String, Option<f64>, Option<f64>, f32)> {
    static CACHE: std::sync::OnceLock<GpuCache> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = cache.lock().unwrap_or_else(|poison| poison.into_inner());
    if let Some((at, value)) = guard.as_ref() {
        if at.elapsed() < Duration::from_secs(3) {
            return value.clone();
        }
    }
    let snapshot = alice_resources::SystemSnapshot::capture();
    let value = snapshot.gpu.as_ref().map(|gpu| {
        (
            gpu.name.clone(),
            gpu.vram_bytes
                .map(|bytes| bytes as f64 / 1024.0 / 1024.0 / 1024.0),
            gpu.used_vram_bytes
                .map(|bytes| bytes as f64 / 1024.0 / 1024.0 / 1024.0),
            gpu.utilization_pct.unwrap_or(0) as f32 / 100.0,
        )
    });
    *guard = Some((Instant::now(), value.clone()));
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratios_and_texts_handle_missing_data() {
        let empty = Metrics::default();
        assert_eq!(empty.ram_ratio(), 0.0);
        assert_eq!(empty.disk_ratio(), 0.0);
        assert_eq!(empty.gpu_text(), "недоступен");
        assert_eq!(empty.vram_text(), "н/д");
        assert_eq!(empty.ram_text(), "0.0 / 0.0 ГиБ");
    }

    #[test]
    fn latest_keeps_the_last_snapshot_between_polls() {
        let started = Instant::now();
        let (sender, receiver) = mpsc::channel();
        assert!(
            sender
                .send(Metrics {
                    cpu_cores: 7,
                    ..Default::default()
                })
                .is_ok(),
            "тестовый канал должен принимать снимок"
        );
        let sampler = Sampler {
            receiver,
            last: Mutex::new(None),
            _handle: None,
        };

        assert!(sampler.latest().is_some());
        // Повторный опрос чаще фонового потока не должен «мигать» пустотой.
        let Some(cached) = sampler.latest() else {
            panic!("последний снимок должен сохраняться");
        };
        assert_eq!(cached.cpu_cores, 7);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "кэш не должен требовать ожидания"
        );
    }

    #[test]
    fn ratios_are_computed_from_used_and_total() {
        let metrics = Metrics {
            ram_used_gib: 8.0,
            ram_total_gib: 32.0,
            disk_used_gib: 250.0,
            disk_total_gib: 1000.0,
            ..Default::default()
        };
        assert!((metrics.ram_ratio() - 0.25).abs() < 1e-6);
        assert!((metrics.disk_ratio() - 0.25).abs() < 1e-6);
        assert_eq!(metrics.ram_text(), "8.0 / 32.0 ГиБ");
        assert_eq!(metrics.disk_text(), "250 / 1000 ГиБ");
    }
}
