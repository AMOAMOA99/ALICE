//! Версии и требования совместимости (Шаг 10.1/10.2).
//!
//! Минимальная, но настоящая семантика: `major.minor.patch`, требования
//! вида `^1.2.3`, `~1.2`, `=1.2.3`, `>=1.0, <2.0`, `*`.
//! Это не имитация: сравнение и границы реализованы и проверены тестами.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Ошибка разбора версии или требования.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VersionError {
    /// Пустая строка.
    #[error("пустая версия")]
    Empty,
    /// Не удалось разобрать компонент.
    #[error("некорректная версия '{0}'")]
    Invalid(String),
    /// Пустое требование.
    #[error("пустое требование версии")]
    EmptyReq,
}

/// Версия `major.minor.patch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Version {
    /// Основная версия.
    pub major: u64,
    /// Дополнительная версия.
    pub minor: u64,
    /// Патч.
    pub patch: u64,
}

impl Version {
    /// Создать версию.
    pub fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Разобрать версию (`1`, `1.2`, `1.2.3`).
    ///
    /// # Errors
    /// `VersionError` при пустой или некорректной строке.
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(VersionError::Empty);
        }
        let mut parts = text.split('.');
        let major = parse_number(parts.next(), text)?;
        let minor = match parts.next() {
            Some(p) => parse_number(Some(p), text)?,
            None => 0,
        };
        let patch = match parts.next() {
            Some(p) => parse_number(Some(p), text)?,
            None => 0,
        };
        if parts.next().is_some() {
            return Err(VersionError::Invalid(text.to_string()));
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }
}

fn parse_number(part: Option<&str>, whole: &str) -> Result<u64, VersionError> {
    let part = part.unwrap_or("").trim();
    if part.is_empty() || !part.chars().all(|c| c.is_ascii_digit()) {
        return Err(VersionError::Invalid(whole.to_string()));
    }
    part.parse::<u64>()
        .map_err(|_| VersionError::Invalid(whole.to_string()))
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Отдельное сравнение внутри требования.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Comparator {
    Caret(Version),
    Tilde(Version),
    Exact(Version),
    Gte(Version),
    Gt(Version),
    Lte(Version),
    Lt(Version),
}

impl Comparator {
    fn matches(&self, v: &Version) -> bool {
        match self {
            Self::Exact(base) => v == base,
            Self::Gte(base) => v >= base,
            Self::Gt(base) => v > base,
            Self::Lte(base) => v <= base,
            Self::Lt(base) => v < base,
            Self::Caret(base) => *v >= *base && *v < caret_upper(base),
            Self::Tilde(base) => *v >= *base && *v < tilde_upper(base),
        }
    }

    fn describe(&self) -> String {
        match self {
            Self::Exact(v) => format!("={v}"),
            Self::Gte(v) => format!(">={v}"),
            Self::Gt(v) => format!(">{v}"),
            Self::Lte(v) => format!("<={v}"),
            Self::Lt(v) => format!("<{v}"),
            Self::Caret(v) => format!("^{v}"),
            Self::Tilde(v) => format!("~{v}"),
        }
    }
}

/// Верхняя граница совместимой версии для `^`.
fn caret_upper(base: &Version) -> Version {
    if base.major > 0 {
        Version::new(base.major + 1, 0, 0)
    } else if base.minor > 0 {
        Version::new(0, base.minor + 1, 0)
    } else {
        Version::new(0, 0, base.patch + 1)
    }
}

/// Верхняя граница совместимой версии для `~`.
fn tilde_upper(base: &Version) -> Version {
    Version::new(base.major, base.minor + 1, 0)
}

/// Требование к версии (набор сравнений, объединённых «И»).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReq {
    comparators: Vec<Comparator>,
    any: bool,
    original: String,
}

impl VersionReq {
    /// Любая версия (`*`).
    pub fn any() -> Self {
        Self {
            comparators: Vec::new(),
            any: true,
            original: "*".to_string(),
        }
    }

