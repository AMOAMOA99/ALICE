//! Диагностика синтеза и воспроизведения речи.

#![allow(clippy::expect_used)]

use alice_platform::{Platform, SpeechRequest};

fn main() {
    let platform = Platform::current().expect("платформа");
    println!("silero={}", platform.silero_available());
    match platform.speech().voices() {
        Ok(voices) => {
            println!("голосов: {}", voices.len());
            for voice in voices.iter().take(5) {
                println!("  {} / {} / {}", voice.id, voice.name, voice.language);
            }
        }
        Err(error) => println!("голоса недоступны: {error}"),
    }
    let request = SpeechRequest::new("Проверка синтеза речи. Один, два, три.".to_string());
    match platform.speech().synthesize(&request) {
        Ok(wav) => {
            println!("синтез ок: {} байт", wav.len());
            match platform.speech().play(&wav) {
                Ok(()) => println!("воспроизведение ок"),
                Err(error) => println!("воспроизведение FAIL: {error}"),
            }
            std::thread::sleep(std::time::Duration::from_secs(4));
        }
        Err(error) => println!("синтез FAIL: {error}"),
    }
}
