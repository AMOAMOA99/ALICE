//! Снимок окна ALICE через платформенный `ScreenService` (диагностика UI).
//!
//! Запускается при работающем `alice-ui.exe`: находит окно по заголовку,
//! снимает его и сохраняет PNG (BMP + простое кодирование без зависимостей).
//!
//! Запуск: `cargo run -p alice-platform --example ui_snapshot`

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_platform::{CaptureTarget, Platform};

fn main() {
    let platform = Platform::current().expect("платформа");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut found = None;
    while Instant::now() < deadline {
        if let Ok(windows) = platform.windows().list() {
            if let Some(window) = windows.iter().find(|window| window.title.contains("ALICE")) {
                found = Some(window.id);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let Some(id) = found else {
        eprintln!("окно ALICE не найдено");
        std::process::exit(1);
    };
    let capture = platform
        .screen()
        .capture(&CaptureTarget::Window(id))
        .expect("снимок");
    println!(
        "окно {}: {}×{}, {} байт",
        id,
        capture.width,
        capture.height,
        capture.pixels.len()
    );
    let path = std::env::temp_dir().join("alice-ui.bmp");
    write_bmp(&path, &capture.pixels, capture.width, capture.height).expect("BMP");
    println!("сохранено: {}", path.display());
}

fn write_bmp(
    path: &std::path::Path,
    pixels: &[u8],
    width: u32,
    height: u32,
) -> std::io::Result<()> {
    use std::io::Write;
    let row = width as usize * 4;
    let size = 54 + row * height as usize;
    let mut file = std::fs::File::create(path)?;
    let mut header = Vec::with_capacity(54);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&(size as u32).to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&54u32.to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&(width as i32).to_le_bytes());
    header.extend_from_slice(&(height as i32).to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(row as u32 * height).to_le_bytes());
    header.extend_from_slice(&2835i32.to_le_bytes());
    header.extend_from_slice(&2835i32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    file.write_all(&header)?;
    for line in (0..height as usize).rev() {
        file.write_all(&pixels[line * row..(line + 1) * row])?;
    }
    Ok(())
}
