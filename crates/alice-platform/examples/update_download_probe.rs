//! Живая проверка скачивания обновления с проверкой SHA-256.
//!
//! Проба скачивает настоящий артефакт релиза во временный каталог, сверяет
//! хеш с данными GitHub и удаляет файл. Ничего не устанавливает.
//!
//! ```text
//! cargo run -p alice-platform --example update_download_probe
//! ```

#![allow(clippy::expect_used)]

use alice_platform::update_source::{self, UpdateSource};

fn main() {
    let source = UpdateSource::default();
    let release = match source.latest_release() {
        Ok(release) => release,
        Err(error) => {
            println!("релиз недоступен: {error}");
            return;
        }
    };
    let asset = match update_source::pick_asset(&release) {
        Some(asset) => asset,
        None => {
            println!("подходящего артефакта нет");
            return;
        }
    };
    println!("качаю: {} ({} байт)", asset.name, asset.size);

    let directory = std::env::temp_dir().join(format!("alice-update-probe-{}", std::process::id()));
    let result =
        update_source::download_verified(&source, &asset, asset.sha256.as_deref(), &directory);
    match result {
        Ok(path) => {
            let actual = update_source::sha256_file(&path).expect("хеш");
            println!("скачано: {}", path.display());
            println!(
                "размер на диске: {} байт",
                std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0)
            );
            println!("sha256: {actual}");
            match asset.sha256.as_deref() {
                Some(expected) => {
                    let equal = actual.eq_ignore_ascii_case(expected);
                    println!("ожидался:  {expected}");
                    println!("совпало: {equal}");
                    if !equal {
                        std::process::exit(1);
                    }
                }
                None => println!("эталонный хеш у релиза отсутствует — сверять не с чем"),
            }
            let _ = std::fs::remove_dir_all(&directory);
        }
        Err(error) => {
            println!("ошибка загрузки: {error}");
            let _ = std::fs::remove_dir_all(&directory);
            std::process::exit(1);
        }
    }
}
