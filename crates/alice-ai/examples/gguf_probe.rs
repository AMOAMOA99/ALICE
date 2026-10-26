//! Разбор GGUF-файла модели: проверка, что метаданные читаются верно.
//!
//! Показывает не только архитектуру и словарь, но и геометрию KV-кэша с
//! оценкой памяти под каждый тип квантования. Это позволяет сверить
//! арифметику `alice_ai::kv_cache` с тем, что реально выделит llama.cpp
//! (сервер пишет в лог «KV buffer size = N MiB») — без запуска модели.
//!
//! Использование:
//!     cargo run -p alice-ai --example gguf_probe -- <файл.gguf> [...]
//!     cargo run -p alice-ai --example gguf_probe -- --context 8192 <файл.gguf>

use std::path::PathBuf;

use alice_ai::kv_cache::{self, KvCacheDtype};
use alice_ai::KvGeometry;

fn main() {
    let mut context = 4096usize;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--context" {
            match args.next().and_then(|value| value.parse::<usize>().ok()) {
                Some(value) if value > 0 => context = value,
                _ => {
                    eprintln!("--context требует положительное число");
                    std::process::exit(2);
                }
            }
        } else {
            paths.push(PathBuf::from(arg));
        }
    }
    if paths.is_empty() {
        eprintln!("usage: gguf_probe [--context N] <file.gguf> [...]");
        std::process::exit(2);
    }

    for path in paths {
        match alice_ai::gguf::read_gguf_info(&path) {
            Ok(info) => {
                println!(
                    "{}\n  архитектура: {}\n  слоёв: {}\n  словарь: {:?}\n  пар метаданных: {}",
                    path.display(),
                    info.architecture,
                    info.block_count,
                    info.vocab_size,
                    info.metadata_pairs
                );
                match info.kv_geometry {
                    Some(geometry) => {
                        println!(
                            "  KV: голов {} × размерность {} = {} элементов на слой",
                            geometry.kv_heads,
                            geometry.head_dim,
                            geometry.kv_heads as u64 * geometry.head_dim as u64
                        );
                        print_estimates(&geometry, context);
                    }
                    None => println!(
                        "  KV: геометрия неизвестна (нет attention.head_count_kv / \
                         embedding_length) — оценка памяти невозможна"
                    ),
                }
                println!();
            }
            Err(error) => println!("{}: ОШИБКА — {error}\n", path.display()),
        }
    }
}

/// Оценка KV-кэша под каждый тип при заданном контексте.
fn print_estimates(geometry: &KvGeometry, context: usize) {
    println!("  KV-кэш при контексте {context}:");
    for dtype in [KvCacheDtype::F16, KvCacheDtype::Q8_0, KvCacheDtype::Q4_0] {
        let estimate = kv_cache::estimate(Some(*geometry), context, dtype);
        let note = if dtype.is_quantized() && !kv_cache::supports_quantized(geometry) {
            " — НЕДОСТУПЕН: размерность головы не кратна 32"
        } else if dtype.is_quantized() {
            " — требует flash-attn"
        } else {
            ""
        };
        println!(
            "    {:<6} {:>9.1} МиБ{note}",
            dtype.as_str(),
            mib(estimate.bytes)
        );
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0
}
