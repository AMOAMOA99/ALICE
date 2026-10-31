//! Кодирование снимка экрана в PNG средствами Windows.
//!
//! Захват (`crate::traits::ScreenCapture`) возвращает BGRA в памяти: для
//! экрана 2560×1440 это ~14 МБ, сохранять их как есть — значит плодить
//! многомегабайтные файлы. PNG кодирует без потерь, и кодировщик уже есть
//! в системе (WinRT `BitmapEncoder`), новых зависимостей не требуется.

#![cfg(windows)]

use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapEncoder, BitmapPixelFormat};
use windows::Storage::Streams::{DataReader, InMemoryRandomAccessStream};

use crate::error::{PlatformError, Result};
use crate::traits::ScreenCapture;

/// Закодировать снимок экрана в PNG.
///
/// Пиксели захвата — BGRA, что совпадает с `BitmapPixelFormat::Bgra8`;
/// перекладывания цветов нет. Альфа игнорируется: экран непрозрачен.
///
/// # Errors
/// Ошибки WinRT (кодировщик, запись пикселей, чтение потока).
pub fn encode_png(capture: &ScreenCapture) -> Result<Vec<u8>> {
    capture.validate()?;
    let failed = |what: &str, error: windows::core::Error| {
        PlatformError::unavailable(
            what,
            format!("кодирование PNG не удалось: {error}"),
        )
    };

    let stream =
        InMemoryRandomAccessStream::new().map_err(|error| failed("поток", error))?;
    let encoder = BitmapEncoder::CreateAsync(
        BitmapEncoder::PngEncoderId().map_err(|error| failed("кодировщик PNG", error))?,
        &stream,
    )
    .map_err(|error| failed("кодировщик PNG", error))?
    .join()
    .map_err(|error| failed("кодировщик PNG", error))?;
    encoder
        .SetPixelData(
            BitmapPixelFormat::Bgra8,
            BitmapAlphaMode::Ignore,
            capture.width,
            capture.height,
            96.0,
            96.0,
            &capture.pixels,
        )
        .map_err(|error| failed("запись пикселей", error))?;
    encoder
        .FlushAsync()
        .map_err(|error| failed("запись PNG", error))?
        .join()
        .map_err(|error| failed("запись PNG", error))?;

    // Кодировщик пишет в поток в памяти: читаем результат обратно.
    let size = stream.Size().map_err(|error| failed("поток", error))?;
    let input = stream
        .GetInputStreamAt(0)
        .map_err(|error| failed("поток", error))?;
    let reader = DataReader::CreateDataReader(&input).map_err(|error| failed("чтение", error))?;
    let to_load = u32::try_from(size).unwrap_or(u32::MAX);
    reader
        .LoadAsync(to_load)
        .map_err(|error| failed("чтение", error))?
        .join()
        .map_err(|error| failed("чтение", error))?;
    let mut bytes = vec![0u8; size as usize];
    reader
        .ReadBytes(&mut bytes)
        .map_err(|error| failed("чтение", error))?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Синтетический снимок: размеры и пиксели согласованы, как у захвата.
    fn synthetic(width: u32, height: u32) -> ScreenCapture {
        ScreenCapture {
            target: crate::traits::CaptureTarget::Primary,
            width,
            height,
            stride: width as usize * 4,
            pixels: vec![90; width as usize * height as usize * 4],
            monitor: None,
        }
    }

    #[test]
    fn png_encoding_starts_with_signature_and_keeps_size() {
        let capture = synthetic(64, 32);
        let bytes = encode_png(&capture).expect("PNG");
        // Подпись PNG: 89 50 4E 47 0D 0A 1A 0A.
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A],
            "файл не начинается с подписи PNG"
        );
        assert!(bytes.len() > 8, "PNG пуст");
        assert!(
            bytes.len() < capture.pixels.len(),
            "PNG не сжал однотонное изображение: {} против {}",
            bytes.len(),
            capture.pixels.len()
        );
    }

    #[test]
    fn png_encoding_rejects_inconsistent_capture() {
        let mut capture = synthetic(64, 32);
        capture.pixels.truncate(10);
        let error = encode_png(&capture).expect_err("рассогласованный снимок");
        assert!(matches!(error, PlatformError::InvalidArgument(_)), "{error:?}");
    }
}
