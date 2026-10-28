//! Общие адаптеры процессов и системной информации.
//!
//! Эти два контракта устроены одинаково на обеих платформах, поэтому
//! реализуются один раз поверх `sysinfo`: библиотека сама вызывает нужные API
//! ОС (Win32, `/proc`), а мы получаем одинаковые данные и одинаковые ошибки.
//! Дублировать различия платформ там, где их нет, не нужно.

use std::path::PathBuf;

use sysinfo::{Disks, Pid, ProcessesToUpdate, Signal, System};

use crate::capabilities::{current_os, PlatformCapabilities};
use crate::error::{PlatformError, Result};
use crate::traits::{DiskInfo, ProcessInfo, ProcessService, SystemInfo, SystemInfoService};

fn sysinfo_pid(value: u32) -> Pid {
    Pid::from_u32(value)
}

/// Снимок состояния процессов.
/// Текущая загрузка CPU, 0..100.
///
/// `sysinfo` считает загрузку между двумя опросами, поэтому держим один
/// `System` на всё приложение и обновляем его не чаще минимального
/// интервала. Первый вызов возвращает 0 - это честно, а не «примерно».
fn cpu_usage() -> u32 {
    use std::sync::{Mutex, OnceLock};
    use std::time::Instant;

    struct State {
        system: System,
        last: Option<Instant>,
        value: f32,
    }

    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    let state = STATE.get_or_init(|| {
        Mutex::new(State {
            system: System::new(),
            last: None,
            value: 0.0,
        })
    });
    let Ok(mut state) = state.lock() else {
        return 0;
    };
    let due = state
        .last
        .map(|at| at.elapsed() >= sysinfo::MINIMUM_CPU_UPDATE_INTERVAL)
        .unwrap_or(true);
    if due {
        state.system.refresh_cpu_usage();
        state.value = state.system.global_cpu_usage();
        state.last = Some(Instant::now());
    }
    state.value.round().clamp(0.0, 100.0) as u32
}

fn snapshot() -> System {
    let mut system = System::new_all();
    system.refresh_processes(ProcessesToUpdate::All, true);
    system
}

/// Снимок одного процесса.
fn single(pid: u32) -> System {
    let mut system = System::new();
    let wanted = [sysinfo_pid(pid)];
    system.refresh_processes(ProcessesToUpdate::Some(&wanted), true);
    system
}

fn convert(process: &sysinfo::Process) -> ProcessInfo {
    ProcessInfo {
        pid: process.pid().as_u32(),
        name: process.name().to_string_lossy().into_owned(),
        executable: process.exe().map(PathBuf::from),
        memory_bytes: process.memory(),
        parent: process.parent().map(|value| value.as_u32()),
    }
}

/// Работа с процессами средствами `sysinfo`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SysinfoProcessService;

impl ProcessService for SysinfoProcessService {
    fn list(&self) -> Result<Vec<ProcessInfo>> {
        let system = snapshot();
        let mut processes: Vec<ProcessInfo> = system.processes().values().map(convert).collect();
        processes.sort_by_key(|process| process.pid);
        Ok(processes)
    }

    fn get(&self, pid: u32) -> Result<ProcessInfo> {
        let system = single(pid);
        system
            .process(sysinfo_pid(pid))
            .map(convert)
            .ok_or_else(|| PlatformError::not_found(format!("процесс {pid}")))
    }

    fn exists(&self, pid: u32) -> Result<bool> {
        Ok(single(pid).process(sysinfo_pid(pid)).is_some())
    }

    fn terminate(&self, pid: u32, force: bool) -> Result<()> {
        if pid == std::process::id() {
            return Err(PlatformError::denied(
                "завершение собственного процесса запрещено",
            ));
        }
        let system = single(pid);
        let process = system
            .process(sysinfo_pid(pid))
            .ok_or_else(|| PlatformError::not_found(format!("процесс {pid}")))?;
        let stopped = if force {
            process.kill()
        } else {
            // Штатное завершение, если платформа его поддерживает.
            process.kill_with(Signal::Term).unwrap_or(false)
        };
        if stopped {
            Ok(())
        } else {
            Err(PlatformError::denied(format!(
                "система отказала в завершении процесса {pid}"
            )))
        }
    }
}

/// Системная информация средствами `sysinfo`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SysinfoSystemService;

impl SystemInfoService for SysinfoSystemService {
    fn info(&self) -> Result<SystemInfo> {
        let system = snapshot();
        let disks = Disks::new_with_refreshed_list();
        Ok(SystemInfo {
            os: current_os(),
            os_name: System::long_os_version()
                .or_else(System::name)
                .unwrap_or_else(|| "неизвестно".to_string()),
            os_version: System::os_version().unwrap_or_else(|| "неизвестно".to_string()),
            hostname: System::host_name().unwrap_or_else(|| "неизвестно".to_string()),
            cpu_count: system.cpus().len(),
            cpu_usage_pct: cpu_usage(),
            total_memory: system.total_memory(),
            available_memory: system.available_memory(),
            uptime_secs: System::uptime(),
            disks: disks
                .iter()
                .map(|disk| DiskInfo {
                    mount: disk.mount_point().to_string_lossy().into_owned(),
                    total: disk.total_space(),
                    available: disk.available_space(),
                    file_system: disk.file_system().to_string_lossy().into_owned(),
                })
                .collect(),
            capabilities: PlatformCapabilities::detect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_process_is_listed_with_name_and_pid() {
        let service = SysinfoProcessService;
        let own = std::process::id();
        let processes = service.list().expect("перечень процессов");
        assert!(!processes.is_empty());
        let found = processes
            .iter()
            .find(|process| process.pid == own)
            .expect("собственный процесс в перечне");
        assert!(!found.name.is_empty());
        assert!(service.exists(own).expect("проверка существования"));
    }

    #[test]
    fn unknown_process_is_not_found() {
        let service = SysinfoProcessService;
        // Идентификатор заведомо вне диапазона u32-процессов Windows/Linux.
        let error = service.get(4_000_000_000).expect_err("процесса нет");
        assert!(matches!(error, PlatformError::NotFound(_)), "{error}");
        assert!(!service.exists(4_000_000_000).expect("проверка"));
    }

    #[test]
    fn own_process_cannot_be_terminated() {
        let service = SysinfoProcessService;
        let error = service
            .terminate(std::process::id(), false)
            .expect_err("себя завершать нельзя");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
    }

    #[test]
    fn cpu_usage_is_a_percentage_within_bounds() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            // Первый замер задаёт базу, второй возвращает реальную загрузку.
            let _ = cpu_usage();
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
            let _ = tx.send(cpu_usage());
        });
        let value = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("загрузка CPU за 2 с");
        assert!(value <= 100, "загрузка вне диапазона: {value}");
    }

    #[test]
    fn system_information_is_consistent_with_the_machine() {
        let service = SysinfoSystemService;
        let info = service.info().expect("системная информация");
        assert_eq!(info.os, current_os());
        assert!(info.cpu_count >= 1);
        assert!(info.total_memory > 0);
        assert!(info.available_memory <= info.total_memory);
        assert!(!info.hostname.trim().is_empty());
        assert!(!info.os_name.trim().is_empty());
        assert_eq!(info.capabilities.os, current_os());
    }
}
