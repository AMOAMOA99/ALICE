//! Нормализация и сегментация текста для озвучки (этап 17).
//!
//! Модель Silero v5 не принимает SSML и не управляет интонацией, поэтому
//! единственный честный способ улучшить звучание — привести текст к тому
//! виду, который модель ожидает: числа словами, даты и время в разговорной
//! форме, сокращения раскрыты, разметка убрана, фразы разделены по смыслу.
//!
//! Всё здесь — чистые функции без платформы и без сети: их можно проверять
//! тестами и использовать в CLI, интерфейсе и стенде.

/// Предел длины фразы: длиннее — режем по словам, но не по буквам.
///
/// Фраза — это не одно предложение: короткие предложения склеиваются, чтобы
/// модель строила интонацию непрерывно. Каждое отдельное предложение звучит
/// «роботом»: интонация начинается заново, а на стыке слышна склейка.
pub const MAX_PHRASE_CHARS: usize = 420;

/// Пауза после обычного фрагмента.
pub const SENTENCE_PAUSE_MS: u16 = 180;

/// Пауза после абзаца.
pub const PARAGRAPH_PAUSE_MS: u16 = 320;

/// Готовая фраза для синтеза.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Phrase {
    /// Текст фразы.
    pub text: String,
    /// Пауза после неё, мс.
    pub pause_after_ms: u16,
}

/// Привести текст к виду, пригодному для синтеза.
///
/// Числа, даты, время, проценты и частые сокращения заменяются словами;
/// служебная разметка (заголовки, списки, выделение, код) убирается.
/// Латинские термины не переписываются: выдумывать произношение хуже, чем
/// оставить их модели.
pub fn normalize(input: &str) -> String {
    let text = strip_markup(input);
    let text = expand_abbreviations(&text);
    // Пути раскрываем до чисел: иначе `C:\folder\2024` уже не будет похож
    // на путь, а сегменты потеряют границы.
    let text = crate::language::expand_paths(&text);
    let text = convert_numbers(&text);
    collapse_spaces(&text)
}

/// Разбить текст на фразы по смысловым границам.
///
/// Граница — конец предложения и абзац. Двоеточие и точка с запятой
/// границами не считаются: после них речь звучит рвано.
pub fn segment(input: &str) -> Vec<Phrase> {
    let mut phrases = Vec::new();
    for paragraph in input.split("\n\n") {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }
        let sentences = split_sentences(paragraph);
        if sentences.is_empty() {
            continue;
        }
        let mut current = String::new();
        for sentence in sentences {
            let width = current.chars().count()
                + usize::from(!current.is_empty())
                + sentence.chars().count();
            if !current.is_empty() && width > MAX_PHRASE_CHARS {
                phrases.push(Phrase {
                    text: std::mem::take(&mut current),
                    pause_after_ms: SENTENCE_PAUSE_MS,
                });
            }
            // Предложение длиннее предела режется по словам.
            if sentence.chars().count() > MAX_PHRASE_CHARS {
                for chunk in split_long(&sentence) {
                    phrases.push(Phrase {
                        text: chunk,
                        pause_after_ms: SENTENCE_PAUSE_MS,
                    });
                }
                continue;
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(&sentence);
        }
        if !current.is_empty() {
            phrases.push(Phrase {
                text: current,
                pause_after_ms: PARAGRAPH_PAUSE_MS,
            });
        }
    }
    phrases
}

