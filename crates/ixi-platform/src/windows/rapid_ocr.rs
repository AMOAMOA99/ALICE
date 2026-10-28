//! RapidOCR (PP-OCR + ONNX Runtime) — основной OCR на Windows.
//!
//! # Почему не Tesseract первым
//!
//! Tesseract на русском даёт ~730 мс p50 и путает кириллицу. PP-OCR на том же
//! кадре отвечает за ~0,4 с и увереннее: на проверочном кадре
//! «HELLO IXI 123 / ПРИВЕТ ИКСИ» Tesseract путал «ИКСИ», PP-OCR читает верно
//! (уверенность 0,95 и 0,99). Tesseract остаётся резервом: он не требует
//! Python-окружения и работает там, где RapidOCR не установлен.
//!
//! # Что нужно на машине
//!
//! Python-окружение с `rapidocr` и `onnxruntime` и файлы моделей. Ищутся так:
//!
//! * интерпретатор — `IXI_OCR_PYTHON`, затем `runtime/venvs/ocr/Scripts/python.exe`
//!   в каталоге данных IXI, затем `IXI_PYTHON` / `python` из PATH;
//! * модели — `IXI_OCR_MODELS`, затем `runtime/ocr` в каталоге данных IXI.
//!
//! Нет окружения или моделей — `Unavailable` с точным перечнем того, чего не
//! хватает. Пустой текст вместо ошибки не возвращается никогда.
//!
//! # Протокол
//!
//! Тот же, что у Tesseract-воркера (см. `services/desktop/rapidocr_worker.py`):
//! строка JSON с длиной, затем ровно столько байт кадра BGRA. Один формат на
//! два движка — чтобы у ядра не появилось второго способа говорить с OCR.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::error::{PlatformError, Result};
use crate::traits::{OcrMode, OcrService, OcrText, OcrWord};

/// Встроенный воркер: версия скрипта всегда совпадает с ядром.
const WORKER_SCRIPT: &str = include_str!("../../../../services/desktop/rapidocr_worker.py");

/// Верхняя граница распознавания.
const OCR_TIMEOUT: Duration = Duration::from_secs(30);

/// Верхняя граница запуска воркера и загрузки моделей.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Обязательные файлы моделей в каталоге `runtime/ocr`.
const REQUIRED: [&str; 4] = [
    "rapidocr/PP-OCRv6_det_small.onnx",
    "rapidocr/ch_ppocr_mobile_v2.0_cls_mobile.onnx",
    "rapidocr/cyrillic_PP-OCRv5_rec_mobile.onnx",
    "cyrillic_dict.txt",
];

/// RapidOCR с резидентным воркером.
#[derive(Clone, Debug)]
pub struct RapidOcrService {
    python: PathBuf,
    models: PathBuf,
    worker: Arc<WorkerSlot>,
}

/// Общий на все клоны слот воркера: один движок, а не по процессу на клон.
#[derive(Debug, Default)]
struct WorkerSlot {
    state: Mutex<Option<Worker>>,
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            if let Some(mut worker) = guard.take() {
                stop(&mut worker);
            }
        }
    }
}

