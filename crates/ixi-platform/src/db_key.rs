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
    match load(&path) {
        Ok(key) => Ok(key),
        Err(PlatformError::NotFound(_)) => create(&path),
        Err(error) => Err(error),
    }
}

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
    }
    let key = random_key()?;
    let wrapped = protect(key.as_bytes(), path)?;

    // `create_new` — единственный способ не перезаписать чужой ключ: если
    // файл появился между проверкой и записью, побеждает тот, кто успел
    // первым, а второй читает его ключ.
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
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

#[cfg(not(windows))]
fn protect(_data: &[u8], _path: &Path) -> Result<Vec<u8>, PlatformError> {
    Err(PlatformError::unsupported(
        "DPAPI: ключ базы защищается учётной записью Windows",
    ))
}

#[cfg(not(windows))]
fn unprotect(_data: &[u8], _path: &Path) -> Result<Vec<u8>, PlatformError> {
    Err(PlatformError::unsupported(
        "DPAPI: ключ базы защищается учётной записью Windows",
    ))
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
