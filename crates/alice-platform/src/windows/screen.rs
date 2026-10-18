//! Захват экрана Windows (Шаг 12.6.1.1).
//!
//! Тонкий безопасный слой над [`super::win32`]: GDI `BitBlt` для областей и
//! `PrintWindow` для окон с резервом на область экрана. Возвращает BGRA в
//! памяти, без записи на диск и без фонового захвата.

use crate::error::{PlatformError, Result};
use crate::traits::{CaptureTarget, MonitorInfo, ScreenCapture, ScreenService};

use super::win32;

/// Захват экрана через GDI.
#[derive(Clone, Copy, Debug, Default)]
pub struct Win32ScreenService;

impl ScreenService for Win32ScreenService {
    fn monitors(&self) -> Result<Vec<MonitorInfo>> {
        win32::monitors()
    }

    fn active_window(&self) -> Result<Option<crate::traits::ActiveWindow>> {
        let Some(id) = win32::foreground_window() else {
            return Ok(None);
        };
        let title = win32::window_title_by_id(id)?;
        let process_id = win32::window_process_id(id)?;
        let (x, y, width, height) = win32::window_rect(id)?;
        let state = win32::window_state(id);
        // Монитор определяется по центру окна: так окно на границе двух
        // мониторов относится к тому, где находится его основная часть.
        let center_x = x.saturating_add(width as i32 / 2);
        let center_y = y.saturating_add(height as i32 / 2);
        let monitor = win32::monitors().ok().and_then(|monitors| {
            monitors
                .into_iter()
                .find(|monitor| {
                    center_x >= monitor.x
                        && center_x < monitor.x.saturating_add(monitor.width as i32)
                        && center_y >= monitor.y
                        && center_y < monitor.y.saturating_add(monitor.height as i32)
                })
                .map(|monitor| monitor.id)
        });
        Ok(Some(crate::traits::ActiveWindow {
            id,
            title,
            process_id,
            x,
            y,
            width,
            height,
            state,
            monitor,
        }))
    }

    fn capture(&self, target: &CaptureTarget) -> Result<ScreenCapture> {
        target.validate()?;
        match target {
            CaptureTarget::Primary => {
                let monitors = win32::monitors()?;
                let primary = monitors
                    .iter()
                    .find(|monitor| monitor.primary)
                    .or_else(|| monitors.first())
                    .ok_or_else(|| PlatformError::unavailable("монитор", "нет ни одного монитора"))?
                    .clone();
                capture_monitor(&primary)
            }
            CaptureTarget::Monitor(id) => {
                let monitors = win32::monitors()?;
                let monitor = monitors
                    .into_iter()
                    .find(|monitor| &monitor.id == id)
                    .ok_or_else(|| PlatformError::not_found(format!("монитор {id}")))?;
                capture_monitor(&monitor)
            }
            CaptureTarget::Window(id) => {
                let (width, height, pixels) = win32::capture_window(*id)?;
                let capture = ScreenCapture {
                    target: target.clone(),
                    width,
                    height,
                    stride: width as usize * 4,
                    pixels,
                    monitor: None,
                };
                capture.validate()?;
                Ok(capture)
            }
            CaptureTarget::Region {
                x,
                y,
                width,
                height,
            } => {
                let pixels = win32::capture_region(*x, *y, *width, *height)?;
                let capture = ScreenCapture {
                    target: target.clone(),
                    width: *width,
                    height: *height,
                    stride: *width as usize * 4,
                    pixels,
                    monitor: None,
                };
                capture.validate()?;
                Ok(capture)
            }
        }
    }
}

