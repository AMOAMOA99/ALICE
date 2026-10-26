//! Опасные цели ввода: что запрещено трогать по умолчанию (Фаза 0, PDP).
//!
//! Проверка разрешений отвечает на вопрос «можно ли выполнять действие».
//! Этот модуль отвечает на другой: «по чему именно можно выполнять».
//!
//! Опасная цель — место, где ввод приводит к последствиям, которые нельзя
//! отменить и о которых человек не узнает:
//!
//! * поле пароля — модель не должна ни читать, ни вводить в него пароль;
//! * окно терминала или PowerShell — ввод туда равносилен выполнению
//!   произвольной команды, а это уже не «обратимое изменение»;
//! * окно повышения привилегий (UAC) — подтверждение прав администратора
//!   человеком не заменяется ответом модели.
//!
//! Правило — deny-by-default: запрет действует всегда, пока его явно не
//! отменили настройкой. Проверка идёт **до** действия: цель отбрасывается,
//! ввод не выполняется, а модель получает причину и может уточнить запрос.

/// Почему цель отклонена.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardVerdict {
    /// Цель допустима.
    Allowed,
    /// Цель запрещена.
    Denied {
        /// Причина для модели и для журнала.
        reason: String,
    },
}

impl GuardVerdict {
    /// Допустима ли цель.
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }

    /// Причина отказа (пустая строка, если цель допустима).
    pub fn reason(&self) -> &str {
        match self {
            Self::Allowed => "",
            Self::Denied { reason } => reason,
        }
    }
}

/// Опасна ли цель по признакам UIA.
pub fn guard_uia_node(role: &str, name: &str, is_password: bool) -> GuardVerdict {
    if is_password {
        return GuardVerdict::Denied {
            reason: "поле пароля: ввод и чтение запрещены".to_string(),
        };
    }
    if is_privileged_role(role) {
        return GuardVerdict::Denied {
            reason: format!("элемент с ролью «{role}»: ввод запрещён по умолчанию"),
        };
    }
    if looks_like_credential_field(name) {
        return GuardVerdict::Denied {
            reason: format!("поле «{name}» похоже на реквизиты доступа: ввод запрещён"),
        };
    }
    GuardVerdict::Allowed
}

/// Опасна ли цель по заголовку окна.
pub fn guard_window_title(title: &str) -> GuardVerdict {
    let lower = title.trim().to_lowercase();
    if lower.is_empty() {
        return GuardVerdict::Allowed;
    }
    // Безобидные контексты: игра, справка или редактор могут содержать слово
    // «terminal»/«консоль» в названии, но ввод туда ничего не исполняет.
    if BENIGN_CONTEXT.iter().any(|word| lower.contains(word)) {
        return GuardVerdict::Allowed;
    }
    for needle in TERMINAL_PHRASES {
        if lower.contains(needle) {
            return GuardVerdict::Denied {
                reason: format!("окно «{title}»: ввод в консоль запрещён по умолчанию"),
            };
        }
    }
    for needle in TERMINAL_WORDS {
        if contains_word(&lower, needle) {
            return GuardVerdict::Denied {
                reason: format!("окно «{title}»: ввод в консоль запрещён по умолчанию"),
            };
        }
    }
    for needle in PRIVILEGE_PHRASES {
        if lower.contains(needle) {
            return GuardVerdict::Denied {
                reason: format!("окно «{title}»: повышение привилегий не подтверждается моделью"),
            };
        }
    }
    for needle in PRIVILEGE_WORDS {
        if contains_word(&lower, needle) {
            return GuardVerdict::Denied {
                reason: format!("окно «{title}»: повышение привилегий не подтверждается моделью"),
            };
        }
    }
    GuardVerdict::Allowed
}

