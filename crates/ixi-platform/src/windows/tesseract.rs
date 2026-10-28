//! Локальный Tesseract как движок OCR (Шаг 12.6.1.2).
//!
//! Tesseract — Apache-2.0, работает офлайн, без облака. Он используется как
//! основной OCR, потому что встроенный `Windows.Media.Ocr` на проверке
//! русского текста выдавал «QQQ»/пропуски; WinRT остаётся резервом.
//!
//! Бинарник и языковые модели — внешние зависимости (как Vosk): по умолчанию
//! `%LOCALAPPDATA%\IXI\runtime\tesseract` или `C:\Program Files\Tesseract-OCR`.
//! Если их нет — `Unavailable`, а не пустой текст.
//!
//! # Резидентный воркер
//!
//! Раньше каждый кадр проходил через диск: временный BMP → `tesseract.exe` →
//! временный TSV. Это три файловые операции и загрузка языковой модели на
//! каждый снимок. Теперь движок живёт в отдельном Python-процессе, который
//! загружает `libtesseract` один раз и получает кадр байтами по каналу
//! (`services/desktop/tesseract_worker.py`, протокол описан в шапке скрипта).
//!
//! Воркер — не обязательное условие: если Python, `libtesseract` или сам
//! воркер недоступны, распознавание идёт прежним путём через CLI. Ошибка
//! воркера не превращается в «текста нет». Принудительно выбрать CLI можно
//! переменной `IXI_OCR_CLI=1` — это нужно для сравнения замеров, а не для
//! работы.
//!
//! Кэш остаётся снаружи, в вызывающем (`ixi_autonomy::snapshot::OcrCache`):
//! ключ — точный хеш кадра. Воркер дополнительно помнит последний кадр по
//! точному хешу пикселей: этим пользуются прямые вызовы `recognize`, у которых
//! своего кэша нет. Оба уровня сравнивают пиксели, а не время или «похожесть».

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// Скрыть окно консоли у дочернего процесса.
#[cfg(windows)]
fn hide_console(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_command: &mut std::process::Command) {}

use crate::error::{PlatformError, Result};
use crate::traits::{OcrMode, OcrService, OcrText, OcrWord};

/// Встроенный воркер: версия скрипта всегда совпадает с ядром.
const WORKER_SCRIPT: &str = include_str!("../../../../services/desktop/tesseract_worker.py");

/// Верхняя граница распознавания (столько же было у CLI).
const OCR_TIMEOUT: Duration = Duration::from_secs(30);

/// Верхняя граница запуска воркера и загрузки модели.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);

/// Имена `libtesseract` в установке Tesseract для Windows.
const DLL_NAMES: [&str; 3] = [
    "libtesseract-5.dll",
    "libtesseract.dll",
    "libtesseract-4.dll",
];

/// Tesseract: резидентный воркер с откатом на CLI.
#[derive(Clone, Debug)]
pub struct TesseractOcrService {
    executable: PathBuf,
    tessdata: PathBuf,
    worker: Arc<WorkerSlot>,
}

