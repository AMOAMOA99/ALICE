//! Открытие ссылок системным обработчиком (Windows, Linux, macOS).
//!
//! Единственное место, где различается способ передать адрес браузеру по
//! умолчанию. Верхние слои вызывают [`open_url`] и не знают, какая ОС под
//! ними (ADR-0023). Оболочка не участвует: аргумент уходит программе как
//! есть, поэтому `%VAR%`, `$VAR` и метасимволы в адресе не раскрываются.

use std::process::{Command, Stdio};

use crate::error::{PlatformError, Result};
use crate::process::hide_console;

/// Верхняя граница длины адреса.
const MAX_URL_LEN: usize = 4096;

/// Передать адрес `http`/`https` обработчику по умолчанию.
///
/// Возвращает `Ok`, когда обработчик **запущен**. Загрузилась ли страница,
/// отсюда не видно, и вызывающий не вправе докладывать об этом как о факте.
///
/// # Errors
///
/// - [`PlatformError::InvalidArgument`] — не `http(s)`, пустой, слишком
///   длинный адрес или управляющие символы;
/// - [`PlatformError::Unavailable`] — на этой системе нет обработчика
///   (например, нет `xdg-open`);
/// - [`PlatformError::Failed`] — запуск не удался.
pub fn open_url(url: &str) -> Result<()> {
    validate_url(url)?;
    let mut command = opener_command(url)?;
    hide_console(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            // Обработчик живёт своей жизнью; отдельный поток снимает зомби,
            // не блокируя вызывающего.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(
            PlatformError::unavailable("открытие ссылок", "не найден обработчик ссылок"),
        ),
        Err(error) => Err(PlatformError::failed(format!("открытие ссылки: {error}"))),
    }
}

/// Проверка адреса до запуска любой программы.
fn validate_url(url: &str) -> Result<()> {
    if url.is_empty() || url.len() > MAX_URL_LEN {
        return Err(PlatformError::invalid("адрес пуст или слишком длинный"));
    }
    if url.chars().any(char::is_control) {
        return Err(PlatformError::invalid("в адресе есть управляющие символы"));
    }
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(PlatformError::invalid("разрешены только http и https"));
    }
    Ok(())
}

/// Команда обработчика для текущей системы.
#[cfg(windows)]
fn opener_command(url: &str) -> Result<Command> {
    // `rundll32 url.dll,FileProtocolHandler`, а не `cmd /C start`: cmd
    // раскрывает `%VAR%` внутри аргумента, а `explorer.exe <url>` при
    // нераспознанном аргументе молча открывает папку «Документы».
    let mut command = Command::new("rundll32");
    command.args(["url.dll,FileProtocolHandler", url]);
    Ok(command)
}

/// Команда обработчика для текущей системы.
#[cfg(target_os = "macos")]
fn opener_command(url: &str) -> Result<Command> {
    let mut command = Command::new("open");
    command.arg(url);
    Ok(command)
}

/// Команда обработчика для текущей системы.
#[cfg(all(unix, not(target_os = "macos")))]
fn opener_command(url: &str) -> Result<Command> {
    // `xdg-open` есть в любом рабочем окружении freedesktop (в том числе на
    // Wayland-компоновщиках вроде niri) и сам выбирает браузер по умолчанию.
    // `--` отделяет адрес от опций: адрес, начинающийся с `-`, не станет
    // флагом (валидация выше такие и так не пропускает).
    let mut command = Command::new("xdg-open");
    command.arg("--").arg(url);
    Ok(command)
}

/// Команда обработчика для текущей системы.
#[cfg(not(any(windows, unix)))]
fn opener_command(_url: &str) -> Result<Command> {
    Err(PlatformError::unavailable(
        "открытие ссылок",
        "система не поддерживается",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_http_schemes_before_spawning() {
        for url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ftp://example.com",
            "example.com",
            "",
            "-o evil",
        ] {
            assert!(
                matches!(open_url(url), Err(PlatformError::InvalidArgument(_))),
                "должен быть отклонён: {url:?}"
            );
        }
    }

    #[test]
    fn rejects_control_characters_and_huge_urls() {
        assert!(validate_url("https://example.com/\nrm -rf").is_err());
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN));
        assert!(validate_url(&long).is_err());
    }

    #[test]
    fn accepts_ordinary_urls() {
        for url in [
            "https://example.com",
            "HTTP://EXAMPLE.COM/a?b=c&d=e",
            "https://ru.wikipedia.org/wiki/%D0%9C",
        ] {
            assert!(validate_url(url).is_ok(), "{url}");
        }
    }
}
