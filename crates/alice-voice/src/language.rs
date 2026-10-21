//! Язык текста и языковые фрагменты для многоязычного синтеза.
//!
//! Русский текст уходит в Silero, латиница и другие языки — в отдельный
//! нейродвижок. Поэтому перед синтезом нужно не только определить язык, но и
//! разрезать смешанную строку на однородные фрагменты. Пути и имена файлов
//! раскрываются в слова: `C:\Users\alice` превращается в `C, Users, alice`,
//! чтобы движок прочитал каждый сегмент, а не проглотил обратные слэши.

use whatlang::{detect, Script};

use super::text::normalize;

/// Один непрерывный фрагмент текста на одном языке.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageRun {
    /// ISO 639-3 (`rus`, `eng`, `deu`, …) или `und`, если язык не определён.
    pub language: String,
    /// Текст фрагмента без обрезки значимых знаков.
    pub text: String,
}

/// Класс письменности для разрезания строки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScriptClass {
    Latin,
    Cyrillic,
    Cjk,
    Hangul,
    Arabic,
    Hebrew,
    Devanagari,
    Greek,
    Thai,
    Other,
    Neutral,
}

/// Определить язык текста по ISO 639-3.
///
/// Для коротких строк и путей `whatlang` иногда ошибается, поэтому есть
/// детерминированные исключения: украинские буквы, CJK-письменности и
/// латиница без надёжного сигнала. Неизвестная письменность честно даёт
/// `und`, а не выдуманный язык.
pub fn detect_language(input: &str) -> String {
    let text = input.trim();
    if text.is_empty() {
        return "und".to_string();
    }
    if text
        .chars()
        .any(|c| matches!(c, 'і' | 'ї' | 'є' | 'ґ' | 'І' | 'Ї' | 'Є' | 'Ґ'))
    {
        return "ukr".to_string();
    }
    if let Some(info) = detect(text) {
        // Для нелатинских письменностей одного алфавита достаточно: модель
        // whatlang уже выбрала единственный язык. Для латиницы короткие
        // обрывки вроде `C` или `saryc` лучше считать английскими.
        let script = info.script();
        if script != Script::Latin || info.confidence() >= 0.10 {
            return info.lang().code().to_string();
        }
    }
    fallback_language(text).to_string()
}

/// Разрезать текст на фрагменты одного языка.
///
/// Нейтральные символы (пробелы, цифры, пунктуация) остаются с предыдущим
/// фрагментом; ведущая пунктуация приклеивается к первому. Соседние
/// фрагменты с одинаковым языком сливаются, чтобы не дробить синтез зря.
pub fn language_runs(input: &str) -> Vec<LanguageRun> {
    let normalized = normalize(input);
    if normalized.trim().is_empty() {
        return Vec::new();
    }

    let mut runs: Vec<LanguageRun> = Vec::new();
    let mut current_class: Option<ScriptClass> = None;
    let mut current = String::new();
    let mut pending = String::new();

    for character in normalized.chars() {
        let class = script_class(character);
        if class == ScriptClass::Neutral {
            if current_class.is_some() {
                current.push(character);
            } else {
                pending.push(character);
            }
            continue;
        }
        if current_class == Some(class) {
            current.push(character);
            continue;
        }

        if let Some(previous) = current_class {
            flush_run(&mut runs, previous, &mut current);
        }
        current_class = Some(class);
        current.push_str(&pending);
        pending.clear();
        current.push(character);
    }
    if let Some(class) = current_class {
        flush_run(&mut runs, class, &mut current);
    }

    runs
}

fn flush_run(runs: &mut Vec<LanguageRun>, class: ScriptClass, current: &mut String) {
    let text = current.trim().to_string();
    current.clear();
    if text.is_empty() {
        return;
    }
    let language = if class == ScriptClass::Cjk {
        detect_cjk(&text)
    } else {
        detect_language(&text)
    };
    if let Some(last) = runs.last_mut() {
        if last.language == language {
            last.text.push(' ');
            last.text.push_str(&text);
            return;
        }
    }
    runs.push(LanguageRun { language, text });
}

fn detect_cjk(text: &str) -> String {
    if text.chars().any(|c| {
        matches!(
            c,
            '\u{3040}'..='\u{30ff}' // хирагана и катакана
        )
    }) {
        return "jpn".to_string();
    }
    detect_language(text)
}

fn script_class(character: char) -> ScriptClass {
    if character.is_whitespace() || character.is_ascii_digit() || !character.is_alphabetic() {
        return ScriptClass::Neutral;
    }
    let code = character as u32;
    match code {
        0x0041..=0x024f | 0x1e00..=0x1eff => ScriptClass::Latin,
        0x0400..=0x052f => ScriptClass::Cyrillic,
        0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff => ScriptClass::Cjk,
        0xac00..=0xd7af | 0x1100..=0x11ff => ScriptClass::Hangul,
        0x0600..=0x06ff | 0x0750..=0x077f | 0x08a0..=0x08ff => ScriptClass::Arabic,
        0x0590..=0x05ff => ScriptClass::Hebrew,
        0x0900..=0x097f => ScriptClass::Devanagari,
        0x0370..=0x03ff | 0x1f00..=0x1fff => ScriptClass::Greek,
        0x0e00..=0x0e7f => ScriptClass::Thai,
        _ => ScriptClass::Other,
    }
}

