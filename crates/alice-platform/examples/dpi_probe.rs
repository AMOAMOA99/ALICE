//! Живая проба: координаты и масштаб на реальной машине.
//!
//! Это не тест. Проба отвечает на вопрос, из-за которого легко кликнуть мимо:
//! **совпадают ли координаты окна, координаты виртуального рабочего стола и
//! пиксели захвата**. Способ проверки не зависит от содержимого экрана:
//!
//! 1. окно выводится на передний план;
//! 2. окно снимается самим окном (`PrintWindow` — координаты экрана не нужны);
//! 3. та же область снимается с экрана по координатам окна (`BitBlt`);
//! 4. два изображения сравниваются по пикселям.
//!
//! Если координатные пространства расходятся (процесс не знает о DPI),
//! снимок с экрана берётся не там, где стоит окно, и изображения различаются.
//! Проба печатает долю различающихся пикселей и выносит вердикт.
//!
//! ```text
//! cargo run -p alice-platform --example dpi_probe -- "Chrome"
//! ```
//!
//! Без аргумента берётся окно, которое уже впереди всех.

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_platform::{CaptureTarget, Platform, ScreenCapture};

/// Сколько ждать, пока окно действительно окажется впереди и отрисуется.
const SETTLE: Duration = Duration::from_millis(700);

/// Верхняя граница на всю пробу: если система не отвечает, ждать бессмысленно.
const TOTAL_LIMIT: Duration = Duration::from_secs(120);

/// Доля различающихся пикселей, до которой снимки считаются одним и тем же.
const MATCH_TOLERANCE: f64 = 0.10;

#[cfg(windows)]
fn main() {
    run();
}

#[cfg(not(windows))]
fn main() {
    println!("проба DPI относится к Windows: на этой ОС координаты экрана");
    println!("не виртуализируются процессом, и проверять нечего");
}

#[cfg(windows)]
fn run() {
    let started = Instant::now();
    let wanted = std::env::args().nth(1);

    println!("=== осведомлённость о DPI ===");
    println!(
        "до подготовки процесса: {}",
        alice_platform::dpi_awareness().unwrap_or("нет понятия вне Windows")
    );
    alice_platform::prepare_process();
    println!(
        "после подготовки:      {}",
        alice_platform::windows::dpi_awareness().as_str()
    );
    println!(
        "координаты процесса физические: {}",
        yes_no(alice_platform::windows::dpi_awareness().coordinates_are_physical())
    );

    let (x, y, width, height) = alice_platform::windows::virtual_screen();
    println!("\n=== виртуальный рабочий стол ===");
    println!("{width}x{height} при ({x}, {y})");

    let platform = Platform::current().expect("платформа");
    println!("\n=== мониторы ===");
    for monitor in platform.screen().monitors().expect("мониторы") {
        println!(
            "{}{} : ({}, {}) {}x{} масштаб {}%",
            if monitor.primary { "* " } else { "  " },
            monitor.name,
            monitor.x,
            monitor.y,
            monitor.width,
            monitor.height,
            monitor.scale_percent
        );
    }

    let Some(target) = choose_window(&platform, wanted.as_deref()) else {
        println!("\nокна для проверки не нашлось — координаты окон не проверены");
        return;
    };
    println!("\n=== окно ===");
    println!("{} | {}", target.0, target.1);
    platform.windows().focus(target.0).expect("поднять окно");
    std::thread::sleep(SETTLE);

    let window_capture = platform
        .screen()
        .capture(&CaptureTarget::Window(target.0))
        .expect("снимок окна");
    let (wx, wy, ww, wh) = window_rect(&platform, target.0);
    let region_capture = platform
        .screen()
        .capture(&CaptureTarget::Region {
            x: wx,
            y: wy,
            width: ww,
            height: wh,
        })
        .expect("снимок области окна");

    println!("область окна по координатам: ({wx}, {wy}) {ww}x{wh}");
    println!(
        "снимок окна:                {}x{}",
        window_capture.width, window_capture.height
    );
    println!(
        "снимок области:             {}x{}",
        region_capture.width, region_capture.height
    );

    let mut problems: Vec<String> = Vec::new();
    if (window_capture.width, window_capture.height) != (ww, wh) {
        problems.push(format!(
            "размер окна {ww}x{wh} не совпал со снимком окна {}x{}",
            window_capture.width, window_capture.height
        ));
    }
    if window_capture.width != region_capture.width
        || window_capture.height != region_capture.height
    {
        problems.push("снимок области отличается по размеру от снимка окна".to_string());
    }
    if !window_capture.has_variation() {
        problems.push("снимок окна однотонный — окно не отрисовалось".to_string());
    }

    let mismatch = mismatch_ratio(&window_capture, &region_capture);
    println!("различается пикселей:       {:.1}%", mismatch * 100.0);
    if mismatch > MATCH_TOLERANCE {
        problems.push(format!(
            "снимок с экрана не совпал со снимком окна ({:.1}% > {:.1}%): \
             координаты окна и пиксели экрана разошлись",
            mismatch * 100.0,
            MATCH_TOLERANCE * 100.0
        ));
    }

    println!("\n=== вердикт ===");
    if problems.is_empty() {
        println!("СОГЛАСОВАНО: координаты окна указывают на те же пиксели, что и захват");
        println!("(масштаб не мешает: окно и область сняты в одной системе координат)");
    } else {
        for problem in &problems {
            println!("РАСХОЖДЕНИЕ: {problem}");
        }
    }
    println!("время пробы: {:?}", started.elapsed());
    if started.elapsed() > TOTAL_LIMIT {
        println!("ВНИМАНИЕ: проба вышла за верхнюю границу {TOTAL_LIMIT:?}");
    }
}

