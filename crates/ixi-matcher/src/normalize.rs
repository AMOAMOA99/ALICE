//! Приведение фразы к виду, по которому сравниваются правила.
//!
//! # Зачем это отдельный шаг
//!
//! Распознанная речь приходит с пунктуацией, в разном регистре и с числами
//! словами. Правило, написанное под «громкость 50», не совпадёт с «Громкость
//! пятьдесят!», хотя человек сказал одно и то же. Нормализация убирает эти
//! различия **до** сравнения, поэтому словарь остаётся коротким: в нём нет
//! ни одного варианта «на всякий случай».
//!
//! # Что именно меняется
//!
//! * регистр — к нижнему;
//! * `ё` → `е` (распознавание не различает их устойчиво);
//! * пунктуация и прочие не-буквы — в пробел, пробелы схлопываются;
//! * числа словами — в цифры: «двадцать пять» → «25».
//!
//! Обратного преобразования нет: нормализация нужна только для сравнения, а
//! ответ собирается из исходной фразы.

/// Привести фразу к виду для сравнения с правилами.
///
/// Пустая строка на входе даёт пустую строку: правил, совпадающих с пустотой,
/// быть не может.
pub fn normalize(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    for symbol in text.chars() {
        let lower = symbol.to_lowercase().next().unwrap_or(symbol);
        let lower = if lower == 'ё' { 'е' } else { lower };
        if lower.is_alphanumeric() {
            cleaned.push(lower);
        } else {
            cleaned.push(' ');
        }
    }
    let collapsed: Vec<&str> = cleaned.split_whitespace().collect();
    let joined = collapsed.join(" ");
    numbers_to_digits(&joined)
}

/// Заменить последовательности числительных цифрами.
///
/// Русские числительные складываются: «сто двадцать пять» — это 100 + 20 + 5.
/// Сложение идёт, пока следующее слово меньше предыдущего; иначе начинается
/// новое число. Этого достаточно для чисел до 999, которые встречаются в
/// командах («громкость пятьдесят»), и не требует словаря падежей.
fn numbers_to_digits(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    // Текущее число: сумма и последнее слагаемое.
    let mut current: Option<(u32, u32)> = None;

    for word in text.split_whitespace() {
        match number_word(word) {
            Some(value) => match current {
                Some((sum, last)) if value < last => current = Some((sum + value, value)),
                Some((sum, _)) => {
                    out.push(sum.to_string());
                    current = Some((value, value));
                }
                None => current = Some((value, value)),
            },
            None => {
                if let Some((sum, _)) = current.take() {
                    out.push(sum.to_string());
                }
                out.push(word.to_string());
            }
        }
    }
    if let Some((sum, _)) = current {
        out.push(sum.to_string());
    }
    out.join(" ")
}

/// Значение числительного, если слово им является.
fn number_word(word: &str) -> Option<u32> {
    Some(match word {
        "ноль" => 0,
        "один" | "одна" | "одно" => 1,
        "два" | "две" => 2,
        "три" => 3,
        "четыре" => 4,
        "пять" => 5,
        "шесть" => 6,
        "семь" => 7,
        "восемь" => 8,
        "девять" => 9,
        "десять" => 10,
        "одиннадцать" => 11,
        "двенадцать" => 12,
        "тринадцать" => 13,
        "четырнадцать" => 14,
        "пятнадцать" => 15,
        "шестнадцать" => 16,
        "семнадцать" => 17,
        "восемнадцать" => 18,
        "девятнадцать" => 19,
        "двадцать" => 20,
        "тридцать" => 30,
        "сорок" => 40,
        "пятьдесят" => 50,
        "шестьдесят" => 60,
        "семьдесят" => 70,
        "восемьдесят" => 80,
        "девяносто" => 90,
        "сто" => 100,
        "двести" => 200,
        "триста" => 300,
        "четыреста" => 400,
        "пятьсот" => 500,
        "шестьсот" => 600,
        "семьсот" => 700,
        "восемьсот" => 800,
        "девятьсот" => 900,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn case_punctuation_and_spaces_do_not_matter() {
        assert_eq!(normalize("  Который   ЧАС?! "), "который час");
        assert_eq!(normalize("Открой, блокнот!"), "открой блокнот");
    }

    #[test]
    fn yo_and_ye_are_the_same_letter() {
        assert_eq!(normalize("Ещё раз"), "еще раз");
    }

    #[test]
    fn numbers_in_words_become_digits() {
        assert_eq!(normalize("громкость пятьдесят"), "громкость 50");
        assert_eq!(
            normalize("таймер на двадцать пять минут"),
            "таймер на 25 минут"
        );
        assert_eq!(normalize("сто двадцать пять"), "125");
    }

    #[test]
    fn two_numbers_in_a_row_stay_separate() {
        assert_eq!(normalize("пять и десять"), "5 и 10");
    }

    #[test]
    fn an_empty_phrase_stays_empty() {
        assert_eq!(normalize(""), "");
        assert_eq!(normalize("   "), "");
        assert_eq!(normalize("!!!"), "");
    }
}
