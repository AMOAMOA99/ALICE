//! Живой сценарий этапа 5: «нажатие ≠ выполнение».
//!
//! Доказывает принцип: успех шага подтверждается **состоянием** (VERIFY),
//! а не фактом вызова инструмента. Открывается Блокнот, вводится метка,
//! и `run_cycle` завершается полностью ТОЛЬКО если VERIFY видит изменение.
//!
//! Если VERIFY не подтвердит изменение (например, фокус не попал в окно),
//! цикл честно остановится на Execute/Verify и НЕ выдаст «успех».
//!
//! ```text
//! cargo run -p alice-tasks --example cycle_live
//! ```

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_platform::Platform;
use alice_tasks::pipeline::{run_cycle, CycleDriver, PipelineReport};

const MARK: &str = "ALICE_CYCLE_OK_99";

/// Драйвер цикла: «ввод текста» как действие, успех — только по VERIFY.
struct LiveCycle {
    platform: Platform,
    before_pixels: u64,
    text_typed: bool,
    typed_at: Option<Instant>,
}

impl LiveCycle {
    fn new(platform: Platform) -> Self {
        // OBSERVE: снять состояние «до».
        let before = alice_autonomy::Observation::capture_quick(&platform, Duration::from_secs(3));
        Self {
            platform,
            before_pixels: before.pixels_hash,
            text_typed: false,
            typed_at: None,
        }
    }
}

impl CycleDriver for LiveCycle {
    fn observe(&mut self) -> Result<(), String> {
        // Уже снято в new(). Здесь можем переснять, но для простоты — ok.
        Ok(())
    }

    fn interpret(&mut self) -> Result<(), String> {
        // «Намерение»: ввести текст в активное окно.
        Ok(())
    }

    fn plan(&mut self) -> Result<(), String> {
        // План из одного шага: TypeText.
        Ok(())
    }

    fn validate(&mut self) -> Result<(), String> {
        // Действие безопасно (ввод текста), разрешение есть.
        Ok(())
    }

    fn execute(&mut self) -> Result<(), String> {
        // Само действие. Заметьте: здесь мы НЕ объявляем успех — только делаем.
        self.platform
            .input()
            .perform(&alice_platform::InputAction::TypeText {
                text: MARK.to_string(),
            })
            .map_err(|e| format!("ввод текста: {e}"))?;
        self.text_typed = true;
        self.typed_at = Some(Instant::now());
        Ok(())
    }

    fn verify(&mut self) -> Result<(), String> {
        // Успех = состояние изменилось. Смотрим на пиксели окна «после».
        // Даём немного времени интерфейсу отрисоваться.
        if let Some(at) = self.typed_at {
            let elapsed = at.elapsed();
            if elapsed < Duration::from_millis(600) {
                std::thread::sleep(Duration::from_millis(600) - elapsed);
            }
        }
        let after =
            alice_autonomy::Observation::capture_quick(&self.platform, Duration::from_secs(3));
        let changed = after.pixels_hash != 0 && after.pixels_hash != self.before_pixels;
        if changed {
            Ok(()) // состояние изменилось — настоящий успех
        } else {
            Err("VERIFY: пиксели не изменились — действие не подтверждено".to_string())
        }
    }

    fn recover(&mut self) -> Result<bool, String> {
        // Восстановление: возвращаем false (не смогли), чтобы цикл честно
        // остановился на сбое VERIFY.
        Ok(false)
    }
}

fn main() {
    let platform = Platform::current().expect("платформа");
    let mut notepad = std::process::Command::new("notepad")
        .spawn()
        .expect("notepad");
    std::thread::sleep(Duration::from_secs(2));

    // Сфокусировать Блокнот, чтобы ввод попал в него.
    if let Ok(windows) = platform.windows().list() {
        if let Some(win) = windows.iter().find(|w| {
            w.visible
                && (w.title.to_lowercase().contains("блокнот")
                    || w.title.to_lowercase().contains("notepad"))
        }) {
            let _ = platform.windows().focus(win.id);
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    let mut driver = LiveCycle::new(platform);
    let report: PipelineReport = run_cycle(&mut driver);

    println!(
        "фазы пройдены: {:?}",
        report.phases.iter().map(|p| p.as_str()).collect::<Vec<_>>()
    );
    match report.stopped_at {
        None => {
            println!("ЦИКЛ ЗАВЕРШЁН: успех подтверждён состоянием (VERIFY), а не фактом ввода");
        }
        Some(phase) => {
            println!(
                "ЦИКЛ ОСТАНОВЛЕН на {:?}: успех НЕ подтверждён состоянием",
                phase.as_str()
            );
            println!("это и есть «нажатие ≠ выполнение»: действие было, а результат нет");
        }
    }

    let _ = notepad.wait();
    let _ = std::process::Command::new("taskkill")
        .args(["/IM", "notepad.exe", "/F"])
        .spawn();
}