fn capture_monitor(monitor: &MonitorInfo) -> Result<ScreenCapture> {
    if monitor.width == 0 || monitor.height == 0 {
        return Err(PlatformError::unavailable(
            "монитор",
            format!("{} имеет нулевой размер", monitor.id),
        ));
    }
    let pixels = win32::capture_region(monitor.x, monitor.y, monitor.width, monitor.height)?;
    let capture = ScreenCapture {
        target: CaptureTarget::Monitor(monitor.id.clone()),
        width: monitor.width,
        height: monitor.height,
        stride: monitor.width as usize * 4,
        pixels,
        monitor: Some(monitor.id.clone()),
    };
    capture.validate()?;
    Ok(capture)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::time::{Duration, Instant};

    fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
        let start = Instant::now();
        body();
        let elapsed = start.elapsed();
        assert!(
            elapsed < limit,
            "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
        );
    }

    #[test]
    fn monitors_are_real_and_have_positive_size() {
        bounded("мониторы", Duration::from_secs(10), || {
            let service = Win32ScreenService;
            let monitors = service.monitors().expect("мониторы");
            assert!(!monitors.is_empty());
            for monitor in &monitors {
                assert!(!monitor.id.is_empty());
                assert!(monitor.width > 0 && monitor.height > 0);
                assert!(monitor.scale_percent >= 96);
            }
            assert!(monitors.iter().any(|monitor| monitor.primary));
        });
    }

    #[test]
    fn primary_capture_has_pixels_and_variation() {
        bounded("снимок экрана", Duration::from_secs(20), || {
            let service = Win32ScreenService;
            let capture = service.capture(&CaptureTarget::Primary).expect("снимок");
            assert!(capture.width > 0 && capture.height > 0);
            assert_eq!(capture.stride, capture.width as usize * 4);
            assert_eq!(
                capture.pixels.len(),
                capture.width as usize * capture.height as usize * 4
            );
            assert!(
                capture.has_variation(),
                "снимок однотонный — захват не дал изображения"
            );
            let pixel = capture.pixel(capture.width / 2, capture.height / 2);
            assert!(pixel.is_some());
        });
    }

    #[test]
    fn region_capture_matches_requested_size() {
        bounded("область", Duration::from_secs(20), || {
            let service = Win32ScreenService;
            let capture = service
                .capture(&CaptureTarget::Region {
                    x: 0,
                    y: 0,
                    width: 100,
                    height: 60,
                })
                .expect("область");
            assert_eq!(capture.width, 100);
            assert_eq!(capture.height, 60);
            assert_eq!(capture.pixels.len(), 100 * 60 * 4);
        });
    }

    #[test]
    fn active_window_is_reported_with_state_and_bounds() {
        bounded("активное окно", Duration::from_secs(10), || {
            let service = Win32ScreenService;
            let window = service.active_window().expect("активное окно");
            let Some(window) = window else {
                // Сеанс без рабочего стола — честное «окна нет».
                return;
            };
            assert!(window.id != 0);
            assert!(window.width > 0 && window.height > 0);
            assert!(window.process_id > 0);
            assert!(matches!(
                window.state,
                crate::traits::WindowState::Normal
                    | crate::traits::WindowState::Maximized
                    | crate::traits::WindowState::Minimized
                    | crate::traits::WindowState::Hidden
            ));
        });
    }

    #[test]
    fn unknown_monitor_is_not_found() {
        bounded(
            "неизвестный монитор",
            Duration::from_secs(10),
            || {
                let service = Win32ScreenService;
                let error = service
                    .capture(&CaptureTarget::Monitor("\\\\.\\DISPLAY999".into()))
                    .expect_err("монитора нет");
                assert!(matches!(error, PlatformError::NotFound(_)), "{error:?}");
            },
        );
    }

    #[test]
    fn empty_region_is_rejected_before_the_system_call() {
        bounded(
            "пустая область",
            Duration::from_secs(2),
            || {
                let service = Win32ScreenService;
                let error = service
                    .capture(&CaptureTarget::Region {
                        x: 0,
                        y: 0,
                        width: 0,
                        height: 10,
                    })
                    .expect_err("пустая область");
                assert!(matches!(error, PlatformError::InvalidArgument(_)));
            },
        );
    }
}
