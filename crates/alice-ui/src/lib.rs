//! Библиотечная часть интерфейса ALICE.
//!
//! Здесь живут модули, которые должны быть проверяемы тестами без запуска
//! окна: тема, анимация, микрофон и распознавание речи. Сам интерфейс —
//! бинарник `alice-ui` (`src/main.rs`).

pub mod agent;
pub mod audio;
pub mod motion;
pub mod recognizer;
pub mod theme;
pub mod vision;
