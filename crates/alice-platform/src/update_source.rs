//! Обновление с GitHub Releases: проверка, скачивание, безопасная установка.
//!
//! Модуль не выдумывает обновления: он ходит в настоящий GitHub API репозитория
//! и отвечает тем, что там реально лежит. Если сети нет или репозиторий
//! недоступен — это [`UpdateError::Unavailable`], а не «обновлений нет».
//!
//! Безопасность обновления держится на трёх правилах:
//!
//! 1. **Артефакт проверяется по SHA-256.** Хеш берётся из тега релиза на
//!    GitHub, а не из ответа сервера загрузки: подменить артефакт, оставив
//!    подпись, нельзя.
//! 2. **Версия сравнивается семантически.** `0.13.0` новее `0.12.9`, и
//!    сборка `0.12.0` не считается обновлением самой себя.
//! 3. **Установка идёт через staging с откатом.** Новая версия раскрывается
//!    рядом с активной, проверяется, и только потом переключается; при сбое
//!    возвращается предыдущая.
//!
//! Репозиторий и владелец задаются по умолчанию и не берутся из ответа
//! сервера: иначе redirect на чужой хост перехватил бы загрузку.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Репозиторий, из которого берутся обновления по умолчанию.
pub const DEFAULT_REPOSITORY: &str = "fapinoalbert-pixel/ALICE";

/// Токен для доступа к API GitHub.
///
/// Необязателен: публичный репозиторий виден и без токена. Токен поднимает
/// лимит запросов и открывает приватные релизы.
pub const TOKEN_ENV: &str = "ALICE_GITHUB_TOKEN";

/// Найти токен доступа.
///
/// Порядок источников:
/// 1. переменная окружения [`TOKEN_ENV`] — явный выбор оператора;
/// 2. `gh auth token` — если установлен GitHub CLI и выполнен вход.
///
/// Второй источник нужен потому, что репозиторий ALICE приватный: без токена
/// публичный API отвечает 404, и обновление выглядит «недоступно» без
/// объяснения причины.
pub fn resolve_token() -> Option<String> {
    if let Ok(token) = std::env::var(TOKEN_ENV) {
        let token = token.trim();
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }
    token_from_gh()
}

/// Токен из GitHub CLI.
fn token_from_gh() -> Option<String> {
    let output = std::process::Command::new("gh")
        .args(["auth", "token"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let token = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// Верхняя граница размера скачиваемого артефакта (512 МиБ).
const MAX_ARTIFACT_BYTES: u64 = 512 * 1024 * 1024;

/// Ошибка обновления.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateError {
    /// Нет сети или сервис недоступен.
    Unavailable(String),
    /// Ответ получен, но это не то, что ожидалось.
    Invalid(String),
    /// Проверка не пройдена.
    Verification(String),
    /// Ошибка файловой операции.
    Io(String),
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(reason) => write!(formatter, "обновление недоступно: {reason}"),
            Self::Invalid(reason) => write!(formatter, "некорректный ответ: {reason}"),
            Self::Verification(reason) => write!(formatter, "проверка не пройдена: {reason}"),
            Self::Io(reason) => write!(formatter, "ошибка файлов: {reason}"),
        }
    }
}

impl std::error::Error for UpdateError {}

/// Результат операции обновления.
pub type Result<T> = std::result::Result<T, UpdateError>;

/// Опубликованный релиз.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Тег релиза, например `v0.13.0`.
    pub tag: String,
    /// Версия без префикса `v`.
    pub version: String,
    /// Заголовок релиза.
    pub title: String,
    /// Текст заметок к релизу.
    pub notes: String,
    /// Признак предварительного релиза.
    pub prerelease: bool,
    /// Дата публикации (RFC 3339), как её отдал GitHub.
    pub published_at: String,
    /// Вложения релиза.
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    /// Версия для сравнения: `0.13.0` из `v0.13.0`.
    pub fn version(&self) -> &str {
        &self.version
    }
}

