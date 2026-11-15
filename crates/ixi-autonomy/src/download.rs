//! Скачивание файла по прямому адресу.
//!
//! Зачем отдельно от браузера: браузер умеет нажать кнопку, но не умеет
//! сказать, куда лёг файл, сколько он весит и не оборвался ли на середине.
//! «Скачай установщик» — это файл, а не страница: адрес известен, ответ
//! проверяем по размеру, имя — из `Content-Disposition` или из адреса.
//!
//! Куда: только в папку загрузок пользователя (или `IXI_DOWNLOADS_DIR`).
//! Произвольный путь не принимается: иначе «скачай» становится способом
//! записать файл куда угодно. Имя санируется, частичный файл удаляется.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Верхняя граница одного файла: больше двух гигабайт не тянем.
pub const MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Сколько ждём соединения и чтения одного куска.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Размер куска при копировании.
const CHUNK: usize = 64 * 1024;

/// Предел длины имени файла.
const MAX_NAME_CHARS: usize = 150;

/// Чем кончилось скачивание.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFile {
    /// Куда лёг файл.
    pub path: PathBuf,
    /// Сколько байт записано.
    pub bytes: u64,
    /// Тип содержимого из ответа (может быть пустым).
    pub content_type: String,
}

/// Отказ скачивания.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadError {
    /// Пользователь отменил.
    Cancelled,
    /// Всё остальное: сеть, ответ сайта, диск.
    Failed(String),
}

impl DownloadError {
    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

/// Папка загрузок пользователя.
///
/// `IXI_DOWNLOADS_DIR` — явное переопределение: если он задан, но каталога
/// нет, честно возвращаем `None`, а не скатываемся молча в чужую папку.
pub fn downloads_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("IXI_DOWNLOADS_DIR") {
        let path = PathBuf::from(dir);
        return path.is_dir().then_some(path);
    }
    let profile = std::env::var_os("USERPROFILE")?;
    let path = PathBuf::from(profile).join("Downloads");
    path.is_dir().then_some(path)
}

/// Скачать `url` в каталог `dir`.
///
/// `cancel` опрашивается между кусками: отмена удаляет недописанный файл,
/// а не оставляет его на диске.
///
/// Запрос идёт через прокси системы, если он задан: клиент VPN в режиме
/// «системный прокси» (Happ и подобные) прописывает свой адрес в настройки
/// Windows, и файл с заблокированного сайта без этого не скачается. Локальные
/// адреса — исключение: `127.0.0.1` и `localhost` не нуждаются в туннеле.
///
/// # Errors
/// Адрес не http(s), сайт ответил ошибкой, сеть недоступна, файл больше
/// предела, запись не удалась или скачивание отменено.
pub fn fetch(
    url: &str,
    dir: &Path,
    limit: u64,
    cancel: &dyn Fn() -> bool,
) -> Result<SavedFile, DownloadError> {
    let proxy = ixi_platform::system_proxy().filter(|_| !is_loopback_url(url));
    fetch_via(url, dir, limit, cancel, proxy.as_deref())
}

