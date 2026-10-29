//! Критерий Шагов 12.6.1.7–12.6.1.11.
//!
//! Браузер (локальная страница), документы (TXT/PDF), winget (поиск/отказ без
//! подтверждения), администрирование (чтение), Dev Agent (разрешённые
//! команды), память опыта (сохранение/секреты). Каждый сценарий ограничен
//! сверху по времени.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::time::{Duration, Instant};

use ixi_autonomy::{
    recall, remember, search, Admin, DevAgent, DevCommand, DocumentPage, Documents, Experience,
    Installer, WebError,
};

fn bounded(what: &str, limit: Duration, body: impl FnOnce()) {
    let start = Instant::now();
    body();
    let elapsed = start.elapsed();
    assert!(
        elapsed < limit,
        "{what}: превышена верхняя граница {limit:?}, заняло {elapsed:?}"
    );
}

fn browser_available() -> bool {
    ixi_autonomy::Browser::new().probe().is_ok()
}

/// Общая страница браузера одна: тесты, которые через неё ходят, идут
/// по очереди, иначе поиск уводит страницу из-под чтения.
static BROWSER_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Локальный HTTP-сервер над каталогом: живая проверка без внешней сети.
fn serve(root: &std::path::Path) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("порт");
    let port = listener.local_addr().expect("адрес").port();
    let server_root = root.to_path_buf();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(8) {
            let Ok(mut stream) = stream else { continue };
            use std::io::{Read, Write};
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer);
            let request = String::from_utf8_lossy(&buffer);
            let path = request
                .split_whitespace()
                .nth(1)
                .unwrap_or("/")
                .trim_start_matches('/');
            let path = if path.is_empty() { "index.html" } else { path };
            let body = std::fs::read_to_string(server_root.join(path))
                .unwrap_or_else(|_| "<html><title>404</title><body>missing</body></html>".into());
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
        }
    });
    port
}

