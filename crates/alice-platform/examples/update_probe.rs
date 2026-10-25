//! Живая проверка обновлений с GitHub.
//!
//! Проба ходит в настоящий API GitHub и печатает то, что там реально лежит.
//! Она ничего не устанавливает: только чтение.
//!
//! ```text
//! cargo run -p alice-platform --example update_probe
//! ```

#![allow(clippy::expect_used)]

use alice_platform::update_source::{self, UpdateSource};

fn main() {
    let source = UpdateSource::default();
    println!("репозиторий: {}", source.repository);

    match source.latest_release() {
        Ok(release) => {
            println!("последний релиз: {}", release.tag);
            println!("версия: {}", release.version);
            println!("название: {}", release.title);
            println!("предварительный: {}", release.prerelease);
            println!("опубликован: {}", release.published_at);
            println!("заметки: {} символов", release.notes.len());
            println!("вложений: {}", release.assets.len());
            for asset in &release.assets {
                println!(
                    "  — {} ({} байт) sha256={:?}",
                    asset.name, asset.size, asset.sha256
                );
            }
            match update_source::pick_asset(&release) {
                Some(asset) => println!("выбран артефакт: {}", asset.name),
                None => println!("подходящего артефакта для Windows нет"),
            }
            println!(
                "0.12.0 → {}: новее = {}",
                release.version,
                update_source::is_newer(&release.version, "0.12.0")
            );
        }
        Err(error) => {
            println!("релиз недоступен: {error}");
        }
    }

    match source.releases(5) {
        Ok(list) => {
            println!("\nвсего релизов получено: {}", list.len());
            for release in list {
                println!("  {} — {}", release.tag, release.title);
            }
        }
        Err(error) => println!("список релизов недоступен: {error}"),
    }
}
