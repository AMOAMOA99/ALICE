//! Активация по имени.
//!
//! Имя сравнивается после нормализации: регистр, `ё`, пунктуация и лишние
//! пробелы не должны мешать. Обращение может начинаться с «эй», «слушай»,
//! «окей». Команда возвращается без имени — ядро не должно получать «Икси»
//! как часть запроса.
//!
//! Сравнение идёт по целым словам: «иксилиса» именем не считается.

use crate::error::{Result, VoiceError};

/// Результат поиска имени в тексте.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WakeMatch {
    /// Имя найдено в начале обращения.
    pub activated: bool,
    /// Команда без имени (нормализованная).
    pub command: String,
}

/// Набор имён активации.
#[derive(Clone, Debug)]
pub struct WakeWord {
    names: Vec<Vec<String>>,
}

impl WakeWord {
    /// Имя по умолчанию: «Икси» (и латинское «Ixi»).
    pub fn ixi() -> Self {
        Self {
            names: vec![vec!["икси".into()], vec!["ixi".into()]],
        }
    }

    /// Набор имён из строк. Пустые имена и имена из одной пунктуации
    /// отбрасываются; если не осталось ни одного — ошибка.
    pub fn new<I, S>(names: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let names: Vec<Vec<String>> = names
            .into_iter()
            .map(|name| normalize(&name.into()))
            .filter(|name| !name.is_empty())
            .map(|name| name.split_whitespace().map(str::to_string).collect())
            .filter(|tokens: &Vec<String>| !tokens.is_empty())
            .collect();
        if names.is_empty() {
            return Err(VoiceError::Invalid(
                "не задано ни одного имени активации".into(),
            ));
        }
        Ok(Self { names })
    }

    /// Найти имя в начале текста.
    pub fn detect(&self, text: &str) -> WakeMatch {
        let normalized = normalize(text);
        let tokens: Vec<&str> = normalized.split_whitespace().collect();
        if tokens.is_empty() {
            return WakeMatch {
                activated: false,
                command: String::new(),
            };
        }
        let mut start = 0;
        if is_interjection(tokens[0]) && tokens.len() > 1 {
            start = 1;
        }
        for name in &self.names {
            if name.len() > tokens.len().saturating_sub(start) {
                continue;
            }
            let matches = name
                .iter()
                .zip(tokens[start..].iter())
                .all(|(expected, actual)| expected == actual);
            if matches {
                let command = tokens[start + name.len()..].join(" ");
                return WakeMatch {
                    activated: true,
                    command,
                };
            }
        }
        WakeMatch {
            activated: false,
            command: String::new(),
        }
    }

    /// Убрать имя активации из начала фразы, сохранив остальные слова как есть.
    ///
    /// [`Self::detect`] возвращает нормализованную команду: нижний регистр,
    /// без пунктуации. Для запуска команд этого хватало, но живой путь
    /// (микрофон → чат) раньше вообще не срезал имя, поэтому «Икси, открой
    /// блокнот» не совпадало с быстрыми командами и уходило в модель.
    ///
    /// Здесь текст не нормализуется: возвращается `None`, если имя не найдено,
    /// иначе — исходные слова после имени («запиши Купить Чай» сохранит
    /// заглавные буквы).
    pub fn strip(&self, text: &str) -> Option<String> {
        if !self.detect(text).activated {
            return None;
        }
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut index = 0;
        if index < words.len() && is_interjection(&normalize(words[index])) {
            index += 1;
        }
        for name in &self.names {
            if index + name.len() > words.len() {
                continue;
            }
            let matches = name
                .iter()
                .zip(words[index..].iter())
                .all(|(expected, actual)| normalize(actual) == *expected);
            if matches {
                return Some(words[index + name.len()..].join(" "));
            }
        }
        // Разбиение на слова не совпало с нормализацией (например,
        // «Икси-открой»): отдаём нормализованную команду из `detect`.
        Some(self.detect(text).command)
    }

