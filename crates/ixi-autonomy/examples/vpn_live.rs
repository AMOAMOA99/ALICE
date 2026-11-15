//! Живая проверка управления VPN-клиентом.
//!
//! `cargo run -p ixi-autonomy --example vpn_live --offline` — только состояние:
//! ничего не нажимает.
//!
//! `cargo run -p ixi-autonomy --example vpn_live --offline -- toggle` — состояние,
//! отключение, состояние, подключение, состояние: проверяет, что нажатие кнопки
//! действительно переключает клиент. Меняет сеть машины, поэтому в тесты не входит.

use ixi_autonomy::{HappClient, VpnBackend};

fn show(title: &str, result: Result<String, String>) {
    match result {
        Ok(text) => println!("=== {title} ===\n{text}\n"),
        Err(error) => println!("=== {title}: ОТКАЗ ===\n{error}\n"),
    }
}

fn main() {
    let Some(client) = HappClient::detect() else {
        println!("Happ не найден");
        std::process::exit(1);
    };
    show("состояние", client.status());
    if std::env::args().any(|argument| argument == "toggle") {
        show("disconnect", client.disconnect());
        show("после disconnect", client.status());
        show("connect", client.connect());
        show("после connect", client.status());
    }
}
