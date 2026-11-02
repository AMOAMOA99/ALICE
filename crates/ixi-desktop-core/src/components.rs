//! Состав компонентов: что установлено, что битое, что лишнее.
//!
//! Это ответ на вопрос «чего не хватает», который панель состояния задать не
//! могла: `health` говорит про вердикт (ядро, модель, голос), а здесь — про
//! файлы на диске. Разница важна: «модель не загружена» и «вместо модели лежит
//! страница ошибки» требуют разных действий, а выглядели одинаково.
//!
//! Проверка честна в границах, которые видит: сигнатура GGUF, размер, лишние
//! файлы. Размер файла с каталогом не сверяется — каталог знает оценки RAM и
//! VRAM, а не байты GGUF; выдать оценку за точный размер значило бы ловить
//! несуществующие дефекты.

use std::sync::Arc;

use serde::Serialize;

use crate::Desktop;

/// Одна модель каталога.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentModel {
    /// Идентификатор из каталога.
    pub id: String,
    /// Имя файла.
    pub file: String,
    /// Есть ли файл.
    pub present: bool,
    /// Размер в МиБ.
    pub size_mib: u64,
    /// Сигнатура GGUF совпала (`null` — проверить не удалось).
    pub magic_ok: Option<bool>,
    /// Что не так (пусто — всё в порядке).
    pub problem: Option<String>,
}

/// Лишний файл в каталоге моделей.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentOrphan {
    /// Имя файла.
    pub file: String,
    /// Размер в МиБ.
    pub size_mib: u64,
}

/// Состав компонентов.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentsReport {
    /// `llama-server` найден.
    pub server: bool,
    /// Модели каталога.
    pub models: Vec<ComponentModel>,
    /// Лишние файлы.
    pub orphans: Vec<ComponentOrphan>,
    /// Сколько моделей на месте.
    pub installed: usize,
    /// Сколько файлов не похожи на модели.
    pub broken: usize,
    /// Сколько места занимают лишние файлы, МиБ.
    pub orphan_mib: u64,
    /// Человеческая строка об итоге.
    pub note: String,
}

const MIB: u64 = 1024 * 1024;

/// Собрать состав компонентов.
///
/// Если runtime не найден, это не ошибка команды: «не установлено» — такой же
/// ответ, как и «установлено». Ошибкой было бы молчать.
pub fn components_report(_desktop: &Arc<Desktop>) -> ComponentsReport {
    from_inventory(inventory())
}

/// Инвентарь диска: модели из каталога, лишние GGUF и наличие движка.
///
/// Общий для состава компонентов и проверки обновлений: два разных чтения
/// диска разошлись бы в том, что считать установленным.
fn inventory() -> ixi_ai::local::Inventory {
    // `discover()` ищет движок и без него отказывает целиком. Для состава
    // компонентов это неверно: «модели скачаны, движка нет» — реальное и
    // полезное состояние, и молчать о нём значило бы врать про диск.
    let runtime = ixi_ai::LocalRuntime::discover().unwrap_or_else(|_| {
        let root = ixi_ai::default_root();
        let models = std::env::var_os(ixi_ai::MODELS_ENV)
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| root.join("models"));
        ixi_ai::LocalRuntime::with_paths(root.join("llama-server.exe"), models)
    });
    runtime.inventory()
}

/// Превратить инвентарь домена в ответ для человека.
///
/// Отдельно от чтения диска: правило «что считать проблемой» проверяется на
/// подставном инвентаре, без настоящих файлов.
fn from_inventory(inventory: ixi_ai::local::Inventory) -> ComponentsReport {
    let models: Vec<ComponentModel> = inventory
        .models
        .into_iter()
        .map(|model| ComponentModel {
            id: model.id.to_string(),
            file: model.file.to_string(),
            present: model.present,
            size_mib: model.bytes / MIB,
            magic_ok: model.magic_ok,
            problem: problem_of(model.present, model.magic_ok),
        })
        .collect();
    let orphans: Vec<ComponentOrphan> = inventory
        .orphans
        .into_iter()
        .map(|orphan| ComponentOrphan {
            file: orphan.file,
            size_mib: orphan.bytes / MIB,
        })
        .collect();

    let installed = models.iter().filter(|model| model.present).count();
    let broken = models
        .iter()
        .filter(|model| model.problem.is_some())
        .count();
    let orphan_mib = orphans.iter().map(|orphan| orphan.size_mib).sum();
    let note = if models.is_empty() {
        "каталог моделей пуст".to_string()
    } else if broken == 0 && orphans.is_empty() {
        format!("моделей на месте: {installed} из {}", models.len())
    } else {
        format!(
            "моделей на месте: {installed} из {}, проблемных: {broken}, лишних файлов: {} ({orphan_mib} МиБ)",
            models.len(),
            orphans.len()
        )
    };

    ComponentsReport {
        server: inventory.server,
        models,
        orphans,
        installed,
        broken,
        orphan_mib,
        note,
    }
}

