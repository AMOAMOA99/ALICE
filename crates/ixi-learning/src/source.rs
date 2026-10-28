//! Источники знаний и их нарезка на чанки.
//!
//! Источник — это файл или страница, из которой набираются знания. Он
//! режется на чанки ([`chunk_text`]), и по ним потом ищут в `ixi-memory`.
//!
//! Нарезка живёт здесь, а не в хранилище: как резать текст — это решение о
//! смысле, а не о SQLite.

use crate::skill::Trust;

/// Источник данных автономного обучения.
///
/// Реестр хранит происхождение, лицензию, уровень доверия, контрольную сумму
/// и статус обработки. Это только каталог: сам сбор и индексация выполняется
/// планировщиком простоя, а не этим вызовом.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningSource {
    /// Идентификатор в реестре.
    pub id: i64,
    /// URI источника (путь, URL, репозиторий, API).
    pub uri: String,
    /// Категория: local_file, web, code_repo, api, dataset, …
    pub kind: String,
    /// Человекочитаемое название.
    pub title: String,
    /// Лицензионные ограничения (если известны).
    pub license: String,
    /// Уровень доверия содержимому.
    pub trust: Trust,
    /// Контрольная сумма проиндексированного содержимого.
    pub checksum: String,
    /// Статус обработки: registered → indexing → indexed | error.
    pub status: String,
    /// Когда добавлен.
    pub added_at_ms: i64,
    /// Когда последний раз индексирован.
    pub last_indexed_at_ms: Option<i64>,
    /// Сколько фрагментов индекса сохранено.
    pub chunks: i64,
}

/// Фрагмент индекса источника (локальный текст, без векторов).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LearningChunk {
    /// Идентификатор фрагмента.
    pub id: i64,
    /// Источник.
    pub source_id: i64,
    /// Порядковый номер внутри источника.
    pub ordinal: i64,
    /// Текст фрагмента.
    pub text: String,
    /// Контрольная сумма фрагмента.
    pub checksum: String,
    /// Когда создан.
    pub created_at_ms: i64,
}

/// Результат ручной индексации: источник, число фрагментов и символов.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIndexReport {
    /// Обновлённый источник.
    pub source: LearningSource,
    /// Число фрагментов.
    pub chunks: usize,
    /// Суммарное число символов.
    pub characters: usize,
}

/// Разбить текст на фрагменты не длиннее `max_chars`, по строкам и абзацам.
///
/// Режется по смыслу: абзац и строка — границы, которые видит человек.
/// Длинная строка без границ режется по символам, а не по байтам: рваный
/// UTF-8 в индексе читается как порча текста.
pub fn chunk_text(text: &str, max_chars: usize) -> Vec<String> {
    let max_chars = max_chars.max(80);
    let mut chunks = Vec::new();
    let mut current = String::new();
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !current.trim().is_empty() {
                chunks.push(current.trim().to_string());
                current.clear();
            }
            continue;
        }
        if current.chars().count() + line.chars().count() + 1 > max_chars {
            if !current.trim().is_empty() {
                chunks.push(current.trim().to_string());
                current.clear();
            }
            if line.chars().count() > max_chars {
                let mut buffer = String::new();
                for character in line.chars() {
                    buffer.push(character);
                    if buffer.chars().count() >= max_chars {
                        chunks.push(buffer.trim().to_string());
                        buffer.clear();
                    }
                }
                current = buffer;
                continue;
            }
        }
        if !current.is_empty() {
            current.push('\n');
        }
        current.push_str(line);
    }
    if !current.trim().is_empty() {
        chunks.push(current.trim().to_string());
    }
    chunks.retain(|chunk| !chunk.is_empty());
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_split_long_lines_without_breaking_utf8() {
        // Режем по символам, а не по байтам: кириллица в байтах вдвое шире,
        // и срез по байту дал бы панику вместо чанка.
        let text = "абвгдеёжзийклмнопрстуфхцчшщъыьэюя ".repeat(20);
        let chunks = chunk_text(&text, 100);
        assert!(chunks.len() > 1, "{chunks:?}");
        assert!(chunks.iter().all(|chunk| chunk.chars().count() <= 100));
        assert!(chunks.iter().all(|chunk| !chunk.trim().is_empty()));
    }

    #[test]
    fn paragraphs_are_kept_whole_when_they_fit() {
        // Абзац — смысловая единица: если он влезает, резать его незачем.
        let text = "первый абзац\n\nвторой абзац";
        assert_eq!(chunk_text(text, 200), vec!["первый абзац", "второй абзац"]);
    }
}
