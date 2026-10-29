//! Системная информация (Шаг 6.1 спеки).
//!
//! Снимок содержит только необходимое: ОС, число логических процессоров,
//! доступная/общая RAM, доступный/общий дисковый объём (системного диска),
//! GPU — если определён. Спека прямо запрещает сбор лишних сведений
//! об устройстве, поэтому снимок не содержит серийников, MAC-адресов
//! и других идентифицирующих данных.
//!
//! GPU: обнаружение аппаратного ускорения выполняется на Этапе 12 (Шаг 12.2 —
//! выбор модели по VRAM). Источник — `nvidia-smi`: если его нет или он не
//! ответил, поле остаётся `None`, и это честный факт, а не догадка.

/// Сведения о GPU, если определены.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    /// Название (как определилось).
    pub name: String,
    /// VRAM, если её можно определить.
    pub vram_bytes: Option<u64>,
    /// Занятая VRAM, если драйвер её сообщает.
    pub used_vram_bytes: Option<u64>,
    /// Загрузка GPU, проценты (0..100), если драйвер её сообщает.
    pub utilization_pct: Option<u32>,
}

/// Снимок ресурсов машины.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemSnapshot {
    /// Операционная система.
    pub os: String,
    /// Архитектура.
    pub arch: String,
    /// Число логических процессоров.
    pub logical_cpus: usize,
    /// Общий объём RAM.
    pub total_ram_bytes: u64,
    /// Доступная RAM (не занятая системой и процессами).
    pub available_ram_bytes: u64,
    /// Общий объём системного диска.
    pub disk_total_bytes: u64,
    /// Доступный объём системного диска.
    pub disk_available_bytes: u64,
    /// GPU, если определён.
    pub gpu: Option<GpuInfo>,
    /// Метка свежести снимка (мс Unix).
    pub captured_at_millis: u64,
}

impl SystemSnapshot {
    /// Снимок текущего состояния машины (реальные измерения через sysinfo).
    pub fn capture() -> Self {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        // RAM — только память, никакого лишнего refresh.
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let total_ram = sys.total_memory();
        let available_ram = sys.available_memory();

        // Системный диск: точка монтирования корня или диска Windows.
        let disks = sysinfo::Disks::new_with_refreshed_list();
        let pick = disks
            .list()
            .iter()
            .find(|d| {
                let m = d.mount_point().to_string_lossy().to_lowercase();
                m == "/" || m == "c:\\" || m == "c:"
            })
            .or_else(|| disks.list().first());

        let (disk_total, disk_avail) = pick
            .map(|d| (d.total_space(), d.available_space()))
            .unwrap_or((0, 0));

        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            logical_cpus: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(0),
            total_ram_bytes: total_ram,
            available_ram_bytes: available_ram,
            disk_total_bytes: disk_total,
            disk_available_bytes: disk_avail,
            gpu: detect_gpu(),
            captured_at_millis: now,
        }
    }

    /// Есть ли достаточно RAM под запрос.
    pub fn ram_available(&self, requested_bytes: u64) -> bool {
        self.available_ram_bytes >= requested_bytes
    }

    /// Диск не критически заполнен (≥5% свободно).
    pub fn disk_healthy(&self) -> bool {
        self.disk_total_bytes == 0 || (self.disk_available_bytes * 100) / self.disk_total_bytes >= 5
    }
}