/// Что не так с файлом модели.
///
/// Отсутствие — не «проблема файла»: это отдельное состояние, и смешивать его
/// с повреждением значит показывать «битая модель» там, где её просто нет.
fn problem_of(present: bool, magic_ok: Option<bool>) -> Option<String> {
    match (present, magic_ok) {
        (false, _) => None,
        (true, Some(false)) => {
            Some("файл не похож на модель GGUF: возможно, скачалась страница ошибки".to_string())
        }
        _ => None,
    }
}

/// Одна модель в ответе проверки обновлений.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUpdate {
    /// Идентификатор из манифеста.
    pub id: String,
    /// Имя файла из манифеста.
    pub file: String,
    /// Размер в манифесте, байт.
    pub remote_bytes: u64,
    /// Размер установленного файла, байт (`null` — файла нет).
    pub installed_bytes: Option<u64>,
    /// `current`, `missing`, `different`, `broken` или `unknown`.
    pub status: String,
    /// Есть ли такая модель в каталоге этой сборки.
    pub known: bool,
    /// Нужно ли скачивать (всё, кроме `current`).
    pub needs_download: bool,
}

/// Итог проверки обновлений моделей.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelUpdatesReport {
    /// Откуда читался манифест.
    pub source: String,
    /// Тег релиза, если источник ответил.
    pub release: Option<String>,
    /// `current`, `updates`, `unavailable` или `empty`.
    pub status: String,
    /// Человеческая строка об итоге.
    pub note: String,
    /// Модели релиза.
    pub models: Vec<ModelUpdate>,
}

/// Проверить, что новее установленного, по `models.json` последнего релиза.
///
/// Сеть здесь спрашивается по явному нажатию, а не при каждом опросе панели:
/// проверка обновлений — действие, а не фоновый шум. Нет релиза или сети —
/// честное «источник недоступен», а не «всё актуально».
pub fn models_update(_desktop: &Arc<Desktop>) -> ModelUpdatesReport {
    let source = ixi_platform::update_source::UpdateSource::default();
    let source_url = format!(
        "https://api.github.com/repos/{}/releases/latest",
        ixi_platform::update_source::DEFAULT_REPOSITORY
    );
    match ixi_platform::model_manifest::fetch(&source) {
        Ok((release, manifest)) => from_manifest(&inventory(), &release, &manifest, source_url),
        Err(error) => ModelUpdatesReport {
            source: source_url,
            release: None,
            status: "unavailable".to_string(),
            note: format!("обновления моделей: {error}"),
            models: Vec::new(),
        },
    }
}

