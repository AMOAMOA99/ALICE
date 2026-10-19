//! Задание Windows, убивающее сервер модели вместе с ALICE.
//!
//! Зачем задание: `llama-server` - отдельный процесс, и раньше он переживал
//! закрытие приложения (особенно если ALICE снимали через «Снять задачу»).
//! Осиротевший сервер держал VRAM, память и унаследованные каналы вывода:
//! отсюда и «висит llama-server», и залипшие конвейеры у родительских
//! процессов. Флаг `KILL_ON_JOB_CLOSE` решает это на уровне системы: как
//! только закрывается последняя ссылка на задание, Windows сама завершает
//! процессы внутри него - в том числе при аварийном завершении ALICE.
//!
//! Почему здесь `allow(unsafe_code)`: безопасной обёртки над заданиями в
//! `std` нет. Весь `unsafe` собран в одном файле и сводится к трём вызовам
//! Win32 с проверкой кодов возврата, как это уже сделано в
//! `alice-platform/src/windows`.
#![allow(unsafe_code)]

#[cfg(windows)]
use std::process::Child;

/// Задание с `KILL_ON_JOB_CLOSE`.
#[cfg(windows)]
pub(crate) struct ModelJob(windows::Win32::Foundation::HANDLE);

/// Заглушка для не-Windows: заданий там нет, `attach` всегда пуст.
#[cfg(not(windows))]
pub(crate) struct ModelJob;

impl ModelJob {
    /// Поместить только что запущенный процесс в задание.
    ///
    /// Неудача не отменяет запуск модели: без задания сервер просто останется
    /// обычным дочерним процессом, как раньше.
    #[cfg(windows)]
    pub(crate) fn attach(child: &Child) -> Option<Self> {
        use std::mem::size_of;
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = core::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let sized = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const core::ffi::c_void,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if sized.is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            // Задание могло быть запрещено политикой (например, процесс уже
            // внутри чужого задания без вложенности) - тогда просто без него.
            if AssignProcessToJobObject(job, HANDLE(child.as_raw_handle())).is_err() {
                let _ = CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }

    #[cfg(not(windows))]
    pub(crate) fn attach(_child: &std::process::Child) -> Option<Self> {
        None
    }
}

#[cfg(windows)]
impl Drop for ModelJob {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

// HANDLE - это дескриптор ядра: закрывать его можно из любого потока.
#[cfg(windows)]
unsafe impl Send for ModelJob {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// Закрытие задания обязано уносить процесс модели: это и есть защита от
    /// «висит llama-server» после того, как ALICE сняли через «Снять задачу».
    #[cfg(windows)]
    #[test]
    fn model_job_kills_the_process_when_it_closes() {
        let mut child = Command::new("cmd")
            .args(["/C", "ping -n 30 127.0.0.1 >NUL"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("процесс");
        let job = ModelJob::attach(&child).expect("задание");
        assert!(
            child.try_wait().expect("статус").is_none(),
            "процесс завершился слишком рано"
        );

        drop(job);

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if child.try_wait().expect("статус").is_some() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "процесс пережил закрытие задания"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
