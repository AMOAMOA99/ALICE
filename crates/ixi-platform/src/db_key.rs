//! Ключ базы памяти: случайный AES-ключ, обёрнутый Windows DPAPI.
//!
//! Зачем отдельный модуль: ключ — не пароль пользователя и не настройка. Он
//! создаётся один раз при первом запуске, лежит рядом с базой и защищён
//! учётной записью Windows (`CryptProtectData`). В памяти процесса ключ живёт
//! открытым — иначе SQLCipher не сможет читать страницы, — а на диске только
//! DPAPI-блоб: без входа в ту же учётную запись он бесполезен.
//!
//! Границы честные: DPAPI защищает «от чужого», а не «от себя». Пользователь,
//! вошедший в систему, может расшифровать ключ; это свойство DPAPI, а не
//! недоделка. Копия базы, унесённая на другую машину, без ключа не читается.
//!
//! На Linux ключ кладётся в системную связку ключей (Secret Service через
//! `secret-tool`: GNOME Keyring, KeePassXC, KWallet), а в файле остаётся
//! только метка и случайный идентификатор. Если связки ключей нет, ключ
//! хранится в файле с правами `0600`: это защищает от других пользователей
//! и от копии одной лишь базы, но **не** от процесса того же пользователя.
//! Какой вариант действует, сообщает [`protection`].
//!
//! Ключ не печатается в журнал и не попадает в `Debug`: [`DbKey`] показывает
//! только факт своего существования. Это важно — строка лога переживёт процесс.

// Единственный `unsafe` здесь — вызовы DPAPI. Держим их в этом файле по той же
// причине, что и Win32-обёртки в `windows/win32.rs`: FFI должен быть виден
// целиком, а не растворяться по крейту (ADR-0008).
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};

use crate::error::PlatformError;

/// Каталог ключей внутри каталога данных.
pub const KEY_DIR: &str = "secure";

/// Имя файла ключа.
pub const KEY_FILE: &str = "db.key";

/// Длина ключа: AES-256.
pub const KEY_LEN: usize = 32;

/// Ключ базы памяти.
///
/// Сравнение и копирование намеренно не выводят байты: `Debug` скрывает
/// значение, а `Drop` затирает память. Полный запрет копирования сделал бы
/// неудобным хранение в `MemoryDb`, поэтому копия разрешена, но значение
/// доступно только явным [`DbKey::as_bytes`].
#[derive(Clone)]
pub struct DbKey([u8; KEY_LEN]);

impl DbKey {
    /// Собрать ключ из байтов ровно длины [`KEY_LEN`].
    ///
    /// # Errors
    /// Неверная длина — ошибка, а не «дополним нулями»: короткий ключ
    /// выглядел бы рабочим и молча ослаблял шифрование.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, PlatformError> {
        if bytes.len() != KEY_LEN {
            return Err(PlatformError::invalid(format!(
                "ключ базы должен быть {KEY_LEN} байт, получено {}",
                bytes.len()
            )));
        }
        let mut key = [0u8; KEY_LEN];
        key.copy_from_slice(bytes);
        Ok(Self(key))
    }

    /// Байты ключа для SQLCipher.
    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl std::fmt::Debug for DbKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DbKey(<скрыт>)")
    }
}

impl Drop for DbKey {
    fn drop(&mut self) {
        self.0.fill(0);
    }
}

/// Путь к файлу ключа для каталога данных.
pub fn key_path(data_dir: &Path) -> PathBuf {
    data_dir.join(KEY_DIR).join(KEY_FILE)
}

/// Загрузить ключ или создать его при первом запуске.
///
/// Файл создаётся атомарно и только один раз: два процесса, стартовавшие
/// одновременно, не должны получить два разных ключа к одной базе. Если файл
/// уже создан другим процессом, читается он, а не перезаписывается.
///
/// # Errors
/// Ошибки файловой системы; DPAPI недоступен или отказал; файл повреждён.
pub fn load_or_create(data_dir: &Path) -> Result<DbKey, PlatformError> {
    let path = key_path(data_dir);
    // База открывается много раз за сеанс; без кэша каждое открытие на Linux
    // запускало бы `secret-tool`. Ключ и так живёт в памяти процесса открытым.
    if let Some(key) = cache().get(&path) {
        return Ok(key.clone());
    }
    let key = load_or_create_uncached(&path)?;
    cache().insert(path, key.clone());
    Ok(key)
}

