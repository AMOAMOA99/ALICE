//! Диагностика: запуск Vosk и распознавание синтетического сигнала.

#![allow(clippy::expect_used)]

use alice_voice::{SpeechEngine, VoskConfig, VoskEngine};

fn main() {
    match VoskConfig::discover() {
        Ok(config) => {
            println!("config ok: model={}", config.model_name());
            println!("python={:?}", config.python);
            println!("lib={:?}", config.library_dir);
            println!("model_dir={:?}", config.model_dir);
            println!("script={:?}", config.script);
            match VoskEngine::start(&config) {
                Ok(mut engine) => {
                    println!("engine ok: {}", engine.describe());
                    let silence = vec![0_i16; 16_000];
                    match engine.feed(&silence) {
                        Ok(events) => println!("feed ok, events={events:?}"),
                        Err(error) => println!("feed error: {error}"),
                    }
                    match engine.finish() {
                        Ok(events) => println!("finish ok, events={events:?}"),
                        Err(error) => println!("finish error: {error}"),
                    }
                }
                Err(error) => println!("engine error: {error}"),
            }
        }
        Err(error) => println!("config error: {error}"),
    }
}
