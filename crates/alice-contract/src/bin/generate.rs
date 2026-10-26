//! Генератор артефактов контракта.
//!
//! Пишет TypeScript-whitelist и JSON Schema из реестра `alice-contract`.
//! С флагом `--check` ничего не пишет, а только сравнивает файлы на диске с
//! тем, что должно быть сгенерировано: так CI ловит расхождение до merge.
//!
//! ```text
//! cargo run -p alice-contract --bin generate
//! cargo run -p alice-contract --bin generate -- --check
//! ```
//!
//! Ошибки не паникуют: бинарь возвращает `ExitCode::FAILURE` и печатает
//! причину. Паника в генераторе контракта означала бы, что CI падает без
//! указания, какой файл и почему не сошёлся.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use alice_contract::{json_schema, typescript_contract};

/// Корень репозитория: на два уровня выше каталога крейта.
fn repo_root() -> Option<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
}

/// Куда класть артефакты по умолчанию.
fn default_targets(root: &Path) -> Result<Vec<(PathBuf, String)>, String> {
    let schema = serde_json::to_string_pretty(&json_schema())
        .map_err(|error| format!("схема не сериализуется: {error}"))?;
    Ok(vec![
        (
            root.join("apps/electron/src/core-contract.ts"),
            typescript_contract(),
        ),
        (
            root.join("docs/contract/schema.json"),
            format!("{schema}\n"),
        ),
    ])
}

/// Записать файл, если содержимое отличается.
///
/// Меняется только содержимое: время записи не трогает файл зря, иначе git
/// видел бы изменение при каждом прогоне.
fn write_if_changed(path: &Path, content: &str) -> Result<bool, String> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == content {
            return Ok(false);
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("не удалось создать каталог {}: {error}", parent.display()))?;
    }
    std::fs::write(path, content)
        .map_err(|error| format!("не удалось записать {}: {error}", path.display()))?;
    Ok(true)
}

fn main() -> ExitCode {
    let check = std::env::args().any(|argument| argument == "--check");

    let Some(root) = repo_root() else {
        eprintln!("ошибка: не удалось определить корень репозитория от CARGO_MANIFEST_DIR");
        return ExitCode::FAILURE;
    };

    let targets = match default_targets(&root) {
        Ok(targets) => targets,
        Err(error) => {
            eprintln!("ошибка: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut outdated: Vec<String> = Vec::new();
    for (path, content) in &targets {
        if check {
            let existing = std::fs::read_to_string(path).unwrap_or_default();
            if existing != *content {
                outdated.push(path.display().to_string());
            }
        } else {
            match write_if_changed(path, content) {
                Ok(true) => println!("записан {}", path.display()),
                Ok(false) => println!("без изменений {}", path.display()),
                Err(error) => {
                    eprintln!("ошибка: {error}");
                    return ExitCode::FAILURE;
                }
            }
        }
    }

    if check && !outdated.is_empty() {
        eprintln!("Контракт разошёлся с реестром. Пересоберите:");
        eprintln!("  cargo run -p alice-contract --bin generate");
        for path in &outdated {
            eprintln!("  устарел: {path}");
        }
        return ExitCode::FAILURE;
    }

    if check {
        println!("контракт в репозитории соответствует реестру");
    }
    ExitCode::SUCCESS
}
