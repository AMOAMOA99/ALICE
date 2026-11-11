//! Инварианты по `cargo metadata` (Фаза 1).
//!
//! Правила, которые не видны по коду, но определяют его форму. Каждое
//! нарушение ломало бы проект незаметно: цикл зависимостей превращался бы в
//! невозможность собрать, а `unsafe` и прямой доступ к SQLite расползались
//! бы по крейтам, пока никто не заметил.
//!
//! # Проверяем
//!
//! * **Запрет циклов** — зависимости идут только вниз по слоям.
//! * **`unsafe` в одной точке** — только `ixi-platform` (ADR-0008).
//! * **SQLite — в двух местах** — `ixi-memory` (база памяти) и
//!   `ixi-events` (append-only журнал Sentinel).
//! * **`ixi-contract` — лист** — контракт не зависит ни от чего: он
//!   описывает интерфейс, а не реализацию.
//!
//! # Как чинить
//!
//! Нарушение цикла: разорвать его на уровне модулей — общий код выносится
//! в крейт ниже. Нарушение `unsafe`: перенести FFI в `ixi-platform`.
//! Третий крейт с SQLite: сначала спросить, зачем ему своя база.

// Тест проверяет инварианты, а не обрабатывает пользовательский ввод: паника
// с внятным сообщением здесь — это и есть результат проверки.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Метаданные рабочего пространства: имя пакета → зависимости на крейты IXI.
fn dependency_graph() -> BTreeMap<String, BTreeSet<String>> {
    let root = repo_root();
    let output = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps"])
        .current_dir(&root)
        .output()
        .expect("cargo metadata выполнился");
    assert!(
        output.status.success(),
        "cargo metadata завершился с ошибкой: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("метаданные разобраны");
    let packages = metadata["packages"].as_array().expect("список пакетов");

    let mut graph = BTreeMap::new();
    for package in packages {
        let name = package["name"].as_str().expect("имя пакета").to_string();
        let mut deps = BTreeSet::new();
        for dependency in package["dependencies"].as_array().expect("зависимости") {
            let dep_name = dependency["name"].as_str().expect("имя зависимости");
            if dep_name.starts_with("ixi-") {
                deps.insert(dep_name.to_string());
            }
        }
        graph.insert(name, deps);
    }
    graph
}

/// Корень репозитория.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("корень репозитория")
        .to_path_buf()
}

/// Слои зависимостей: крейт → слой. Чем больше номер, тем выше слой.
///
/// Слой отражает роль крейта, а не порядок появления: зависимость идёт
/// строго вниз. Крейт, который тянет вверх, нарушает правило — даже если
/// цикла формально нет.
fn layers() -> BTreeMap<&'static str, u8> {
    BTreeMap::from([
        // Слой 0: фундамент, ни от чего не зависит.
        ("ixi-core", 0),
        ("ixi-platform", 0),
        ("ixi-events", 0),
        ("ixi-contract", 0),
        ("ixi-modules", 0),
        ("ixi-plugins", 0),
        ("ixi-services", 0),
        // Домен обучения стоит ниже хранилища: `ixi-memory` хранит навыки,
        // но правила («навык публикуется только после тестов») решаются без
        // базы. Зависимость идёт от хранилища к домену — иначе правило
        // проверялось бы только вместе с файлом базы.
        ("ixi-learning", 0),
        // Слой 1: базовые сервисы поверх фундамента.
        ("ixi-tasks", 1),
        ("ixi-memory", 1),
        ("ixi-resources", 1),
        ("ixi-fault", 1),
        // Слой 2: решения, не зависящие от инфраструктуры.
        ("ixi-security", 2),
        ("ixi-voice", 2),
        ("ixi-intent", 2),
        // Слой 3: инструменты и быстрый путь: обоим нужен класс риска из
        // `ixi-security`, поэтому они не могут стоять ниже.
        ("ixi-tools", 3),
        ("ixi-matcher", 3),
        // Слой 4: интеллект и управление.
        ("ixi-ai", 4),
        ("ixi-autonomy", 4),
        ("ixi-telemetry", 4),
        // Слой 5: оркестрация.
        ("ixi-runtime", 5),
        // Слой 6: оболочка.
        ("ixi-cli", 6),
        ("ixi-desktop-core", 6),
        // Слой 7: процесс ядра.
        ("ixi-core-daemon", 7),
        // Слой 7: клиент ядра другим процессом. IXI-крейтов не тянет — говорит
        // с ядром по JSON-RPC, поэтому слой не создаёт ребра в графе.
        ("ixi-tui", 7),
    ])
}

/// Состояние обхода: 1 — в стеке, 2 — обработан.
const IN_STACK: u8 = 1;
const DONE: u8 = 2;