fn fallback_language(text: &str) -> &'static str {
    let mut has_latin = false;
    for character in text.chars() {
        match script_class(character) {
            ScriptClass::Cyrillic => return "rus",
            ScriptClass::Cjk => {
                return if text.chars().any(|c| matches!(c, '\u{3040}'..='\u{30ff}')) {
                    "jpn"
                } else {
                    "cmn"
                };
            }
            ScriptClass::Hangul => return "kor",
            ScriptClass::Arabic => return "ara",
            ScriptClass::Hebrew => return "heb",
            ScriptClass::Devanagari => return "hin",
            ScriptClass::Greek => return "ell",
            ScriptClass::Thai => return "tha",
            ScriptClass::Latin => has_latin = true,
            ScriptClass::Other | ScriptClass::Neutral => {}
        }
    }
    if has_latin {
        "eng"
    } else {
        "und"
    }
}

/// Развернуть пути в произносимые сегменты.
///
/// Пример: `C:\Users\alice\AppData\Local\ALICE` → `C, Users, alice, AppData,
/// Local, ALICE`. Точки, подчёркивания и дефисы внутри сегментов становятся
/// пробелами: `memory.sqlite` читается как два слова, а не теряется.
pub fn expand_paths(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for chunk in input.split_inclusive(char::is_whitespace) {
        let (token, tail) = match chunk.find(char::is_whitespace) {
            Some(position) => chunk.split_at(position),
            None => (chunk, ""),
        };
        match speak_path_token(token) {
            Some(spoken) => output.push_str(&spoken),
            None => output.push_str(token),
        }
        output.push_str(tail);
    }
    output
}

fn speak_path_token(token: &str) -> Option<String> {
    if token.is_empty() {
        return None;
    }
    let trimmed = token.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '}', '»', '"']);
    let suffix = &token[trimmed.len()..];
    if trimmed.is_empty() {
        return None;
    }

    let bytes = trimmed.as_bytes();
    let windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    let unix_absolute = trimmed.starts_with('/');
    let has_backslash = trimmed.contains('\\');
    if !windows_drive && !unix_absolute && !has_backslash {
        return None;
    }

    let mut segments: Vec<&str> = trimmed
        .split(['\\', '/'])
        .filter(|segment| !segment.is_empty())
        .collect();
    if windows_drive {
        // Первый сегмент — `C:`; оставляем только букву диска.
        if let Some(first) = segments.first_mut() {
            if first.len() >= 2 {
                *first = &first[..1];
            }
        }
    }
    if segments.is_empty() {
        return None;
    }

    let mut spoken = Vec::new();
    for segment in segments {
        let segment = segment
            .replace(['.', '_', '-'], " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !segment.is_empty() {
            spoken.push(segment);
        }
    }
    if spoken.is_empty() {
        return None;
    }
    let mut result = spoken.join(", ");
    result.push_str(suffix);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
        let started = Instant::now();
        body();
        let elapsed = started.elapsed();
        assert!(
            elapsed < limit,
            "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
        );
    }

    #[test]
    fn languages_are_detected_by_real_text() {
        bounded(
            "определение языков",
            Duration::from_millis(100),
            || {
                assert_eq!(detect_language("Привет, как дела?"), "rus");
                assert_eq!(detect_language("Hello, how are you?"), "eng");
                assert_eq!(detect_language("Guten Tag, wie geht es dir?"), "deu");
                assert_eq!(detect_language("Bonjour, comment allez-vous?"), "fra");
                assert_eq!(detect_language("Привіт, як справи?"), "ukr");
                assert_eq!(detect_language("こんにちは、元気ですか？"), "jpn");
            },
        );
    }

    #[test]
    fn mixed_text_is_split_into_language_runs() {
        bounded(
            "разбиение по языкам",
            Duration::from_millis(100),
            || {
                let runs = language_runs("Привет, OpenCode. Путь C:\\Users\\saryc.");
                assert!(runs.iter().any(|run| run.language == "rus"));
                assert!(runs.iter().any(|run| run.language == "eng"));
                assert!(runs
                    .iter()
                    .any(|run| run.text.contains("OpenCode") && run.language == "eng"));
            },
        );
    }

    #[test]
    fn path_is_spoken_in_full() {
        bounded("разбор пути", Duration::from_millis(100), || {
            let spoken =
                expand_paths("Путь C:\\Users\\saryc\\AppData\\Local\\ALICE\\memory.sqlite.");
            assert!(spoken.contains("C, Users, saryc, AppData, Local, ALICE, memory sqlite."));
            assert!(!spoken.contains('\\'));
            assert!(spoken.starts_with("Путь "));
        });
    }

    #[test]
    fn ordinary_slashes_are_not_mistaken_for_paths() {
        bounded(
            "обычный текст",
            Duration::from_millis(100),
            || {
                assert_eq!(expand_paths("и/или"), "и/или");
            },
        );
    }
}