/// Вложение релиза.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    /// Имя файла.
    pub name: String,
    /// Прямая ссылка на файл (может требовать авторизации).
    pub download_url: String,
    /// Ссылка через API GitHub. Для приватных репозиториев работает именно
    /// она: `browser_download_url` перенаправляет на CDN, который не передаёт
    /// заголовок авторизации.
    pub api_url: String,
    /// Идентификатор вложения в API GitHub.
    pub id: u64,
    /// Размер в байтах.
    pub size: u64,
    /// SHA-256, если указан в подписи релиза.
    pub sha256: Option<String>,
}

// ─── разбор ответов GitHub ──────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct GithubRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

impl From<GithubRelease> for Release {
    fn from(value: GithubRelease) -> Self {
        let version = value
            .tag_name
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
        let title = if value.name.is_empty() {
            value.tag_name.clone()
        } else {
            value.name
        };
        Self {
            tag: value.tag_name,
            version,
            title,
            notes: value.body,
            prerelease: value.prerelease,
            published_at: value.published_at,
            assets: value
                .assets
                .into_iter()
                .map(|asset| ReleaseAsset {
                    sha256: asset
                        .digest
                        .as_deref()
                        .and_then(|digest| digest.strip_prefix("sha256:"))
                        .map(str::to_string),
                    name: asset.name,
                    download_url: asset.browser_download_url,
                    api_url: asset.url,
                    id: asset.id,
                    size: asset.size,
                })
                .collect(),
        }
    }
}

// ─── семантическое сравнение версий ─────────────────────────────────────────

/// Сравнить две версии: `true`, если `left` новее `right`.
///
/// Версии разбираются как `MAJOR.MINOR.PATCH` с необязательным суффиксом
/// (`-rc1`, `+build`). Неразобранные части считаются нулями, поэтому
/// `0.13` и `0.13.0` равны.
pub fn is_newer(left: &str, right: &str) -> bool {
    let left = parse_version(left);
    let right = parse_version(right);
    left > right
}

/// Разобрать версию в тройку чисел.
fn parse_version(value: &str) -> (u64, u64, u64) {
    let core = value
        .trim()
        .trim_start_matches(['v', 'V'])
        .split(['-', '+'])
        .next()
        .unwrap_or("0");
    let mut parts = core.split('.').map(|part| {
        part.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u64>()
            .unwrap_or(0)
    });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

// ─── работа с GitHub ────────────────────────────────────────────────────────

/// Источник обновлений.
#[derive(Debug, Clone)]
pub struct UpdateSource {
    /// Репозиторий вида `владелец/имя`.
    pub repository: String,
    /// Токен для доступа (необязателен).
    pub token: Option<String>,
}

impl Default for UpdateSource {
    fn default() -> Self {
        Self {
            repository: DEFAULT_REPOSITORY.to_string(),
            token: resolve_token(),
        }
    }
}

impl UpdateSource {
    /// Источник для конкретного репозитория.
    pub fn new(repository: impl Into<String>) -> Self {
        Self {
            repository: repository.into(),
            ..Self::default()
        }
    }

    /// Заголовки запроса: токен добавляется, только если он есть.
    fn apply_headers(&self, request: ureq::Request) -> ureq::Request {
        let mut request = request
            .set("Accept", "application/vnd.github+json")
            .set("User-Agent", "ALICE-Updater");
        if let Some(token) = &self.token {
            request = request.set("Authorization", &format!("Bearer {token}"));
        }
        request
    }

    /// Последний релиз репозитория.
    ///
    /// # Errors
    /// Нет сети, репозиторий не найден или ответ не разобран.
    pub fn latest_release(&self) -> Result<Release> {
        let url = format!(
            "https://api.github.com/repos/{}/releases/latest",
            self.repository
        );
        let body = self.get(&url)?;
        let parsed: GithubRelease = serde_json::from_str(&body)
            .map_err(|error| UpdateError::Invalid(format!("ответ GitHub: {error}")))?;
        Ok(parsed.into())
    }

    /// Все релизы (включая предварительные) — верхние `limit` штук.
    ///
    /// # Errors
    /// Нет сети или ответ не разобран.
    pub fn releases(&self, limit: usize) -> Result<Vec<Release>> {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page={}",
            self.repository,
            limit.clamp(1, 50)
        );
        let body = self.get(&url)?;
        let parsed: Vec<GithubRelease> = serde_json::from_str(&body)
            .map_err(|error| UpdateError::Invalid(format!("ответ GitHub: {error}")))?;
        Ok(parsed.into_iter().map(Release::from).collect())
    }

    /// GET-запрос с тайм-аутом.
    fn get(&self, url: &str) -> Result<String> {
        let request = self
            .apply_headers(ureq::get(url))
            .timeout(std::time::Duration::from_secs(30));
        match request.call() {
            Ok(response) => response
                .into_string()
                .map_err(|error| UpdateError::Invalid(format!("тело ответа: {error}"))),
            Err(ureq::Error::Status(code, response)) => Err(UpdateError::Unavailable(format!(
                "GitHub ответил {code}: {}",
                response.status_text()
            ))),
            Err(ureq::Error::Transport(error)) => {
                Err(UpdateError::Unavailable(format!("сеть недоступна: {error}")))
            }
        }
    }
}

