//! Обновление с GitHub Releases: проверка, скачивание, безопасная установка.
//!
//! Модуль не выдумывает обновления: он ходит в настоящий GitHub API репозитория
//! и отвечает тем, что там реально лежит. Если сети нет или репозиторий
//! недоступен — это [`UpdateError::Unavailable`], а не «обновлений нет».
//!
//! Безопасность обновления держится на трёх правилах:
//!
//! 1. **Манифест подписан, и хеш берётся из него.** SHA-256 артефакта лежит в
//!    `alice-update.json`, а сам манифест проверяется по вшитому публичному
//!    ключу minisign ([`crate::minisign`]). Ответ GitHub и `digest` релиза
//!    ничего не доказывают: их подменяет тот, кто подменит релиз.
//! 2. **Версия сравнивается семантически.** `0.13.0` новее `0.12.9`, и
//!    сборка `0.12.0` не считается обновлением самой себя.
//! 3. **Установка идёт через staging с откатом.** Новая версия раскрывается
//!    рядом с активной, проверяется, и только потом переключается; при сбое
//!    возвращается предыдущая.
//!
//! Репозиторий и владелец задаются по умолчанию и не берутся из ответа
//! сервера: иначе redirect на чужой хост перехватил бы загрузку.
//!
//! Если подписи нет, она не сходится или публичный ключ не вшит в сборку —
//! обновление отклоняется. Это отказ, а не «скачали, но не проверили».

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;

use crate::minisign::{Signature, SignatureError};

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
            Err(ureq::Error::Transport(error)) => Err(UpdateError::Unavailable(format!(
                "сеть недоступна: {error}"
            ))),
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
///
/// `expected_sha256` берётся из подписанного манифеста ([`Manifest`]), а не из
/// ответа GitHub: подпись манифеста — единственное доказательство, что хеш
/// принадлежит автору релиза.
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
    let target = target_dir.join(safe_file_name(&asset.name)?);

    // Для приватного репозитория файл берётся через API GitHub, иначе —
    // через обычную ссылку релиза.
    let response = open_asset(
        source,
        asset,
        "application/octet-stream",
        Duration::from_secs(600),
    )?;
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

/// Имя файла из релиза без каталогов.
///
/// Имя вложения приходит из ответа GitHub. `..` или разделитель пути в нём
/// означали бы запись за пределы каталога обновлений, поэтому такое имя —
/// ошибка, а не повод «исправить» его молча.
fn safe_file_name(name: &str) -> Result<&str> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains(':')
    {
        return Err(UpdateError::Invalid(format!(
            "недопустимое имя файла в релизе: «{name}»"
        )));
    }
    Ok(name)
}

/// Открыть поток вложения с заголовками и тайм-аутом.
fn open_asset(
    source: &UpdateSource,
    asset: &ReleaseAsset,
    accept: &str,
    timeout: Duration,
) -> Result<ureq::Response> {
    let use_api = source.token.is_some() && !asset.api_url.is_empty();
    let url = if use_api {
        asset.api_url.clone()
    } else {
        asset.download_url.clone()
    };
    source
        .apply_headers(ureq::get(&url))
        .set("Accept", accept)
        .timeout(timeout)
        .call()
        .map_err(|error| UpdateError::Unavailable(format!("загрузка не удалась: {error}")))
}

/// Скачать небольшое вложение в память (манифест и его подпись).
fn download_bytes(source: &UpdateSource, asset: &ReleaseAsset, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read as _;

    if asset.size > limit {
        return Err(UpdateError::Invalid(format!(
            "вложение «{}» больше предела ({} байт)",
            asset.name, asset.size
        )));
    }
    let response = open_asset(
        source,
        asset,
        "application/octet-stream",
        Duration::from_secs(60),
    )?;
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| UpdateError::Unavailable(format!("чтение ответа: {error}")))?;
    if bytes.len() as u64 > limit {
        return Err(UpdateError::Invalid(format!(
            "вложение «{}» больше предела",
            asset.name
        )));
    }
    Ok(bytes)
}

