//! Разбор GGUF-файла модели: проверка, что метаданные читаются верно.
//!
//! Использование:
//!     cargo run -p alice-ai --example gguf_probe -- <файл.gguf> [...]

use std::path::PathBuf;

fn main() {
    let mut args = std::env::args().skip(1);
    let Some(first) = args.next() else {
        eprintln!("usage: gguf_probe <file.gguf> [...]");
        std::process::exit(2);
    };
    let mut paths = vec![PathBuf::from(first)];
    paths.extend(args.map(PathBuf::from));
    for path in paths {
        match alice_ai::gguf::read_gguf_info(&path) {
            Ok(info) => println!(
                "{}\n  архитектура: {}\n  слоёв: {}\n  словарь: {:?}\n  пар метаданных: {}\n",
                path.display(),
                info.architecture,
                info.block_count,
                info.vocab_size,
                info.metadata_pairs
            ),
            Err(error) => println!("{}: ОШИБКА — {error}", path.display()),
        }
    }
}