/// Собрать SSML для Silero v5_5: паузы между предложениями, темп и тон.
///
/// Один фрагмент — абзац (или его часть не длиннее [`MAX_PHRASE_CHARS`]).
/// Паузы внутри фрагмента задаёт сама модель через `<break>`, поэтому речь
/// не «склеивается» из отдельных синтезов. Темп (`speed_percent`, 100 —
/// обычный) и тон (`pitch_percent`, 0 — обычный) меняются моделью, без
/// ресемплинга: тембр не портится.
pub fn ssml_chunks(input: &str, speed_percent: u16, pitch_percent: i16) -> Vec<Phrase> {
    let normalized = normalize(input);
    let speed = speed_percent.clamp(50, 200);
    let pitch = pitch_percent.clamp(-50, 50);
    let mut phrases = Vec::new();
    for paragraph in normalized.split("\n\n") {
        let paragraph = paragraph.trim();
        if paragraph.is_empty() {
            continue;
        }
        let sentences = split_sentences(paragraph);
        if sentences.is_empty() {
            continue;
        }
        let mut current: Vec<String> = Vec::new();
        let mut width = 0usize;
        for sentence in sentences {
            if !current.is_empty() && width + 1 + sentence.chars().count() > MAX_PHRASE_CHARS {
                phrases.push(ssml_phrase(&current, speed, pitch, SENTENCE_PAUSE_MS));
                current.clear();
                width = 0;
            }
            if sentence.chars().count() > MAX_PHRASE_CHARS {
                for chunk in split_long(&sentence) {
                    if !current.is_empty() {
                        phrases.push(ssml_phrase(&current, speed, pitch, SENTENCE_PAUSE_MS));
                        current.clear();
                        width = 0;
                    }
                    phrases.push(ssml_phrase(&[chunk], speed, pitch, SENTENCE_PAUSE_MS));
                }
                continue;
            }
            width += if current.is_empty() {
                sentence.chars().count()
            } else {
                1 + sentence.chars().count()
            };
            current.push(sentence);
        }
        if !current.is_empty() {
            phrases.push(ssml_phrase(&current, speed, pitch, PARAGRAPH_PAUSE_MS));
        }
    }
    phrases
}

fn ssml_phrase(sentences: &[String], speed: u16, pitch: i16, pause_after_ms: u16) -> Phrase {
    let mut body = String::new();
    for (index, sentence) in sentences.iter().enumerate() {
        if index > 0 {
            body.push_str(" <break time=\"");
            body.push_str(&SENTENCE_PAUSE_MS.to_string());
            body.push_str("ms\"/> ");
        }
        body.push_str(&escape_ssml(sentence));
    }
    let pitch_attribute = if pitch == 0 {
        String::new()
    } else {
        format!(" pitch=\"{pitch}%\"")
    };
    Phrase {
        text: format!(
            "<speak><prosody rate=\"{speed}%\"{pitch_attribute}>{body}</prosody></speak>"
        ),
        pause_after_ms,
    }
}