/// Поиск по живой сети: выдача приходит настоящими адресами.
///
/// Сеть — внешнее условие: без неё сценарий честно пропускается, а не падает,
/// — но там, где сеть есть, находка обязана быть читаемой.
#[test]
fn web_search_returns_readable_hits() {
    use ixi_tasks::executor::ToolExecutor;
    bounded("web.search", Duration::from_secs(120), || {
        let _guard = BROWSER_LOCK.lock().expect("замок браузера");
        if !browser_available() {
            eprintln!("браузер недоступен: сценарий пропущен (честный Unavailable)");
            return;
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let cancel = tokio_util::sync::CancellationToken::new();
        let outcome = runtime.block_on(
            ixi_autonomy::WebSearchTool
                .execute(r#"{"query":"Rust programming language"}"#, &cancel),
        );
        if !outcome.is_success() {
            let note = outcome.data.unwrap_or_default();
            eprintln!("сеть недоступна: сценарий пропущен ({note})");
            return;
        }
        let text = outcome.data.unwrap_or_default();
        assert!(text.contains("Поиск"), "{text}");
        assert!(text.contains("Адрес: http"), "{text}");
        assert!(!text.contains("ничего не найдено"), "{text}");
        // Подмена выдачи мусором бывает тише капчи: у находки обязан быть
        // непустой заголовок и настоящий адрес, а не переходник поисковика.
        assert!(!text.contains("Адрес: https://www.bing.com/ck/"), "{text}");
        for line in text.lines().filter(|line| line.starts_with("Адрес: ")) {
            assert!(line.len() > "Адрес: ".len() + 12, "{line}");
        }
    });
}

/// Чтение страницы инструментом: текст приходит вместе с источником.
///
/// Источник — не украшение: ответ по странице должен называть, откуда он, и
/// проверка идёт по нему первым.
#[test]
fn web_read_tool_returns_the_page_with_its_source() {
    use ixi_tasks::executor::ToolExecutor;
    bounded("web.read", Duration::from_secs(120), || {
        let _guard = BROWSER_LOCK.lock().expect("замок браузера");
        if !browser_available() {
            eprintln!("браузер недоступен: сценарий пропущен (честный Unavailable)");
            return;
        }
        let root = tempfile::tempdir().expect("каталог");
        std::fs::write(
            root.path().join("index.html"),
            "<html><head><title>IXI read</title></head><body><h1>Заголовок</h1><p>IXI page 42</p></body></html>",
        )
        .expect("страница");
        let port = serve(root.path());
        let url = format!("http://127.0.0.1:{port}/index.html");

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let cancel = tokio_util::sync::CancellationToken::new();
        let args = format!(r#"{{"url":"{url}"}}"#);
        let outcome = runtime.block_on(ixi_autonomy::WebReadTool.execute(&args, &cancel));
        assert!(outcome.is_success(), "статус {:?}", outcome.status);
        let content = outcome.data.unwrap_or_default();
        assert!(
            content.starts_with(&format!("Источник: {url}")),
            "{content}"
        );
        assert!(content.contains("Заголовок: IXI read"), "{content}");
        assert!(content.contains("IXI page 42"), "{content}");
    });
}

#[test]
fn browser_opens_a_local_page_and_extracts_text() {
    bounded("браузер", Duration::from_secs(120), || {
        // Локальный HTTP-сервер: без внешней сети.
        let root = tempfile::tempdir().expect("каталог");
        std::fs::write(
            root.path().join("index.html"),
            "<html><head><title>IXI test</title></head><body><h1>Привет</h1><p>IXI browser 42</p><a href=\"/next.html\">next</a></body></html>",
        )
        .expect("страница");
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("порт");
        let port = listener.local_addr().expect("адрес").port();
        let server_root = root.path().to_path_buf();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(8) {
                let Ok(mut stream) = stream else { continue };
                use std::io::{Read, Write};
                let mut buffer = [0u8; 2048];
                let _ = stream.read(&mut buffer);
                let request = String::from_utf8_lossy(&buffer);
                let path = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/")
                    .trim_start_matches('/');
                let path = if path.is_empty() { "index.html" } else { path };
                let body = std::fs::read_to_string(server_root.join(path)).unwrap_or_else(|_| {
                    "<html><title>404</title><body>missing</body></html>".into()
                });
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });

        if !browser_available() {
            eprintln!("браузер недоступен: сценарий пропущен (честный Unavailable)");
            return;
        }
        eprintln!("браузер доступен: Playwright + Chrome");
        let browser = ixi_autonomy::Browser::new();
        let (url, title) = browser
            .open(&format!("http://127.0.0.1:{port}/index.html"))
            .expect("открытие");
        assert!(!url.is_empty());
        assert!(title.contains("IXI"));
        let text = browser.text(None).expect("текст");
        assert!(text.contains("IXI browser 42"), "{text:?}");
        browser.click("a").expect("клик");
        let text = browser.text(None).expect("текст после клика");
        assert!(text.contains("missing"), "переход не произошёл: {text:?}");
    });
}

#[test]
fn browser_rejects_non_http_schemes() {
    bounded("схемы", Duration::from_secs(20), || {
        let browser = ixi_autonomy::Browser::new();
        assert!(browser.open("file:///C:/Windows/win.ini").is_err());
        assert!(browser.open("data:text/html,hi").is_err());
    });
}

#[test]
fn documents_extract_text_and_pdf_pages() {
    bounded("документы", Duration::from_secs(60), || {
        let root = tempfile::tempdir().expect("каталог");
        let text_path = root.path().join("note.txt");
        std::fs::write(&text_path, "IXI document 42\nвторая строка").expect("txt");
        let documents = Documents::new();
        let pages = documents.extract(&text_path).expect("txt");
        assert_eq!(pages.len(), 1);
        assert!(pages[0].text.contains("42"));
        let found = search(&pages, "42", 5);
        assert_eq!(found.len(), 1);

        // PDF генерируется локально без внешних инструментов.
        let pdf_path = root.path().join("note.pdf");
        write_minimal_pdf(&pdf_path, "IXI pdf text 42");
        let pages = documents.extract(&pdf_path).expect("pdf");
        assert!(!pages.is_empty());
        assert!(
            pages.iter().any(|page| page.text.contains("IXI")),
            "PDF текст не извлечён: {:?}",
            pages
        );
    });
}

fn write_minimal_pdf(path: &std::path::Path, text: &str) {
    // Простейший одностраничный PDF с текстом (без сжатия).
    let content = format!("BT /F1 18 Tf 40 700 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut body = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(body.len());
        body.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = body.len();
    body.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for offset in &offsets {
        body.push_str(&format!("{offset:010} 00000 n \n"));
    }
    body.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    std::fs::write(path, body).expect("pdf");
}

#[test]
fn winget_searches_and_requires_confirmation() {
    bounded("winget", Duration::from_secs(120), || {
        let installer = match Installer::discover() {
            Ok(installer) => installer,
            Err(error) => {
                assert!(matches!(error, WebError::Unavailable { .. }), "{error:?}");
                return;
            }
        };
        let packages = installer.search("7zip").expect("поиск");
        assert!(!packages.is_empty(), "winget не нашёл пакет");
        assert!(packages.iter().all(|package| !package.id.is_empty()));
        let refused = installer
            .install(&packages[0].id, false)
            .expect_err("отказ");
        assert!(
            matches!(refused, WebError::Unavailable { .. }),
            "{refused:?}"
        );
    });
}

#[test]
fn admin_reads_services_and_autostart_without_changes() {
    bounded(
        "администрирование",
        Duration::from_secs(40),
        || {
            let admin = Admin;
            let service = admin.service("Winmgmt");
            // Winmgmt есть на Windows; если нет — честная ошибка.
            if let Ok(state) = service {
                assert_eq!(state.name, "Winmgmt");
                assert!(!state.state.is_empty());
            }
            let autostart = admin.autostart().expect("автозагрузка");
            assert!(autostart.len() < 1_000);
        },
    );
}

#[test]
fn dev_agent_runs_only_allowlisted_commands() {
    bounded("Dev Agent", Duration::from_secs(120), || {
        let agent = DevAgent::new(env!("CARGO_MANIFEST_DIR")).expect("агент");
        let status = agent.run(DevCommand::GitStatus).expect("git status");
        assert_eq!(status.command, "git status");
        // «tokens.css» — легитимное имя файла, а не секрет. Проверяем
        // именно присваивание токена, чтобы не ловить ложное срабатывание.
        assert!(!status.output.to_lowercase().contains("token="));
        let files = agent.files();
        assert!(!files.is_empty());
        assert!(files.iter().any(|file| file.ends_with("Cargo.toml")));
    });
}

#[test]
fn experience_is_saved_without_secrets() {
    bounded("опыт", Duration::from_secs(20), || {
        let db = ixi_memory::MemoryDb::open_in_memory().expect("память");
        let mut experience = Experience::new("notepad.exe");
        experience.steps.push("app.open notepad".into());
        experience.elements.push("Edit".into());
        experience.outcome = "успех".into();
        remember(&db, &experience).expect("сохранение");
        let found = recall(&db, "notepad").expect("поиск");
        assert_eq!(found.len(), 1);

        let mut bad = experience.clone();
        bad.outcome = "password=hunter2".into();
        assert!(remember(&db, &bad).is_err());
    });
}

#[test]
fn document_search_returns_page_and_text() {
    let pages = vec![
        DocumentPage {
            page: 1,
            text: "первая страница".into(),
        },
        DocumentPage {
            page: 2,
            text: "ИКСИ на второй странице".into(),
        },
    ];
    let found = search(&pages, "икси", 3);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, 2);
}
