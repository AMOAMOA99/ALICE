//! Живая проба: поднять уже открытое окно и поработать именно в нём.
//!
//! Это не тест. Проба проверяет то, без чего «работа в чужом приложении» —
//! фикция: окно действительно становится передним, а ввод уходит в него, а
//! не в то окно, которое было впереди. Если окно не поднялось, проба
//! останавливается до ввода: печатать вслепую в чужое окно нельзя.
//!
//! ```text
//! cargo run -p alice-platform --example focus_probe -- "Google Chrome" https://youtube.com
//! ```

#![allow(clippy::expect_used)]

use std::time::{Duration, Instant};

use alice_platform::{InputAction, Platform, Result, WindowInfo};

/// Сколько ждать, пока система переведёт фокус.
const SETTLE: Duration = Duration::from_millis(600);

/// Виртуальные коды клавиш (как в документации Windows).
const CTRL: u16 = 0x11;
const ENTER: u16 = 0x0D;
const L: u16 = 0x4C;

fn main() {
    let mut arguments = std::env::args().skip(1);
    let query = arguments
        .next()
        .unwrap_or_else(|| "Google Chrome".to_string());
    let url = arguments
        .next()
        .unwrap_or_else(|| "https://youtube.com".to_string());
    // Что должно появиться в заголовке окна. Chrome пишет не адрес, а название
    // страницы («YouTube»), поэтому ожидание задаётся отдельно.
    let expect = arguments.next().unwrap_or_else(|| {
        url.trim_start_matches("https://")
            .trim_start_matches("www.")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_string()
    });

    let platform = Platform::current().expect("платформа");
    println!("впереди до: {}", describe(&platform.windows().active()));

    let windows = platform.windows().list().expect("список окон");
    let target = windows
        .iter()
        .filter(|window| window.visible && !window.title.trim().is_empty())
        .find(|window| window.title.contains(&query))
        .unwrap_or_else(|| {
            let titles: Vec<&str> = windows.iter().map(|window| window.title.as_str()).collect();
            panic!("окно с «{query}» не найдено. Открытые окна: {titles:?}");
        });
    println!("цель: {} | {}", target.id, target.title);

    platform.windows().focus(target.id).expect("поднять окно");
    std::thread::sleep(SETTLE);
    let active = platform.windows().active();
    println!("впереди после: {}", describe(&active));
    match &active {
        Ok(Some(window)) if window.id == target.id => {}
        _ => {
            println!("ОТКАЗ: окно не стало передним, ввод не отправлен");
            println!("(иначе адрес уехал бы в окно, которое впереди)");
            return;
        }
    }

    // Цепочка браузера: адресная строка → адрес → переход.
    let started = Instant::now();
    chord(&platform, CTRL, L).expect("ctrl+l");
    // Пауза как в работе ALICE: между шагами там проходит ответ модели.
    // Без неё первый символ адреса может попасть в момент, когда браузер ещё
    // выделяет прежний адрес, и потеряться.
    std::thread::sleep(Duration::from_millis(150));
    platform
        .input()
        .perform(&InputAction::TypeText { text: url.clone() })
        .expect("адрес");
    platform
        .input()
        .perform(&InputAction::KeyPress { key: ENTER })
        .expect("enter");
    println!("ввод отправлен за {:?}", started.elapsed());

    std::thread::sleep(Duration::from_secs(3));
    let expect = expect.to_lowercase();
    match platform
        .windows()
        .list()
        .expect("список окон")
        .into_iter()
        .find(|window| window.id == target.id)
    {
        Some(window) if window.title.to_lowercase().contains(&expect) => {
            println!("ГОТОВО: заголовок окна — {}", window.title);
        }
        Some(window) => println!("НЕ ГОТОВО: заголовок окна остался — {}", window.title),
        None => println!("НЕ ГОТОВО: окно закрылось"),
    }
}

/// Описание активного окна для печати.
fn describe(active: &Result<Option<WindowInfo>>) -> String {
    match active {
        Ok(Some(window)) => format!("{} | {}", window.id, window.title),
        Ok(None) => "нет активного окна".to_string(),
        Err(error) => format!("ошибка: {error}"),
    }
}

/// Нажать комбинацию: модификатор, клавиша, отпускание в обратном порядке.
fn chord(platform: &Platform, modifier: u16, key: u16) -> Result<()> {
    let input = platform.input();
    input.perform(&InputAction::KeyDown { key: modifier })?;
    input.perform(&InputAction::KeyDown { key })?;
    input.perform(&InputAction::KeyUp { key })?;
    input.perform(&InputAction::KeyUp { key: modifier })
}
