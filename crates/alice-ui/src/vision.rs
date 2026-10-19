//! «Как ALICE видит экран»: снимок, распознанный текст и окна.
//!
//! Панель «Зрение» показывает ровно то, что инструменты зрения отдают модели:
//! уменьшенный снимок основного экрана, распознанный с него текст и список
//! окон с пометкой активного. Снимок делается в фоне: захват экрана и OCR
//! занимают секунды и останавливали бы отрисовку.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use alice_platform::{CaptureTarget, Platform};

/// Ширина уменьшенного снимка: для превью больше не нужно, а памяти меньше.
pub const THUMB_WIDTH: usize = 720;

/// Сколько окон показывать в перечне.
pub const MAX_WINDOWS: usize = 15;

/// Уменьшенный снимок экрана (RGBA, готов к текстуре egui).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnail {
    /// Ширина.
    pub width: usize,
    /// Высота.
    pub height: usize,
    /// Пиксели RGBA, строка за строкой.
    pub rgba: Vec<u8>,
}

/// Одно окно в перечне «что видит ALICE».
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowRow {
    /// Дескриптор окна.
    pub id: u64,
    /// Заголовок.
    pub title: String,
    /// Окно сейчас впереди всех?
    pub active: bool,
}

/// Что ALICE видит прямо сейчас.
#[derive(Clone, Debug, Default)]
pub struct ScreenView {
    /// Распознанный текст экрана (может быть пустым).
    pub text: String,
    /// Видимые окна с заголовками.
    pub windows: Vec<WindowRow>,
    /// Уменьшенный снимок экрана.
    pub image: Option<Thumbnail>,
    /// Почему снимка или текста нет.
    pub error: Option<String>,
    /// Когда снято.
    pub at: Option<Instant>,
    /// Идёт обновление в фоне?
    pub busy: bool,
}

/// Сжать снимок до ширины `max_width` и перевести BGRA в RGBA.
///
/// Уменьшение берёт первый пиксель каждого блока, а не среднее: для превью
/// «что на экране» этого достаточно, а усреднение 25 миллионов пикселей
/// заметно тормозило бы обновление.
pub fn thumbnail(pixels: &[u8], width: u32, height: u32, max_width: usize) -> Option<Thumbnail> {
    let width = width as usize;
    let height = height as usize;
    if width == 0 || height == 0 || pixels.len() < width * height * 4 {
        return None;
    }
    let step = (width / max_width.max(1)).max(1);
    let out_width = width.div_ceil(step);
    let out_height = height.div_ceil(step);
    let mut rgba = Vec::with_capacity(out_width * out_height * 4);
    for row in (0..height).step_by(step) {
        for column in (0..width).step_by(step) {
            let index = (row * width + column) * 4;
            // Снимок платформы — BGRA; текстуре egui нужен RGBA.
            rgba.push(pixels[index + 2]);
            rgba.push(pixels[index + 1]);
            rgba.push(pixels[index]);
            rgba.push(255);
        }
    }
    Some(Thumbnail {
        width: out_width,
        height: out_height,
        rgba,
    })
}

/// Снять экран на готовой платформе и собрать всё, что ALICE видит.
///
/// Отдельная функция от [`look`] — чтобы это можно было проверить без
/// повторного создания платформы.
pub fn look_with(platform: &Platform) -> ScreenView {
    let mut view = ScreenView {
        at: Some(Instant::now()),
        ..Default::default()
    };
    match platform.screen().capture(&CaptureTarget::Primary) {
        Ok(capture) => {
            view.image = thumbnail(&capture.pixels, capture.width, capture.height, THUMB_WIDTH);
            match platform.ocr().recognize(
                &capture.pixels,
                capture.width,
                capture.height,
                Some("ru"),
            ) {
                Ok(text) => view.text = text.text.trim().to_string(),
                Err(error) => view.error = Some(format!("распознавание текста: {error}")),
            }
        }
        Err(error) => view.error = Some(format!("снять экран: {error}")),
    }
    match platform.windows().list() {
        Ok(windows) => {
            view.windows = windows
                .into_iter()
                .filter(|window| window.visible && !window.title.trim().is_empty())
                .take(MAX_WINDOWS)
                .map(|window| WindowRow {
                    id: window.id,
                    title: window.title,
                    active: window.active,
                })
                .collect();
        }
        Err(error) => {
            if view.error.is_none() {
                view.error = Some(format!("список окон: {error}"));
            }
        }
    }
    view
}