#[derive(Debug)]
struct Worker {
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl RapidOcrService {
    /// Найти Python с `rapidocr` и модели.
    pub fn discover() -> Result<Self> {
        let python = find_python()?;
        let models = models_root();
        let missing: Vec<&str> = REQUIRED
            .iter()
            .copied()
            .filter(|relative| !models.join(relative).is_file())
            .collect();
        if !missing.is_empty() {
            return Err(PlatformError::unavailable(
                "OCR RapidOCR",
                format!(
                    "нет моделей: {} (ожидались в {})",
                    missing.join(", "),
                    models.display()
                ),
            ));
        }
        Ok(Self {
            python,
            models,
            worker: Arc::default(),
        })
    }

    /// Движок доступен?
    pub fn available() -> bool {
        Self::discover().is_ok()
    }

    /// Заглушка «движка нет» (для композиции без паники).
    pub fn missing() -> Self {
        Self {
            python: PathBuf::new(),
            models: PathBuf::new(),
            worker: Arc::default(),
        }
    }

    /// Попросить воркер распознать кадр.
    fn recognize_resident(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: &str,
    ) -> Result<OcrText> {
        let body = self.worker_request(pixels, width, height, language)?;
        parse_result(&body, language)
    }

    fn worker_request(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: &str,
    ) -> Result<String> {
        let mut guard = self
            .worker
            .state
            .lock()
            .map_err(|_| PlatformError::failed("состояние OCR-воркера повреждено"))?;
        if guard.is_none() {
            *guard = Some(self.start_worker()?);
        }
        let worker = guard
            .as_mut()
            .ok_or_else(|| PlatformError::failed("OCR-воркер не запущен"))?;
        let header = serde_json::json!({
            "cmd": "ocr",
            "width": width,
            "height": height,
            "language": language,
            "len": pixels.len(),
        })
        .to_string();
        let Worker {
            child,
            stdin,
            stdout,
        } = worker;
        // Обмен в отдельном потоке: тайм-аут должен быть настоящим, иначе
        // зависший ONNX Runtime держал бы вызывающего без ограничения.
        let result = std::thread::scope(|scope| {
            let (sender, receiver) = mpsc::channel();
            scope.spawn(move || {
                let _ = sender.send(exchange(stdin, stdout, &header, pixels));
            });
            match receiver.recv_timeout(OCR_TIMEOUT) {
                Ok(result) => result,
                Err(_) => {
                    if let Ok(mut child) = child.lock() {
                        let _ = child.kill();
                    }
                    receiver
                        .recv()
                        .unwrap_or_else(|_| Err(PlatformError::timeout("ответ OCR-воркера")))
                }
            }
        });
        if result.is_err() {
            // После сбоя канал доверия не заслуживает: следующий вызов поднимет
            // воркер заново.
            *guard = None;
        }
        result
    }

    fn start_worker(&self) -> Result<Worker> {
        if self.python.as_os_str().is_empty() {
            return Err(PlatformError::unavailable(
                "OCR RapidOCR",
                "Python с rapidocr не найден (задайте IXI_OCR_PYTHON)",
            ));
        }
        let script = std::env::var_os("IXI_RAPIDOCR_WORKER")
            .map(PathBuf::from)
            .unwrap_or_else(|| write_embedded_worker().unwrap_or_else(|_| PathBuf::from("")));
        if script.as_os_str().is_empty() || !script.is_file() {
            return Err(PlatformError::unavailable(
                "OCR RapidOCR",
                format!(
                    "воркер не найден: {} (задайте IXI_RAPIDOCR_WORKER)",
                    script.display()
                ),
            ));
        }
        let mut command = Command::new(&self.python);
        hide_console(&mut command);
        crate::env::apply(&mut command);
        command.env("IXI_OCR_MODELS", &self.models);
        let mut child = command
            .arg("-u")
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                PlatformError::unavailable(
                    "OCR RapidOCR",
                    format!(
                        "Python не запущен ({:?}): {error} (задайте IXI_OCR_PYTHON)",
                        self.python
                    ),
                )
            })?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| PlatformError::failed("OCR-воркер не отдал stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| PlatformError::failed("OCR-воркер не отдал stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| PlatformError::failed("OCR-воркер не отдал stderr"))?;
        std::thread::Builder::new()
            .name("ixi-rapidocr-stderr".into())
            .spawn(move || for _ in BufReader::new(stderr).lines() {})
            .map_err(|error| PlatformError::failed(format!("поток stderr OCR: {error}")))?;
        let mut worker = Worker {
            child: Arc::new(Mutex::new(child)),
            stdin,
            stdout: BufReader::new(stdout),
        };
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        let mut line = String::new();
        loop {
            if Instant::now() >= deadline {
                stop(&mut worker);
                return Err(PlatformError::timeout("запуск OCR-воркера"));
            }
            line.clear();
            let read = worker.stdout.read_line(&mut line).map_err(|error| {
                PlatformError::failed(format!("чтение готовности OCR: {error}"))
            })?;
            if read == 0 {
                stop(&mut worker);
                return Err(PlatformError::unavailable(
                    "OCR RapidOCR",
                    "воркер завершился до готовности (проверьте rapidocr и модели)",
                ));
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let value: serde_json::Value = match serde_json::from_str(trimmed) {
                Ok(value) => value,
                Err(_) => continue,
            };
            match value.get("type").and_then(serde_json::Value::as_str) {
                Some("ready") => return Ok(worker),
                Some("error") => {
                    let message = value
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or("ошибка запуска OCR");
                    stop(&mut worker);
                    return Err(PlatformError::unavailable("OCR RapidOCR", message));
                }
                _ => continue,
            }
        }
    }
}