/// Экранировать символы, которые SSML примет за разметку.
fn escape_ssml(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Убрать SSML-разметку для движков, которые её не понимают.
///
/// Нужна резервному движку: он получает тот же текст, но не должен читать
/// вслух `<speak>` и `<break>`. Сущности возвращаются к исходным символам.
pub fn plain_from_ssml(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut in_tag = false;
    for character in input.chars() {
        match character {
            '<' => {
                in_tag = true;
                if !output.ends_with(' ') {
                    output.push(' ');
                }
            }
            '>' => in_tag = false,
            _ if in_tag => {}
            _ => output.push(character),
        }
    }
    let output = output
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    output.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn strip_markup(input: &str) -> String {
    let mut output = String::new();
    let mut in_code = false;
    for line in input.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        let mut text = trimmed.to_string();
        if text.starts_with('#') {
            text = text.trim_start_matches('#').trim_start().to_string();
        }
        if text.starts_with('>') {
            text = text.trim_start_matches('>').trim_start().to_string();
        }
        for marker in ["- ", "* ", "+ ", "• "] {
            if let Some(rest) = text.strip_prefix(marker) {
                text = rest.to_string();
                break;
            }
        }
        output.push_str(&text);
        output.push('\n');
    }
    let text = output.replace("**", "").replace("__", "");
    let text = strip_links(&text);
    let text = text.replace('`', "");
    text.replace('*', "")
}

/// `[текст](ссылка)` → `текст`, голые ссылки → `ссылка`.
fn strip_links(input: &str) -> String {
    let mut output = String::new();
    let mut rest = input;
    while let Some(start) = rest.find('[') {
        output.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let Some(middle) = after.find("](") else {
            output.push('[');
            rest = after;
            continue;
        };
        let label = &after[..middle];
        let after_label = &after[middle + 2..];
        let Some(end) = after_label.find(')') else {
            output.push_str(&after[..middle + 2]);
            rest = after_label;
            continue;
        };
        output.push_str(label);
        rest = &after_label[end + 1..];
    }
    output.push_str(rest);
    let mut cleaned = String::new();
    let mut rest = output.as_str();
    while let Some(index) = rest.find("http://").or_else(|| rest.find("https://")) {
        cleaned.push_str(&rest[..index]);
        let tail = &rest[index..];
        let end = tail.find(|c: char| c.is_whitespace()).unwrap_or(tail.len());
        cleaned.push_str("ссылка");
        rest = &tail[end..];
    }
    cleaned.push_str(rest);
    cleaned
}

/// Раскрыть частые сокращения. Неоднозначные (`г.`, `д.`, `в.`) не трогаем.
fn expand_abbreviations(input: &str) -> String {
    const PAIRS: [(&str, &str); 23] = [
        ("A.L.I.C.E.", "Алиса"),
        ("A.L.I.C.E", "Алиса"),
        ("ALICE", "Алиса"),
        ("Alice", "Алиса"),
        ("alice", "Алиса"),
        ("т.е.", "то есть"),
        ("т.д.", "так далее"),
        ("т.п.", "тому подобное"),
        ("т.к.", "так как"),
        ("т.н.", "так называемый"),
        ("напр.", "например"),
        ("стр.", "страница"),
        ("рис.", "рисунок"),
        ("руб.", "рублей"),
        ("коп.", "копеек"),
        ("тыс.", "тысяч"),
        ("млн", "миллионов"),
        ("млрд", "миллиардов"),
        ("им.", "имени"),
        ("ул.", "улица"),
        ("№", "номер"),
        ("&", " и "),
        ("…", "..."),
    ];
    let mut text = input.to_string();
    for (from, to) in PAIRS {
        text = text.replace(from, to);
    }
    // Заглавные варианты начала предложения.
    text = text.replace("Т.е.", "то есть");
    text = text.replace("Т.д.", "так далее");
    text = text.replace("Напр.", "например");
    text
}

/// Заменить числа, даты, время и проценты словами.
fn convert_numbers(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut output = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        let current = chars[index];
        if let Some((consumed, replacement)) = number_at(&chars, index) {
            output.push_str(&replacement);
            index += consumed;
            continue;
        }
        output.push(current);
        index += 1;
    }
    output
}

/// Распознать конструкцию с числом в позиции `start`.
fn number_at(chars: &[char], start: usize) -> Option<(usize, String)> {
    let previous_is_word = start > 0 && chars[start - 1].is_alphanumeric();
    if previous_is_word {
        return None;
    }
    let negative = chars[start] == '-';
    let begin = if negative { start + 1 } else { start };
    if begin >= chars.len() || !chars[begin].is_ascii_digit() {
        return None;
    }

    if let Some((consumed, words)) = date_at(chars, start, begin) {
        return Some((consumed, words));
    }
    if let Some((consumed, words)) = time_at(chars, start, begin) {
        return Some((consumed, words));
    }
    let (digits_end, int_value) = integer_at(chars, begin)?;
    if int_value > 999_999_999_999 {
        return None;
    }

    // Дробное число: 3.5, 3,14 (но не дата — она уже обработана).
    if digits_end < chars.len() && matches!(chars[digits_end], '.' | ',') {
        let mut fraction_end = digits_end + 1;
        while fraction_end < chars.len() && chars[fraction_end].is_ascii_digit() {
            fraction_end += 1;
        }
        let fraction_len = fraction_end - digits_end - 1;
        let next_ok = fraction_end == chars.len() || !chars[fraction_end].is_alphanumeric();
        if (1..=6).contains(&fraction_len) && next_ok {
            let fraction: String = chars[digits_end + 1..fraction_end].iter().collect();
            let mut words = String::new();
            if negative {
                words.push_str("минус ");
            }
            words.push_str(&cardinal(int_value));
            words.push_str(" запятая ");
            words.push_str(&fraction_words(&fraction));
            if fraction_end < chars.len() && chars[fraction_end] == '%' {
                words.push_str(" процентов");
                return Some((fraction_end + 1 - start, words));
            }
            return Some((fraction_end - start, words));
        }
    }

    let next_is_word = digits_end < chars.len() && chars[digits_end].is_alphanumeric();
    if next_is_word {
        return None;
    }
    let mut words = String::new();
    if negative {
        words.push_str("минус ");
    }
    words.push_str(&cardinal(int_value));

    // Процент: число, пробелы, знак %.
    let mut percent_end = digits_end;
    while percent_end < chars.len() && chars[percent_end] == ' ' {
        percent_end += 1;
    }
    if percent_end < chars.len() && chars[percent_end] == '%' {
        words.push(' ');
        words.push_str(percent_word(int_value));
        return Some((percent_end + 1 - start, words));
    }
    Some((digits_end - start, words))
}

