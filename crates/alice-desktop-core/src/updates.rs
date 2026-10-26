//! Обновление ALICE с GitHub Releases: проверка, загрузка, установка.
//!
//! Команда не выдумывает обновлений. Она ходит в настоящий API GitHub
//! репозитория `fapinoalbert-pixel/ALICE` и отвечает тем, что там реально
//! лежит. Если сети нет — это честная ошибка `unavailable`, а не «обновлений
//! нет».
//!
//! Безопасность держится на четырёх правилах:
//!
//! 1. **Манифест подписан.** `alice-update.json` проверяется вшитым ключом
//!    minisign; SHA-256 артефакта берётся из него, а не из ответа GitHub.
//! 2. **Без подписи установки нет.** Неподписанный релиз, несошедшаяся
//!    подпись или сборка без ключа — отказ, а не «скачали и посмотрели».
//! 3. **Версия сравнивается семантически.** `0.13.0` новее `0.12.9`, а
//!    сборка той же версии обновлением не считается.
//! 4. **Скачанный файл не запускается сам.** Установка остаётся за
//!    оператором: ALICE не перезапускает себя молча.
//!
//! Команда `update_check` только читает GitHub и ничего не меняет на диске.
//! Команда `update_install` скачивает и проверяет артефакт, но установщик
//! запускается вручную.

use std::path::PathBuf;

use serde::Serialize;

use alice_platform::update_source::{
    self, ManifestVerdict, Release, ReleaseAsset, UpdateSource, DEFAULT_REPOSITORY,
};

/// Состояние проверки обновлений.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheck {
    /// `upToDate`, `available`, `unavailable` или `error`.
    pub status: &'static str,
    /// Текущая версия ALICE.
    pub current_version: String,
    /// Версия на GitHub, если её удалось узнать.
    pub latest_version: Option<String>,
    /// Заголовок релиза.
    pub title: Option<String>,
    /// Заметки к релизу.
    pub notes: Option<String>,
    /// Дата публикации релиза.
    pub published_at: Option<String>,
    /// Имя подходящего артефакта.
    pub asset_name: Option<String>,
    /// Размер артефакта в байтах.
    pub asset_size: Option<u64>,
    /// SHA-256 артефакта из данных GitHub — справочно. Доверенный хеш
    /// берётся из подписанного манифеста при установке.
    pub asset_sha256: Option<String>,
    /// Ссылка на страницу релиза.
    pub url: Option<String>,
    /// Состояние подписи: `verified`, `unsigned`, `invalid`, `unconfigured`,
    /// `unavailable` или `not_checked`.
    pub signature: &'static str,
    /// Пояснение к состоянию подписи.
    pub signature_note: Option<String>,
    /// Пояснение для интерфейса: почему обновления недоступны.
    pub note: Option<String>,
}

/// Состояние установки обновления.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInstall {
    /// `downloaded`, `verified` или `error`.
    pub status: &'static str,
    /// Версия, которая установлена.
    pub version: String,
    /// Путь к скачанному и проверенному артефакту.
    pub artifact_path: Option<String>,
    /// SHA-256 скачанного файла.
    pub sha256: Option<String>,
    /// Состояние подписи релиза: сейчас установка возможна только при
    /// `verified`.
    pub signature: Option<String>,
    /// Что осталось сделать оператору.
    pub next_step: Option<String>,
    /// Пояснение при ошибке.
    pub note: Option<String>,
}

/// Текущая версия ядра.
pub fn current_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Где ALICE хранит скачанные обновления.
fn updates_dir() -> PathBuf {
    update_source::update_dir()
}

/// Проверить наличие обновления на GitHub.
///
/// Ничего не скачивает и не меняет на диске: только чтение API. Если релиз
/// новее установленного, проверяется и подпись — человек должен видеть до
/// скачивания, что установка будет отклонена.
pub fn check() -> UpdateCheck {
    let source = UpdateSource::default();
    let current = current_version();
    match source.latest_release() {
        Ok(release) => {
            let asset = update_source::pick_asset(&release);
            let newer = update_source::is_newer(&release.version, &current);
            let (signature, signature_note) = if newer {
                let verdict = update_source::check_manifest(&source, &release);
                (verdict.label(), Some(verdict.explain()))
            } else {
                ("not_checked", None)
            };
            let note = if newer {
                None
            } else {
                Some(format!(
                    "Установленная версия {current} новее или равна релизу {}.",
                    release.version
                ))
            };
            UpdateCheck {
                status: if newer { "available" } else { "upToDate" },
                current_version: current,
                latest_version: Some(release.version.clone()),
                title: Some(release.title.clone()),
                notes: Some(release.notes.clone()),
                published_at: Some(release.published_at.clone()),
                asset_name: asset.as_ref().map(|item| item.name.clone()),
                asset_size: asset.as_ref().map(|item| item.size),
                asset_sha256: asset.as_ref().and_then(|item| item.sha256.clone()),
                url: Some(release_url(&release)),
                signature,
                signature_note,
                note,
            }
        }
        Err(error) => UpdateCheck {
            status: "unavailable",
            current_version: current,
            latest_version: None,
            title: None,
            notes: None,
            published_at: None,
            asset_name: None,
            asset_size: None,
            asset_sha256: None,
            url: Some(format!("https://github.com/{DEFAULT_REPOSITORY}/releases")),
            signature: "unavailable",
            signature_note: None,
            note: Some(error.to_string()),
        },
    }
}

