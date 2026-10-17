//! Системная информация (Шаг 6.1 спеки).
//!
//! Снимок содержит только необходимое: ОС, число логических процессоров,
//! доступная/общая RAM, доступный/общий дисковый объём (системного диска),
//! GPU — если определён. Спека прямо запрещает сбор лишних сведений
//! об устройстве, поэтому снимок не содержит серийников, MAC-адресов
//! и других идентифицирующих данных.
//!
//! GPU: подключение аппаратного ускорения остаётся до Этапа 12 (ADR-0001);
//! пока поле честно `None` — v1 ядро текстовое и тяжёлых моделей не грузит.

/// Сведения о GPU, если определены.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    /// Название (как определилось).
    pub name: String,
    /// VRAM, если её можно определить.
    pub vram_bytes: Option<u64>,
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
            gpu: None, // честно: определение GPU — при подключении тяжёлых моделей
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
        // GPU: на Этапе 6 честно отсутствует (Этап 12).
        assert!(snap.gpu.is_none());
        assert!(snap.captured_at_millis > 0);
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
}
