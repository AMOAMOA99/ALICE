//! Живой уровень микрофона для ядра и перебивания речи ALICE.
//!
//! Модуль намеренно маленький: он не распознаёт речь, а только измеряет
//! громкость. Это позволяет:
//! * двигать эквалайзер реальным голосом, а не таймером;
//! * останавливать озвучку, когда пользователь начинает говорить.
//!
//! Ограничение честное: эхоподавления нет. Если ALICE говорит в колонки,
//! микрофон слышит и её саму, поэтому порог перебивания адаптивный —
//! фоновый уровень (включая текущую озвучку) постепенно становится «полом»,
//! и перебиванием считается только заметно более громкий голос.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use alice_platform::{PcmFormat, Platform};

/// Сколько сэмплов читать за раз (20 мс при 16 кГц).
const FRAME: usize = 320;

/// Порог, ниже которого сигнал считается тишиной.
const SILENCE: f32 = 0.0025;

/// Живой монитор микрофона.
pub struct MicMonitor {
    level: Arc<AtomicU32>,
    floor: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    /// Доступен ли микрофон на самом деле.
    available: bool,
}

impl MicMonitor {
    /// Открыть микрофон и начать измерение громкости.
    ///
    /// Если устройства нет, монитор создаётся неактивным: интерфейс
    /// показывает честное «микрофон недоступен», а не фальшивый уровень.
    pub fn start() -> Self {
        let level = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let floor = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let stop = Arc::new(AtomicBool::new(false));
        let available = Platform::current()
            .ok()
            .and_then(|platform| platform.microphone().devices().ok())
            .map(|devices| !devices.is_empty())
            .unwrap_or(false);
        if !available {
            return Self {
                level,
                floor,
                stop,
                handle: None,
                available: false,
            };
        }

        let level_thread = Arc::clone(&level);
        let floor_thread = Arc::clone(&floor);
        let stop_thread = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("alice-mic".into())
            .spawn(move || {
                let Ok(platform) = Platform::current() else {
                    return;
                };
                let Ok(mut capture) = platform.microphone().start(None, PcmFormat::SPEECH) else {
                    return;
                };
                let mut smooth = 0.0_f32;
                let mut noise = 0.0_f32;
                while !stop_thread.load(Ordering::Relaxed) {
                    match capture.read(FRAME, Duration::from_millis(120)) {
                        Ok(chunk) => {
                            let rms = rms(&chunk.samples);
                            // Быстрая атака, плавный спад: визуально живее.
                            let coefficient = if rms > smooth { 0.55 } else { 0.12 };
                            smooth += (rms - smooth) * coefficient;
                            // Медленный «пол»: подстраивается под фон и озвучку.
                            noise += (smooth - noise) * 0.008;
                            level_thread.store(smooth.to_bits(), Ordering::Relaxed);
                            floor_thread.store(noise.to_bits(), Ordering::Relaxed);
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(30)),
                    }
                }
                capture.stop();
            })
            .ok();

        Self {
            level,
            floor,
            stop,
            handle,
            available: true,
        }
    }

    /// Текущая громкость, 0..1 (логарифмическая шкала).
    pub fn level(&self) -> f32 {
        normalise(f32::from_bits(self.level.load(Ordering::Relaxed)))
    }

    /// Адаптивный фоновый уровень, 0..1.
    pub fn floor(&self) -> f32 {
        normalise(f32::from_bits(self.floor.load(Ordering::Relaxed)))
    }

    /// Есть ли реальное устройство записи.
    pub fn available(&self) -> bool {
        self.available
    }
}

impl Drop for MicMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Среднеквадратичная громкость кадра.
fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    (sum / samples.len() as f64).sqrt() as f32 / f32::from(i16::MAX)
}

/// Перевести амплитуду в воспринимаемую шкалу 0..1.
fn normalise(amplitude: f32) -> f32 {
    if amplitude <= SILENCE {
        return 0.0;
    }
    // Логарифм делает тихую речь заметной, а крик — не «упирающимся» в 1.
    let db = 20.0 * amplitude.max(1e-6).log10();
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rms_of_silence_is_zero_and_loud_signal_is_visible() {
        assert_eq!(rms(&[]), 0.0);
        assert_eq!(rms(&[0; 320]), 0.0);
        let loud = [12_000_i16; 320];
        assert!(rms(&loud) > 0.2);
        assert!(normalise(rms(&loud)) > 0.6);
    }

    #[test]
    fn normalise_is_bounded_and_monotonic() {
        assert_eq!(normalise(0.0), 0.0);
        assert_eq!(normalise(1.0), 1.0);
        assert!(normalise(0.01) < normalise(0.1));
    }
}
