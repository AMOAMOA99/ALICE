//! Живой прогон инкрементального синтеза Qwen3-TTS через Rust (этап 6).
//!
//! Доказывает, что `SpeechService::synthesize_streaming` отдаёт первый готовый
//! фрагмент раньше полного синтеза, не дожидаясь всего ответа.
//!
//! ```text
//! cargo run -p ixi-platform --example tts_stream_probe -- "Привет! Это первый фрагмент. А вот второй, подлиннее."
//! cargo run -p ixi-platform --example tts_stream_probe --json
//! ```

#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::Instant;

use ixi_platform::windows::QwenSpeechService;
use ixi_platform::{SpeechRequest, SpeechService, VoiceReference};

fn main() {
    let text = std::env::args().nth(1).unwrap_or_else(|| {
        "Привет, Икси! Это первый фрагмент. А вот второй, подлиннее, чтобы было несколько фраз."
            .to_string()
    });
    let json = std::env::args().any(|a| a == "--json");

    let engine = QwenSpeechService::new();
    if engine.voices().is_err() {
        eprintln!("движок недоступен: модель не найдена");
        std::process::exit(2);
    }
    let engine = Arc::new(engine);

    let lang = "russian";
    let ref_root = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    let ref_audio = ref_root
        .as_deref()
        .map(|r| r.join("IXI/runtime/qwen3tts/voice-clone/reference.wav"));
    let Some(ref_audio) = ref_audio.filter(|p| p.is_file()) else {
        eprintln!("референс не найден");
        std::process::exit(2);
    };
    let ref_text = ref_audio.with_file_name("reference.txt");

    let mut request = SpeechRequest::new(text);
    request.language = Some(lang.to_string());
    request.clone = Some(VoiceReference {
        audio: ref_audio.display().to_string(),
        text: std::fs::read_to_string(&ref_text).ok(),
        x_vector_only: false,
    });

    let started = Instant::now();
    let mut first_at = None;
    let mut fragments = 0usize;
    let mut total_bytes = 0usize;
    engine
        .synthesize_streaming(&request, &mut |wav: &[u8]| {
            if first_at.is_none() {
                first_at = Some(started.elapsed());
            }
            fragments += 1;
            total_bytes += wav.len();
        })
        .expect("потоковый синтез");
    let done_at = started.elapsed();

    if json {
        println!(
            "{}",
            serde_json::json!({
                "fragments": fragments,
                "total_bytes": total_bytes,
                "first_fragment_ms": first_at.map(|d| d.as_secs_f64() * 1000.0),
                "done_ms": done_at.as_secs_f64() * 1000.0,
            })
        );
    } else {
        println!("фрагментов: {fragments}, всего байт: {total_bytes}");
        if let Some(first) = first_at {
            println!(
                "первый фрагмент через: {:.1} мс",
                first.as_secs_f64() * 1000.0
            );
        }
        println!(
            "полный поток через: {:.1} мс",
            done_at.as_secs_f64() * 1000.0
        );
    }
}
