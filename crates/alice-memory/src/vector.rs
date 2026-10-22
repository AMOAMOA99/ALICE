//! Локальный векторный поиск по памяти (Этап 9).
//!
//! Эмбеддинг — детерминированный hashing bag-of-words (слова + пары слов),
//! без нейромодели и без загрузки весов. Это честный лексический базлайн:
//! он находит похожие формулировки, но не понимает синонимы. Интерфейс
//! `embed`/`cosine` позволяет позже заменить источник векторов, не меняя
//! вызывающий код.

use crate::db::{DbError, MemoryDb};
use crate::long_term::MemoryEntry;

/// Размерность вектора.
pub const DIMS: usize = 256;

/// FNV-1a: стабильный хэш между запусками.
fn hash64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Нормализованные токены: буквы/цифры в нижнем регистре.
fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(ToString::to_string)
        .collect()
}

fn add_term(vector: &mut [f32], term: &str, weight: f32) {
    if term.is_empty() {
        return;
    }
    let hash = hash64(term.as_bytes());
    let index = (hash as usize) % vector.len();
    let sign = if hash & (1 << 63) == 0 { 1.0 } else { -1.0 };
    vector[index] += sign * weight;
}

/// Эмбеддинг текста: слова и пары слов, L2-нормализация.
pub fn embed(text: &str) -> Vec<f32> {
    let mut vector = vec![0.0_f32; DIMS];
    let tokens = tokens(text);
    for token in &tokens {
        add_term(&mut vector, token, 1.0);
    }
    for pair in tokens.windows(2) {
        add_term(&mut vector, &format!("{} {}", pair[0], pair[1]), 0.5);
    }
    let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > 0.0 {
        for value in &mut vector {
            *value /= norm;
        }
    }
    vector
}

/// Косинусная близость нормализованных векторов.
pub fn cosine(left: &[f32], right: &[f32]) -> f32 {
    left.iter()
        .zip(right)
        .map(|(a, b)| a * b)
        .sum::<f32>()
        .clamp(-1.0, 1.0)
}

/// Запись с оценкой близости.
#[derive(Debug, Clone)]
pub struct ScoredEntry {
    /// Запись памяти.
    pub entry: MemoryEntry,
    /// Косинусная близость к запросу.
    pub score: f32,
}

impl MemoryDb {
    /// Похожие активные записи по hashing-эмбеддингу.
    ///
    /// Возвращает только записи с положительной близостью, по убыванию.
    ///
    /// # Errors
    /// Ошибка SQLite.
    pub fn semantic_search(&self, query: &str, limit: usize) -> Result<Vec<ScoredEntry>, DbError> {
        let query_vector = embed(query);
        if query_vector.iter().all(|value| *value == 0.0) {
            return Ok(Vec::new());
        }
        let mut scored: Vec<ScoredEntry> = self
            .entries(None, false)?
            .into_iter()
            .map(|entry| {
                let score = cosine(
                    &query_vector,
                    &embed(&format!("{} {}", entry.key, entry.value)),
                );
                ScoredEntry { entry, score }
            })
            .filter(|item| item.score > 0.0)
            .collect();
        scored.sort_by(|left, right| {
            right
                .score
                .partial_cmp(&left.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| right.entry.updated_at_ms.cmp(&left.entry.updated_at_ms))
        });
        scored.truncate(limit.clamp(1, 100));
        Ok(scored)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::long_term::{CATEGORY_APPS, CATEGORY_PREFERENCES};

    #[test]
    fn similar_entries_rank_above_unrelated() {
        let db = MemoryDb::open_in_memory().unwrap();
        db.remember(CATEGORY_PREFERENCES, "theme", "dark mode", "user")
            .unwrap();
        db.remember(CATEGORY_APPS, "browser", "firefox", "user")
            .unwrap();

        let hits = db.semantic_search("dark theme", 10).unwrap();
        assert_eq!(hits[0].entry.key, "theme");
        assert!(hits[0].score > 0.0);
        assert!(hits.windows(2).all(|pair| pair[0].score >= pair[1].score));
        assert!(db.semantic_search("   ", 10).unwrap().is_empty());

        let same = embed("dark mode");
        assert!((cosine(&same, &same) - 1.0).abs() < 1e-5);
    }
}