/// Кэш ключей процесса: путь к файлу ключа -> ключ.
fn cache() -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, DbKey>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, DbKey>>> =
        std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn load_or_create_uncached(path: &Path) -> Result<DbKey, PlatformError> {
    let path = path.to_path_buf();
    match load(&path) {
        Ok(key) => Ok(key),
        Err(PlatformError::NotFound(_)) => {
            // Внутри процесса создание идёт по одному: иначе несколько
            // потоков успели бы положить в связку ключей лишние записи,
            // хотя файл ключа всё равно получится один.
            static CREATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = CREATE_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match load(&path) {
                Ok(key) => Ok(key),
                Err(PlatformError::NotFound(_)) => create(&path),
                Err(error) => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

/// Чем защищён ключ базы в этом каталоге данных.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyProtection {
    /// Windows DPAPI: ключ привязан к учётной записи.
    Dpapi,
    /// Связка ключей системы (Secret Service).
    SecretService,
    /// Файл с правами `0600`: без защиты от процессов того же пользователя.
    KeyFile,
    /// Ключа ещё нет или формат не распознан.
    Unknown,
}

/// Определить способ защиты по содержимому файла ключа.
pub fn protection(data_dir: &Path) -> KeyProtection {
    let Ok(blob) = std::fs::read(key_path(data_dir)) else {
        return KeyProtection::Unknown;
    };
    classify(&blob)
}

fn classify(blob: &[u8]) -> KeyProtection {
    if cfg!(windows) {
        return KeyProtection::Dpapi;
    }
    if blob.starts_with(MARK_SECRET_SERVICE) {
        KeyProtection::SecretService
    } else if blob.starts_with(MARK_KEY_FILE) {
        KeyProtection::KeyFile
    } else {
        KeyProtection::Unknown
    }
}

/// Метка блоба: ключ в связке ключей, в файле только идентификатор.
const MARK_SECRET_SERVICE: &[u8] = b"IXI-SS1\n";

/// Метка блоба: ключ в файле (запасной вариант без связки ключей).
const MARK_KEY_FILE: &[u8] = b"IXI-FK1\n";

/// Прочитать ключ из файла.
///
/// # Errors
/// Файла нет; блоб не читается DPAPI; расшифрованные байты неверной длины.
pub fn load(path: &Path) -> Result<DbKey, PlatformError> {
    let wrapped = std::fs::read(path).map_err(|error| crate::error::path_error(path, error))?;
    let raw = unprotect(&wrapped, path)?;
    DbKey::from_bytes(&raw)
}

/// Создать ключ и записать его DPAPI-обёртку.
///
/// # Errors
/// Ошибки файловой системы; DPAPI недоступен или отказал.
pub fn create(path: &Path) -> Result<DbKey, PlatformError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| crate::error::path_error(parent, error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))
                .map_err(|error| crate::error::path_error(parent, error))?;
        }
    }
    let key = random_key()?;
    let wrapped = protect(key.as_bytes(), path)?;

    // `create_new` — единственный способ не перезаписать чужой ключ: если
    // файл появился между проверкой и записью, побеждает тот, кто успел
    // первым, а второй читает его ключ.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Файл ключа читает только владелец: права выставляются при
        // создании, а не после, чтобы не было окна с широкими правами.
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(&wrapped)
                .map_err(|error| crate::error::path_error(path, error))?;
            file.sync_all()
                .map_err(|error| crate::error::path_error(path, error))?;
            Ok(key)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => load(path),
        Err(error) => Err(crate::error::path_error(path, error)),
    }
}

fn random_key() -> Result<DbKey, PlatformError> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; KEY_LEN];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        PlatformError::failed("системный генератор случайных чисел недоступен для ключа базы")
    })?;
    let key = DbKey(bytes);
    // Локальная копия не нужна: массив перемещён в `DbKey` и затрётся его `Drop`.
    Ok(key)
}

#[cfg(windows)]
fn protect(data: &[u8], _path: &Path) -> Result<Vec<u8>, PlatformError> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let description: Vec<u16> = "IXI: ключ базы памяти"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    // SAFETY: входной блоб указывает на живой срез `data`, выходной — на
    // локальную структуру; описание завершено нулём; DPAPI не покажет окно
    // (`CRYPTPROTECT_UI_FORBIDDEN`), поэтому вызов не блокирует интерфейс.
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR(description.as_ptr()),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|error| PlatformError::failed(format!("DPAPI не зашифровал ключ: {error}")))?;
    }

    // SAFETY: DPAPI вернул буфер и длину; буфер освобождается `LocalFree`
    // ровно один раз после копирования.
    let bytes = unsafe {
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let copy = slice.to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        copy
    };
    Ok(bytes)
}

