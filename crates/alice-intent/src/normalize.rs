//! Нормализация текста для сопоставления намерений.
//!
//! Транскрипция приходит частичной: последнее слово может быть недописано.
//! Поэтому помимо точного совпадения слов поддерживается совпадение по
//! префиксу (длиной от 3 символов), а пользовательские сокращения
//! раскрываются до сопоставления.
//!
//! Ограничение честно: морфология (падежи и окончания, «почту» от «почта»)
//! не разбирается — лемматизация не входит в Этап 9 и не имитируется.

/// Минимальная длина для совпадения по префиксу (частичная транскрипция).
pub const MIN_PREFIX_LEN: usize = 3;

/// Привести текст к нижнему регистру и унифицировать `ё`.
pub fn normalize(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

/// Разбить нормализованный текст на слова (буквы и цифры).
pub fn words(text: &str) -> Vec<String> {
    normalize(text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Разбить текст на слова, раскрыв пользовательские сокращения.
///
/// Сокращение может состоять из нескольких слов: такие фразы ищутся как
/// непрерывная последовательность и заменяются словами полной формы.
pub fn words_with_abbreviations(text: &str, abbreviations: &[(String, String)]) -> Vec<String> {
    let mut tokens = words(text);
    if abbreviations.is_empty() {
        return tokens;
    }
    // Нормализуем ключи сокращений и сортируем по убыванию длины фразы,
    // чтобы более длинные фразы раскрывались первыми.
    let mut table: Vec<(Vec<String>, Vec<String>)> = abbreviations
        .iter()
        .map(|(short, full)| (words(short), words(full)))
        .filter(|(short, _)| !short.is_empty())
        .collect();
    table.sort_by_key(|a| std::cmp::Reverse(a.0.len()));

    for (short, full) in table {
        let mut result: Vec<String> = Vec::with_capacity(tokens.len());
        let mut i = 0usize;
        while i < tokens.len() {
            let matches = i + short.len() <= tokens.len()
                && short
                    .iter()
                    .zip(&tokens[i..])
                    .all(|(k, w)| word_matches(k, w));
            if matches {
                result.extend(full.iter().cloned());
                i += short.len();
            } else {
                result.push(tokens[i].clone());
                i += 1;
            }
        }
        tokens = result;
    }
    tokens
}

/// Совпадает ли слово с ключевым словом (с учётом неполного ввода).
pub fn word_matches(keyword: &str, word: &str) -> bool {
    let keyword = normalize(keyword);
    if keyword == word {
        return true;
    }
    // Частичная транскрипция: введённый префикс не короче порога.
    if word.chars().count() >= MIN_PREFIX_LEN && keyword.starts_with(word) {
        return true;
    }
    // Ключевое слово — префикс введённого (например, ключ «время», ввод «времени»).
    if keyword.chars().count() >= MIN_PREFIX_LEN && word.starts_with(&keyword) {
        return true;
    }
    false
}

/// Встречается ли ключевое слово (возможно, из нескольких слов) во вводе.
pub fn contains_keyword(tokens: &[String], keyword: &str) -> bool {
    let key = words(keyword);
    if key.is_empty() || tokens.is_empty() {
        return false;
    }
    if key.len() == 1 {
        return tokens.iter().any(|w| word_matches(&key[0], w));
    }
    // Непрерывная последовательность слов.
    tokens
        .windows(key.len())
        .any(|window| window.iter().zip(&key).all(|(w, k)| word_matches(k, w)))
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn words_splits_and_lowercases() {
        assert_eq!(words("Открой, браузер!"), vec!["открой", "браузер"]);
        assert_eq!(words("Ёж-ёлка"), vec!["еж", "елка"]);
        assert!(words("   ").is_empty());
    }

    #[test]
    fn abbreviations_expand_including_phrases() {
        let abbr = vec![
            ("почта".to_string(), "открой приложение почта".to_string()),
            ("тв".to_string(), "телевизор".to_string()),
        ];
        let tokens = words_with_abbreviations("включи тв и почта", &abbr);
        assert!(tokens.contains(&"телевизор".to_string()));
        assert!(tokens.contains(&"приложение".to_string()));
        assert!(tokens.contains(&"почта".to_string()));

        // Частичный ввод раскрывается по префиксу.
        let partial = words_with_abbreviations("включи поч", &abbr);
        assert!(partial.contains(&"приложение".to_string()));
    }

    #[test]
    fn partial_words_match_by_prefix() {
        assert!(word_matches("браузер", "брау"));
        assert!(word_matches("браузер", "браузер"));
        assert!(word_matches("браузер", "браузера"));
        assert!(!word_matches("браузер", "бр")); // слишком коротко
        assert!(!word_matches("браузер", "хром"));
    }

    #[test]
    fn phrase_keyword_requires_contiguous_words() {
        let tokens = words("пожалуйста открой сайт сейчас");
        assert!(contains_keyword(&tokens, "открой сайт"));
        assert!(!contains_keyword(&tokens, "сайт открой"));
    }
}