fn integer_at(chars: &[char], start: usize) -> Option<(usize, u64)> {
    let mut end = start;
    while end < chars.len() && chars[end].is_ascii_digit() {
        end += 1;
    }
    if end == start {
        return None;
    }
    let digits: String = chars[start..end].iter().collect();
    digits.parse::<u64>().ok().map(|value| (end, value))
}

fn date_at(chars: &[char], start: usize, begin: usize) -> Option<(usize, String)> {
    let (day, after_day) = small_number(chars, begin)?;
    if after_day >= chars.len() || chars[after_day] != '.' {
        return None;
    }
    let (month, after_month) = small_number(chars, after_day + 1)?;
    if after_month >= chars.len() || chars[after_month] != '.' {
        return None;
    }
    let year_start = after_month + 1;
    let mut year_end = year_start;
    while year_end < chars.len() && chars[year_end].is_ascii_digit() {
        year_end += 1;
    }
    if year_end - year_start != 4 || (year_end < chars.len() && chars[year_end].is_ascii_digit()) {
        return None;
    }
    let year: u32 = chars[year_start..year_end]
        .iter()
        .collect::<String>()
        .parse()
        .ok()?;
    if !(1..=31).contains(&day) || !(1..=12).contains(&month) || !(1900..=2199).contains(&year) {
        return None;
    }
    Some((
        year_end - start,
        format!(
            "{} {} {} года",
            day_ordinal(day),
            MONTHS_GENITIVE[month as usize - 1],
            year_genitive(year)
        ),
    ))
}

fn time_at(chars: &[char], start: usize, begin: usize) -> Option<(usize, String)> {
    let (hours, after_hours) = small_number(chars, begin)?;
    if after_hours >= chars.len() || chars[after_hours] != ':' || hours > 23 {
        return None;
    }
    let minute_start = after_hours + 1;
    let mut minute_end = minute_start;
    while minute_end < chars.len() && chars[minute_end].is_ascii_digit() {
        minute_end += 1;
    }
    if minute_end - minute_start != 2 {
        return None;
    }
    if minute_end < chars.len() && (chars[minute_end].is_ascii_digit() || chars[minute_end] == ':')
    {
        return None;
    }
    let minutes: u32 = chars[minute_start..minute_end]
        .iter()
        .collect::<String>()
        .parse()
        .ok()?;
    if minutes > 59 {
        return None;
    }
    let minute_words = if minutes == 0 {
        "ноль ноль".to_string()
    } else if minutes < 10 {
        format!("ноль {}", cardinal(u64::from(minutes)))
    } else {
        cardinal(u64::from(minutes))
    };
    Some((
        minute_end - start,
        format!("{} {}", cardinal(u64::from(hours)), minute_words),
    ))
}

fn small_number(chars: &[char], start: usize) -> Option<(u32, usize)> {
    let mut end = start;
    while end < chars.len() && end - start < 2 && chars[end].is_ascii_digit() {
        end += 1;
    }
    if end == start {
        return None;
    }
    let value: u32 = chars[start..end].iter().collect::<String>().parse().ok()?;
    Some((value, end))
}

