//! Встраивание иконки и сведений о версии в `alice-ui.exe`.
//!
//! Установщик задаёт иконку ярлыкам, но без ресурса сам `.exe` остаётся
//! со стандартным значком Windows — и в панели задач, и в диспетчере
//! задач. Здесь иконка попадает в исполняемый файл.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/alice.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("../../assets/alice.ico");
    res.set("ProductName", "ALICE");
    res.set("FileDescription", "ALICE — локальный ИИ-ассистент");
    res.set("LegalCopyright", "ALICE project");
    res.set(
        "FileVersion",
        &std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into()),
    );
    res.set(
        "ProductVersion",
        &std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into()),
    );

    if let Err(error) = res.compile() {
        // Иконка — украшение: сборку из-за неё не ломаем, но сообщаем.
        println!("cargo:warning=иконка не встроена: {error}");
    }
}