/// Скачать с явно заданным прокси (`None` — напрямую).
///
/// Отдельная функция нужна тестам: проверка «прокси действительно
/// используется» не должна зависеть от настроек машины.
pub fn fetch_via(
    url: &str,
    dir: &Path,
    limit: u64,
    cancel: &dyn Fn() -> bool,
    proxy: Option<&str>,
) -> Result<SavedFile, DownloadError> {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(DownloadError::failed(
            "скачивание работает только по http(s)-адресу",
        ));
    }
    if cancel() {
        return Err(DownloadError::Cancelled);
    }
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(READ_TIMEOUT);
    if let Some(proxy) = proxy {
        let parsed = ureq::Proxy::new(proxy)
            .map_err(|error| DownloadError::failed(format!("прокси {proxy}: {error}")))?;
        builder = builder.proxy(parsed);
    }
    let agent = builder.build();
    let response = agent.get(url).call().map_err(|error| match error {
        ureq::Error::Status(code, response) => {
            DownloadError::failed(format!("сайт ответил {code}: {}", response.status_text()))
        }
        ureq::Error::Transport(error) => match proxy {
            Some(proxy) => DownloadError::failed(format!(
                "сеть недоступна через прокси {proxy}: {error} — проверь, что VPN-клиент подключён"
            )),
            None => DownloadError::failed(format!("сеть недоступна: {error}")),
        },
    })?;
    let content_type = response.header("content-type").unwrap_or("").to_string();
    let announced = response
        .header("content-length")
        .and_then(|value| value.trim().parse::<u64>().ok());
    if let Some(size) = announced {
        if size > limit {
            return Err(DownloadError::failed(format!(
                "файл слишком большой: {size} байт (предел {limit})"
            )));
        }
    }
    let name = response
        .header("content-disposition")
        .and_then(name_from_disposition)
        .or_else(|| name_from_url(url))
        .unwrap_or_else(|| "download.bin".to_string());
    let name = clean_name(&name)
        .ok_or_else(|| DownloadError::failed("имя файла пустое или недопустимое"))?;
    let target = unique_path(dir, &name);
    let partial = partial_path(&target);
    let mut file = std::fs::File::create(&partial).map_err(|error| {
        DownloadError::failed(format!("не удалось создать {}: {error}", partial.display()))
    })?;
    let mut reader = response.into_reader();
    let mut buffer = vec![0_u8; CHUNK];
    let mut written: u64 = 0;
    loop {
        if cancel() {
            drop(file);
            let _ = std::fs::remove_file(&partial);
            return Err(DownloadError::Cancelled);
        }
        let read = match reader.read(&mut buffer) {
            Ok(read) => read,
            Err(error) => {
                drop(file);
                let _ = std::fs::remove_file(&partial);
                return Err(DownloadError::failed(format!(
                    "обрыв при скачивании: {error}"
                )));
            }
        };
        if read == 0 {
            break;
        }
        written += read as u64;
        if written > limit {
            drop(file);
            let _ = std::fs::remove_file(&partial);
            return Err(DownloadError::failed(format!(
                "файл больше предела {limit} байт"
            )));
        }
        if let Err(error) = file.write_all(&buffer[..read]) {
            drop(file);
            let _ = std::fs::remove_file(&partial);
            return Err(DownloadError::failed(format!("запись файла: {error}")));
        }
    }
    file.flush()
        .map_err(|error| DownloadError::failed(format!("запись файла: {error}")))?;
    drop(file);
    if let Err(error) = std::fs::rename(&partial, &target) {
        let _ = std::fs::remove_file(&partial);
        return Err(DownloadError::failed(format!(
            "не удалось сохранить {}: {error}",
            target.display()
        )));
    }
    Ok(SavedFile {
        path: target,
        bytes: written,
        content_type,
    })
}

/// Ведёт ли адрес на эту же машину.
fn is_loopback_url(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    // `[::1]:8080` — адрес в скобках, двоеточие порта снаружи скобок.
    let host = match host.rfind(':') {
        Some(index) if !host[index..].contains(']') => &host[..index],
        _ => host,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false)
}