impl OcrService for RapidOcrService {
    fn languages(&self) -> Result<Vec<String>> {
        // Модель кириллическая и читает латиницу; отдельного переключения нет,
        // поэтому список честно описывает то, что движок умеет.
        Ok(vec!["ru".to_string(), "en-US".to_string()])
    }

    fn recognize(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: Option<&str>,
    ) -> Result<OcrText> {
        validate_image(pixels, width, height)?;
        let language = language.unwrap_or("rus+eng");
        self.recognize_resident(pixels, width, height, language)
    }
}

/// Проверить кадр до обращения к движку.
fn validate_image(pixels: &[u8], width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 {
        return Err(PlatformError::invalid("пустое изображение для OCR"));
    }
    let expected = width as usize * height as usize * 4;
    if pixels.len() != expected {
        return Err(PlatformError::invalid(format!(
            "BGRA-буфер {} байт, ожидалось {expected}",
            pixels.len()
        )));
    }
    Ok(())
}

/// Один обмен с воркером: заголовок, кадр, ответ.
fn exchange(
    stdin: &mut ChildStdin,
    stdout: &mut BufReader<ChildStdout>,
    header: &str,
    pixels: &[u8],
) -> Result<String> {
    stdin
        .write_all(header.as_bytes())
        .and_then(|()| stdin.write_all(b"\n"))
        .and_then(|()| stdin.write_all(pixels))
        .and_then(|()| stdin.flush())
        .map_err(|error| PlatformError::failed(format!("передача кадра OCR: {error}")))?;
    let mut line = String::new();
    let read = stdout
        .read_line(&mut line)
        .map_err(|error| PlatformError::failed(format!("чтение ответа OCR: {error}")))?;
    if read == 0 {
        return Err(PlatformError::failed("OCR-воркер закрыл поток"));
    }
    let value: serde_json::Value = serde_json::from_str(line.trim()).map_err(|error| {
        PlatformError::failed(format!("некорректный JSON OCR-воркера: {error}"))
    })?;
    if value.get("ok").and_then(serde_json::Value::as_bool) != Some(true) {
        let message = value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("неизвестная ошибка OCR-воркера");
        return Err(PlatformError::failed(message.to_string()));
    }
    let length = value
        .get("len")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| PlatformError::failed("ответ OCR без длины результата"))?
        as usize;
    let mut body = vec![0u8; length];
    stdout
        .read_exact(&mut body)
        .map_err(|error| PlatformError::failed(format!("чтение результата OCR: {error}")))?;
    String::from_utf8(body)
        .map_err(|error| PlatformError::failed(format!("результат OCR не в UTF-8: {error}")))
}

/// Разобрать ответ воркера в [`OcrText`].
fn parse_result(body: &str, language: &str) -> Result<OcrText> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|error| PlatformError::failed(format!("результат OCR не JSON: {error}")))?;
    let text = value
        .get("text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut words = Vec::new();
    if let Some(list) = value.get("words").and_then(serde_json::Value::as_array) {
        for item in list {
            let Some(word) = item.get("text").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if word.is_empty() {
                continue;
            }
            words.push(OcrWord {
                text: word.to_string(),
                x: number(item, "x"),
                y: number(item, "y"),
                width: number(item, "width"),
                height: number(item, "height"),
                confidence_percent: number(item, "conf").clamp(0.0, 100.0),
            });
        }
    }
    Ok(OcrText {
        text,
        words,
        language: language.to_string(),
        angle: None,
        mode: parse_mode(value.get("mode").and_then(serde_json::Value::as_str)),
    })
}