/// Общий на все клоны адаптера слот воркера.
///
/// `Platform` хранит адаптер по значению и раздаёт `&dyn OcrService`; клоны
/// (если появятся) должны делить один движок, иначе на каждый клон пришлось бы
/// по процессу и по копии модели в памяти.
#[derive(Debug, Default)]
struct WorkerSlot {
    state: Mutex<Option<Worker>>,
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.lock() {
            if let Some(mut worker) = guard.take() {
                let _ = worker.stdin.write_all(b"{\"cmd\":\"shutdown\"}\n");
                let _ = worker.stdin.flush();
                if let Ok(mut child) = worker.child.lock() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

#[derive(Debug)]
struct Worker {
    /// Процесс отдельно: по тайм-ауту его нужно убить из другого потока.
    child: Arc<Mutex<Child>>,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl TesseractOcrService {
    /// Найти Tesseract и русскую модель.
    pub fn discover() -> Result<Self> {
        let executable = std::env::var_os("IXI_TESSERACT")
            .map(PathBuf::from)
            .or_else(|| {
                let local = tesseract_root().join("tesseract.exe");
                local.is_file().then_some(local)
            })
            .or_else(|| {
                let program = PathBuf::from(r"C:\Program Files\Tesseract-OCR\tesseract.exe");
                program.is_file().then_some(program)
            })
            .ok_or_else(|| {
                PlatformError::unavailable(
                    "OCR Tesseract",
                    "tesseract.exe не найден (задайте IXI_TESSERACT)",
                )
            })?;
        let tessdata = std::env::var_os("IXI_TESSDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let local = tesseract_root().join("tessdata");
                if local.join("rus.traineddata").is_file() {
                    local
                } else {
                    PathBuf::from(r"C:\Program Files\Tesseract-OCR\tessdata")
                }
            });
        if !tessdata.join("rus.traineddata").is_file() {
            return Err(PlatformError::unavailable(
                "русская модель Tesseract",
                format!("нет rus.traineddata в {}", tessdata.display()),
            ));
        }
        Ok(Self {
            executable,
            tessdata,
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
            executable: PathBuf::new(),
            tessdata: PathBuf::new(),
            worker: Arc::default(),
        }
    }

    /// Распознать BMP-файл напрямую (для тестов и диагностики).
    pub fn recognize_file(&self, path: &Path, language: &str) -> Result<OcrText> {
        let output_base =
            std::env::temp_dir().join(format!("ixi-ocr-{}-{}", std::process::id(), next_id()));
        let mut command = Command::new(&self.executable);
        hide_console(&mut command);
        crate::env::apply(&mut command);
        let mut child = command
            .arg(path)
            .arg(&output_base)
            .arg("-l")
            .arg(language)
            .arg("--tessdata-dir")
            .arg(&self.tessdata)
            .arg("--psm")
            .arg("6")
            .arg("-c")
            .arg("tessedit_create_tsv=1")
            .arg("-c")
            .arg("tessedit_create_txt=0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                PlatformError::unavailable(
                    "OCR Tesseract",
                    format!(
                        "не удалось запустить {}: {error}",
                        self.executable.display()
                    ),
                )
            })?;
        let deadline = Instant::now() + OCR_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {}
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(PlatformError::failed(format!(
                        "ожидание Tesseract: {error}"
                    )));
                }
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PlatformError::timeout("OCR Tesseract"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = child
            .wait_with_output()
            .map_err(|error| PlatformError::failed(format!("вывод Tesseract: {error}")))?;
        if !output.status.success() {
            let tail = String::from_utf8_lossy(&output.stderr);
            return Err(PlatformError::failed(format!(
                "Tesseract завершился с кодом {}: {tail}",
                output.status
            )));
        }
        // `tesseract input outputbase ... tsv` пишет результат в
        // `outputbase.tsv`, а не в stdout.
        let tsv_path = output_base.with_extension("tsv");
        let tsv = std::fs::read_to_string(&tsv_path).map_err(|error| {
            PlatformError::failed(format!(
                "Tesseract не создал {}: {error}",
                tsv_path.display()
            ))
        })?;
        let _ = std::fs::remove_file(&tsv_path);
        Ok(ocr_text(&tsv, language))
    }

    /// Распознать через резидентный воркер.
    fn recognize_resident(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: &str,
    ) -> Result<OcrText> {
        let tsv = self.worker_request(pixels, width, height, language)?;
        Ok(ocr_text(&tsv, language))
    }

    /// Попросить воркер распознать кадр и вернуть TSV.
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
        // Обмен идёт в отдельном потоке, чтобы тайм-аут был настоящим: иначе
        // зависший вызов libtesseract держал бы вызывающего без ограничения.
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
            // Следующий вызов поднимет воркер заново: после сбоя канал
            // доверия не заслуживает.
            *guard = None;
        }
        result
    }

    /// Распознать прежним путём: временный BMP и `tesseract.exe`.
    fn recognize_cli(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: &str,
    ) -> Result<OcrText> {
        if self.executable.as_os_str().is_empty() {
            return Err(PlatformError::unavailable(
                "OCR Tesseract",
                "tesseract.exe не найден (задайте IXI_TESSERACT)",
            ));
        }
        let path =
            std::env::temp_dir().join(format!("ixi-ocr-{}-{}.bmp", std::process::id(), next_id()));
        write_bmp(&path, pixels, width, height)?;
        let result = self.recognize_file(&path, language);
        let _ = std::fs::remove_file(&path);
        result
    }