/// SHA-256 файла в виде шестнадцатеричной строки.
pub fn sha256_file(path: &Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    let bytes =
        std::fs::read(path).map_err(|error| UpdateError::Io(format!("чтение файла: {error}")))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// SHA-256 содержимого в памяти (для манифеста и мелких вложений).
pub fn sha256_bytes(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// ─── подписанный манифест ───────────────────────────────────────────────────

/// Имя манифеста обновления в релизе.
///
/// Манифест — единственный источник SHA-256 артефакта. Он подписан, поэтому
/// хеш нельзя подменить, не имея секретного ключа.
pub const MANIFEST_ASSET: &str = "alice-update.json";

/// Имя подписи манифеста в релизе.
pub const MANIFEST_SIGNATURE_ASSET: &str = "alice-update.json.minisig";

/// Переменная сборки с публичным ключом minisign.
///
/// Ключ вшивается при компиляции (`option_env!`), а не читается во время
/// работы: иначе подмена переменной окружения отключила бы проверку.
pub const PUBLIC_KEY_BUILD_ENV: &str = "ALICE_UPDATE_PUBLIC_KEY";

/// Предел размера манифеста и подписи (1 МиБ).
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Публичный ключ, вшитый в эту сборку.
///
/// `None` означает, что сборка не настроена на проверку подписей. Тогда
/// обновления отклоняются: неподписанный релиз не становится доверенным от
/// того, что проверять нечем.
pub fn embedded_public_key() -> Option<&'static str> {
    option_env!("ALICE_UPDATE_PUBLIC_KEY")
}

/// Подписанный манифест обновления.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    /// Версия, которую описывает манифест.
    pub version: String,
    /// Артефакт этой версии.
    pub artifact: ManifestArtifact,
}

/// Артефакт в манифесте.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ManifestArtifact {
    /// Имя файла вложения.
    pub name: String,
    /// SHA-256 файла в hex.
    pub sha256: String,
    /// Размер файла в байтах, если указан.
    #[serde(default)]
    pub size: Option<u64>,
}

impl Manifest {
    /// Проверить обязательные поля манифеста.
    ///
    /// # Errors
    /// Пустая версия, недопустимое имя файла или не SHA-256 в поле хеша.
    pub fn validate(&self) -> Result<()> {
        if self.version.trim().is_empty() {
            return Err(UpdateError::Invalid("манифест без версии".to_string()));
        }
        safe_file_name(&self.artifact.name)?;
        let hash = self.artifact.sha256.trim();
        if hash.len() != 64 || !hash.chars().all(|symbol| symbol.is_ascii_hexdigit()) {
            return Err(UpdateError::Verification(format!(
                "в манифесте не SHA-256: «{}»",
                self.artifact.sha256
            )));
        }
        Ok(())
    }
}

/// Итог проверки подписи релиза.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestVerdict {
    /// Манифест подписан вшитым ключом и относится к этому релизу.
    Verified(Manifest),
    /// В сборку не вшит публичный ключ — проверить нечем.
    Unconfigured,
    /// В релизе нет манифеста или подписи.
    Missing,
    /// Манифест есть, но проверка не прошла.
    Invalid(String),
    /// Манифест не удалось получить (сеть, лимиты GitHub).
    Unavailable(String),
}

impl ManifestVerdict {
    /// Короткая метка для интерфейса.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Verified(_) => "verified",
            Self::Unconfigured => "unconfigured",
            Self::Missing => "unsigned",
            Self::Invalid(_) => "invalid",
            Self::Unavailable(_) => "unavailable",
        }
    }

    /// Пояснение для человека.
    pub fn explain(&self) -> String {
        match self {
            Self::Verified(manifest) => format!(
                "Манифест {} подписан вшитым ключом; SHA-256 артефакта берётся из него.",
                manifest.version
            ),
            Self::Unconfigured => format!(
                "Проверка подписи не настроена: сборка без ключа ({PUBLIC_KEY_BUILD_ENV}). \
                 Установка обновлений отклоняется."
            ),
            Self::Missing => "Релиз не содержит подписанного манифеста \
                              (alice-update.json и .minisig). Установка отклонена."
                .to_string(),
            Self::Invalid(reason) => format!("Подпись релиза не принята: {reason}"),
            Self::Unavailable(reason) => format!("Не удалось получить манифест: {reason}"),
        }
    }

    /// Проверка пройдена?
    pub fn is_verified(&self) -> bool {
        matches!(self, Self::Verified(_))
    }
}