fn fraction_words(fraction: &str) -> String {
    let trimmed = fraction.trim_start_matches('0');
    if trimmed.is_empty() {
        return "ноль".to_string();
    }
    if fraction.starts_with('0') {
        // 3.05 → «три запятая ноль пять»: ведущий ноль читается.
        let leading = fraction.len() - trimmed.len();
        let mut words = String::new();
        for _ in 0..leading {
            words.push_str("ноль ");
        }
        words.push_str(&cardinal(trimmed.parse().unwrap_or(0)));
        return words;
    }
    cardinal(trimmed.parse().unwrap_or(0))
}

fn percent_word(value: u64) -> &'static str {
    match plural(value) {
        0 => "процент",
        1 => "процента",
        _ => "процентов",
    }
}

/// 0 — форма «один», 1 — «два», 2 — «пять».
fn plural(value: u64) -> u8 {
    let last_two = value % 100;
    if (11..=14).contains(&last_two) {
        return 2;
    }
    match value % 10 {
        1 => 0,
        2..=4 => 1,
        _ => 2,
    }
}

const UNITS_M: [&str; 10] = [
    "ноль",
    "один",
    "два",
    "три",
    "четыре",
    "пять",
    "шесть",
    "семь",
    "восемь",
    "девять",
];
const UNITS_F: [&str; 10] = [
    "ноль",
    "одна",
    "две",
    "три",
    "четыре",
    "пять",
    "шесть",
    "семь",
    "восемь",
    "девять",
];
const TEENS: [&str; 10] = [
    "десять",
    "одиннадцать",
    "двенадцать",
    "тринадцать",
    "четырнадцать",
    "пятнадцать",
    "шестнадцать",
    "семнадцать",
    "восемнадцать",
    "девятнадцать",
];
const TENS: [&str; 10] = [
    "",
    "",
    "двадцать",
    "тридцать",
    "сорок",
    "пятьдесят",
    "шестьдесят",
    "семьдесят",
    "восемьдесят",
    "девяносто",
];
const HUNDREDS: [&str; 10] = [
    "",
    "сто",
    "двести",
    "триста",
    "четыреста",
    "пятьсот",
    "шестьсот",
    "семьсот",
    "восемьсот",
    "девятьсот",
];

fn triad(value: u32, feminine: bool) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let hundreds = (value / 100) as usize;
    if hundreds > 0 {
        parts.push(HUNDREDS[hundreds]);
    }
    let rest = value % 100;
    if (10..=19).contains(&rest) {
        parts.push(TEENS[(rest - 10) as usize]);
    } else {
        let tens = (rest / 10) as usize;
        if tens > 0 {
            parts.push(TENS[tens]);
        }
        let units = (rest % 10) as usize;
        if units > 0 {
            parts.push(if feminine {
                UNITS_F[units]
            } else {
                UNITS_M[units]
            });
        }
    }
    parts.join(" ")
}

fn cardinal(value: u64) -> String {
    if value == 0 {
        return "ноль".to_string();
    }
    let mut parts: Vec<String> = Vec::new();
    let groups: [(u64, &str, &str, &str, bool); 3] = [
        (1_000_000_000, "миллиард", "миллиарда", "миллиардов", false),
        (1_000_000, "миллион", "миллиона", "миллионов", false),
        (1000, "тысяча", "тысячи", "тысяч", true),
    ];
    let mut rest = value;
    for (unit, one, few, many, feminine) in groups {
        let count = rest / unit;
        if count > 0 {
            rest %= unit;
            let noun = match plural(count) {
                0 => one,
                1 => few,
                _ => many,
            };
            if count == 1 {
                // «тысяча», «миллион», а не «одна тысяча».
                parts.push(noun.to_string());
            } else {
                let words = triad(count as u32, feminine);
                parts.push(format!("{words} {noun}"));
            }
        }
    }
    if rest > 0 {
        parts.push(triad(rest as u32, false));
    }
    parts.join(" ")
}

const MONTHS_GENITIVE: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