    /// Запустить резидентный воркер и дождаться готовности движка.
    fn start_worker(&self) -> Result<Worker> {
        if self.executable.as_os_str().is_empty() {
            return Err(PlatformError::unavailable(
                "OCR Tesseract",
                "tesseract.exe не найден (задайте IXI_TESSERACT)",
            ));
        }
        let python = std::env::var_os("IXI_PYTHON")
            .unwrap_or_else(|| std::ffi::OsString::from(default_python()));
        let script = std::env::var_os("IXI_TESSERACT_WORKER")
            .map(PathBuf::from)
            .unwrap_or_else(|| write_embedded_worker().unwrap_or_else(|_| PathBuf::from("")));
        if script.as_os_str().is_empty() || !script.is_file() {
            return Err(PlatformError::unavailable(
                "OCR Tesseract",
                format!(
                    "воркер не найден: {} (задайте IXI_TESSERACT_WORKER)",
                    script.display()
                ),
            ));
        }
        let mut command = Command::new(&python);
        hide_console(&mut command);
        // Воркер получает только системные переменные (см. `crate::env`).
        crate::env::apply(&mut command);
        command.env("IXI_TESSDATA", &self.tessdata);
        if let Some(dll) = dll_beside(&self.executable) {
            command.env("IXI_TESSERACT_DLL", dll);
        }
        let mut child = command
            .arg("-u")
            .arg(&script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                PlatformError::unavailable(
                    "OCR Tesseract",
                    format!(
                        "Python не запущен ({:?}): {error} (задайте IXI_PYTHON)",
                        python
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
            .name("ixi-ocr-stderr".into())
            .spawn(move || {
                let reader = BufReader::new(stderr);
                for _ in reader.lines() {}
            })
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
                    "OCR Tesseract",
                    "воркер завершился до готовности (проверьте libtesseract и IXI_TESSDATA)",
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
                    return Err(PlatformError::unavailable("OCR Tesseract", message));
                }
                _ => continue,
            }
        }
    }
}

impl OcrService for TesseractOcrService {
    fn languages(&self) -> Result<Vec<String>> {
        let mut command = Command::new(&self.executable);
        hide_console(&mut command);
        crate::env::apply(&mut command);
        let output = command
            .arg("--tessdata-dir")
            .arg(&self.tessdata)
            .arg("--list-langs")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|error| PlatformError::failed(format!("Tesseract --list-langs: {error}")))?;
        let text = String::from_utf8_lossy(&output.stdout);
        let mut languages = Vec::new();
        for line in text.lines().skip(1) {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            languages.push(match line {
                "rus" => "ru".to_string(),
                "eng" => "en-US".to_string(),
                other => other.to_string(),
            });
        }
        Ok(languages)
    }

    fn recognize(
        &self,
        pixels: &[u8],
        width: u32,
        height: u32,
        language: Option<&str>,
    ) -> Result<OcrText> {
        validate_image(pixels, width, height)?;
        let language = tessdata_language(language)?;
        if std::env::var_os("IXI_OCR_CLI").is_none() {
            match self.recognize_resident(pixels, width, height, language) {
                Ok(text) => return Ok(text),
                Err(worker) => {
                    // Воркер — ускорение, а не условие работы: без Python или
                    // libtesseract остаётся прежний путь через CLI.
                    return match self.recognize_cli(pixels, width, height, language) {
                        Ok(text) => Ok(text),
                        Err(cli) if cli.is_unavailable() => Err(worker),
                        Err(cli) => Err(cli),
                    };
                }
            }
        }
        self.recognize_cli(pixels, width, height, language)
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

/// Имя языка Tesseract по имени языка контракта. Одно правило на оба пути.
fn tessdata_language(language: Option<&str>) -> Result<&'static str> {
    match language {
        Some("ru") | Some("ru-RU") => Ok("rus"),
        Some("en") | Some("en-US") => Ok("eng"),
        Some("rus+eng") => Ok("rus+eng"),
        Some(other) => Err(PlatformError::invalid(format!(
            "язык OCR не поддержан: {other} (ожидается ru/en-US)"
        ))),
        None => Ok("rus+eng"),
    }
}