/// Снять экран и собрать всё, что ALICE видит прямо сейчас.
pub fn look() -> ScreenView {
    match Platform::current() {
        Ok(platform) => look_with(&platform),
        Err(error) => ScreenView {
            error: Some(format!("платформа недоступна: {error}")),
            ..Default::default()
        },
    }
}

/// Обновить взгляд в фоне, не останавливая отрисовку.
///
/// Повторный вызов во время работы ничего не делает: захват и распознавание
/// уже идут.
pub fn refresh(state: &Arc<Mutex<ScreenView>>) {
    {
        let mut view = state.lock().unwrap_or_else(|poison| poison.into_inner());
        if view.busy {
            return;
        }
        view.busy = true;
    }
    let shared = Arc::clone(state);
    let spawned = std::thread::Builder::new()
        .name("alice-vision".into())
        .spawn(move || {
            let fresh = look();
            let mut view = shared.lock().unwrap_or_else(|poison| poison.into_inner());
            *view = fresh;
        });
    if spawned.is_err() {
        let mut view = state.lock().unwrap_or_else(|poison| poison.into_inner());
        view.busy = false;
        view.error = Some("не удалось запустить поток зрения".to_string());
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

    use super::*;
    use std::time::{Duration, Instant};

    const LIMIT: Duration = Duration::from_secs(5);

    /// Снимок 4×2 в BGRA: узнаваемые цвета по углам.
    fn sample() -> Vec<u8> {
        let mut pixels = Vec::new();
        for row in 0..2u32 {
            for column in 0..4u32 {
                // BGRA: синий, зелёный, красный, альфа.
                pixels.extend_from_slice(&[column as u8, row as u8, 200, 255]);
            }
        }
        pixels
    }

    #[test]
    fn thumbnail_converts_bgra_to_rgba_and_keeps_the_size() {
        let started = Instant::now();
        let thumb = thumbnail(&sample(), 4, 2, 4).expect("снимок");
        assert_eq!((thumb.width, thumb.height), (4, 2));
        assert_eq!(thumb.rgba.len(), 4 * 2 * 4);
        // Первый пиксель: BGRA (0,0,200,255) → RGBA (200,0,0,255).
        assert_eq!(&thumb.rgba[0..4], &[200, 0, 0, 255]);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn thumbnail_is_shrunk_to_the_requested_width() {
        let started = Instant::now();
        let width = 40u32;
        let pixels: Vec<u8> = (0..(width * 10 * 4)).map(|index| index as u8).collect();
        let thumb = thumbnail(&pixels, width, 10, 10).expect("снимок");
        assert_eq!(thumb.width, 10);
        assert_eq!(thumb.height, 3);
        assert_eq!(thumb.rgba.len(), 10 * 3 * 4);
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn wrong_pixel_buffer_is_rejected_instead_of_panicking() {
        let started = Instant::now();
        assert!(thumbnail(&[0_u8; 8], 4, 4, 4).is_none());
        assert!(thumbnail(&[], 0, 0, 10).is_none());
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn refresh_reports_busy_and_result_through_the_shared_state() {
        let started = Instant::now();
        let state = Arc::new(Mutex::new(ScreenView::default()));
        refresh(&state);
        refresh(&state); // повторный вызов во время работы — не запускает второй поток
                         // Ждём окончание фонового снимка: результат либо снимок, либо причина.
        let mut done = false;
        for _ in 0..100 {
            let view = state.lock().expect("состояние");
            if !view.busy {
                done = true;
                break;
            }
            drop(view);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(done, "взгляд не завершился за 5 секунд");
        let view = state.lock().expect("состояние");
        assert!(
            view.image.is_some() || view.error.is_some(),
            "нет ни снимка, ни причины"
        );
        assert!(started.elapsed() < Duration::from_secs(30));
    }
}