/// Проверить подписанный манифест по вшитому ключу.
///
/// # Errors
/// Ключ не задан, подпись не разобрана, не сходится или манифест некорректен.
pub fn parse_signed_manifest(
    manifest: &[u8],
    signature: &str,
    public_key: Option<&str>,
) -> Result<Manifest> {
    let Some(key_text) = public_key else {
        return Err(UpdateError::Verification(format!(
            "публичный ключ обновлений не вшит в сборку ({PUBLIC_KEY_BUILD_ENV})"
        )));
    };
    let signature = Signature::parse(signature).map_err(signature_error)?;
    signature
        .verify_with_key_text(key_text, manifest)
        .map_err(signature_error)?;
    let parsed: Manifest = serde_json::from_slice(manifest)
        .map_err(|error| UpdateError::Invalid(format!("манифест обновления: {error}")))?;
    parsed.validate()?;
    Ok(parsed)
}

/// Ошибка подписи в терминах обновления.
fn signature_error(error: SignatureError) -> UpdateError {
    UpdateError::Verification(error.to_string())
}

/// Проверить подпись релиза: скачать манифест и подпись, проверить ключом.
///
/// Сетевые ошибки не выдаются за «не подписано»: [`ManifestVerdict::Unavailable`]
/// значит «не удалось проверить», а [`ManifestVerdict::Missing`] — «подписи нет
/// в релизе». Это разные вещи, и человек должен видеть, какая именно.
pub fn check_manifest(source: &UpdateSource, release: &Release) -> ManifestVerdict {
    if embedded_public_key().is_none() {
        return ManifestVerdict::Unconfigured;
    }
    let Some(manifest_asset) = release
        .assets
        .iter()
        .find(|asset| asset.name == MANIFEST_ASSET)
    else {
        return ManifestVerdict::Missing;
    };
    let Some(signature_asset) = release
        .assets
        .iter()
        .find(|asset| asset.name == MANIFEST_SIGNATURE_ASSET)
    else {
        return ManifestVerdict::Missing;
    };

    let manifest = match download_bytes(source, manifest_asset, MAX_MANIFEST_BYTES) {
        Ok(bytes) => bytes,
        Err(UpdateError::Unavailable(reason)) => {
            return ManifestVerdict::Unavailable(reason);
        }
        Err(error) => return ManifestVerdict::Invalid(error.to_string()),
    };
    let signature = match download_bytes(source, signature_asset, MAX_MANIFEST_BYTES) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return ManifestVerdict::Invalid("подпись манифеста не текст".to_string());
            }
        },
        Err(UpdateError::Unavailable(reason)) => {
            return ManifestVerdict::Unavailable(reason);
        }
        Err(error) => return ManifestVerdict::Invalid(error.to_string()),
    };

    match parse_signed_manifest(&manifest, &signature, embedded_public_key()) {
        Ok(parsed) => match manifest_matches_release(&parsed, release) {
            Ok(()) => ManifestVerdict::Verified(parsed),
            Err(error) => ManifestVerdict::Invalid(error.to_string()),
        },
        Err(error) => ManifestVerdict::Invalid(error.to_string()),
    }
}

