//! Живая проба клавиатурного ввода: почему появляется панель эмодзи.
//!
//! Панель эмодзи Windows 11 открывается сочетанием Win+точка (или Win+;).
//! Значит, если клавиша Windows «залипла», ввод адреса вроде `yandex.ru`
//! превращается в Win+точка — и вместо поиска пользователь видит эмодзи.
//!
//! Проба отвечает на вопрос честно, а не умозрительно:
//! 1. что реально попадает в поле, когда Win нажат и Unicode-ввод идёт;
//! 2. появляется ли новое системное окно (панель эмодзи / «Пуск»).
//!
//! ```text
//! cargo run -p alice-platform --example keyboard_probe
//! ```
//!
//! Проба ничего не меняет в системе: она только вводит текст в «Блокнот»
//! и закрывает его.

#![allow(clippy::expect_used)]

use std::time::Duration;

use alice_platform::traits::ClipboardService;
use alice_platform::windows::{enumerate_windows, key_event, type_text, Win32ClipboardService};

/// Окна, которых не было секунду назад: так ловится панель эмодзи и «Пуск».
fn new_windows(before: &[String], after: &[String]) -> Vec<String> {
    after
        .iter()
        .filter(|title| !before.contains(title))
        .cloned()
        .collect()
}

fn titles() -> Vec<String> {
    enumerate_windows()
        .map(|windows| {
            windows
                .into_iter()
                .map(|window| window.title)
                .collect::<Vec<String>>()
        })
        .unwrap_or_default()
}

fn main() {
    // 1. Открываем «Блокнот» — поле, куда можно безопасно писать.
    //    Процесс удерживается: без `wait` он остался бы сиротой после
    //    завершения пробы, а без `kill` — открытым окном поверх экрана.
    let mut notepad = std::process::Command::new("notepad")
        .spawn()
        .expect("Блокнот запускается");
    std::thread::sleep(Duration::from_millis(2500));

    // 2. Снимок окон до опыта.
    let before = titles();
    println!("окон до опыта: {}", before.len());

    // 3. Ключевой эксперимент: Win нажат, идёт Unicode-ввод `yandex.ru`.
    //    Именно это делает ALICE, когда вводит адрес в адресную строку.
    println!("--- Win нажат, Unicode-ввод «yandex.ru» ---");
    key_event(0x5B, false).expect("Win вниз");
    std::thread::sleep(Duration::from_millis(120));
    type_text("yandex.ru").expect("ввод текста");
    std::thread::sleep(Duration::from_millis(600));
    let during = titles();
    let appeared = new_windows(&before, &during);
    println!("новые окна при вводе с зажатым Win: {appeared:?}");

    // 4. Отпускаем Win и повторяем ввод — контрольный случай.
    key_event(0x5B, true).expect("Win вверх");
    std::thread::sleep(Duration::from_millis(300));
    let before2 = titles();
    type_text("yandex.ru").expect("ввод текста");
    std::thread::sleep(Duration::from_millis(600));
    let after2 = titles();
    println!(
        "новые окна при вводе без Win: {:?}",
        new_windows(&before2, &after2)
    );

    // 5. Что реально оказалось в поле: читаем буфер обмена «Блокнота».
    println!("--- итог: буфер обмена покажет, что введено ---");
    key_event(0x11, false).expect("Ctrl вниз");
    key_event(0x41, false).expect("A вниз");
    key_event(0x41, true).expect("A вверх");
    key_event(0x11, true).expect("Ctrl вверх");
    std::thread::sleep(Duration::from_millis(200));
    key_event(0x11, false).expect("Ctrl вниз");
    key_event(0x43, false).expect("C вниз");
    key_event(0x43, true).expect("C вверх");
    key_event(0x11, true).expect("Ctrl вверх");
    std::thread::sleep(Duration::from_millis(400));
    let text = Win32ClipboardService
        .get_text()
        .unwrap_or_else(|error| format!("(буфер недоступен: {error})"));
    println!("в поле было: {text:?}");

    // 6. Закрываем «Блокнот»: проба не должна оставлять за собой окон.
    //    Если процесс уже закрыт пользователем — это не ошибка пробы.
    let _ = notepad.kill();
    let _ = notepad.wait();
}