    /// Разобрать требование.
    ///
    /// # Errors
    /// `VersionError` при пустом или некорректном требовании.
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(VersionError::EmptyReq);
        }
        if text == "*" {
            return Ok(Self::any());
        }
        let mut comparators = Vec::new();
        for raw in text.split(',') {
            let raw = raw.trim();
            if raw.is_empty() {
                continue;
            }
            comparators.push(parse_comparator(raw)?);
        }
        if comparators.is_empty() {
            return Err(VersionError::EmptyReq);
        }
        Ok(Self {
            comparators,
            any: false,
            original: text.to_string(),
        })
    }

    /// Удовлетворяет ли версия требованию.
    pub fn matches(&self, version: &Version) -> bool {
        self.any || self.comparators.iter().all(|c| c.matches(version))
    }
}

fn parse_comparator(raw: &str) -> Result<Comparator, VersionError> {
    if let Some(rest) = raw.strip_prefix(">=") {
        return Ok(Comparator::Gte(Version::parse(rest)?));
    }
    if let Some(rest) = raw.strip_prefix("<=") {
        return Ok(Comparator::Lte(Version::parse(rest)?));
    }
    if let Some(rest) = raw.strip_prefix('>') {
        return Ok(Comparator::Gt(Version::parse(rest)?));
    }
    if let Some(rest) = raw.strip_prefix('<') {
        return Ok(Comparator::Lt(Version::parse(rest)?));
    }
    if let Some(rest) = raw.strip_prefix('=') {
        return Ok(Comparator::Exact(Version::parse(rest)?));
    }
    if let Some(rest) = raw.strip_prefix('^') {
        return Ok(Comparator::Caret(Version::parse(rest)?));
    }
    if let Some(rest) = raw.strip_prefix('~') {
        return Ok(Comparator::Tilde(Version::parse(rest)?));
    }
    // Без префикса — семантика «^» (как по умолчанию в Cargo).
    Ok(Comparator::Caret(Version::parse(raw)?))
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.any {
            return write!(f, "*");
        }
        let parts: Vec<String> = self.comparators.iter().map(Comparator::describe).collect();
        write!(f, "{}", parts.join(", "))
    }
}

impl VersionReq {
    /// Исходная строка требования.
    pub fn as_str(&self) -> &str {
        &self.original
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(Version::parse("1.2.3").unwrap(), Version::new(1, 2, 3));
        assert_eq!(Version::parse("1.2").unwrap(), Version::new(1, 2, 0));
        assert_eq!(Version::parse(" 2 ").unwrap(), Version::new(2, 0, 0));
        assert!(Version::parse("").is_err());
        assert!(Version::parse("1.x").is_err());
        assert!(Version::parse("1.2.3.4").is_err());
        assert_eq!(Version::new(1, 2, 3).to_string(), "1.2.3");
    }

    #[test]
    fn caret_and_tilde_bounds() {
        let caret = VersionReq::parse("^1.2.3").unwrap();
        assert!(caret.matches(&Version::new(1, 2, 3)));
        assert!(caret.matches(&Version::new(1, 9, 0)));
        assert!(!caret.matches(&Version::new(2, 0, 0)));
        assert!(!caret.matches(&Version::new(1, 2, 2)));

        // Специальные случаи нулевой мажорной версии.
        let zero = VersionReq::parse("^0.2.3").unwrap();
        assert!(zero.matches(&Version::new(0, 2, 9)));
        assert!(!zero.matches(&Version::new(0, 3, 0)));

        let tilde = VersionReq::parse("~1.2").unwrap();
        assert!(tilde.matches(&Version::new(1, 2, 5)));
        assert!(!tilde.matches(&Version::new(1, 3, 0)));
    }

    #[test]
    fn ranges_and_any() {
        let range = VersionReq::parse(">=1.0.0, <2.0.0").unwrap();
        assert!(range.matches(&Version::new(1, 0, 0)));
        assert!(range.matches(&Version::new(1, 9, 9)));
        assert!(!range.matches(&Version::new(2, 0, 0)));
        assert!(VersionReq::any().matches(&Version::new(99, 0, 0)));
        assert!(VersionReq::parse("*")
            .unwrap()
            .matches(&Version::new(0, 0, 1)));
        assert!(VersionReq::parse("=").is_err());
        assert!(VersionReq::parse("").is_err());
    }

    #[test]
    fn bare_version_is_caret_compatible() {
        let req = VersionReq::parse("1.2").unwrap();
        assert!(req.matches(&Version::new(1, 5, 0)));
        assert!(!req.matches(&Version::new(2, 0, 0)));
        assert_eq!(req.to_string(), "^1.2.0");
    }
}
