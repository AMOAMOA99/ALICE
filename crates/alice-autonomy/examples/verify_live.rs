//! Живой сценарий этапа 4.4 и 5: действие + подтверждение по состоянию.
//!
//! Открывает Блокнот, вводит уникальную метку и подтверждает изменение по
//! реальному состоянию окна (не по факту «вызывания» инструмента). Показывает
//! `verify_with_retry` с альтернативным восприятием (полная → быстрая проверка).
//!
//! ```text
//! cargo run -p alice-autonomy --example verify_live -- --label ALICE_ROI_777
//! ```
//!
//! Это живой прогон и может трогать реальное окно. Запускайте на своём
//! рабочем столе; Блокнот будет использован и закрыт.

#![allow(clippy::expect_used)]

use std::time::Duration;

use alice_autonomy::{verify_with_retry, Observation, RetriedVerification, VerifyRetryConfig};
use alice_platform::{InputAction, Platform};

fn main() {
    let platform = Platform::current().expect("платформа");
    let label = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ALICE_ROI_777".to_string());

    // 1. Поднять Блокнот.
    let mut notepad = std::process::Command::new("notepad")
        .spawn()
        .expect("notepad");
    std::thread::sleep(Duration::from_secs(2));

    // 2. Снять «до».
    let before = Observation::capture_quick(&platform, Duration::from_secs(3));

    // 3. Ввести метку в активное окно (Блокнот).
    platform
        .input()
        .perform(&InputAction::TypeText {
            text: label.clone(),
        })
        .expect("ввод текста");
    std::thread::sleep(Duration::from_millis(600));

    // 4. Полная и быстрая проверки. В Блокноте нет деревьев UIA с текстом,
    //    поэтому полная (UIA+OCR) часто Unknown, быстрая (окно+пиксели) —
    //    надёжнее: в это и заключается «альтернативный маршрут».
    let config = VerifyRetryConfig::default();
    let result = verify_with_retry(
        &before,
        config,
        |before| Observation::capture(&platform, Duration::from_secs(2)).compare(before),
        |before| Observation::capture_quick(&platform, Duration::from_secs(2)).compare(before),
    );

    match result {
        RetriedVerification::Confirmed(changes) => {
            println!("ПОДТВЕРЖДЕНО: изменение по состоянию");
            println!(
                "  окно={} дерево={} текст={} пиксели={}",
                changes.window, changes.tree, changes.text, changes.pixels
            );
            println!("успех подтверждён фактом состояния, а не вызовом инструмента");
        }
        RetriedVerification::Unchanged => {
            println!("изменений не обнаружено (это честный результат)");
        }
        RetriedVerification::Indeterminate { reason, attempts } => {
            println!("результат не установлен за {attempts} попыток: {reason}");
            println!("окно могло не принять фокус — проверьте, что Блокнот активен");
        }
    }

    // 5. Убрать за собой: закрыть Блокнот.
    let _ = notepad.wait();
    let _ = std::process::Command::new("taskkill")
        .args(["/IM", "notepad.exe", "/F"])
        .spawn();
}