#[cfg(windows)]
fn unprotect(data: &[u8], path: &Path) -> Result<Vec<u8>, PlatformError> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();

    // SAFETY: входной блоб указывает на живой срез `data`; описание не
    // запрашивается (`None`), выходной блоб — локальная структура. Буфер
    // выхода освобождается ниже.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|error| {
            PlatformError::failed(format!(
                "DPAPI не расшифровал ключ {}: {error}",
                path.display()
            ))
        })?;
    }

    // SAFETY: буфер выделен DPAPI; копируем и освобождаем один раз.
    let bytes = unsafe {
        let slice = std::slice::from_raw_parts(output.pbData, output.cbData as usize);
        let copy = slice.to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        copy
    };
    Ok(bytes)
}

#[cfg(unix)]
fn protect(data: &[u8], _path: &Path) -> Result<Vec<u8>, PlatformError> {
    let secret = hex_encode(data);
    // `IXI_DB_KEY_STORE=file` отключает связку ключей: для тестов и для
    // машин без Secret Service, где пробовать её незачем.
    let file_only = std::env::var_os("IXI_DB_KEY_STORE").is_some_and(|value| value == "file");
    if file_only {
        let mut blob = MARK_KEY_FILE.to_vec();
        blob.extend_from_slice(secret.as_bytes());
        return Ok(blob);
    }
    let id = random_id()?;
    let store_args = [
        "store",
        "--label=IXI: ключ базы памяти",
        "service",
        "ixi",
        "kind",
        "db-key",
        "id",
        id.as_str(),
    ];
    match run_secret_tool(&store_args, Some(secret.as_bytes())) {
        Ok(_) => {
            let mut blob = MARK_SECRET_SERVICE.to_vec();
            blob.extend_from_slice(id.as_bytes());
            Ok(blob)
        }
        Err(_) => {
            // Связки ключей нет (нет `secret-tool`, нет D-Bus, она
            // заблокирована): запасной вариант — файл с правами 0600.
            let mut blob = MARK_KEY_FILE.to_vec();
            blob.extend_from_slice(secret.as_bytes());
            Ok(blob)
        }
    }
}

#[cfg(unix)]
fn unprotect(data: &[u8], path: &Path) -> Result<Vec<u8>, PlatformError> {
    if let Some(rest) = data.strip_prefix(MARK_SECRET_SERVICE) {
        let id = std::str::from_utf8(rest)
            .map_err(|_| PlatformError::failed("повреждена метка ключа базы"))?
            .trim();
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(PlatformError::failed("повреждён идентификатор ключа базы"));
        }
        let lookup_args = ["lookup", "service", "ixi", "kind", "db-key", "id", id];
        let secret = run_secret_tool(&lookup_args, None).map_err(|error| {
            PlatformError::failed(format!(
                "связка ключей не отдала ключ базы {}: {error}",
                path.display()
            ))
        })?;
        return hex_decode(secret.trim());
    }
    if let Some(rest) = data.strip_prefix(MARK_KEY_FILE) {
        let text = std::str::from_utf8(rest)
            .map_err(|_| PlatformError::failed("повреждён файл ключа базы"))?;
        return hex_decode(text.trim());
    }
    Err(PlatformError::failed(format!(
        "файл ключа {} в неизвестном формате",
        path.display()
    )))
}

#[cfg(not(unix))]
#[cfg(not(windows))]
fn protect(_data: &[u8], _path: &Path) -> Result<Vec<u8>, PlatformError> {
    Err(PlatformError::unsupported(
        "защита ключа базы не реализована для этой системы",
    ))
}

#[cfg(not(unix))]
#[cfg(not(windows))]
fn unprotect(_data: &[u8], _path: &Path) -> Result<Vec<u8>, PlatformError> {
    Err(PlatformError::unsupported(
        "защита ключа базы не реализована для этой системы",
    ))
}

/// Случайный идентификатор записи в связке ключей (16 байт, hex).
#[cfg(unix)]
fn random_id() -> Result<String, PlatformError> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| PlatformError::failed("системный генератор случайных чисел недоступен"))?;
    Ok(hex_encode(&bytes))
}