/// Сопоставить манифест с тем, что лежит на диске.
///
/// Отдельно от сети: правило «это обновление или нет» проверяется на
/// подставном инвентаре, без GitHub.
fn from_manifest(
    inventory: &ixi_ai::local::Inventory,
    release: &str,
    manifest: &ixi_platform::model_manifest::ModelsManifest,
    source: String,
) -> ModelUpdatesReport {
    let models: Vec<ModelUpdate> = manifest
        .models
        .iter()
        .map(|remote| {
            let installed = inventory
                .models
                .iter()
                .find(|local| local.id == remote.id || local.file == remote.file);
            let (status, known) = match installed {
                None => ("unknown", false),
                Some(local) if !local.present => ("missing", true),
                Some(local) if local.magic_ok == Some(false) => ("broken", true),
                Some(local) if local.bytes != remote.size_bytes => ("different", true),
                Some(_) => ("current", true),
            };
            ModelUpdate {
                id: remote.id.clone(),
                file: remote.file.clone(),
                remote_bytes: remote.size_bytes,
                installed_bytes: installed
                    .filter(|local| local.present)
                    .map(|local| local.bytes),
                status: status.to_string(),
                known,
                needs_download: status != "current",
            }
        })
        .collect();

    let pending = models.iter().filter(|model| model.needs_download).count();
    let status = if pending == 0 { "current" } else { "updates" };
    let note = if pending == 0 {
        format!(
            "модели соответствуют релизу {release}: {} из {}",
            models.len(),
            models.len()
        )
    } else {
        format!(
            "в релизе {release} новых или отличающихся файлов: {pending} из {}",
            models.len()
        )
    };
    ModelUpdatesReport {
        source,
        release: Some(release.to_string()),
        status: status.to_string(),
        note,
        models,
    }
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use ixi_ai::local::{Inventory, ModelFile, OrphanFile};

    fn model(id: &'static str, present: bool, bytes: u64, magic: Option<bool>) -> ModelFile {
        ModelFile {
            id,
            file: "m.gguf",
            present,
            bytes,
            magic_ok: magic,
        }
    }

    /// Битый файл назван битым, отсутствующий — нет.
    #[test]
    fn a_wrong_file_is_a_problem_but_a_missing_one_is_not() {
        let report = from_inventory(Inventory {
            server: true,
            models: vec![
                model("a", true, 100 * MIB, Some(true)),
                model("b", true, 10, Some(false)),
                model("c", false, 0, None),
            ],
            orphans: Vec::new(),
        });
        assert_eq!(report.installed, 2, "две модели физически есть");
        assert_eq!(report.broken, 1, "проблема только у неправильного файла");
        assert!(report.models[1]
            .problem
            .as_deref()
            .unwrap()
            .contains("GGUF"));
        assert!(report.models[2].problem.is_none(), "отсутствие — не порча");
    }

    /// Лишние файлы считаются по месту: это ответ на «почему занят диск».
    #[test]
    fn orphans_are_counted_in_megabytes() {
        let report = from_inventory(Inventory {
            server: true,
            models: vec![model("a", true, 100 * MIB, Some(true))],
            orphans: vec![
                OrphanFile {
                    file: "старая.gguf".to_string(),
                    bytes: 200 * MIB,
                },
                OrphanFile {
                    file: "ещё.gguf".to_string(),
                    bytes: 50 * MIB,
                },
            ],
        });
        assert_eq!(report.orphan_mib, 250);
        assert!(report.note.contains("лишних файлов: 2"), "{}", report.note);
    }

    /// Когда всё в порядке, итог — одна спокойная строка без тревоги.
    #[test]
    fn a_clean_install_has_a_calm_note() {
        let report = from_inventory(Inventory {
            server: true,
            models: vec![model("a", true, 100 * MIB, Some(true))],
            orphans: Vec::new(),
        });
        assert_eq!(report.note, "моделей на месте: 1 из 1");
        assert_eq!(report.broken, 0);
    }

    /// Пустой каталог моделей — тоже ответ, а не пустая строка.
    #[test]
    fn an_empty_catalog_says_so() {
        let report = from_inventory(Inventory {
            server: false,
            models: Vec::new(),
            orphans: Vec::new(),
        });
        assert_eq!(report.note, "каталог моделей пуст");
        assert!(!report.server);
    }

    fn release(id: &str, file: &str, bytes: u64) -> ixi_platform::model_manifest::ModelRelease {
        ixi_platform::model_manifest::ModelRelease {
            id: id.to_string(),
            file: file.to_string(),
            size_bytes: bytes,
            url: format!("https://example.test/{file}"),
            sha256: "0".repeat(64),
        }
    }

    #[test]
    fn an_installed_file_of_the_right_size_is_current() {
        let report = from_manifest(
            &Inventory {
                server: true,
                models: vec![model("qwen3.5-9b-abliterated-q4", true, 100, Some(true))],
                orphans: Vec::new(),
            },
            "v0.13.0",
            &ixi_platform::model_manifest::ModelsManifest {
                version: 1,
                models: vec![release(
                    "qwen3.5-9b-abliterated-q4",
                    "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
                    100,
                )],
            },
            "https://example.test/releases/latest".to_string(),
        );
        assert_eq!(report.status, "current");
        assert_eq!(report.models[0].status, "current");
        assert!(!report.models[0].needs_download);
    }

    #[test]
    fn a_different_size_is_an_update_not_a_corruption_claim() {
        let report = from_manifest(
            &Inventory {
                server: true,
                models: vec![model("qwen3.5-9b-abliterated-q4", true, 50, Some(true))],
                orphans: Vec::new(),
            },
            "v0.13.0",
            &ixi_platform::model_manifest::ModelsManifest {
                version: 1,
                models: vec![release(
                    "qwen3.5-9b-abliterated-q4",
                    "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
                    100,
                )],
            },
            "source".to_string(),
        );
        assert_eq!(report.status, "updates");
        assert_eq!(report.models[0].status, "different");
        assert!(report.models[0].needs_download);
    }

    #[test]
    fn missing_and_unknown_are_different_states() {
        let report = from_manifest(
            &Inventory {
                server: true,
                models: vec![model("qwen3.5-9b-abliterated-q4", false, 0, None)],
                orphans: Vec::new(),
            },
            "v0.13.0",
            &ixi_platform::model_manifest::ModelsManifest {
                version: 1,
                models: vec![
                    release(
                        "qwen3.5-9b-abliterated-q4",
                        "Huihui-Qwen3.5-9B-abliterated.Q4_K_M.gguf",
                        100,
                    ),
                    release("future-27b", "future.gguf", 200),
                ],
            },
            "source".to_string(),
        );
        assert_eq!(report.models[0].status, "missing");
        assert!(report.models[0].known);
        assert_eq!(report.models[1].status, "unknown");
        assert!(!report.models[1].known);
        assert!(report.note.contains("2 из 2"));
    }
}