    /// Может ли частичная транскрипция уже указывать на обращение?    ///
    /// Используется для раннего отклика: полное имя в начале или незаконченное
    /// имя (не короче трёх символов) в первом слове.
    pub fn partial_hint(&self, text: &str) -> bool {
        let normalized = normalize(text);
        let mut tokens = normalized.split_whitespace();
        let Some(first) = tokens.next() else {
            return false;
        };
        if is_interjection(first) {
            let Some(next) = tokens.next() else {
                return false;
            };
            return self.name_matches_partial(next);
        }
        if self.detect(text).activated {
            return true;
        }
        let first = first.trim_end_matches(|symbol: char| !symbol.is_alphanumeric());
        first.chars().count() >= 3 && self.names.iter().any(|name| name[0].starts_with(first))
    }

    fn name_matches_partial(&self, word: &str) -> bool {
        self.names.iter().any(|name| {
            let name = &name[0];
            word == name || (word.chars().count() >= 3 && name.starts_with(word))
        })
    }
}

fn is_interjection(word: &str) -> bool {
    matches!(word, "эй" | "ей" | "слушай" | "окей" | "hey" | "okay")
}

/// Привести текст к сравнимому виду: нижний регистр, `ё`→`е`, только буквы,
/// цифры и пробелы.
pub fn normalize(text: &str) -> String {
    let lowered = text.to_lowercase().replace('ё', "е");
    let mut result = String::with_capacity(lowered.len());
    let mut space = false;
    for symbol in lowered.chars() {
        if symbol.is_alphanumeric() {
            result.push(symbol);
            space = false;
        } else if !space {
            result.push(' ');
            space = true;
        }
    }
    result.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_with_punctuation_activates_and_is_removed_from_command() {
        let wake = WakeWord::ixi();
        let matched = wake.detect("Икси, открой браузер!");
        assert!(matched.activated);
        assert_eq!(matched.command, "открой браузер");

        let interjection = wake.detect("Эй, Икси! который час?");
        assert!(interjection.activated);
        assert_eq!(interjection.command, "который час");
    }

    #[test]
    fn name_without_command_is_still_activation() {
        let matched = WakeWord::ixi().detect("Икси");
        assert!(matched.activated);
        assert!(matched.command.is_empty());
    }

    #[test]
    fn command_without_name_does_not_activate() {
        let wake = WakeWord::ixi();
        assert!(!wake.detect("открой браузер").activated);
        assert!(!wake.detect("иксилиса открой").activated);
        assert!(!wake.detect("").activated);
    }

    #[test]
    fn yo_and_latin_spelling_are_equivalent_to_ixi() {
        let wake = WakeWord::new(["Алёна"]).expect("имя");
        assert!(wake.detect("алена, включи музыку").activated);
        let latin = WakeWord::ixi();
        assert!(latin.detect("Ixi open browser").activated);
    }

    #[test]
    fn partial_hint_helps_before_the_name_is_finished() {
        let wake = WakeWord::ixi();
        // Три буквы — уже узнаём: имя короткое, ждать четвёртой поздно.
        assert!(wake.partial_hint("икс"));
        // Двух мало: «ик» встречается в обычной речи.
        assert!(!wake.partial_hint("ик"));
        assert!(wake.partial_hint("икси открой"));
        assert!(!wake.partial_hint("иксилиса"));
        assert!(!wake.partial_hint("открой"));
        assert!(!wake.partial_hint(""));
    }

    #[test]
    fn name_is_stripped_from_the_phrase_keeping_other_words() {
        let started = std::time::Instant::now();
        let wake = WakeWord::ixi();
        assert_eq!(
            wake.strip("Икси, открой блокнот!").as_deref(),
            Some("открой блокнот!")
        );
        assert_eq!(
            wake.strip("Эй, Икси! который час?").as_deref(),
            Some("который час?")
        );
        // Регистр и пунктуация остальных слов не портятся.
        assert_eq!(
            wake.strip("Икси, запиши Купить Чай").as_deref(),
            Some("запиши Купить Чай")
        );
        // Без имени — ничего не срезаем.
        assert_eq!(wake.strip("открой блокнот"), None);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
    }

    #[test]
    fn empty_name_set_is_rejected() {
        assert!(WakeWord::new(Vec::<String>::new()).is_err());
        assert!(WakeWord::new(["!!!"]).is_err());
    }
}
