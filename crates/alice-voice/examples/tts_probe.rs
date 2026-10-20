//! Воспроизводимый стенд синтеза речи (этап 17.1).
//!
//! Синтезирует фиксированный набор фраз в WAV, печатает время синтеза,
//! длительность и размер. Ничего не проигрывает без `--play`, поэтому
//! пригоден для автоматического сравнения «до/после».
//!
//! ```text
//! cargo run -p alice-voice --example tts_probe -- --out logs/tts/baseline
//! cargo run -p alice-voice --example tts_probe -- --out logs/tts/after --normalize
//! ```
//!
//! `--normalize` включает нормализацию текста и обрезку тишины — то, что
//! слышит пользователь в приложении, а не сырой выход модели.

#![allow(clippy::expect_used)]

use std::path::PathBuf;
use std::time::Instant;

use alice_platform::{Platform, SpeechRequest};

/// Фиксированный набор: короткая реплика, длинный ответ, вопрос,
/// эмоциональная фраза, числа/даты, термины и латиница, абзацы.
const PHRASES: [(&str, &str); 7] = [
    ("short", "Привет. Я на месте."),
    (
        "long",
        "Сейчас проверю состояние системы: процессор, память, видеокарту и диск. \
         Если что-то требует внимания, я скажу об этом сразу.",
    ),
    (
        "question",
        "Хочешь, я открою журнал и покажу, что происходило за последний час?",
    ),
    (
        "emotion",
        "Отличная новость! Всё получилось с первого раза, и я этому очень рада.",
    ),
    (
        "numbers",
        "Встреча 12.10.2026 в 14:30, стоимость 1250 рублей 50 копеек, скидка 15 %.",
    ),
    (
        "terms",
        "Модель Qwen3-4B работает через llama.cpp, а распознавание — через Vosk и UIA. \
         OCR, TTS и ASR — локальные.",
    ),
    (
        "paragraphs",
        "Первый абзац: короткая мысль.\n\nВторой абзац: ещё одна мысль, \
         чуть длиннее первой, чтобы проверить паузу между абзацами.",
    ),
];

struct Args {
    out: PathBuf,
    voice: Option<String>,
    repeat: u32,
    play: bool,
    normalize: bool,
    stretch: bool,
    pitch: f32,
    text: Option<String>,
}

fn main() {
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let platform = match Platform::current() {
        Ok(platform) => platform,
        Err(error) => {
            println!("платформа недоступна: {error}");
            std::process::exit(2);
        }
    };
    if !platform.silero_available() {
        println!("Silero недоступна: модель не найдена (это ограничение, а не успех)");
        std::process::exit(2);
    }
    if let Err(error) = std::fs::create_dir_all(&args.out) {
        eprintln!("каталог {} не создан: {error}", args.out.display());
        std::process::exit(2);
    }

    let service = platform.speech();
    let mut rows = vec!["phrase,voice,chars,synth_ms,wav_bytes,duration_ms".to_string()];
    let mut failures = 0usize;
    let phrases: Vec<(String, String)> = match &args.text {
        Some(text) => vec![("custom".to_string(), text.clone())],
        None => PHRASES
            .iter()
            .map(|(name, text)| ((*name).to_string(), (*text).to_string()))
            .collect(),
    };

    println!("стенд TTS: {}", args.out.display());
    for (name, text) in &phrases {
        let spoken = if args.normalize {
            alice_voice::normalize(text)
        } else {
            text.to_string()
        };
        if args.normalize {
            println!("{name} (нормализовано): {spoken}");
        }
        for run in 0..args.repeat {
            let mut request = SpeechRequest::new(spoken.clone());
            request.voice = args.voice.clone();
            let started = Instant::now();
            let wav = match service.synthesize(&request) {
                Ok(wav) => wav,
                Err(error) => {
                    println!("{name}: синтез не удался: {error}");
                    failures += 1;
                    continue;
                }
            };
            let synth_ms = started.elapsed().as_millis();
            let wav = if args.normalize {
                alice_voice::trim_silence(&wav, alice_voice::pcm::DEFAULT_SILENCE_DBFS)
            } else {
                wav
            };
            let wav = if args.stretch {
                alice_voice::stretch_wav(&wav, alice_voice::pcm::DEFAULT_STRETCH)
            } else {
                wav
            };
            let wav = if args.pitch.abs() >= 0.05 {
                alice_voice::pitch_wav(&wav, args.pitch)
            } else {
                wav
            };
            let duration_ms = alice_voice::duration_ms(&wav).unwrap_or(0);
            let file = args.out.join(format!("{name}-{run}.wav"));
            if let Err(error) = std::fs::write(&file, &wav) {
                println!("{name}: WAV не записан: {error}");
                failures += 1;
                continue;
            }
            let voice = args.voice.as_deref().unwrap_or("default");
            println!(
                "{name}: {synth_ms} мс синтез, {duration_ms} мс звук, {} байт → {}",
                wav.len(),
                file.display()
            );
            rows.push(format!(
                "{name},{voice},{},{synth_ms},{},{duration_ms}",
                spoken.chars().count(),
                wav.len()
            ));
            if args.play {
                if let Err(error) = service.play(&wav) {
                    println!("{name}: воспроизведение не удалось: {error}");
                }
            }
        }
    }

    let report = args.out.join("report.csv");
    if let Err(error) = std::fs::write(&report, rows.join("\n") + "\n") {
        eprintln!("отчёт не записан: {error}");
        std::process::exit(2);
    }
    println!("отчёт: {}", report.display());
    if failures > 0 {
        println!("неудачных синтезов: {failures}");
        std::process::exit(1);
    }
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        out: PathBuf::from("logs/tts/probe"),
        voice: None,
        repeat: 1,
        play: false,
        normalize: false,
        stretch: false,
        pitch: 0.0,
        text: None,
    };
    let mut items = std::env::args().skip(1);
    while let Some(item) = items.next() {
        match item.as_str() {
            "--out" => {
                let value = items.next().ok_or("--out требует каталог")?;
                args.out = PathBuf::from(value);
            }
            "--voice" => {
                let value = items.next().ok_or("--voice требует имя голоса")?;
                args.voice = Some(value);
            }
            "--repeat" => {
                let value = items.next().ok_or("--repeat требует число")?;
                args.repeat = value
                    .parse::<u32>()
                    .map_err(|_| format!("--repeat: не число: {value}"))?
                    .max(1);
            }
            "--play" => args.play = true,
            "--normalize" => args.normalize = true,
            "--stretch" => args.stretch = true,
            "--pitch" => {
                let value = items.next().ok_or("--pitch требует число полутонов")?;
                args.pitch = value
                    .parse::<f32>()
                    .map_err(|_| format!("--pitch: не число: {value}"))?;
            }
            "--text" => {
                let value = items.next().ok_or("--text требует фразу")?;
                args.text = Some(value);
            }
            "--help" | "-h" => {
                println!(
                    "tts_probe [--out КАТАЛОГ] [--voice ГОЛОС] [--repeat N] [--play] [--normalize] [--stretch] [--pitch ПОЛУТОНА] [--text ФРАЗА]"
                );
                std::process::exit(0);
            }
            other => return Err(format!("неизвестный аргумент: {other}")),
        }
    }
    Ok(args)
}
