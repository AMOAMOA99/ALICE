//! Сверка документации и артефактов с реестром контракта (Фаза 1).
//!
//! # Зачем
//!
//! Раньше число команд дублировалось в четырёх местах: в диспетчере, в
//! TypeScript-контракте, в тесте паритета и — текстом — в документации.
//! Добавление команды забывали в одном из них, и расхождение всплывало
//! поздно: в интерфейсе как «неизвестная команда», в документации — как
//! неверное число.
//!
//! Теперь число считается один раз, а этот тест проверяет, что всё
//! остальное ему соответствует:
//!
//! * сгенерированные TS-контракт и JSON Schema совпадают с реестром;
//! * числа в документации равны числу команд;
//! * белый список Electron содержит ровно те же команды.
//!
//! # Что чинить при падении
//!
//! ```text
//! cargo run -p ixi-contract --bin generate
//! ```
//!
//! и обновить числа в `docs/IMPLEMENTATION.md`.

// Сверка артефактов — тест: паника с точным сообщением и есть его результат.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use ixi_contract::{json_schema, typescript_contract, COMMANDS, COMMAND_NAMES};

/// Корень репозитория.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("корень репозитория")
        .to_path_buf()
}

/// Прочитать файл репозитория.
fn read(relative: &str) -> String {
    let path = repo_root().join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("не удалось прочитать {}: {error}", path.display()))
}

#[test]
fn generated_typescript_contract_is_up_to_date() {
    let expected = typescript_contract();
    let actual = read("apps/electron/src/core-contract.ts");
    assert_eq!(
        actual, expected,
        "TS-контракт разошёлся с реестром. Пересоберите: cargo run -p ixi-contract --bin generate"
    );
}

#[test]
fn generated_json_schema_is_up_to_date() {
    let expected = format!(
        "{}\n",
        serde_json::to_string_pretty(&json_schema()).expect("схема сериализуется")
    );
    let actual = read("docs/contract/schema.json");
    assert_eq!(
        actual, expected,
        "JSON Schema разошёлся с реестром. Пересоберите: cargo run -p ixi-contract --bin generate"
    );
}

#[test]
fn electron_whitelist_matches_the_registry() {
    let ts = read("apps/electron/src/core-contract.ts");
    for name in COMMAND_NAMES {
        assert!(
            ts.contains(&format!("  \"{name}\",")),
            "в белом списке Electron нет команды {name}"
        );
    }
    // Обратная проверка: в списке нет команд, которых нет в реестре.
    let block = ts
        .split("export const COMMANDS")
        .nth(1)
        .and_then(|rest| rest.split("]);").next())
        .expect("блок COMMANDS в TS-контракте");
    let listed: Vec<&str> = block
        .lines()
        .filter_map(|line| line.trim().strip_prefix('"'))
        .filter_map(|line| line.split('"').next())
        .collect();
    assert_eq!(
        listed.len(),
        COMMANDS.len(),
        "в белом списке Electron {} команд, в реестре {}",
        listed.len(),
        COMMANDS.len()
    );
}

#[test]
fn documentation_mentions_the_real_command_count() {
    // Число команд в тексте документации — такой же дубль, как и список
    // имён. Раньше здесь был список устаревших чисел, и он сам устаревал:
    // очередное «N команды» попадало в него только после того, как ломалось.
    // Поэтому проверяются все числа разом — любое «N команды» в тексте
    // обязано совпадать с реестром.
    let implementation = read("docs/IMPLEMENTATION.md");
    let count = COMMANDS.len();
    let stated = stated_command_counts(&implementation);
    assert!(
        !stated.is_empty(),
        "в docs/IMPLEMENTATION.md не названо число команд"
    );
    for value in stated {
        assert_eq!(
            value, count,
            "в docs/IMPLEMENTATION.md сказано «{value} команды», в реестре — {count}"
        );
    }
}

/// Все числа из оборотов «N команды» / «N команд» в тексте.
///
/// Оборот берётся вместе с окончанием: для 63 грамматика требует «63 команды»,
/// для 66 — «66 команд». Раньше проверка знала только форму «команды» и
/// ломалась на верном тексте, стоило количеству перейти в «команд»: падал не
/// документ, а страж. Теперь обе формы — одна запись числа, а «командного» и
/// «командование» по-прежнему не считаются.
fn stated_command_counts(text: &str) -> Vec<usize> {
    let mut found = Vec::new();
    for needle in [" команды", " команд"] {
        let mut index = 0;
        while let Some(offset) = text[index..].find(needle) {
            let end = index + offset;
            // Слово продолжается — значит, это не «N команд».
            let continues = text[end + needle.len()..]
                .chars()
                .next()
                .map(|symbol| symbol.is_alphabetic())
                .unwrap_or(false);
            if continues {
                index = end + needle.len();
                continue;
            }
            let start = match text[..end]
                .char_indices()
                .rev()
                .find(|(_, symbol)| !symbol.is_ascii_digit())
            {
                Some((position, symbol)) => position + symbol.len_utf8(),
                None => 0,
            };
            if start < end {
                if let Ok(value) = text[start..end].parse::<usize>() {
                    found.push(value);
                }
            }
            index = end + needle.len();
        }
    }
    found
}

