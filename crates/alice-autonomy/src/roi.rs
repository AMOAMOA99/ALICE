//! Region-of-interest (ROI): распознавание/анализ только выбранной области.
//!
//! Пункт 4.1: ROI-OCR и ROI change detection. Вместо обработки всего кадра
//! мы умеем вырезать прямоугольник и распознавать/сравнивать только его.
//! Это первая, чистая часть: подрезка BGRA-изображения и распознавание области
//! через [`OcrService`]. Живой замер выигрыша на анимированном столе —
//! отдельный эксперимент (финальная приёмка).

use alice_platform::{OcrService, OcrText, PlatformError, Result};

/// Прямоугольник области интереса в координатах кадра.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Roi {
    /// Левый край.
    pub x: u32,
    /// Верхний край.
    pub y: u32,
    /// Ширина.
    pub width: u32,
    /// Высота.
    pub height: u32,
}

impl Roi {
    /// Вырезать регион из BGRA-изображения (`stride = width * 4`).
    ///
    /// Возвращает `None`, если регион выходит за пределы кадра или пуст.
    pub fn crop(
        self,
        pixels: &[u8],
        frame_width: u32,
        frame_height: u32,
    ) -> Option<(Vec<u8>, u32, u32)> {
        let Roi {
            x,
            y,
            width,
            height,
        } = self;
        if width == 0 || height == 0 {
            return None;
        }
        if x >= frame_width || y >= frame_height {
            return None;
        }
        let right = x.saturating_add(width).min(frame_width);
        let bottom = y.saturating_add(height).min(frame_height);
        let crop_w = right - x;
        let crop_h = bottom - y;
        if crop_w == 0 || crop_h == 0 {
            return None;
        }
        let stride = frame_width as usize * 4;
        let mut out = Vec::with_capacity(crop_w as usize * crop_h as usize * 4);
        for row in y..bottom {
            let src = (row as usize) * stride + x as usize * 4;
            let end = src + crop_w as usize * 4;
            out.extend_from_slice(pixels.get(src..end)?);
        }
        Some((out, crop_w, crop_h))
    }

    /// Распознать выбранный регион кадра.
    ///
    /// Если регион допустим, из него вырезается область и вызывается OCR.
    /// Выход за пределы кадра — ошибка, а не тихий «пустой успех».
    pub fn ocr(
        self,
        ocr: &dyn OcrService,
        pixels: &[u8],
        frame_width: u32,
        frame_height: u32,
        language: Option<&str>,
    ) -> Result<OcrText> {
        let (region, width, height) =
            self.crop(pixels, frame_width, frame_height)
                .ok_or_else(|| {
                    PlatformError::invalid(format!(
                        "ROI {:?} выходит за пределы кадра {frame_width}×{frame_height}",
                        self
                    ))
                })?;
        ocr.recognize(&region, width, height, language)
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used))]

    use super::*;

    fn frame(width: u32, height: u32) -> Vec<u8> {
        vec![0u8; width as usize * height as usize * 4]
    }

    #[test]
    fn crop_takes_subregion_correctly() {
        // 4×4 кадр, BGRA.
        let mut pixels = vec![0u8; 4 * 4 * 4];
        // Пометить пиксель (1,2) красным (BGR=0,0,255).
        let idx = (2 * 4 + 1) * 4;
        pixels[idx + 2] = 255;

        let roi = Roi {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        };
        let (cropped, w, h) = roi.crop(&pixels, 4, 4).unwrap();
        assert_eq!((w, h), (2, 2));
        // Внутри crop этот пиксель — (0,1).
        let c_idx = 2 * 4;
        assert_eq!(cropped[c_idx + 2], 255);
        assert_eq!(cropped.len(), 2 * 2 * 4);
    }

    #[test]
    fn crop_clamps_and_rejects_out_of_bounds() {
        let pixels = frame(4, 4);
        // Полностью вне кадра — None.
        assert!(Roi {
            x: 5,
            y: 0,
            width: 2,
            height: 2
        }
        .crop(&pixels, 4, 4)
        .is_none());
        // Пуст — None.
        assert!(Roi {
            x: 0,
            y: 0,
            width: 0,
            height: 0
        }
        .crop(&pixels, 4, 4)
        .is_none());
        // Частично вне — обрезается до кадра.
        let (_, w, h) = Roi {
            x: 3,
            y: 3,
            width: 4,
            height: 4,
        }
        .crop(&pixels, 4, 4)
        .unwrap();
        assert_eq!((w, h), (1, 1));
    }
}