/// Запустить `secret-tool` с верхней границей времени.
///
/// Секрет передаётся через стандартный ввод, а не аргументом: аргументы
/// видны всем процессам пользователя в `/proc`.
#[cfg(unix)]
fn run_secret_tool(args: &[&str], stdin: Option<&[u8]>) -> Result<String, PlatformError> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const LIMIT: Duration = Duration::from_secs(5);

    let mut command = Command::new("secret-tool");
    crate::env::apply(&mut command);
    command
        .args(args)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            PlatformError::unavailable("связка ключей", "не найден secret-tool")
        } else {
            PlatformError::failed(format!("secret-tool: {error}"))
        }
    })?;
    if let (Some(data), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(data)
            .map_err(|error| PlatformError::failed(format!("secret-tool: {error}")))?;
        // Закрытие ввода сообщает `secret-tool store`, что секрет закончился.
        drop(pipe);
    }
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut output = String::new();
                if let Some(mut out) = child.stdout.take() {
                    let _ = out.read_to_string(&mut output);
                }
                return if status.success() {
                    Ok(output)
                } else {
                    Err(PlatformError::failed(format!(
                        "secret-tool завершился: {status}"
                    )))
                };
            }
            Ok(None) if started.elapsed() >= LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(PlatformError::timeout(
                    "secret-tool не ответил (связка заблокирована?)",
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(error) => return Err(PlatformError::failed(format!("secret-tool: {error}"))),
        }
    }
}

#[cfg(unix)]
fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    out
}

#[cfg(unix)]
fn hex_decode(text: &str) -> Result<Vec<u8>, PlatformError> {
    fn nibble(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let raw = text.as_bytes();
    if raw.len() % 2 != 0 {
        return Err(PlatformError::failed("ключ базы повреждён: нечётная длина"));
    }
    raw.chunks(2)
        .map(|pair| match (nibble(pair[0]), nibble(pair[1])) {
            (Some(high), Some(low)) => Ok((high << 4) | low),
            _ => Err(PlatformError::failed("ключ базы повреждён: не hex")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;

    #[test]
    fn key_debug_does_not_reveal_bytes() {
        let key = DbKey::from_bytes(&[7u8; KEY_LEN]).unwrap();
        let shown = format!("{key:?}");
        assert!(shown.contains("скрыт"));
        assert!(!shown.contains('7'));
    }

    #[test]
    fn wrong_length_is_rejected() {
        assert!(DbKey::from_bytes(&[0u8; KEY_LEN - 1]).is_err());
        assert!(DbKey::from_bytes(&[0u8; KEY_LEN + 1]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn hex_round_trips_every_byte_value() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(hex_decode(&hex_encode(&all)).unwrap(), all);
        assert!(hex_decode("abc").is_err());
        assert!(hex_decode("zz").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn key_file_blob_unwraps_without_a_keyring() {
        let key = [9u8; KEY_LEN];
        let mut blob = MARK_KEY_FILE.to_vec();
        blob.extend_from_slice(hex_encode(&key).as_bytes());
        blob.push(b'\n');
        let raw = unprotect(&blob, Path::new("db.key")).unwrap();
        assert_eq!(DbKey::from_bytes(&raw).unwrap().as_bytes(), &key);
        assert_eq!(classify(&blob), KeyProtection::KeyFile);
    }

    #[cfg(unix)]
    #[test]
    fn foreign_or_damaged_blobs_are_rejected() {
        assert!(unprotect(b"unknown", Path::new("db.key")).is_err());
        let mut bad_id = MARK_SECRET_SERVICE.to_vec();
        bad_id.extend_from_slice(b"not hex!");
        assert!(unprotect(&bad_id, Path::new("db.key")).is_err());
        assert_eq!(classify(b"unknown"), KeyProtection::Unknown);
    }

    #[cfg(windows)]
    #[test]
    fn key_survives_a_round_trip_through_dpapi() {
        let dir = tempfile::tempdir().unwrap();
        let created = load_or_create(dir.path()).unwrap();
        let loaded = load_or_create(dir.path()).unwrap();
        assert_eq!(created.as_bytes(), loaded.as_bytes());
        assert!(key_path(dir.path()).is_file());
        // На диске — не сам ключ, а DPAPI-блоб другой длины и содержимого.
        let stored = std::fs::read(key_path(dir.path())).unwrap();
        assert_ne!(stored.as_slice(), created.as_bytes());
        assert!(!stored.is_empty());
    }
}