/// Режим из ответа воркера. Неизвестное значение — `None`, а не `Full`:
/// выдавать догадку за факт о том, как читался кадр, нельзя.
fn parse_mode(mode: Option<&str>) -> Option<OcrMode> {
    match mode? {
        "full" => Some(OcrMode::Full),
        "incremental" => Some(OcrMode::Incremental),
        "unchanged" => Some(OcrMode::Unchanged),
        _ => None,
    }
}

fn number(value: &serde_json::Value, key: &str) -> f32 {
    value
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(0.0) as f32
}

/// Погасить воркер, не дожидаясь `Drop`.
fn stop(worker: &mut Worker) {
    let _ = worker.stdin.write_all(b"{\"cmd\":\"shutdown\"}\n");
    let _ = worker.stdin.flush();
    if let Ok(mut child) = worker.child.lock() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// Каталог с моделями.
fn models_root() -> PathBuf {
    if let Some(root) = std::env::var_os("IXI_OCR_MODELS") {
        return PathBuf::from(root);
    }
    crate::data_dir::data_dir().join("runtime").join("ocr")
}

/// Python с установленным `rapidocr`.
fn find_python() -> Result<PathBuf> {
    if let Some(explicit) = std::env::var_os("IXI_OCR_PYTHON") {
        let path = PathBuf::from(explicit);
        return if path.is_file() {
            Ok(path)
        } else {
            Err(PlatformError::unavailable(
                "OCR RapidOCR",
                format!(
                    "IXI_OCR_PYTHON указывает на несуществующий {}",
                    path.display()
                ),
            ))
        };
    }
    let venv = crate::data_dir::data_dir()
        .join("runtime")
        .join("venvs")
        .join("ocr")
        .join("Scripts")
        .join("python.exe");
    if venv.is_file() {
        return Ok(venv);
    }
    // Последняя попытка: интерпретатор из PATH. Пакета там может не быть —
    // тогда воркер честно скажет об этом при запуске.
    Ok(std::env::var_os("IXI_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("python")))
}

fn write_embedded_worker() -> Result<PathBuf> {
    let directory = std::env::temp_dir().join("ixi-ocr");
    std::fs::create_dir_all(&directory).map_err(|error| {
        PlatformError::failed(format!("каталог воркера {}: {error}", directory.display()))
    })?;
    let script = directory.join("rapidocr_worker.py");
    let current = std::fs::read_to_string(&script).ok();
    if current.as_deref() != Some(WORKER_SCRIPT) {
        std::fs::write(&script, WORKER_SCRIPT)
            .map_err(|error| PlatformError::failed(format!("запись воркера OCR: {error}")))?;
    }
    Ok(script)
}

/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn fixture_bgra() -> Option<(Vec<u8>, u32, u32)> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("ocr_hello.bmp");
        let bytes = std::fs::read(path).ok()?;
        let offset = u32::from_le_bytes(bytes.get(10..14)?.try_into().ok()?) as usize;
        let width = i32::from_le_bytes(bytes.get(18..22)?.try_into().ok()?);
        let height = i32::from_le_bytes(bytes.get(22..26)?.try_into().ok()?);
        let bpp = u16::from_le_bytes(bytes.get(28..30)?.try_into().ok()?);
        if width <= 0 || height <= 0 || bpp != 24 {
            return None;
        }
        let width = width as u32;
        let height = height as u32;
        let row = (width as usize * 3 + 3) & !3;
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        for y in 0..height as usize {
            let source = offset + (height as usize - 1 - y) * row;
            let target = y * width as usize * 4;
            for x in 0..width as usize {
                pixels[target + x * 4] = *bytes.get(source + x * 3)?;
                pixels[target + x * 4 + 1] = *bytes.get(source + x * 3 + 1)?;
                pixels[target + x * 4 + 2] = *bytes.get(source + x * 3 + 2)?;
                pixels[target + x * 4 + 3] = 255;
            }
        }
        Some((pixels, width, height))
    }

    #[test]
    fn a_result_body_becomes_words_with_boxes() {
        let body = r#"{"text":"привет икси","language":"rus+eng","words":[
            {"text":"привет","x":10.0,"y":20.0,"width":80.0,"height":24.0,"conf":97.5},
            {"text":"икси","x":100.0,"y":20.0,"width":60.0,"height":24.0,"conf":91.0}
        ]}"#;
        let text = parse_result(body, "rus+eng").expect("разбор");
        assert_eq!(text.text, "привет икси");
        assert_eq!(text.words.len(), 2);
        assert_eq!(text.words[1].text, "икси");
        assert_eq!(text.words[1].x, 100.0);
        assert!((text.words[0].confidence_percent - 97.5).abs() < 0.01);
        assert_eq!(text.language, "rus+eng");
    }

    #[test]
    fn an_empty_result_is_empty_text_and_not_an_error() {
        // Пустой кадр — это «текста нет», а не сбой движка: вызывающий должен
        // увидеть пустой OcrText, а не отказ.
        let text = parse_result(r#"{"text":"","language":"rus","words":[]}"#, "rus").unwrap();
        assert!(text.text.is_empty());
        assert!(text.words.is_empty());
    }

    #[test]
    fn a_broken_body_is_an_error_not_empty_text() {
        assert!(parse_result("не json", "rus").is_err());
    }

    #[test]
    fn the_mode_from_the_worker_reaches_the_result() {
        // Режим — единственное, чем «прочитано по частям» отличается от
        // «прочитано целиком»: время ответа на это не отвечает.
        for (body, expected) in [
            (
                r#"{"text":"a","words":[],"mode":"full"}"#,
                Some(OcrMode::Full),
            ),
            (
                r#"{"text":"a","words":[],"mode":"incremental"}"#,
                Some(OcrMode::Incremental),
            ),
            (
                r#"{"text":"a","words":[],"mode":"unchanged"}"#,
                Some(OcrMode::Unchanged),
            ),
        ] {
            assert_eq!(parse_result(body, "rus").unwrap().mode, expected);
        }
    }

    #[test]
    fn an_unknown_or_absent_mode_is_none_and_never_a_guess() {
        // Выдать догадку за факт о том, как читался кадр, нельзя: `full` там,
        // где воркер ничего не сообщил, превращает быстрый ответ в доказательство.
        assert_eq!(
            parse_result(r#"{"text":"a","words":[]}"#, "rus")
                .unwrap()
                .mode,
            None
        );
        assert_eq!(
            parse_result(r#"{"text":"a","words":[],"mode":"cached"}"#, "rus")
                .unwrap()
                .mode,
            None
        );
    }

    #[test]
    fn a_frame_of_the_wrong_size_is_rejected_before_the_engine() {
        assert!(validate_image(&[0u8; 16], 100, 100).is_err());
        assert!(validate_image(&[0u8; 16], 2, 2).is_ok());
        assert!(validate_image(&[], 0, 0).is_err());
    }

    #[test]
    fn the_engine_reads_russian_and_latin_from_one_frame() {
        let service = match RapidOcrService::discover() {
            Ok(service) => service,
            Err(error) => {
                assert!(error.is_unavailable(), "{error:?}");
                return;
            }
        };
        let Some((pixels, width, height)) = fixture_bgra() else {
            return;
        };
        let text = service
            .recognize(&pixels, width, height, Some("rus+eng"))
            .expect("распознавание");
        let upper = text.text.to_uppercase();
        assert!(upper.contains("ПРИВЕТ"), "текст: {:?}", text.text);
        assert!(upper.contains("HELLO"), "текст: {:?}", text.text);
        assert!(!text.words.is_empty());
        // Рамка строки должна попадать в кадр, иначе координаты бесполезны.
        for word in &text.words {
            assert!(word.x >= 0.0 && word.y >= 0.0, "{word:?}");
            assert!(word.x + word.width <= width as f32 + 1.0, "{word:?}");
        }
    }
}