#[test]
fn dependency_layers_are_acyclic() {
    let graph = dependency_graph();
    let layers = layers();

    for (name, deps) in &graph {
        let Some(&layer) = layers.get(name.as_str()) else {
            panic!("крейт {name} не объявлен в слоях — добавь его в layers()");
        };
        for dep in deps {
            let Some(&dep_layer) = layers.get(dep.as_str()) else {
                panic!("крейт {name} зависит от {dep}, который не объявлен в слоях");
            };
            assert!(
                dep_layer < layer,
                "зависимость идёт вверх по слоям: {name} (слой {layer}) зависит от {dep} (слой {dep_layer})"
            );
        }
    }
}

#[test]
fn no_cycle_in_the_dependency_graph() {
    // Слои проверяют направление, но цикл мог бы остаться внутри слоя.
    // Поэтому цикл ищется отдельно — обходом в глубину.
    let graph = dependency_graph();
    let mut state: BTreeMap<String, u8> = BTreeMap::new();

    fn visit(
        node: &str,
        graph: &BTreeMap<String, BTreeSet<String>>,
        state: &mut BTreeMap<String, u8>,
        path: &mut Vec<String>,
    ) {
        match state.get(node) {
            // Узел в стеке — значит, мы вернулись в него: это цикл.
            Some(&IN_STACK) => {
                let mut cycle = path.clone();
                cycle.push(node.to_string());
                panic!("цикл зависимостей: {}", cycle.join(" → "));
            }
            // Узел уже обработан — второй раз на него не смотрим.
            Some(&DONE) => return,
            _ => {}
        }
        state.insert(node.to_string(), IN_STACK);
        path.push(node.to_string());
        if let Some(deps) = graph.get(node) {
            for dep in deps {
                visit(dep, graph, state, path);
            }
        }
        path.pop();
        state.insert(node.to_string(), DONE);
    }

    for name in graph.keys() {
        let mut path = Vec::new();
        visit(name, &graph, &mut state, &mut path);
    }
}

#[test]
fn contract_crate_depends_on_nothing() {
    // Контракт описывает интерфейс. Если он начнёт зависеть от реализации,
    // его нельзя будет ни сгенерировать, ни проверить отдельно.
    let graph = dependency_graph();
    let deps = graph.get("ixi-contract").expect("крейт ixi-contract");
    assert!(
        deps.is_empty(),
        "ixi-contract не должен ни от чего зависеть, а зависит от: {deps:?}"
    );
}

/// Крейты, которым разрешено работать с SQLite напрямую.
///
/// * `ixi-memory` — база памяти: домены, правила, опыт, XP.
/// * `ixi-events` — append-only журнал Sentinel со своей политикой
///   (квота и retention по возрасту), отдельной от базы памяти.
///
/// Третьего места быть не должно: своя база у нового крейта — это почти
/// всегда «так проще», а потом схемы расходятся и бэкапить приходится две.
/// Когда журнал Sentinel сольётся с памятью (Фаза 4, единый журнал),
/// список сократится до одного крейта.
const SQLITE_ALLOWED: [&str; 2] = ["ixi-memory", "ixi-events"];

#[test]
fn sqlite_lives_only_in_allowed_crates() {
    let root = repo_root();
    let mut offenders: Vec<String> = Vec::new();

    for entry in std::fs::read_dir(root.join("crates")).expect("каталог crates") {
        let entry = entry.expect("элемент каталога");
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let manifest = path.join("Cargo.toml");
        let Ok(text) = std::fs::read_to_string(&manifest) else {
            continue;
        };
        if !text.contains("rusqlite") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("?")
            .to_string();
        if !SQLITE_ALLOWED.contains(&name.as_str()) {
            offenders.push(name);
        }
    }

    assert!(
        offenders.is_empty(),
        "SQLite разрешён только в {SQLITE_ALLOWED:?}, а найден в: {offenders:?}"
    );
}

#[test]
fn unsafe_code_lives_only_in_platform_crate() {
    // ADR-0008: весь FFI — в `ixi-platform`. Всё остальное — безопасный Rust.
    let root = repo_root();
    let mut offenders: Vec<String> = Vec::new();

    // Обходятся только исходники (`src/`): тесты проверяют правило, а не
    // нарушают его.
    let mut stack = vec![root.join("crates")];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let entry = entry.expect("элемент каталога");
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if path.is_dir() {
                if name == "target" || name == "node_modules" {
                    continue;
                }
                // Только исходники крейтов: `src` внутри `crates/<крейт>`.
                if dir.file_name().and_then(|n| n.to_str()) == Some("crates") && name != "src" {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("rs") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !text.contains("allow(unsafe_code)") {
                continue;
            }
            // Путь приводится к прямому разделителю: на Windows обратный
            // слешень ломал бы сравнение с префиксом.
            let relative = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            if !relative.starts_with("crates/ixi-platform/") {
                offenders.push(relative);
            }
        }
    }

    offenders.sort();
    assert!(
        offenders.is_empty(),
        "unsafe разрешён вне ixi-platform: {offenders:?}"
    );
}
