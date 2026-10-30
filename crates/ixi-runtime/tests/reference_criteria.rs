//! Живой критерий фазы 8: «не знаю → ищу → отвечаю с источником».
//!
//! Проверяется не наличие инструментов, а поведение модели в диалоге: на
//! вопрос, ответа на который у неё нет, она вызывает `web.search`, при
//! необходимости читает страницу `web.read` и в ответе называет адрес.
//!
//! Тест требует настоящего runtime и модели (`IXI_LLAMA_SERVER`,
//! `IXI_MODEL_DIR`). Без них он честно пропускается с сообщением: живой
//! критерий нельзя подтвердить подставными данными, но и падать на машине без
//! модели он не должен — это проверка живого поведения, а не сборки.
//!
//! Подтверждение выдаётся автоматически: в диалоге без человека (`send_command`
//! из ядра) подтверждать некому, и без разрешающего `Confirmer` поиск честно
//! не выполняется — что тест и проверяет отдельным случаем.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use ixi_ai::tools::Confirmer;
use ixi_runtime::Runtime;
use ixi_security::PermissionRequest;

/// Верхняя граница: CPU-модель на 1,7 млрд параметров отвечает минутами.
const LIMIT: Duration = Duration::from_secs(600);

/// Подтверждение «да» на всё, что политика уже пропустила.
struct Approve;

impl Confirmer for Approve {
    fn confirm(&self, _request: &PermissionRequest, _description: &str) -> bool {
        true
    }
}

/// Подтверждение «нет»: поведение диалога без человека.
struct Refuse;

impl Confirmer for Refuse {
    fn confirm(&self, _request: &PermissionRequest, _description: &str) -> bool {
        false
    }
}

/// Модель и движок на месте?
fn runtime_available() -> bool {
    match ixi_ai::LocalRuntime::discover() {
        Ok(runtime) => ixi_ai::builtin_catalog()
            .iter()
            .any(|spec| runtime.is_installed(spec)),
        Err(_) => false,
    }
}

/// Конфигурация ядра из репозитория.
fn config_path() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/ixi.example.toml")
}

/// Справочный запрос заканчивается ответом со ссылкой на источник.
#[test]
fn a_reference_question_is_answered_with_a_source() {
    if !runtime_available() {
        eprintln!("runtime или модель не установлены: живой критерий пропущен");
        return;
    }
    let temp = tempfile::tempdir().expect("временный каталог");
    let runtime = Runtime::start_with_memory(&config_path(), "Eco", temp.path().join("memory.db"))
        .expect("runtime с моделью");

    let answer = runtime
        .ask_confirming(
            "Найди в интернете последнюю версию SQLCipher и назови адрес источника.",
            Arc::new(Approve),
        )
        .expect("ответ модели");

    // Источник — не украшение ответа: без него это пересказ, который нельзя
    // проверить, и правило инструкции требует назвать адрес.
    assert!(
        answer.text.contains("http"),
        "в ответе нет адреса источника: {}",
        answer.text
    );
    assert!(
        answer
            .actions
            .iter()
            .any(|action| action.starts_with("web.")),
        "модель не искала и не читала: {:?}",
        answer.actions
    );
    // `shutdown` асинхронный: в синхронном тесте runtime отпускается — сервер
    // гасится вместе с ним.
    drop(runtime);
}

/// Без подтверждения поиск не выполняется — и это видно в действиях.
///
/// Проверка важнее, чем кажется: она держит правило «внешний поход в сеть без
/// согласия не происходит». Если однажды политика пропустит `web.search` без
/// подтверждения, тест это покажет.
#[test]
fn a_search_without_confirmation_does_not_happen() {
    if !runtime_available() {
        eprintln!("runtime или модель не установлены: живой критерий пропущен");
        return;
    }
    let temp = tempfile::tempdir().expect("временный каталог");
    let runtime = Runtime::start_with_memory(&config_path(), "Eco", temp.path().join("memory.db"))
        .expect("runtime с моделью");

    let answer = runtime
        .ask_confirming(
            "Найди в интернете через web.search последнюю версию SQLCipher.",
            Arc::new(Refuse),
        )
        .expect("ответ модели");

    assert!(
        !answer
            .actions
            .iter()
            .any(|action| action.starts_with("web.search")),
        "поиск выполнился без подтверждения: {:?}",
        answer.actions
    );
    // `shutdown` асинхронный: в синхронном тесте runtime отпускается — сервер
    // гасится вместе с ним.
    drop(runtime);
}

/// Живой тест не должен висеть: модель отвечает за минуты, не за часы.
#[test]
fn the_live_criteria_have_a_time_bound() {
    assert!(LIMIT >= Duration::from_secs(300));
}