/// Число команд в описании IPC-белого списка равно реестру.
///
/// `documentation_mentions_the_real_command_count` ловит только обороты
/// «N команды». Число, записанное как «по белому списку (51)», в этот оборот
/// не попадает — и разъехалось молча: в тексте стояло 51 при 55 командах в
/// реестре. Оборот один, поэтому проверка узкая и явная.
#[test]
fn documentation_whitelist_count_matches_the_registry() {
    const NEEDLE: &str = "белому списку (";
    let implementation = read("docs/IMPLEMENTATION.md");
    let count = COMMANDS.len();

    let mut stated = Vec::new();
    let mut index = 0;
    while let Some(offset) = implementation[index..].find(NEEDLE) {
        let start = index + offset + NEEDLE.len();
        let end = implementation[start..]
            .find(')')
            .map_or(start, |offset| start + offset);
        if let Ok(value) = implementation[start..end].parse::<usize>() {
            stated.push(value);
        }
        index = end;
    }

    assert!(
        !stated.is_empty(),
        "в docs/IMPLEMENTATION.md нет оборота «белому списку (N)» — \
         проверка ослепла, верните её в соответствие с текстом"
    );
    for value in stated {
        assert_eq!(
            value, count,
            "в docs/IMPLEMENTATION.md сказано «белому списку ({value})», \
             в реестре — {count}"
        );
    }
}

#[test]
fn parity_test_and_registry_agree() {
    // Тест паритета в `apps/core-daemon` сверяет число команд с числом,
    // объявленным в самом тесте. Оно должно совпадать с реестром.
    let parity = read("apps/core-daemon/tests/parity.rs");
    let count = COMMANDS.len();
    assert!(
        parity.contains(&format!("{count} команд")),
        "в apps/core-daemon/tests/parity.rs нет числа {count} команд"
    );
}

/// Каждая команда реестра названа в таблице документации.
///
/// Проверка числа команд ловила только количество, но не состав: пять команд
/// (`permission_pending`, `permission_answer`, `evolution_snapshot`,
/// `update_check`, `update_install`) отсутствовали в таблице §3, и расхождение
/// проходило зелёным. Теперь сверяется именно состав.
#[test]
fn documentation_lists_every_command() {
    let implementation = read("docs/IMPLEMENTATION.md");
    // Таблица команд — между заголовком §3 и §4.
    let table = implementation
        .split("## 3. Команды")
        .nth(1)
        .and_then(|rest| rest.split("## 4.").next())
        .expect("раздел §3 в docs/IMPLEMENTATION.md");
    for name in COMMAND_NAMES {
        assert!(
            table.contains(&format!("`{name}`")),
            "команды {name} нет в таблице §3 docs/IMPLEMENTATION.md"
        );
    }
}

/// Число крейтов в документации равно числу членов workspace.
///
/// Ещё один дубль числа, который расходился с кодом (в тексте было «20
/// крейтов» при 21 крейте в workspace).
#[test]
fn documentation_crate_count_matches_the_workspace() {
    let manifest = read("Cargo.toml");
    let members = manifest
        .split("members = [")
        .nth(1)
        .and_then(|rest| rest.split(']').next())
        .expect("список members в Cargo.toml");
    let crates = members
        .split(',')
        .map(|member| member.trim().trim_matches('"'))
        .filter(|member| member.starts_with("crates/"))
        .count();

    let implementation = read("docs/IMPLEMENTATION.md");
    let stated = implementation
        .split("Workspace:")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|word| {
            word.trim_end_matches(|c: char| !c.is_ascii_digit())
                .parse::<usize>()
                .ok()
        })
        .expect("число крейтов в docs/IMPLEMENTATION.md");
    assert_eq!(
        stated, crates,
        "в docs/IMPLEMENTATION.md сказано «{stated} крейт», в workspace — {crates}"
    );
}

/// Версия схемы памяти в документации равна версии в коде.
///
/// `SCHEMA_VERSION` в `ixi-memory` — это версия схемы SQLite, а не версия
/// контракта команд: в тексте стояло «v7» при `SCHEMA_VERSION = 8`.
#[test]
fn documentation_memory_schema_version_matches_the_code() {
    let db = read("crates/ixi-memory/src/db.rs");
    let version = db
        .split("SCHEMA_VERSION: i64 = ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .expect("SCHEMA_VERSION в crates/ixi-memory/src/db.rs");

    let implementation = read("docs/IMPLEMENTATION.md");
    assert!(
        implementation.contains(&format!("схема — v{version}")),
        "в docs/IMPLEMENTATION.md нет «схема — v{version}»: обновите версию схемы"
    );
}

#[test]
fn schema_version_is_declared_everywhere() {
    // Версия схемы показывается в интерфейсе: расхождение версий значит,
    // что оболочка и ядро говорят о разных форматах ответа.
    let ts = read("apps/electron/src/core-contract.ts");
    assert!(
        ts.contains(&format!(
            "export const SCHEMA_VERSION = {}",
            ixi_contract::SCHEMA_VERSION
        )),
        "в TS-контракте нет версии схемы"
    );
    let schema = read("docs/contract/schema.json");
    assert!(
        schema.contains(&format!(
            "\"x-schema-version\": {}",
            ixi_contract::SCHEMA_VERSION
        )),
        "в JSON Schema нет версии схемы"
    );
}

#[test]
fn generated_typescript_has_balanced_generics() {
    // Генератор собирает типы строками, поэтому лишняя `>` не видна ни
    // компилятору Rust, ни сверке текста: файл «совпадает с реестром», но
    // TypeScript его не разбирает. Именно так в `CommandArgTypes` появилась
    // пятая `>` при четырёх ожидаемых.
    //
    // Настоящая проверка синтаксиса — `npm run typecheck` в Electron (уровень
    // `contract` в CI). Здесь дешёвый страж, который ловит опечатку сразу и
    // без Node: в сгенерированном файле нет операторов сравнения, поэтому
    // `<` и `>` встречаются только как скобки обобщений.
    let ts = read("apps/electron/src/core-contract.ts");
    let open = ts.matches('<').count();
    let close = ts.matches('>').count();
    assert_eq!(
        open, close,
        "в TS-контракте {open} открывающих `<` и {close} закрывающих `>` — \
         генератор выдал несбалансированный тип"
    );
}