const DAY_ORDINAL: [&str; 32] = [
    "",
    "первое",
    "второе",
    "третье",
    "четвертое",
    "пятое",
    "шестое",
    "седьмое",
    "восьмое",
    "девятое",
    "десятое",
    "одиннадцатое",
    "двенадцатое",
    "тринадцатое",
    "четырнадцатое",
    "пятнадцатое",
    "шестнадцатое",
    "семнадцатое",
    "восемнадцатое",
    "девятнадцатое",
    "двадцатое",
    "двадцать первое",
    "двадцать второе",
    "двадцать третье",
    "двадцать четвертое",
    "двадцать пятое",
    "двадцать шестое",
    "двадцать седьмое",
    "двадцать восьмое",
    "двадцать девятое",
    "тридцатое",
    "тридцать первое",
];

fn day_ordinal(day: u32) -> &'static str {
    DAY_ORDINAL.get(day as usize).copied().unwrap_or("")
}

const ORDINAL_GENITIVE_1_19: [&str; 20] = [
    "",
    "первого",
    "второго",
    "третьего",
    "четвертого",
    "пятого",
    "шестого",
    "седьмого",
    "восьмого",
    "девятого",
    "десятого",
    "одиннадцатого",
    "двенадцатого",
    "тринадцатого",
    "четырнадцатого",
    "пятнадцатого",
    "шестнадцатого",
    "семнадцатого",
    "восемнадцатого",
    "девятнадцатого",
];

const TENS_GENITIVE: [&str; 10] = [
    "",
    "",
    "двадцатого",
    "тридцатого",
    "сорокового",
    "пятидесятого",
    "шестидесятого",
    "семидесятого",
    "восьмидесятого",
    "девяностого",
];

fn ordinal_genitive_99(value: u32) -> String {
    if value == 0 {
        return String::new();
    }
    if value < 20 {
        return ORDINAL_GENITIVE_1_19[value as usize].to_string();
    }
    let tens = (value / 10) as usize;
    let units = value % 10;
    if units == 0 {
        TENS_GENITIVE[tens].to_string()
    } else {
        format!("{} {}", TENS[tens], ORDINAL_GENITIVE_1_19[units as usize])
    }
}

const HUNDREDS_GENITIVE: [&str; 10] = [
    "",
    "сотого",
    "двухсотого",
    "трехсотого",
    "четырехсотого",
    "пятисотого",
    "шестисотого",
    "семисотого",
    "восьмисотого",
    "девятисотого",
];

fn ordinal_genitive_999(value: u32) -> String {
    let hundreds = (value / 100) as usize;
    let rest = value % 100;
    match (hundreds, rest) {
        (0, _) => ordinal_genitive_99(rest),
        (_, 0) => HUNDREDS_GENITIVE[hundreds].to_string(),
        _ => format!("{} {}", HUNDREDS[hundreds], ordinal_genitive_99(rest)),
    }
}

fn year_genitive(year: u32) -> String {
    match year {
        2000 => "двухтысячного".to_string(),
        2001..=2099 => format!("две тысячи {}", ordinal_genitive_99(year - 2000)),
        1900..=1999 => format!("тысяча {}", ordinal_genitive_999(year - 1000)),
        _ => format!("{} года", cardinal(u64::from(year))),
    }
}

/// Разбить абзац на предложения, не разрывая по `:` и `;`.
fn split_sentences(paragraph: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let mut chars = paragraph.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        let boundary = matches!(c, '.' | '!' | '?' | '…' | '\n');
        if !boundary {
            continue;
        }
        // Многоточие: граница только после последней точки.
        if c == '.' {
            if let Some(next) = chars.peek() {
                if *next == '.' {
                    continue;
                }
            }
        }
        // Закрывающие кавычки и скобки остаются в предложении.
        while let Some(next) = chars.peek() {
            if matches!(next, '"' | '»' | ')' | ']' | '”') {
                if let Some(closing) = chars.next() {
                    current.push(closing);
                }
            } else {
                break;
            }
        }
        let trimmed = current.trim();
        if !trimmed.is_empty() {
            sentences.push(trimmed.to_string());
        }
        current.clear();
    }
    let tail = current.trim();
    if !tail.is_empty() {
        sentences.push(tail.to_string());
    }
    sentences
}