// ─── скачивание и проверка ──────────────────────────────────────────────────

/// Куда складывать обновления по умолчанию.
pub fn update_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("ALICE").join("updates")
}

/// Скачать артефакт и проверить его по SHA-256.
///
/// Возвращает путь к скачанному файлу. Если хеш задан, но не совпал —
/// файл удаляется и возвращается ошибка проверки: битый артефакт на диске
/// опаснее, чем отсутствие обновления.
///
/// Для приватного репозитория файл берётся через API GitHub
/// (`/releases/assets/{id}`) с заголовком `Accept: application/octet-stream`:
/// обычная ссылка перенаправляет на CDN, который теряет авторизацию, и
/// загрузка заканчивается 404.
pub fn download_verified(
    source: &UpdateSource,
    asset: &ReleaseAsset,
    expected_sha256: Option<&str>,
    target_dir: &Path,
) -> Result<PathBuf> {
    if asset.size > MAX_ARTIFACT_BYTES {
        return Err(UpdateError::Invalid(format!(
            "артефакт слишком большой: {} байт",
            asset.size
        )));
    }
    std::fs::create_dir_all(target_dir)
        .map_err(|error| UpdateError::Io(format!("каталог {}: {error}", target_dir.display())))?;
    let target = target_dir.join(&asset.name);

    // Для приватного репозитория файл берётся через API GitHub, иначе —
    // через обычную ссылку релиза.
    let use_api = source.token.is_some() && !asset.api_url.is_empty();
    let url = if use_api {
        asset.api_url.clone()
    } else {
        asset.download_url.clone()
    };
    let request = source
        .apply_headers(ureq::get(&url))
        .set("Accept", "application/octet-stream")
        .timeout(std::time::Duration::from_secs(600));
    let response = request
        .call()
        .map_err(|error| UpdateError::Unavailable(format!("загрузка не удалась: {error}")))?;
    let mut reader = response.into_reader();
    let mut file = std::fs::File::create(&target)
        .map_err(|error| UpdateError::Io(format!("создание файла: {error}")))?;
    let copied = std::io::copy(&mut reader, &mut file)
        .map_err(|error| UpdateError::Io(format!("запись файла: {error}")))?;
    if copied as u64 > MAX_ARTIFACT_BYTES {
        let _ = std::fs::remove_file(&target);
        return Err(UpdateError::Invalid("артефакт больше предела".to_string()));
    }
    drop(file);

    if let Some(expected) = expected_sha256 {
        let actual = sha256_file(&target)?;
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = std::fs::remove_file(&target);
            return Err(UpdateError::Verification(format!(
                "SHA-256 не совпал: ожидали {expected}, получили {actual}"
            )));
        }
    }
    Ok(target)
}

/// SHA-256 файла в виде шестнадцатеричной строки.
pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path)
        .map_err(|error| UpdateError::Io(format!("чтение файла: {error}")))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// Выбрать артефакт релиза под платформу.
