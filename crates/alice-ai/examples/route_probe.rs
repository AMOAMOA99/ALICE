//! План маршрутизации между основной и малой моделью — без запуска моделей.
//!
//! Показывает, что решит `alice_ai::routing` на этой машине: какая модель
//! основная, какие есть кандидаты в малые, помещаются ли обе в VRAM рядом с
//! резервом под синтез речи и куда уйдут конкретные реплики.
//!
//! Ценность в том, что решение принимается по снимку ресурсов и метаданным
//! установленных моделей, а не «на глаз»: видно причину отказа, а не только
//! факт. Модели не загружаются, llama-server не нужен.
//!
//! Использование:
//!     cargo run -p alice-ai --example route_probe
//!     cargo run -p alice-ai --example route_probe -- "открой браузер" "привет"

use alice_ai::catalog::builtin_catalog;
use alice_ai::routing::{self, FastState, Router, Shape};
use alice_ai::selection::{select_available, Requirements};
use alice_ai::LocalRuntime;
use alice_resources::{Profile, SystemSnapshot};

fn main() {
    let phrases: Vec<String> = std::env::args().skip(1).collect();

    let snapshot = SystemSnapshot::capture();
    let catalog = builtin_catalog();

    // Какие модели реально лежат на диске. Без runtime проверить нечем —
    // тогда считаем установленными все, но честно об этом предупреждаем.
    let (installed, note) = match LocalRuntime::discover() {
        Ok(runtime) => (
            catalog
                .iter()
                .filter(|model| runtime.is_installed(model))
                .cloned()
                .collect::<Vec<_>>(),
            String::new(),
        ),
        Err(error) => (
            catalog.clone(),
            format!("runtime не найден ({error}); считаем установленными все модели каталога"),
        ),
    };

    match snapshot.gpu.as_ref() {
        Some(gpu) => println!(
            "GPU: {} — VRAM {:?} МБ, занято {:?} МБ",
            gpu.name,
            gpu.vram_bytes.map(mib),
            gpu.used_vram_bytes.map(mib)
        ),
        None => println!("GPU: не обнаружен"),
    }
    println!(
        "резерв под синтез речи: {} МБ (ALICE_TTS_VRAM_GB)",
        mib(alice_ai::tts_vram_reserve())
    );
    if !note.is_empty() {
        println!("ВНИМАНИЕ: {note}");
    }

    let requirements = Requirements {
        needs_tools: true,
        min_context: 4096,
        ..Requirements::default()
    };
    let main = match select_available(
        &catalog,
        &requirements,
        &snapshot,
        Profile::Performance,
        |model| installed.iter().any(|candidate| candidate.id == model.id),
    ) {
        Ok(selection) => selection.chosen,
        Err(error) => {
            println!("\nосновная модель не выбрана: {error}");
            return;
        }
    };

    let candidates = routing::fast_candidates(&main, &installed);
    let router = Router::plan_with_defaults(&main, &candidates, &snapshot);

    println!("\nосновная модель: {}", main.id);
    if candidates.is_empty() {
        println!("кандидатов в малые модели нет");
    } else {
        println!("кандидаты в малые модели (лучшие первыми):");
        for candidate in &candidates {
            println!(
                "  {:<28} {:>4.1} млрд, VRAM ≈ {} МБ, инструменты — {}",
                candidate.id,
                candidate.parameters_b,
                mib(candidate.vram_bytes),
                candidate.tool_calls.as_str()
            );
        }
    }

    println!("\nрежим: {:?}", router.mode());
    println!("причина: {}", router.reason());
    println!(
        "малая модель: {}",
        router.fast().map(|fast| fast.id).unwrap_or("не выбрана")
    );
    println!("политика: {:?} ({})", router.policy(), routing::ROUTING_ENV);

    let phrases = if phrases.is_empty() {
        vec![
            "привет".to_string(),
            "открой браузер".to_string(),
            "почему небо голубое".to_string(),
        ]
    } else {
        phrases
    };
    println!("\nрешения (состояние малой модели: загружена):");
    for phrase in &phrases {
        let decision = router.decide(&Shape::new(phrase), FastState::Resident);
        println!(
            "  «{}» → {} ({})",
            phrase,
            decision.tier.as_str(),
            decision.reason
        );
    }
}

fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}