/// Выбрать окно для проверки: по части заголовка или то, что впереди всех.
#[cfg(windows)]
fn choose_window(platform: &Platform, wanted: Option<&str>) -> Option<(u64, String)> {
    let windows = platform.windows().list().ok()?;
    let visible = || {
        windows
            .iter()
            .filter(|window| window.visible && !window.title.trim().is_empty())
    };
    match wanted {
        Some(query) => visible()
            .find(|window| window.title.to_lowercase().contains(&query.to_lowercase()))
            .map(|window| (window.id, window.title.clone())),
        None => visible()
            .find(|window| window.active)
            .or_else(|| visible().next())
            .map(|window| (window.id, window.title.clone())),
    }
}

/// Границы окна по координатам рабочего стола.
///
/// Координаты берутся из того же источника, что и захват области: так
/// проверяется не отдельный вызов, а весь путь «окно → координаты → пиксели».
#[cfg(windows)]
fn window_rect(platform: &Platform, id: u64) -> (i32, i32, u32, u32) {
    let active = platform
        .screen()
        .active_window()
        .expect("состояние активного окна");
    match active {
        Some(window) if window.id == id && window.width > 0 && window.height > 0 => {
            (window.x, window.y, window.width, window.height)
        }
        other => panic!("окно {id} не стало активным после подъёма: {other:?}"),
    }
}

/// Доля пикселей, различающихся больше чем на порог по любому каналу.
#[cfg(windows)]
fn mismatch_ratio(first: &ScreenCapture, second: &ScreenCapture) -> f64 {
    if first.width != second.width || first.height != second.height {
        return 1.0;
    }
    if first.pixels.len() != second.pixels.len() || first.pixels.is_empty() {
        return 1.0;
    }
    let mut different = 0usize;
    let mut total = 0usize;
    // Сравниваем каждый четвёртый пиксель: этого достаточно, чтобы заметить
    // сдвиг изображения, и вчетверо дешевле полного сравнения.
    for index in (0..first.pixels.len()).step_by(16) {
        let Some(left) = first.pixels.get(index..index + 4) else {
            break;
        };
        let Some(right) = second.pixels.get(index..index + 4) else {
            break;
        };
        total += 1;
        if left.iter().zip(right).any(|(a, b)| a.abs_diff(*b) > 32) {
            different += 1;
        }
    }
    if total == 0 {
        return 1.0;
    }
    different as f64 / total as f64
}

#[cfg(windows)]
fn yes_no(value: bool) -> &'static str {
    if value {
        "да"
    } else {
        "нет"
    }
}