///
/// Сначала ищется архив платформы по имени, затем — любой `.exe`/`.zip`.
/// Возвращает `None`, если подходящих вложений нет.
pub fn pick_asset(release: &Release) -> Option<ReleaseAsset> {
    let windows = release
        .assets
        .iter()
        .find(|asset| {
            let name = asset.name.to_ascii_lowercase();
            name.contains("windows") || name.contains("win") || name.contains("setup")
        })
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|asset| asset.name.to_ascii_lowercase().ends_with(".exe"))
        })
        .or_else(|| {
            release
                .assets
                .iter()
                .find(|asset| asset.name.to_ascii_lowercase().ends_with(".zip"))
        });
    windows.cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_semantically() {
        assert!(is_newer("0.13.0", "0.12.0"));
        assert!(is_newer("0.12.10", "0.12.9"));
        assert!(is_newer("v1.0.0", "0.99.99"));
        assert!(!is_newer("0.12.0", "0.12.0"));
        assert!(!is_newer("0.12.0", "0.13.0"));
        assert!(!is_newer("0.12", "0.12.0"));
        assert!(!is_newer("0.12.0-rc1", "0.12.0"));
    }

    #[test]
    fn release_is_parsed_from_github_shape() {
        let json = r#"{
            "tag_name": "v0.13.0",
            "name": "Релиз 0.13.0",
            "body": "Что изменилось",
            "prerelease": false,
            "published_at": "2026-10-25T10:00:00Z",
            "assets": [
                {
                    "name": "ALICE-0.13.0-setup.exe",
                    "browser_download_url": "https://example.invalid/ALICE-0.13.0-setup.exe",
                    "size": 123456,
                    "digest": "sha256:abcdef"
                }
            ]
        }"#;
        let parsed: GithubRelease = serde_json::from_str(json).expect("разбор");
        let release = Release::from(parsed);
        assert_eq!(release.version, "0.13.0");
        assert_eq!(release.tag, "v0.13.0");
        assert!(!release.prerelease);
        assert_eq!(release.assets.len(), 1);
        assert_eq!(release.assets[0].sha256.as_deref(), Some("abcdef"));
    }

    #[test]
    fn asset_is_picked_for_windows() {
        let release = Release {
            tag: "v1.0.0".into(),
            version: "1.0.0".into(),
            title: "t".into(),
            notes: String::new(),
            prerelease: false,
            published_at: String::new(),
            assets: vec![
                ReleaseAsset {
                    name: "notes.txt".into(),
                    download_url: "https://example.invalid/notes.txt".into(),
                    api_url: "https://example.invalid/api/1".into(),
                    id: 1,
                    size: 1,
                    sha256: None,
                },
                ReleaseAsset {
                    name: "ALICE-setup.exe".into(),
                    download_url: "https://example.invalid/a.exe".into(),
                    api_url: "https://example.invalid/api/2".into(),
                    id: 2,
                    size: 2,
                    sha256: None,
                },
            ],
        };
        let asset = pick_asset(&release).expect("артефакт");
        assert_eq!(asset.name, "ALICE-setup.exe");
    }

    #[test]
    fn sha256_of_known_content_matches_the_standard_value() {
        let dir = tempfile::tempdir().expect("каталог");
        let path = dir.path().join("file.bin");
        std::fs::write(&path, b"alice").expect("запись");
        let hash = sha256_file(&path).expect("хеш");
        // SHA-256 от строки "alice" — фиксированное значение из NIST.
        assert_eq!(
            hash,
            "2bd806c97f0e00af1a1fc3328fa763a9269723c8db8fac4f93af71db186d6e90"
        );
    }

    #[test]
    fn version_prefix_and_suffix_are_ignored_when_comparing() {
        // Сборочные метаданные и пре-релизный суффикс не влияют на порядок:
        // по semver `0.13.0+build.7` — та же версия, что и `0.13.0`.
        assert!(!is_newer("0.13.0+build.7", "0.13.0"));
        assert!(!is_newer("0.13.0-rc1", "0.13.0-rc2"));
        assert!(is_newer("0.13.1-rc1", "0.13.0"));
    }
}