/// Определить GPU через `nvidia-smi`.
///
/// Ошибки не превращаются в догадки: нет утилиты, нет ответа или странный
/// формат — `None`. Вызывается только при снятии снимка (перед запуском
/// тяжёлого компонента), а не в цикле.
pub fn detect_gpu() -> Option<GpuInfo> {
    let mut command = std::process::Command::new("nvidia-smi");
    hide_console(&mut command);
    let output = command
        .args([
            "--query-gpu=name,memory.total,memory.used,utilization.gpu",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_nvidia_smi(&String::from_utf8_lossy(&output.stdout))
}

fn parse_nvidia_smi(text: &str) -> Option<GpuInfo> {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    // Поддерживаем и старый формат (name, memory.total), и полный
    // (name, memory.total, memory.used, utilization.gpu).
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    if parts.len() < 2 {
        return None;
    }
    let name = parts[0];
    let memory_mib: u64 = parts[1].parse().ok()?;
    if name.is_empty() || memory_mib == 0 {
        return None;
    }
    let used_vram_bytes = parts
        .get(2)
        .and_then(|value| value.parse::<u64>().ok())
        .map(|mib| mib * 1024 * 1024);
    let utilization_pct = parts
        .get(3)
        .and_then(|value| value.parse::<u32>().ok())
        .map(|value| value.min(100));
    Some(GpuInfo {
        name: name.to_string(),
        vram_bytes: Some(memory_mib * 1024 * 1024),
        used_vram_bytes,
        utilization_pct,
    })
}

/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

/// Свободное место на диске, где лежит каталог.
///
/// Модели ставятся в каталог данных пользователя, а не обязательно на
/// системный диск: на машине с отдельным диском для профиля разница
/// реальна, и проверять место надо там, куда файлы пойдут. `None` — диск
/// не найден (сетевой путь, неразобранный том), и тогда проверка места
/// просто не выполняется.
pub fn disk_free_at(path: &std::path::Path) -> Option<u64> {
    let target = existing_ancestor(path);
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let mut best: Option<(usize, u64)> = None;
    for disk in disks.list() {
        let mount = disk.mount_point();
        if !target.starts_with(mount) {
            continue;
        }
        // Дисков может быть несколько (диск вложен в диск) — берём самый
        // глубокий, подходящий под путь.
        let depth = mount.as_os_str().len();
        match best {
            Some((best_depth, _)) if best_depth >= depth => {}
            _ => best = Some((depth, disk.available_space())),
        }
    }
    best.map(|(_, free)| free)
}

/// Ближайший существующий предок пути — с приведением к абсолютному виду.
///
/// Каталога может ещё не быть (первый запуск), а искать диск нужно по
/// тому, что на месте.
fn existing_ancestor(path: &std::path::Path) -> std::path::PathBuf {
    let mut current = path.to_path_buf();
    loop {
        if current.exists() {
            return current.canonicalize().unwrap_or(current);
        }
        match current.parent() {
            Some(parent) if parent != current => current = parent.to_path_buf(),
            _ => return path.to_path_buf(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn snapshot_is_real_and_plausible() {
        let snap = SystemSnapshot::capture();
        // ОС сообщается честно.
        assert!(!snap.os.is_empty());
        assert!(snap.logical_cpus >= 1);
        assert!(snap.logical_cpus <= 4096);
        // RAM: доступная не может превышать общую; обе строго > 0 на реальной машине.
        assert!(snap.total_ram_bytes > 0);
        assert!(snap.available_ram_bytes <= snap.total_ram_bytes);
        // Диск: либо определён (оба > 0), либо полностью 0 (нет диска).
        assert!(
            (snap.disk_total_bytes > 0 && snap.disk_available_bytes > 0)
                || (snap.disk_total_bytes == 0 && snap.disk_available_bytes == 0)
        );
        // GPU: либо честно определён, либо отсутствует; «примерно» не бывает.
        if let Some(gpu) = &snap.gpu {
            assert!(!gpu.name.is_empty());
            assert!(gpu.vram_bytes.unwrap_or(0) > 0);
        }
        assert!(snap.captured_at_millis > 0);
    }

    #[test]
    fn nvidia_smi_utilization_is_parsed_within_a_second() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let parsed = parse_nvidia_smi("RTX 3060, 12288, 1024, 37\n");
            let _ = tx.send(parsed);
        });
        let parsed = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("разбор nvidia-smi за 1 с")
            .expect("GPU");
        assert_eq!(parsed.used_vram_bytes, Some(1024 * 1024 * 1024));
        assert_eq!(parsed.utilization_pct, Some(37));
        // Старый формат тоже должен читаться.
        let legacy = parse_nvidia_smi("RTX 3060, 12288\n").expect("GPU");
        assert_eq!(legacy.utilization_pct, None);
        assert_eq!(legacy.used_vram_bytes, None);
    }

    #[test]
    fn nvidia_smi_output_is_parsed_strictly() {
        let parsed = parse_nvidia_smi("NVIDIA GeForce RTX 3060, 12288\n").expect("GPU");
        assert_eq!(parsed.name, "NVIDIA GeForce RTX 3060");
        assert_eq!(parsed.vram_bytes, Some(12288 * 1024 * 1024));

        // Несколько GPU — берём первый (порядок nvidia-smi стабилен).
        let first = parse_nvidia_smi("GPU A, 8192\nGPU B, 24576\n").expect("GPU");
        assert_eq!(first.name, "GPU A");

        assert!(parse_nvidia_smi("").is_none());
        assert!(parse_nvidia_smi("мусор").is_none());
        assert!(parse_nvidia_smi("GPU, 0").is_none());
        assert!(parse_nvidia_smi(", 8192").is_none());
        assert!(parse_nvidia_smi("GPU, abc").is_none());
    }

    #[test]
    fn ram_and_disk_checks() {
        let mut snap = SystemSnapshot::capture();
        snap.available_ram_bytes = 1024;
        assert!(snap.ram_available(1024));
        assert!(!snap.ram_available(2048));

        snap.disk_total_bytes = 100;
        snap.disk_available_bytes = 4;
        assert!(!snap.disk_healthy(), "4% — критическое заполнение");
        snap.disk_available_bytes = 6;
        assert!(snap.disk_healthy(), "6% — в норме");
    }

    /// Место ищется на том диске, где лежит каталог, а не на системном.
    #[test]
    fn free_space_is_looked_up_on_the_own_disk() {
        let temp = tempfile::tempdir().expect("временный каталог");
        let free = disk_free_at(temp.path());
        // Диск с временным каталогом на этой машине существует; если система
        // его не показывает — проверка просто не выполняется.
        if let Some(free) = free {
            assert!(free > 0, "свободное место не может быть нулевым");
        }
        // Каталога, которого нет, — не повод вернуть чужой диск.
        let missing = temp.path().join("нет-такого-каталога");
        assert!(disk_free_at(&missing).map(|free| free > 0).unwrap_or(true));
    }
}
