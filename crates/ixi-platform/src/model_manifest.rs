//! Манифест моделей из релиза: «что новее» без догадок.
//!
//! Источник — тот же GitHub-релиз, что и у обновления кода, но файл другой:
//! `models.json`. Код обновляется только по подписи minisign; манифест меняет
//! **модели**, а не код, поэтому подпись кода здесь не подменяется.
//!
//! Три правила, без которых проверка была бы вредной:
//!
//! 1. **Нет источника — так и говорим.** Пока релиз не опубликован, ответ —
//!    [`UpdateError::Unavailable`], а не «актуальная версия» из воздуха.
//! 2. **Размер и SHA-256 обязательны.** Модель без хеша нельзя проверить, а
//!    «скачали что-то похожее» — не обновление.
//! 3. **Ссылка только `https`.** Манифест приходит из доверенного релиза, но
//!    ошибка в нём не должна превращаться в загрузку по `file:` или `http:`.

use serde::Deserialize;

use crate::update_source::{download_bytes, UpdateError, UpdateSource};

/// Имя манифеста моделей в релизе.
pub const MODELS_ASSET: &str = "models.json";

/// Поддерживаемая версия схемы манифеста.
pub const MANIFEST_SCHEMA: u32 = 1;

/// Предел размера манифеста (256 КиБ): список моделей не бывает большим.
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// Манифест моделей.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ModelsManifest {
    /// Версия схемы манифеста.
    pub version: u32,
    /// Модели, которые предлагает релиз.
    pub models: Vec<ModelRelease>,
}

/// Одна модель в манифесте.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRelease {
    /// Идентификатор из каталога (`qwen3.5-9b-abliterated-q4`, `qwen3-4b-abliterated-q4`).
    pub id: String,
    /// Имя файла без каталогов.
    pub file: String,
    /// Точный размер файла в байтах.
    pub size_bytes: u64,
    /// Адрес загрузки, только `https`.
    pub url: String,
    /// SHA-256 файла в hex.
    pub sha256: String,
}

impl ModelsManifest {
    /// Разобрать и проверить манифест.
    ///
    /// # Errors
    /// Неизвестная версия схемы, пустой список, недопустимое имя файла,
    /// не-`https` адрес, отсутствующий или неверный SHA-256, повторы.
    pub fn from_json(text: &str) -> Result<Self, UpdateError> {
        let manifest: Self = serde_json::from_str(text)
            .map_err(|error| UpdateError::Invalid(format!("манифест моделей: {error}")))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Проверить обязательные поля.
    ///
    /// # Errors
    /// То же, что у [`ModelsManifest::from_json`], без разбора JSON.
    pub fn validate(&self) -> Result<(), UpdateError> {
        if self.version != MANIFEST_SCHEMA {
            return Err(UpdateError::Invalid(format!(
                "версия манифеста моделей {} не поддерживается (ожидается {MANIFEST_SCHEMA})",
                self.version
            )));
        }
        if self.models.is_empty() {
            return Err(UpdateError::Invalid("манифест моделей пуст".to_string()));
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut files = std::collections::BTreeSet::new();
        for model in &self.models {
            if model.id.trim().is_empty() {
                return Err(UpdateError::Invalid(
                    "модель без идентификатора".to_string(),
                ));
            }
            if !ids.insert(model.id.as_str()) {
                return Err(UpdateError::Invalid(format!(
                    "модель «{}» указана дважды",
                    model.id
                )));
            }
            if !files.insert(model.file.as_str()) {
                return Err(UpdateError::Invalid(format!(
                    "файл «{}» указан дважды",
                    model.file
                )));
            }
            if model.file.is_empty()
                || model.file.contains('/')
                || model.file.contains('\\')
                || model.file.contains("..")
                || model.file.contains(':')
            {
                return Err(UpdateError::Invalid(format!(
                    "недопустимое имя файла модели: «{}»",
                    model.file
                )));
            }
            if model.size_bytes == 0 {
                return Err(UpdateError::Invalid(format!(
                    "у модели «{}» нулевой размер",
                    model.id
                )));
            }
            if !model.url.starts_with("https://") {
                return Err(UpdateError::Invalid(format!(
                    "адрес модели «{}» не https: «{}»",
                    model.id, model.url
                )));
            }
            let hash = model.sha256.trim();
            if hash.len() != 64 || !hash.chars().all(|symbol| symbol.is_ascii_hexdigit()) {
                return Err(UpdateError::Invalid(format!(
                    "у модели «{}» не SHA-256: «{}»",
                    model.id, model.sha256
                )));
            }
        }
        Ok(())
    }
}

/// Прочитать манифест моделей из последнего релиза.
///
/// Возвращает тег релиза и разобранный манифест: тег нужен человеку, чтобы
/// понимать, откуда взялись «новые» модели.
///
/// # Errors
/// Нет сети или релиза; в релизе нет `models.json`; манифест не разобран или
/// не прошёл проверку.
pub fn fetch(source: &UpdateSource) -> Result<(String, ModelsManifest), UpdateError> {
    let release = source.latest_release()?;
    let asset = release
        .assets
        .iter()
        .find(|asset| asset.name == MODELS_ASSET)
        .ok_or_else(|| {
            UpdateError::Unavailable(format!("в релизе {} нет {MODELS_ASSET}", release.version))
        })?;
    let bytes = download_bytes(source, asset, MAX_MANIFEST_BYTES)?;
    let text = String::from_utf8(bytes)
        .map_err(|error| UpdateError::Invalid(format!("манифест моделей не UTF-8: {error}")))?;
    let manifest = ModelsManifest::from_json(&text)?;
    Ok((release.version, manifest))
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

    use super::*;

    const GOOD: &str = r#"{
      "version": 1,
      "models": [
        {
          "id": "qwen3.5-9b-abliterated-q4",
          "file": "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
          "sizeBytes": 6442450944,
          "url": "https://example.test/Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
          "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        }
      ]
    }"#;

    #[test]
    fn a_good_manifest_is_accepted() {
        let manifest = ModelsManifest::from_json(GOOD).unwrap();
        assert_eq!(manifest.models.len(), 1);
        assert_eq!(manifest.models[0].id, "qwen3.5-9b-abliterated-q4");
    }

    #[test]
    fn a_manifest_without_hash_is_rejected() {
        let text = GOOD.replace(
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "",
        );
        let error = ModelsManifest::from_json(&text).unwrap_err();
        assert!(error.to_string().contains("SHA-256"), "{error}");
    }

    #[test]
    fn http_and_path_traversal_are_rejected() {
        let http = GOOD.replace("https://example.test", "http://example.test");
        assert!(ModelsManifest::from_json(&http).is_err());

        let traversal = GOOD.replace(
            "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
            "../escape.gguf",
        );
        assert!(ModelsManifest::from_json(&traversal).is_err());
    }

    #[test]
    fn unknown_schema_version_is_rejected() {
        let text = GOOD.replace("\"version\": 1", "\"version\": 99");
        let error = ModelsManifest::from_json(&text).unwrap_err();
        assert!(error.to_string().contains("версия"), "{error}");
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let mut manifest = ModelsManifest::from_json(GOOD).unwrap();
        let duplicate = manifest.models[0].clone();
        manifest.models.push(duplicate);
        let error = manifest.validate().unwrap_err();
        assert!(error.to_string().contains("дважды"), "{error}");
    }
}