/// OcrText из TSV: текст и слова с координатами.
fn ocr_text(tsv: &str, language: &str) -> OcrText {
    let words = parse_tsv(tsv);
    let text = words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    OcrText {
        text,
        words,
        language: language.to_string(),
        angle: None,
        // Tesseract читает кадр целиком всегда.
        mode: Some(OcrMode::Full),
    }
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
        .ok_or_else(|| PlatformError::failed("ответ OCR без длины TSV"))? as usize;
    let mut body = vec![0u8; length];
    stdout
        .read_exact(&mut body)
        .map_err(|error| PlatformError::failed(format!("чтение TSV OCR: {error}")))?;
    String::from_utf8(body)
        .map_err(|error| PlatformError::failed(format!("TSV OCR не в UTF-8: {error}")))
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

/// `libtesseract` рядом с `tesseract.exe`, если он там есть.
fn dll_beside(executable: &Path) -> Option<PathBuf> {
    let directory = executable.parent()?;
    DLL_NAMES
        .iter()
        .map(|name| directory.join(name))
        .find(|path| path.is_file())
}

fn write_embedded_worker() -> Result<PathBuf> {
    let directory = std::env::temp_dir().join("ixi-ocr");
    std::fs::create_dir_all(&directory).map_err(|error| {
        PlatformError::failed(format!("каталог воркера {}: {error}", directory.display()))
    })?;
    let script = directory.join("tesseract_worker.py");
    let current = std::fs::read_to_string(&script).ok();
    if current.as_deref() != Some(WORKER_SCRIPT) {
        std::fs::write(&script, WORKER_SCRIPT)
            .map_err(|error| PlatformError::failed(format!("запись воркера OCR: {error}")))?;
    }
    Ok(script)
}

#[cfg(windows)]
fn default_python() -> &'static str {
    "python"
}

#[cfg(not(windows))]
fn default_python() -> &'static str {
    "python3"
}

fn tesseract_root() -> PathBuf {
    if let Some(root) = std::env::var_os("IXI_TESSERACT_ROOT") {
        return PathBuf::from(root);
    }
    crate::data_dir::data_dir()
        .join("runtime")
        .join("tesseract")
}

fn next_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