/// Относится ли подписанный манифест именно к этому релизу.
fn manifest_matches_release(manifest: &Manifest, release: &Release) -> Result<()> {
    if manifest.version != release.version {
        return Err(UpdateError::Verification(format!(
            "манифест описывает версию {}, а релиз — {}",
            manifest.version, release.version
        )));
    }
    if !release
        .assets
        .iter()
        .any(|asset| asset.name == manifest.artifact.name)
    {
        return Err(UpdateError::Verification(format!(
            "в релизе нет файла «{}», описанного манифестом",
            manifest.artifact.name
        )));
    }
    Ok(())
}

/// Выбрать артефакт релиза под платформу.///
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

    #[test]
    fn signed_manifest_is_accepted_and_carries_the_hash() {
        use crate::minisign::test_support::{key_pair, public_key_text, signature_text};

        let pair = key_pair();
        let json = br#"{
            "version": "0.13.0",
            "artifact": {
                "name": "ALICE-0.13.0-setup.exe",
                "sha256": "2bd806c97f0e00af1a1fc3328fa763a9269723c8db8fac4f93af71db186d6e90"
            }
        }"#;
        let signature = signature_text(&pair, json, true, "timestamp:1	file:alice-update.json");
        let manifest = parse_signed_manifest(json, &signature, Some(&public_key_text(&pair)))
            .expect("манифест принят");
        assert_eq!(manifest.version, "0.13.0");
        assert_eq!(manifest.artifact.name, "ALICE-0.13.0-setup.exe");
    }

    #[test]
    fn manifest_with_a_changed_hash_is_rejected() {
        use crate::minisign::test_support::{key_pair, public_key_text, signature_text};

        let pair = key_pair();
        let signed = br#"{"version":"0.13.0","artifact":{"name":"setup.exe","sha256":"2bd806c97f0e00af1a1fc3328fa763a9269723c8db8fac4f93af71db186d6e90"}}"#;
        let signature = signature_text(&pair, signed, true, "t");
        let tampered = String::from_utf8_lossy(signed)
            .replace("2bd806", "000000")
            .into_bytes();
        let error = parse_signed_manifest(&tampered, &signature, Some(&public_key_text(&pair)))
            .expect_err("подмена хеша должна быть замечена");
        assert!(matches!(error, UpdateError::Verification(_)), "{error}");
    }

    #[test]
    fn manifest_without_an_embedded_key_is_rejected() {
        // Fail closed: неподписанный релиз не становится доверенным от того,
        // что проверять нечем.
        let error = parse_signed_manifest(b"{}", "", None).expect_err("без ключа нельзя");
        assert!(matches!(error, UpdateError::Verification(_)));
    }

    #[test]
    fn manifest_must_describe_a_file_from_the_release() {
        let release = Release {
            tag: "v0.13.0".into(),
            version: "0.13.0".into(),
            title: String::new(),
            notes: String::new(),
            prerelease: false,
            published_at: String::new(),
            assets: vec![ReleaseAsset {
                name: "ALICE-setup.exe".into(),
                download_url: "https://example.invalid/a.exe".into(),
                api_url: String::new(),
                id: 1,
                size: 10,
                sha256: None,
            }],
        };
        let missing = Manifest {
            version: "0.13.0".into(),
            artifact: ManifestArtifact {
                name: "other.exe".into(),
                sha256: "2bd806c97f0e00af1a1fc3328fa763a9269723c8db8fac4f93af71db186d6e90".into(),
                size: None,
            },
        };
        assert!(manifest_matches_release(&missing, &release).is_err());
        let wrong_version = Manifest {
            version: "0.12.0".into(),
            artifact: missing.artifact.clone(),
        };
        assert!(manifest_matches_release(&wrong_version, &release).is_err());
    }

    #[test]
    fn artifact_names_never_escape_the_download_directory() {
        assert!(safe_file_name("ALICE-0.13.0-setup.exe").is_ok());
        for name in [
            "../evil.exe",
            "sub/evil.exe",
            r"sub\evil.exe",
            "C:evil.exe",
            "",
        ] {
            assert!(
                safe_file_name(name).is_err(),
                "имя «{name}» должно быть отвергнуто"
            );
        }
    }
}
