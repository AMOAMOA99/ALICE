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
    from_inventory(runtime.inventory())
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
}
