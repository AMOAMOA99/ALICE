//! Локальный Tesseract CLI как движок OCR (Шаг 12.6.1.2).
//!
//! Tesseract — Apache-2.0, работает офлайн, без облака. Он используется как
//! основной OCR, потому что встроенный `Windows.Media.Ocr` на проверке
//! русского текста выдавал «QQQ»/пропуски; WinRT остаётся резервом.
//!
//! Бинарник и языковые модели — внешние зависимости (как Vosk): по умолчанию
//! `%LOCALAPPDATA%\ALICE\runtime\tesseract` или `C:\Program Files\Tesseract-OCR`.
//! Если их нет — `Unavailable`, а не пустой текст.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
use crate::traits::{OcrService, OcrText, OcrWord};

/// Верхняя граница распознавания.
const OCR_TIMEOUT: Duration = Duration::from_secs(30);

/// Tesseract CLI.
#[derive(Clone, Debug)]
pub struct TesseractOcrService {
    executable: PathBuf,
    tessdata: PathBuf,
}

impl TesseractOcrService {
    /// Найти Tesseract и русскую модель.
    pub fn discover() -> Result<Self> {
        let executable = std::env::var_os("ALICE_TESSERACT")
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
                    "tesseract.exe не найден (задайте ALICE_TESSERACT)",
                )
            })?;
        let tessdata = std::env::var_os("ALICE_TESSDATA")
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
        }
    }

    /// Распознать BMP-файл напрямую (для тестов и диагностики).
    pub fn recognize_file(&self, path: &Path, language: &str) -> Result<OcrText> {
        let output_base =
            std::env::temp_dir().join(format!("alice-ocr-{}-{}", std::process::id(), next_id()));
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
        let words = parse_tsv(&tsv);
        let text = words
            .iter()
            .map(|word| word.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let _ = std::fs::remove_file(&tsv_path);
        Ok(OcrText {
            text,
            words,
            language: language.to_string(),
            angle: None,
        })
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
        let language = match language {
            Some("ru") | Some("ru-RU") => "rus",
            Some("en") | Some("en-US") => "eng",
            Some("rus+eng") => "rus+eng",
            Some(other) => {
                return Err(PlatformError::invalid(format!(
                    "язык OCR не поддержан: {other} (ожидается ru/en-US)"
                )))
            }
            None => "rus+eng",
        };
        let path = std::env::temp_dir().join(format!(
            "alice-ocr-{}-{}.bmp",
            std::process::id(),
            next_id()
        ));
        write_bmp(&path, pixels, width, height)?;
        let result = self.recognize_file(&path, language);
        let _ = std::fs::remove_file(&path);
        result.map(|mut text| {
            text.language = language.to_string();
            text
        })
    }
}

fn tesseract_root() -> PathBuf {
    if let Some(root) = std::env::var_os("ALICE_TESSERACT_ROOT") {
        return PathBuf::from(root);
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ALICE").join("runtime").join("tesseract")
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
}