/// Скачать и проверить артефакт обновления.
///
/// Файл кладётся в `%LOCALAPPDATA%\ALICE\updates`. Скачивание начинается
/// только после проверки подписи релиза: SHA-256 берётся из подписанного
/// манифеста, а не из ответа GitHub. Запуск установщика ALICE не выполняет:
/// это решение оператора, и оно видно в ответе.
pub fn install(version: Option<String>) -> UpdateInstall {
    let source = UpdateSource::default();
    let release = match source.latest_release() {
        Ok(release) => release,
        Err(error) => {
            return UpdateInstall {
                status: "error",
                version: version.unwrap_or_default(),
                artifact_path: None,
                sha256: None,
                signature: None,
                next_step: None,
                note: Some(error.to_string()),
            }
        }
    };
    if let Some(expected) = version.as_deref() {
        if !expected.is_empty() && expected != release.version {
            return UpdateInstall {
                status: "error",
                version: expected.to_string(),
                artifact_path: None,
                sha256: None,
                signature: None,
                next_step: None,
                note: Some(format!(
                    "На GitHub доступна версия {}, а запрошена {expected}.",
                    release.version
                )),
            };
        }
    }
    // Подпись проверяется до загрузки артефакта: неподписанный релиз не
    // скачивается вовсе, чтобы «почти установленное» не выглядело успехом.
    let manifest = match update_source::check_manifest(&source, &release) {
        ManifestVerdict::Verified(manifest) => manifest,
        other => {
            return UpdateInstall {
                status: "error",
                version: release.version.clone(),
                artifact_path: None,
                sha256: None,
                signature: Some(other.label().to_string()),
                next_step: None,
                note: Some(other.explain()),
            }
        }
    };

    // Качается ровно тот файл, который описан подписанным манифестом:
    // выбирать артефакт «похоже на Windows» после проверки подписи нельзя.
    let asset: ReleaseAsset = match release
        .assets
        .iter()
        .find(|asset| asset.name == manifest.artifact.name)
        .cloned()
    {
        Some(asset) => asset,
        None => {
            return UpdateInstall {
                status: "error",
                version: release.version.clone(),
                artifact_path: None,
                sha256: None,
                signature: Some("invalid".to_string()),
                next_step: None,
                note: Some(format!(
                    "В релизе {} нет файла «{}», описанного манифестом.",
                    release.version, manifest.artifact.name
                )),
            }
        }
    };
    let directory = updates_dir();
    match update_source::download_verified(
        &source,
        &asset,
        Some(&manifest.artifact.sha256),
        &directory,
    ) {
        Ok(path) => {
            let sha256 = update_source::sha256_file(&path).ok();
            UpdateInstall {
                status: "verified",
                version: release.version.clone(),
                artifact_path: Some(path.display().to_string()),
                sha256,
                signature: Some("verified".to_string()),
                next_step: Some(
                    "Запустите скачанный установщик и перезапустите ALICE.".to_string(),
                ),
                note: Some(format!(
                    "Подпись манифеста и SHA-256 из него совпали ({}).",
                    manifest.artifact.sha256
                )),
            }
        }
        Err(error) => UpdateInstall {
            status: "error",
            version: release.version.clone(),
            artifact_path: None,
            sha256: None,
            signature: Some("verified".to_string()),
            next_step: None,
            note: Some(error.to_string()),
        },
    }
}

/// Ссылка на страницу релиза.
fn release_url(release: &Release) -> String {
    format!(
        "https://github.com/{DEFAULT_REPOSITORY}/releases/tag/{}",
        release.tag
    )
}

/// Удалить старые скачанные файлы, оставив последние `keep`.
///
/// Используется только в тестах: в рабочем контуре каталог обновлений чистит
/// сам установщик.
#[cfg(test)]
fn prune_downloads(keep: usize) -> Result<Vec<String>, String> {
    let directory = updates_dir();
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let entries = std::fs::read_dir(&directory).map_err(|error| error.to_string())?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        files.push((modified, path));
    }
    files.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    let mut removed = Vec::new();
    for (_, path) in files.into_iter().skip(keep) {
        if let Some(name) = path.file_name() {
            let name = name.to_string_lossy().to_string();
            if std::fs::remove_file(&path).is_ok() {
                removed.push(name);
            }
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_version_matches_the_workspace() {
        assert_eq!(current_version(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn check_never_panics_without_network() {
        // Проверка обязана вернуть структуру, а не падать: сети может не быть.
        let result = check();
        assert!(!result.current_version.is_empty());
        assert!(["upToDate", "available", "unavailable", "error"].contains(&result.status));
    }

    #[test]
    fn install_reports_a_mismatched_version_instead_of_downloading() {
        let result = install(Some("0.0.0-nonexistent".to_string()));
        assert_eq!(result.status, "error");
        assert!(result.artifact_path.is_none());
    }

    #[test]
    fn prune_keeps_the_requested_number_of_files() {
        let directory = updates_dir();
        if std::fs::create_dir_all(&directory).is_err() {
            return;
        }
        for name in ["prune-a.zip", "prune-b.zip", "prune-c.zip"] {
            let _ = std::fs::write(directory.join(name), b"x");
        }
        let removed = prune_downloads(1).expect("очистка");
        assert!(!removed.is_empty(), "лишние файлы должны удаляться");
    }
}
