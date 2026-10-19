//! Микрофон: живой уровень и распознавание речи.
//!
//! Один поток держит устройство записи и делает две вещи:
//! * считает громкость — она двигает эквалайзер и ловит перебивание;
//! * когда включён режим прослушивания, отдаёт кадры в Vosk и через VAD
//!   определяет границы фразы.
//!
//! Распознанный текст уходит в канал, который читает интерфейс. Если Vosk
//! недоступен (нет модели, библиотеки или Python), монитор честно сообщает
//! об этом, а не изображает работу.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use alice_platform::{AudioCapture, PcmFormat, Platform};

use crate::recognizer::{Recognizer, Speech};

/// Сколько сэмплов читать за раз (20 мс при 16 кГц).
const FRAME: usize = 320;

/// Порог, ниже которого сигнал считается тишиной (в отсчётах i16).
const SILENCE: f32 = 2.0;

/// Целевой уровень фона после усиления (в отсчётах i16).
const TARGET_NOISE: f32 = 20.0;

/// Нижняя рамка усиления: ниже — тихую речь не слышно.
const MIN_GAIN: f32 = 8.0;

/// Верхняя рамка усиления: выше — вместе с речью растёт и шум.
const MAX_GAIN: f32 = 32.0;

/// Что микрофон сообщает интерфейсу.
#[derive(Clone, Debug)]
pub enum MicEvent {
    /// Распознанная фраза целиком.
    Phrase(String),
    /// Промежуточный результат (для подсказки в поле ввода).
    Partial(String),
    /// Пользователь начал говорить.
    SpeechStart,
    /// Пользователь замолчал.
    SpeechEnd,
    /// Распознавание недоступно, с точной причиной.
    Unavailable(String),
    /// Какое устройство записи слушается.
    Device(String),
}

/// Живой монитор микрофона.
pub struct MicMonitor {
    level: Arc<AtomicU32>,
    floor: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    /// Пауза распознавания (ALICE говорит — не слушаем эхо).
    paused: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    events: Receiver<MicEvent>,
    error: Arc<Mutex<Option<String>>>,
    available: bool,
}