/// Записать BGRA как 32-битный BMP (снизу вверх, как требует Tesseract).
fn write_bmp(path: &Path, pixels: &[u8], width: u32, height: u32) -> Result<()> {
    let file_size = 54 + pixels.len() as u32;
    let mut file = std::fs::File::create(path)
        .map_err(|error| PlatformError::failed(format!("BMP для OCR: {error}")))?;
    let mut header = Vec::with_capacity(54);
    header.extend_from_slice(b"BM");
    header.extend_from_slice(&file_size.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&54u32.to_le_bytes());
    header.extend_from_slice(&40u32.to_le_bytes());
    header.extend_from_slice(&(width as i32).to_le_bytes());
    header.extend_from_slice(&(height as i32).to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&(pixels.len() as u32).to_le_bytes());
    header.extend_from_slice(&2835i32.to_le_bytes());
    header.extend_from_slice(&2835i32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    file.write_all(&header)
        .map_err(|error| PlatformError::failed(format!("BMP-заголовок: {error}")))?;
    // BMP снизу вверх: переворачиваем строки.
    let row = width as usize * 4;
    for line in (0..height as usize).rev() {
        file.write_all(&pixels[line * row..(line + 1) * row])
            .map_err(|error| PlatformError::failed(format!("BMP-строки: {error}")))?;
    }
    Ok(())
}

/// Разобрать TSV Tesseract: `level page block par line word left top width height conf text`.
fn parse_tsv(tsv: &str) -> Vec<OcrWord> {
    let mut words = Vec::new();
    for line in tsv.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 12 || fields[0] != "5" {
            continue;
        }
        let text = fields[11].trim();
        if text.is_empty() {
            continue;
        }
        let confidence: f32 = fields[10].parse().unwrap_or(0.0);
        if confidence < 0.0 {
            continue;
        }
        let x = fields[6].parse().unwrap_or(0.0);
        let y = fields[7].parse().unwrap_or(0.0);
        let width = fields[8].parse().unwrap_or(0.0);
        let height = fields[9].parse().unwrap_or(0.0);
        words.push(OcrWord {
            text: text.to_string(),
            x,
            y,
            width,
            height,
            // Tesseract отдаёт уверенность в процентах (0…100).
            confidence_percent: confidence.clamp(0.0, 100.0),
        });
    }
    words
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::expect_used, clippy::unwrap_used))]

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

    fn fixture_path() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("ocr_hello.bmp")
    }

    /// Фикстура — 24-битный BMP снизу вверх; воркер ждёт BGRA сверху вниз.
    fn fixture_bgra() -> Option<(Vec<u8>, u32, u32)> {
        let bytes = std::fs::read(fixture_path()).ok()?;
        if bytes.len() < 54 || &bytes[0..2] != b"BM" {
            return None;
        }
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
                let b = *bytes.get(source + x * 3)?;
                let g = *bytes.get(source + x * 3 + 1)?;
                let r = *bytes.get(source + x * 3 + 2)?;
                pixels[target + x * 4] = b;
                pixels[target + x * 4 + 1] = g;
                pixels[target + x * 4 + 2] = r;
                pixels[target + x * 4 + 3] = 255;
            }
        }
        Some((pixels, width, height))
    }

    #[test]
    fn language_names_have_one_mapping_for_both_paths() {
        bounded("языки OCR", Duration::from_secs(1), || {
            assert_eq!(tessdata_language(None).unwrap(), "rus+eng");
            assert_eq!(tessdata_language(Some("ru")).unwrap(), "rus");
            assert_eq!(tessdata_language(Some("ru-RU")).unwrap(), "rus");
            assert_eq!(tessdata_language(Some("en-US")).unwrap(), "eng");
            assert_eq!(tessdata_language(Some("rus+eng")).unwrap(), "rus+eng");
            assert!(tessdata_language(Some("de")).is_err());
        });
    }

    #[test]
    fn tesseract_reads_russian_and_english() {
        bounded("Tesseract", Duration::from_secs(40), || {
            let service = match TesseractOcrService::discover() {
                Ok(service) => service,
                Err(error) => {
                    assert!(error.is_unavailable(), "{error:?}");
                    return;
                }
            };
            let languages = service.languages().expect("языки");
            assert!(languages.iter().any(|tag| tag == "ru"));
            let russian = service
                .recognize_file(&fixture_path(), "rus")
                .expect("русский OCR");
            println!("tesseract rus: {:?}", russian.text);
            assert!(
                russian
                    .text
                    .to_uppercase()
                    .replace('Ё', "Е")
                    .contains("ПРИВЕТ"),
                "русский текст: {:?}",
                russian.text
            );
            assert!(russian.words.len() >= 2);
            let english = service
                .recognize_file(&fixture_path(), "rus+eng")
                .expect("смешанный OCR");
            println!("tesseract rus+eng: {:?}", english.text);
            assert!(
                english.text.to_uppercase().contains("HELLO"),
                "английский текст: {:?}",
                english.text
            );
        });
    }

    #[test]
    fn invalid_language_and_buffer_are_rejected() {
        bounded("ошибки OCR", Duration::from_secs(5), || {
            let service = match TesseractOcrService::discover() {
                Ok(service) => service,
                Err(_) => return,
            };
            let pixels = vec![255u8; 100 * 100 * 4];
            assert!(service.recognize(&pixels, 100, 100, Some("de")).is_err());
            assert!(service.recognize(&[0u8; 8], 100, 100, Some("ru")).is_err());
        });
    }

    #[test]
    fn resident_worker_recognizes_a_frame_without_temp_files() {
        bounded("OCR-воркер", Duration::from_secs(60), || {
            let Some((pixels, width, height)) = fixture_bgra() else {
                eprintln!("DEBUG: fixture не разобрана");
                return;
            };
            eprintln!("DEBUG: кадр {width}x{height}, {} байт", pixels.len());
            // Язык — английский: он есть в любой установке Tesseract, а русская
            // модель здесь не обязательна (её проверяет тест выше).
            let executable = PathBuf::from(r"C:\Program Files\Tesseract-OCR\tesseract.exe");
            let tessdata = PathBuf::from(r"C:\Program Files\Tesseract-OCR\tessdata");
            if !executable.is_file() || !tessdata.join("eng.traineddata").is_file() {
                eprintln!(
                    "DEBUG: exe={} ({}) tessdata={} ({})",
                    executable.display(),
                    executable.is_file(),
                    tessdata.display(),
                    tessdata.join("eng.traineddata").is_file()
                );
                return;
            }
            let service = TesseractOcrService {
                executable,
                tessdata,
                worker: Arc::default(),
            };
            let tsv = match service.worker_request(&pixels, width, height, "eng") {
                Ok(tsv) => tsv,
                Err(error) if error.is_unavailable() => {
                    // Нет Python или libtesseract — честное «недоступно».
                    println!("воркер недоступен: {error}");
                    return;
                }
                Err(error) => panic!("воркер: {error:?}"),
            };
            let text = ocr_text(&tsv, "eng");
            assert!(
                text.text.to_uppercase().contains("HELLO"),
                "текст из воркера: {:?}",
                text.text
            );
            // Повторный кадр берётся из кэша воркера: тот же TSV.
            let again = service
                .worker_request(&pixels, width, height, "eng")
                .expect("повторный кадр");
            assert_eq!(again, tsv);
            // Путь через `recognize` тоже работает и даёт тот же текст.
            let full = service
                .recognize(&pixels, width, height, Some("en"))
                .expect("распознавание");
            assert_eq!(full.language, "eng");
            assert!(
                full.text.to_uppercase().contains("HELLO"),
                "{:?}",
                full.text
            );
        });
    }
}
