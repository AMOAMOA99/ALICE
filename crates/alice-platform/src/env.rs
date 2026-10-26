//! Allowlist переменных окружения для дочерних процессов.
//!
//! Дочерний процесс наследует всё окружение ALICE, а там лежит то, что ему
//! знать не нужно: токен GitHub (`ALICE_GITHUB_TOKEN`), ключи провайдеров,
//! каталоги с личными данными. Модель и Python-воркеры к тому же обрабатывают
//! внешние данные (веб-страницы, документы, экран), поэтому наследование
//! превращает любую их уязвимость в утечку.
//!
//! Правило — allowlist, а не blocklist: дочерний процесс получает только
//! перечисленные ниже переменные. Новый секрет, добавленный в ALICE завтра,
//! не утечёт по забывчивости: его просто нет в списке. Всё, что нужно
//! конкретному процессу, передаётся явно на месте вызова.
//!
//! # Пример
//!
//! ```
//! use alice_platform::env;
//!
//! let mut command = std::process::Command::new("python");
//! env::apply(&mut command);
//! command.env("PYTHONIOENCODING", "utf-8");
//! ```

use std::ffi::{OsStr, OsString};
use std::process::Command;

/// Переменные, которые остаются у дочернего процесса.
///
/// Список короткий намеренно. Здесь только то, без чего не работает загрузчик
/// и типовой процесс: пути, системный каталог, временный каталог, локаль и
/// архитектура. Токены, ключи и пользовательские настройки сюда не входят.
pub const INHERITED: &[&str] = &[
    // Windows: минимальный набор для запуска процесса и загрузки DLL.
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "OS",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_ARCHITEW6432",
    "NUMBER_OF_PROCESSORS",
    "PROGRAMDATA",
    "PUBLIC",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "ALLUSERSPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERNAME",
    "USERDOMAIN",
    // Общие пути: без PATH не находятся DLL/CUDA, без TEMP не работают
    // временные файлы, без профиля — кеши библиотек.
    "PATH",
    "TEMP",
    "TMP",
    "TMPDIR",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    // Локаль и часовой пояс: влияют на вывод, но не являются секретом.
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "TZ",
    // Ускорение на GPU: llama-server и Python-воркеры читают это при старте.
    "CUDA_PATH",
    "CUDA_HOME",
    "CUDA_VISIBLE_DEVICES",
    "NVIDIA_VISIBLE_DEVICES",
    // Графическая сессия и шина сообщений: без них не работают xdotool,
    // wmctrl, pactl, systemctl и Discord-службы.
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    // Агент SSH: без сокета ключи из хранилища агента не доступны.
    // Сокет — это путь, а не сам ключ: секрет остаётся у агента.
    "SSH_AUTH_SOCK",
    // Домашние каталоги инструментов разработки: cargo и rustup без них
    // начинают качать заново и не видят установленные тулчейны.
    "CARGO_HOME",
    "RUSTUP_HOME",
    "GIT_DIR",
    "GIT_WORK_TREE",
    // Python: путь к модулям и кодировка вывода. Без PYTHONPATH воркер
    // UIA не находит `uiautomation`, и чтение экрана молча отключается.
    "PYTHONPATH",
    "PYTHONIOENCODING",
    "PYTHONUTF8",
];

/// Можно ли передать переменную дочернему процессу.
///
/// Имена сравниваются без учёта регистра: на Windows они регистронезависимы, а
/// `LC_*` на Linux задаются в любом регистре суффикса. Само правило — только
/// перечисленные имена: проверка «начинается с `ALICE_`» пропустила бы
/// `ALICE_GITHUB_TOKEN`, поэтому её нет.
pub fn allowed(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        // Нечитаемое имя не сопоставить со списком — значит, не передаём.
        return false;
    };
    let upper = name.to_ascii_uppercase();
    INHERITED.iter().any(|allowed| *allowed == upper) || upper.starts_with("LC_")
}

/// Отфильтровать переменные окружения по allowlist.
///
/// Функция чистая: на вход — пары «имя → значение», на выходе — то, что можно
/// передать ребёнку. Так её можно проверить без изменения окружения процесса.
pub fn sanitized<I>(variables: I) -> Vec<(OsString, OsString)>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    variables
        .into_iter()
        .filter(|(name, _)| allowed(name))
        .collect()
}

/// Очистить окружение команды и оставить только разрешённые переменные.
///
/// Вызывать до добавления аргументов и до `.env(...)` на месте вызова:
/// явно заданные значения добавляются поверх и не фильтруются — их пишет
/// программист, а не окружение.
pub fn apply(command: &mut Command) {
    command.env_clear();
    command.envs(sanitized(std::env::vars_os()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(names: &[&str]) -> Vec<(OsString, OsString)> {
        names
            .iter()
            .map(|name| (OsString::from(name), OsString::from("значение")))
            .collect()
    }

    #[test]
    fn secrets_are_not_passed_to_children() {
        // Регрессия: токен GitHub утекал в llama-server и Python-воркеры,
        // потому что процесс наследовал окружение целиком.
        let filtered = sanitized(pairs(&[
            "PATH",
            "ALICE_GITHUB_TOKEN",
            "GITHUB_TOKEN",
            "OPENAI_API_KEY",
            "HF_TOKEN",
            "ALICE_LLM_SPEC_DRAFT",
        ]));
        let names: Vec<String> = filtered
            .iter()
            .map(|(name, _)| name.to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["PATH".to_string()]);
    }

    #[test]
    fn system_and_locale_variables_survive() {
        let filtered = sanitized(pairs(&[
            "SystemRoot",
            "localappdata",
            "CUDA_VISIBLE_DEVICES",
            "LC_CTYPE",
            "TZ",
        ]));
        assert_eq!(filtered.len(), 5, "регистр не должен мешать allowlist");
    }

    #[test]
    fn unknown_variables_are_dropped_without_a_blocklist() {
        // Новая переменная с секретом не попадёт к ребёнку, даже если о ней
        // никто не помнил: список разрешённых, а не запрещённых.
        assert!(!allowed(OsStr::new("ALICE_NEW_SECRET")));
        assert!(!allowed(OsStr::new("ANTHROPIC_API_KEY")));
        assert!(allowed(OsStr::new("PATH")));
    }

    #[test]
    fn python_and_session_variables_survive() {
        // Воркер UIA без PYTHONPATH не находит `uiautomation`, и чтение экрана
        // отключается. Графическая сессия нужна xdotool и wmctrl.
        for name in [
            "PYTHONPATH",
            "PYTHONIOENCODING",
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "DBUS_SESSION_BUS_ADDRESS",
            "SSH_AUTH_SOCK",
            "CARGO_HOME",
        ] {
            assert!(
                allowed(OsStr::new(name)),
                "{name} должен доходить до ребёнка"
            );
        }
    }
}