impl MicMonitor {
    /// Открыть микрофон и запустить обработку.
    pub fn start() -> Self {
        let level = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let floor = Arc::new(AtomicU32::new(0.0f32.to_bits()));
        let stop = Arc::new(AtomicBool::new(false));
        let listening = Arc::new(AtomicBool::new(false));
        let (sender, events) = mpsc::channel();
        let error = Arc::new(Mutex::new(None));

        // Наличие устройства проверяем, но не открываем его: открытие
        // происходит при включении прослушивания (см. `run`).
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
                listening,
                paused: Arc::new(AtomicBool::new(false)),
                handle: None,
                events,
                error,
                available: false,
            };
        }

        let level_thread = Arc::clone(&level);
        let floor_thread = Arc::clone(&floor);
        let stop_thread = Arc::clone(&stop);
        let listening_thread = Arc::clone(&listening);
        let paused = Arc::new(AtomicBool::new(false));
        let paused_thread = Arc::clone(&paused);
        let error_thread = Arc::clone(&error);
        let handle = std::thread::Builder::new()
            .name("alice-mic".into())
            .spawn(move || {
                run(
                    level_thread,
                    floor_thread,
                    stop_thread,
                    listening_thread,
                    paused_thread,
                    error_thread,
                    sender,
                );
            })
            .ok();

        Self {
            level,
            floor,
            stop,
            listening,
            paused,
            handle,
            events,
            error,
            available: true,
        }
    }

    /// Включить или выключить распознавание.
    pub fn set_listening(&self, on: bool) {
        self.listening.store(on, Ordering::Relaxed);
    }

    /// Идёт ли сейчас распознавание.
    pub fn is_listening(&self) -> bool {
        self.listening.load(Ordering::Relaxed)
    }

    /// Приостановить распознавание, не выключая микрофон.
    ///
    /// Нужно, пока ALICE говорит: иначе она слышит свою озвучку и
    /// принимает её за команду. Уровень при этом считается, поэтому
    /// перебивание по громкости продолжает работать.
    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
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

    /// Причина, по которой распознавание не работает.
    pub fn error(&self) -> Option<String> {
        self.error
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Забрать накопившиеся события.
    pub fn drain(&self) -> Vec<MicEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        events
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

/// Тело потока микрофона.
fn run(
    level: Arc<AtomicU32>,
    floor: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    listening: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    sender: Sender<MicEvent>,
) {
    let Ok(platform) = Platform::current() else {
        return;
    };

    let mut capture: Option<Box<dyn AudioCapture>> = None;
    let mut recognizer: Option<Recognizer> = None;
    let mut smooth = 0.0_f32;
    let mut noise = 0.0_f32;
    let mut failures = 0_u32;

    while !stop.load(Ordering::Relaxed) {
        // Устройство открываем только когда оно нужно. Это важно: при
        // старте микрофон часто занят другим приложением, и раньше монитор
        // навсегда оставался нерабочим.
        if capture.is_none() {
            if !listening.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            match open_microphone(&platform) {
                Some((stream, name)) => {
                    capture = Some(stream);
                    failures = 0;
                    let _ = sender.send(MicEvent::Device(name));
                    if recognizer.is_none() {
                        recognizer = Recognizer::new();
                        if let Some(failure) = recognizer.as_ref().and_then(|r| r.error()) {
                            report(&error, &sender, failure.to_string());
                        }
                    }
                }
                None => {
                    failures += 1;
                    // Первые попытки молчим: устройство могло освободиться.
                    if failures == 3 {
                        report(
                            &error,
                            &sender,
                            "микрофон не открылся: устройство занято или отключено".to_string(),
                        );
                    }
                    std::thread::sleep(Duration::from_millis(400));
                    continue;
                }
            }
        }

        let Some(stream) = capture.as_mut() else {
            continue;
        };
        match stream.read(FRAME, Duration::from_millis(120)) {
            Ok(chunk) => {
                // 1. Громкость: эквалайзер и перебивание.
                let rms = rms(&chunk.samples);
                let coefficient = if rms > smooth { 0.55 } else { 0.12 };
                smooth += (rms - smooth) * coefficient;
                noise += (smooth - noise) * 0.008;
                level.store(smooth.to_bits(), Ordering::Relaxed);
                floor.store(noise.to_bits(), Ordering::Relaxed);

                if !listening.load(Ordering::Relaxed) {
                    continue;
                }
                // ALICE говорит — не слушаем собственную озвучку.
                if paused.load(Ordering::Relaxed) {
                    continue;
                }

                // 2. Усиление под уровень фона: тихий микрофон — сильнее,
                //    шумный — слабее. Фиксированное ×12 не подходило обоим.
                let gain = noise_gain(noise);
                let amplified: Vec<i16> = chunk
                    .samples
                    .iter()
                    .map(|sample| (f32::from(*sample) * gain).clamp(-32_768.0, 32_767.0) as i16)
                    .collect();

                // 3. Распознавание.
                let Some(recognizer) = recognizer.as_mut() else {
                    continue;
                };
                for event in recognizer.push(&amplified) {
                    match event {
                        Speech::Start => {
                            let _ = sender.send(MicEvent::SpeechStart);
                        }
                        Speech::Partial(text) => {
                            let _ = sender.send(MicEvent::Partial(text));
                        }
                        Speech::Phrase(text) => {
                            let _ = sender.send(MicEvent::Phrase(text));
                        }
                        Speech::End => {
                            let _ = sender.send(MicEvent::SpeechEnd);
                        }
                    }
                }
                if let Some(failure) = recognizer.error() {
                    if error
                        .lock()
                        .unwrap_or_else(|poison| poison.into_inner())
                        .is_none()
                    {
                        report(&error, &sender, failure.to_string());
                    }
                }
            }
            Err(_) => {
                // Устройство пропало (USB, сон): закрываем и откроем заново.
                capture = None;
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
    if let Some(stream) = capture.as_mut() {
        stream.stop();
    }
}

/// Открыть микрофон: по умолчанию, затем по очереди остальные.
///
/// Возвращает поток записи и имя устройства, чтобы интерфейс мог показать,
/// что именно слушается.
fn open_microphone(platform: &Platform) -> Option<(Box<dyn AudioCapture>, String)> {
    let service = platform.microphone();
    let devices = service.devices().ok().unwrap_or_default();

    if let Ok(capture) = service.start(None, PcmFormat::SPEECH) {
        let name = devices
            .iter()
            .find(|device| device.is_default)
            .map(|device| device.name.clone())
            .unwrap_or_else(|| "устройство по умолчанию".to_string());
        return Some((capture, name));
    }

    for device in &devices {
        if let Ok(capture) = service.start(Some(&device.id), PcmFormat::SPEECH) {
            return Some((capture, device.name.clone()));
        }
    }
    None
}

fn report(error: &Arc<Mutex<Option<String>>>, sender: &Sender<MicEvent>, message: String) {
    *error.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(message.clone());
    let _ = sender.send(MicEvent::Unavailable(message));
}

/// Усиление под уровень фона: тихий микрофон усиливается сильнее, шумный —
/// слабее.
///
/// Раньше усиление было постоянным (×12). Из-за этого тихий встроенный
/// микрофон (RMS 10–30) распознавался плохо, а на шумном вместе с речью
/// усиливался и сам шум. Коэффициент берётся от уровня фона, а не от
/// мгновенной громкости, поэтому он меняется плавно и не «дёргает» порог
/// VAD на каждом кадре.
fn noise_gain(noise_level: f32) -> f32 {
    if noise_level <= 0.0 {
        // Фон не измерим: микрофон молчит или выключен — усиливать нечего.
        return MIN_GAIN;
    }
    (TARGET_NOISE / noise_level).clamp(MIN_GAIN, MAX_GAIN)
}

/// Среднеквадратичная громкость кадра в отсчётах i16 (0..32768).
///
/// Именно абсолютная амплитуда, а не доля от максимума: у встроенных
/// микрофонов речь даёт RMS порядка 10–200, и нормировать её на 32768
/// бессмысленно — получится «всегда тишина».
fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Перевести амплитуду (в отсчётах i16) в воспринимаемую шкалу 0..1.
///
/// Логарифм по диапазону 5..2000 отсчётов: тихий встроенный микрофон
/// (RMS ≈ 16) даёт около 20%, обычная речь (RMS ≈ 200) — около 60%,
/// крик упирается в 100%. Линейная шкала на таких значениях не видна.
fn normalise(amplitude: f32) -> f32 {
    if amplitude <= SILENCE {
        return 0.0;
    }
    let floor = 5.0_f32.log10();
    let ceiling = 2000.0_f32.log10();
    ((amplitude.max(1.0).log10() - floor) / (ceiling - floor)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn gain_follows_the_noise_floor_and_stays_bounded() {
        let started = Instant::now();
        assert_eq!(noise_gain(0.0), MIN_GAIN);
        // Шумный микрофон: фон 20 — усиливать нечем, иначе растёт шум.
        assert_eq!(noise_gain(20.0), MIN_GAIN);
        // Слабый фон: рамка сверху, но не бесконечно.
        assert_eq!(noise_gain(0.5), MAX_GAIN);
        // Промежуточный случай: усиление — ровно до целевого фона.
        assert!((noise_gain(1.0) - TARGET_NOISE).abs() < f32::EPSILON);
        // Монотонность: чем тише фон, тем больше усиление.
        assert!(noise_gain(0.8) >= noise_gain(1.6));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn rms_of_silence_is_zero_and_loud_signal_is_visible() {
        assert_eq!(rms(&[]), 0.0);
        assert_eq!(rms(&[0; 320]), 0.0);
        let loud = [12_000_i16; 320];
        assert_eq!(rms(&loud), 12_000.0);
        assert!(normalise(rms(&loud)) > 0.9);
    }

    #[test]
    fn normalise_is_bounded_and_responds_to_quiet_microphone() {
        assert_eq!(normalise(0.0), 0.0);
        assert_eq!(normalise(1.0), 0.0);
        // Тихий встроенный микрофон должен быть виден, а не «ноль».
        let quiet = normalise(16.0);
        assert!(quiet > 0.1, "тихий микрофон не виден: {quiet}");
        let speech = normalise(200.0);
        assert!(speech > quiet, "речь должна быть громче фона");
        assert!(speech < 1.0);
        assert_eq!(normalise(50_000.0), 1.0);
    }
}