/// Длинную фразу режем по словам, предпочитая запятые и пробелы.
fn split_long(sentence: &str) -> Vec<String> {
    if sentence.chars().count() <= MAX_PHRASE_CHARS {
        return vec![sentence.to_string()];
    }
    let mut chunks = Vec::new();
    let mut current = String::new();
    for word in sentence.split_whitespace() {
        let extra = if current.is_empty() { 0 } else { 1 };
        let width = current.chars().count() + extra + word.chars().count();
        if width > MAX_PHRASE_CHARS && !current.is_empty() {
            chunks.push(current.trim().to_string());
            current = String::new();
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    let tail = current.trim();
    if !tail.is_empty() {
        chunks.push(tail.to_string());
    }
    chunks
}

fn collapse_spaces(input: &str) -> String {
    let mut output = String::new();
    let mut last_was_space = false;
    let mut newlines = 0usize;
    for c in input.chars() {
        if c == '\n' {
            newlines += 1;
            if newlines == 2 {
                output.push('\n');
                output.push('\n');
            }
            last_was_space = true;
            continue;
        }
        newlines = 0;
        if c.is_whitespace() {
            if !last_was_space {
                output.push(' ');
                last_was_space = true;
            }
            continue;
        }
        // Пробел перед знаком препинания не нужен: «слово ,» → «слово,».
        if last_was_space && matches!(c, ',' | '.' | ';' | ':' | '!' | '?') && output.ends_with(' ')
        {
            output.pop();
        }
        output.push(c);
        last_was_space = false;
    }
    output.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_words() {
        assert_eq!(normalize("1250"), "тысяча двести пятьдесят");
        assert_eq!(normalize("21"), "двадцать один");
        assert_eq!(normalize("0"), "ноль");
        assert_eq!(normalize("-5"), "минус пять");
        assert_eq!(normalize("3.5"), "три запятая пять");
        assert_eq!(normalize("3.05"), "три запятая ноль пять");
    }

    #[test]
    fn dates_and_times_are_spoken() {
        assert_eq!(
            normalize("12.10.2026"),
            "двенадцатое октября две тысячи двадцать шестого года"
        );
        assert_eq!(normalize("14:30"), "четырнадцать тридцать");
        assert_eq!(normalize("09:05"), "девять ноль пять");
        assert_eq!(normalize("14:00"), "четырнадцать ноль ноль");
    }

    #[test]
    fn percents_agree_with_number() {
        assert_eq!(normalize("1 %"), "один процент");
        assert_eq!(normalize("2 %"), "два процента");
        assert_eq!(normalize("15 %"), "пятнадцать процентов");
        assert_eq!(normalize("21 %"), "двадцать один процент");
        assert_eq!(normalize("11 %"), "одиннадцать процентов");
    }

    #[test]
    fn abbreviations_are_expanded() {
        assert_eq!(normalize("и т.д."), "и так далее");
        assert_eq!(normalize("т.е. это"), "то есть это");
        assert_eq!(normalize("5 руб."), "пять рублей");
        assert_eq!(normalize("№ 5"), "номер пять");
    }

    #[test]
    fn markup_is_removed() {
        assert_eq!(normalize("**важно** и `код`"), "важно и код");
        assert_eq!(normalize("# Заголовок"), "Заголовок");
        assert_eq!(normalize("- пункт"), "пункт");
        assert_eq!(
            normalize("см. [документ](https://example.com)"),
            "см. документ"
        );
        assert_eq!(normalize("```\nlet x = 1;\n```"), "");
    }

    #[test]
    fn latin_name_is_pronounced_in_russian() {
        let started = std::time::Instant::now();
        assert_eq!(
            normalize("Я ALICE, твой ассистент."),
            "Я Алиса, твой ассистент."
        );
        assert_eq!(normalize("Alice на связи"), "Алиса на связи");
        assert_eq!(normalize("A.L.I.C.E. готова."), "Алиса готова.");
        assert_eq!(normalize("A.L.I.C.E на связи"), "Алиса на связи");
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
    }

    #[test]
    fn comma_has_no_leading_space() {
        assert_eq!(normalize("это — пример , дальше"), "это — пример, дальше");
    }

    #[test]
    fn numbers_inside_words_are_kept() {
        assert_eq!(normalize("Qwen3-4B"), "Qwen3-4B");
        assert_eq!(normalize("v5_ru"), "v5_ru");
    }

    #[test]
    fn normalize_is_idempotent_for_words() {
        let once = normalize("Встреча 12.10.2026 в 14:30, скидка 15 %.");
        let twice = normalize(&once);
        assert_eq!(once, twice);
    }

    #[test]
    fn segmentation_keeps_colon_and_semicolon() {
        let phrases = segment("Первая мысль: вторая часть; и ещё немного.");
        assert_eq!(phrases.len(), 1);
        assert_eq!(
            phrases[0].text,
            "Первая мысль: вторая часть; и ещё немного."
        );
    }

    #[test]
    fn short_sentences_are_merged_for_prosody() {
        let phrases = segment("Первое. Второе. Третье.");
        assert_eq!(phrases.len(), 1);
        assert_eq!(phrases[0].text, "Первое. Второе. Третье.");
    }

    #[test]
    fn segmentation_marks_paragraph_pauses() {
        let phrases = segment("Первое предложение. Второе.\n\nНовый абзац.");
        assert_eq!(phrases.len(), 2);
        assert_eq!(phrases[0].text, "Первое предложение. Второе.");
        assert_eq!(phrases[0].pause_after_ms, PARAGRAPH_PAUSE_MS);
        assert_eq!(phrases[1].text, "Новый абзац.");
    }

    #[test]
    fn ellipsis_stays_inside_the_phrase() {
        let phrases = segment("Подожди... сейчас.");
        assert_eq!(phrases.len(), 1);
        assert_eq!(phrases[0].text, "Подожди... сейчас.");
    }

    #[test]
    fn long_sentence_is_split_by_words() {
        let long = "слово ".repeat(80);
        let phrases = segment(&long);
        assert!(phrases.len() > 1);
        for phrase in &phrases {
            assert!(phrase.text.chars().count() <= MAX_PHRASE_CHARS);
        }
    }

    #[test]
    fn empty_text_gives_no_phrases() {
        assert!(segment("   \n\n  ").is_empty());
    }

    #[test]
    fn ssml_wraps_text_with_prosody_and_breaks() {
        let phrases = ssml_chunks("Привет! Как дела?", 95, -5);
        assert_eq!(phrases.len(), 1);
        let text = &phrases[0].text;
        assert!(
            text.starts_with("<speak><prosody rate=\"95%\" pitch=\"-5%\">"),
            "{text}"
        );
        assert!(text.contains("<break time=\"180ms\"/>"), "{text}");
        assert!(text.ends_with("</prosody></speak>"), "{text}");
        assert!(phrases[0].pause_after_ms == PARAGRAPH_PAUSE_MS);
    }

    #[test]
    fn ssml_keeps_paragraphs_apart() {
        let phrases = ssml_chunks("Первый абзац.\n\nВторой абзац.", 100, 0);
        assert_eq!(phrases.len(), 2);
        assert!(!phrases[0].text.contains("<break"), "{}", phrases[0].text);
        assert!(!phrases[1].text.contains("pitch"), "{}", phrases[1].text);
        assert_eq!(phrases[0].pause_after_ms, PARAGRAPH_PAUSE_MS);
    }

    #[test]
    fn ssml_escapes_markup() {
        assert_eq!(escape_ssml("<b> & </b>"), "&lt;b&gt; &amp; &lt;/b&gt;");
    }

    #[test]
    fn plain_text_removes_ssml_for_fallback_engines() {
        let started = std::time::Instant::now();
        assert_eq!(
            plain_from_ssml(
                "<speak><prosody rate=\"95%\">Привет &amp; пока.<break time=\"180ms\"/> Как дела?</prosody></speak>"
            ),
            "Привет & пока. Как дела?"
        );
        assert!(started.elapsed() < std::time::Duration::from_millis(100));
    }
}