/// Имя файла из `Content-Disposition`.
///
/// Поддержаны обе формы: `filename="..."` и `filename*=UTF-8''...`.
/// Кавычки и путь отбрасываются — важно только имя.
fn name_from_disposition(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let index = lower
        .find("filename*=")
        .or_else(|| lower.find("filename="))?;
    let raw = &value[index..];
    let (_, rest) = raw.split_once('=')?;
    let rest = rest.trim();
    if lower[index..].starts_with("filename*=") {
        // RFC 5987: charset'lang'percent-encoded
        let mut parts = rest.splitn(3, '\'');
        let _charset = parts.next()?;
        let _lang = parts.next()?;
        let encoded = parts.next()?.trim().trim_matches('"');
        return Some(percent_decode(encoded));
    }
    let name = rest.trim().trim_matches('"');
    let name = name.split(';').next().unwrap_or(name).trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Имя файла из адреса: последний сегмент пути.
fn name_from_url(url: &str) -> Option<String> {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    // Хост — не имя файла: `https://example.com/` не даёт `example.com`.
    let path = without_query.split_once("://").map(|(_, rest)| rest)?;
    let path = path.split_once('/').map(|(_, tail)| tail)?;
    let last = path.trim_end_matches('/').rsplit('/').next()?;
    if last.is_empty() || !last.contains('.') {
        return None;
    }
    Some(percent_decode(last))
}

/// Процентное декодирование `%XX`; битые последовательности остаются как есть.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Безопасное имя файла: только имя, без каталогов и управляющих символов.
fn clean_name(name: &str) -> Option<String> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let cleaned: String = base
        .chars()
        .map(|symbol| {
            if symbol.is_control() || matches!(symbol, '<' | '>' | ':' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                symbol
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    let mut text: String = trimmed.chars().take(MAX_NAME_CHARS).collect();
    if text.ends_with('.') {
        text.pop();
    }
    if text.is_empty() {
        return None;
    }
    // Зарезервированные имена Windows: `CON.txt` — не файл, а устройство.
    let stem = text
        .split('.')
        .next()
        .unwrap_or(&text)
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem[3..].chars().all(|symbol| symbol.is_ascii_digit()));
    if reserved {
        text.insert(0, '_');
    }
    Some(text)
}

/// Недописанный файл рядом с целевым: `setup.exe.part`.
///
/// Отдельное имя нужно, чтобы оборванное скачивание не выглядело готовым
/// файлом с правильным именем.
fn partial_path(target: &Path) -> PathBuf {
    let mut name = target
        .file_name()
        .map(|value| value.to_os_string())
        .unwrap_or_default();
    name.push(".part");
    match target.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

/// Свободное имя в каталоге: `file (1).ext`, `file (2).ext` и так далее.
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(name);
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or(name);
    let extension = path.extension().and_then(|value| value.to_str());
    for index in 1..=100 {
        let file_name = match extension {
            Some(extension) => format!("{stem} ({index}).{extension}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = dir.join(file_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}.bin", ixi_memory::now_millis()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    /// Одноразовый HTTP-сервер: отдаёт заданный ответ и закрывается.
    fn serve(status: &'static str, headers: Vec<(&'static str, String)>, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                }
                let mut stream = stream;
                let mut response = format!("HTTP/1.1 {status}\r\n");
                for (name, value) in headers {
                    response.push_str(&format!("{name}: {value}\r\n"));
                }
                response.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
            }
        });
        format!("http://{address}/file")
    }

    #[test]
    fn download_writes_file_and_reports_size() {
        let body = b"hello download".to_vec();
        let url = serve(
            "200 OK",
            vec![("Content-Type", "application/octet-stream".to_string())],
            body.clone(),
        );
        let dir = tempfile::tempdir().unwrap();
        let saved = fetch_via(&url, dir.path(), MAX_BYTES, &|| false, None).unwrap();
        assert_eq!(std::fs::read(&saved.path).unwrap(), body);
        assert_eq!(saved.bytes, body.len() as u64);
        assert_eq!(saved.content_type, "application/octet-stream");
    }

    /// Прокси действительно используется: адрес сайта не существует, а файл
    /// приходит — значит запрос ушёл посреднику, как при включённом VPN в
    /// режиме системного прокси.
    #[test]
    fn proxy_is_used_for_the_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                }
                let mut stream = stream;
                let body = b"via-proxy";
                let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let proxy = format!("http://{address}");
        let saved = fetch_via(
            "http://site.invalid/file.bin",
            dir.path(),
            MAX_BYTES,
            &|| false,
            Some(&proxy),
        )
        .unwrap();
        assert_eq!(std::fs::read(&saved.path).unwrap(), b"via-proxy");
    }

    #[test]
    fn content_disposition_names_the_file() {
        let url = serve(
            "200 OK",
            vec![(
                "Content-Disposition",
                "attachment; filename=\"setup-ixi.exe\"".to_string(),
            )],
            b"x".to_vec(),
        );
        let dir = tempfile::tempdir().unwrap();
        let saved = fetch_via(&url, dir.path(), MAX_BYTES, &|| false, None).unwrap();
        assert_eq!(
            saved.path.file_name().unwrap().to_str().unwrap(),
            "setup-ixi.exe"
        );
    }

    #[test]
    fn oversize_file_is_refused_and_leaves_nothing() {
        let url = serve("200 OK", vec![], vec![0_u8; 1024]);
        let dir = tempfile::tempdir().unwrap();
        let error = fetch_via(&url, dir.path(), 16, &|| false, None).unwrap_err();
        assert!(matches!(error, DownloadError::Failed(_)));
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            0,
            "недописанный файл остался на диске"
        );
    }

    #[test]
    fn cancellation_removes_partial_file() {
        let url = serve("200 OK", vec![], vec![0_u8; 1024]);
        let dir = tempfile::tempdir().unwrap();
        let error = fetch_via(&url, dir.path(), MAX_BYTES, &|| true, None).unwrap_err();
        assert_eq!(error, DownloadError::Cancelled);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn http_error_is_reported_not_saved() {
        let url = serve("404 Not Found", vec![], b"nope".to_vec());
        let dir = tempfile::tempdir().unwrap();
        let error = fetch_via(&url, dir.path(), MAX_BYTES, &|| false, None).unwrap_err();
        match error {
            DownloadError::Failed(text) => assert!(text.contains("404"), "{text}"),
            DownloadError::Cancelled => panic!("ожидался отказ, а не отмена"),
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn non_http_scheme_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error =
            fetch_via("file:///etc/passwd", dir.path(), MAX_BYTES, &|| false, None).unwrap_err();
        assert!(matches!(error, DownloadError::Failed(_)));
    }

    /// Локальный адрес не идёт через прокси: это сама машина.
    #[test]
    fn loopback_targets_bypass_the_proxy() {
        assert!(is_loopback_url("http://127.0.0.1:8080/file"));
        assert!(is_loopback_url("https://localhost/file"));
        assert!(is_loopback_url("http://[::1]:9000/x"));
        assert!(!is_loopback_url("https://example.com/127.0.0.1"));
        assert!(!is_loopback_url("http://10.0.0.5/file"));
    }

    #[test]
    fn traversal_in_the_name_stays_inside_the_folder() {
        assert_eq!(clean_name("../../etc/passwd").unwrap(), "passwd");
        assert_eq!(clean_name("C:\\Windows\\evil.exe").unwrap(), "evil.exe");
        assert_eq!(clean_name("a<b>.exe").unwrap(), "a_b_.exe");
        assert_eq!(clean_name("CON.txt").unwrap(), "_CON.txt");
        assert!(clean_name("   ").is_none());
        assert!(clean_name("..").is_none());
    }

    #[test]
    fn repeated_names_get_a_counter() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.bin"), b"x").unwrap();
        let target = unique_path(dir.path(), "a.bin");
        assert_eq!(target.file_name().unwrap().to_str().unwrap(), "a (1).bin");
        std::fs::write(&target, b"y").unwrap();
        let third = unique_path(dir.path(), "a.bin");
        assert_eq!(third.file_name().unwrap().to_str().unwrap(), "a (2).bin");
    }

    #[test]
    fn disposition_variants_are_understood() {
        assert_eq!(
            name_from_disposition("attachment; filename=report.pdf"),
            Some("report.pdf".to_string())
        );
        assert_eq!(
            name_from_disposition(
                "attachment; filename*=UTF-8''%D0%BE%D1%82%D1%87%D1%91%D1%82.pdf"
            ),
            Some("отчёт.pdf".to_string())
        );
        assert_eq!(name_from_disposition("inline"), None);
    }

    #[test]
    fn url_gives_a_name_only_for_real_files() {
        assert_eq!(
            name_from_url("https://example.com/files/setup.exe?token=1"),
            Some("setup.exe".to_string())
        );
        assert_eq!(name_from_url("https://example.com/"), None);
        assert_eq!(name_from_url("https://example.com/page"), None);
    }
}