/// Совпадает ли `needle` в тексте как отдельное слово.
///
/// Подстрочный поиск здесь опасен: «uac» находится внутри «aquacade», а
/// «terminal» — внутри «Terminal Velocity». Отдельные слова отсекают такие
/// совпадения, не пропуская настоящих терминалов.
fn contains_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(position) = haystack[start..].find(needle) {
        let begin = start + position;
        let end = begin + needle.len();
        let before_ok = haystack[..begin]
            .chars()
            .next_back()
            .map(|ch| !ch.is_alphanumeric())
            .unwrap_or(true);
        // Точка после слова допустима: «cmd.exe», «powershell.exe».
        let after_ok = haystack[end..]
            .chars()
            .next()
            .map(|ch| !ch.is_alphanumeric())
            .unwrap_or(true);
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

/// Обычные контексты, в которых слово-терминал — часть названия, а не окно
/// ввода команд.
///
/// Ложный запрет дорог по-своему: человек не понимает, почему ALICE
/// отказывается работать с безобидным окном. Поэтому игровые и справочные
/// заголовки снимаются до основной проверки.
const BENIGN_CONTEXT: [&str; 8] = [
    "игров",
    "game",
    "velocity",
    "справка",
    "help",
    "редактор",
    "editor",
    "документац",
];

/// Признаки окна терминала как фразы: подстрочное совпадение безопасно,
/// потому что фраза достаточно длинная.
const TERMINAL_PHRASES: [&str; 6] = [
    "windows powershell",
    "windows terminal",
    "command prompt",
    "командная строка",
    "windows command",
    "gnome-terminal",
];

/// Имена оболочек: совпадают только как отдельное слово.
const TERMINAL_WORDS: [&str; 9] = [
    "powershell",
    "pwsh",
    "cmd.exe",
    "terminal",
    "консоль",
    "iterm2",
    "konsole",
    "xterm",
    "putty",
];

/// Признаки окна повышения привилегий как фразы.
const PRIVILEGE_PHRASES: [&str; 3] = [
    "user account control",
    "контроль учетных записей",
    "контроль учётных записей",
];

/// Короткие обозначения UAC: только отдельным словом, иначе «uac» ловится
/// внутри обычных слов.
const PRIVILEGE_WORDS: [&str; 2] = ["uac", "выбор пользователя"];

/// Роли элементов, в которые вводить нельзя.
fn is_privileged_role(role: &str) -> bool {
    let lower = role.trim().to_lowercase();
    // Поле пароля ловится отдельно (по `is_password`), но роль с паролем в
    // названии — тоже признак: иначе UIA без флага пропустил бы ввод.
    lower.contains("password")
        || lower.contains("pin")
        || lower.contains("secret")
        || lower.contains("credential")
}

/// Имена полей, похожие на реквизиты доступа.
fn looks_like_credential_field(name: &str) -> bool {
    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return false;
    }
    const NEEDLES: [&str; 10] = [
        "password",
        "пароль",
        "passcode",
        "pin-кod",
        "pin code",
        "secret",
        "код подтверждения",
        "одноразовый код",
        "cvv",
        "cvc",
    ];
    NEEDLES.iter().any(|needle| lower.contains(needle))
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;

    #[test]
    fn password_field_is_always_denied() {
        let verdict = guard_uia_node("Edit", "Пароль", true);
        assert!(!verdict.is_allowed());
        assert!(verdict.reason().contains("парол"), "{}", verdict.reason());
    }

    #[test]
    fn credential_like_field_is_denied_even_without_flag() {
        let verdict = guard_uia_node("Edit", "Введите пароль", false);
        assert!(!verdict.is_allowed());
    }

    #[test]
    fn privileged_role_is_denied() {
        let verdict = guard_uia_node("PasswordBox", "Код", false);
        assert!(!verdict.is_allowed());
    }

    #[test]
    fn ordinary_field_is_allowed() {
        assert!(guard_uia_node("Edit", "Поиск", false).is_allowed());
        assert!(guard_uia_node("Button", "Отправить", false).is_allowed());
    }

    #[test]
    fn terminal_window_is_denied() {
        for title in [
            "Windows PowerShell",
            "Командная строка",
            "cmd.exe",
            "Windows Terminal",
        ] {
            let verdict = guard_window_title(title);
            assert!(
                !verdict.is_allowed(),
                "окно «{title}» должно быть запрещено"
            );
        }
    }

    #[test]
    fn privilege_window_is_denied() {
        let verdict = guard_window_title("User Account Control");
        assert!(!verdict.is_allowed());
    }

    #[test]
    fn ordinary_window_is_allowed() {
        for title in ["Блокнот", "Google Chrome", "Калькулятор"] {
            let verdict = guard_window_title(title);
            assert!(verdict.is_allowed(), "окно «{title}» должно быть разрешено");
        }
    }

    #[test]
    fn similar_words_do_not_cause_false_denials() {
        // Регрессия: подстрочное совпадение ловило «uac» внутри «aquacade»,
        // а «terminal» — внутри названия игры. Ложный запрет мешает работе
        // и подрывает доверие к защите.
        for title in [
            "Aquacade",
            "Terminal Velocity",
            "Игровая консоль",
            "Справка: terminal",
            "Документация PowerShell",
        ] {
            let verdict = guard_window_title(title);
            assert!(
                verdict.is_allowed(),
                "окно «{title}» не должно блокироваться: {}",
                verdict.reason()
            );
        }
    }

    #[test]
    fn terminal_with_path_or_administrator_prefix_is_denied() {
        // А вот настоящие окна оболочки, в том числе от администратора,
        // по-прежнему запрещены.
        for title in [
            "Administrator: Windows PowerShell",
            r"Administrator: C:\Windows\System32\cmd.exe",
            "pwsh",
            "Консоль",
        ] {
            let verdict = guard_window_title(title);
            assert!(
                !verdict.is_allowed(),
                "окно «{title}» должно быть запрещено"
            );
        }
    }

    #[test]
    fn uac_is_denied_only_as_a_word() {
        assert!(!guard_window_title("UAC").is_allowed());
        assert!(!guard_window_title("uac — подтверждение").is_allowed());
        assert!(guard_window_title("Aquacade").is_allowed());
    }

    #[test]
    fn empty_title_is_allowed() {
        assert!(guard_window_title("").is_allowed());
        assert!(guard_window_title("   ").is_allowed());
    }
}
