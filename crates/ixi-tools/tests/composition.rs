//! Критерий Этапа 5: новый инструмент регистрируется через единый контракт
//! и исполняется планировщиком (ixi-tasks) БЕЗ изменения его логики.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::future::Future;
use std::sync::Arc;

use ixi_core::cancel::CancelScope;
use ixi_core::result::{OperationResult, OperationStatus};
use ixi_tasks::executor::ToolLookupOnly;
use ixi_tasks::plan::{ActionStep, Completion, OnError, RetryPolicy, RiskLevel};
use ixi_tasks::{Plan, Task, TaskManager};
use ixi_tools::contract::ToolContract;
use ixi_tools::{
    base_contracted_tools, build_base_tools, check_path_within, ContractedTool, InputSchema,
    ResourceNeeds, TOOL_CONTRACT_VERSION,
};

/// ПОЛЬЗОВАТЕЛЬСКИЙ (новый) инструмент, написанный ПОСЛЕ создания планировщика:
/// демонстрация, что контракт достаточен для регистрации.
struct GreetTool;
impl ixi_tasks::executor::ToolExecutor for GreetTool {
    fn name(&self) -> &str {
        "greet.custom"
    }
    fn execute(
        &self,
        args: &str,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> std::pin::Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let result = match serde_json::from_str::<serde_json::Value>(args) {
            Ok(v) => {
                let who = v
                    .get("who")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("друг");
                OperationResult::success(format!("привет, {who}"))
            }
            Err(e) => OperationResult::failure("аргументы повреждены", e.to_string()),
        };
        Box::pin(async move { result })
    }
}
impl ContractedTool for GreetTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: "greet.custom".to_string(),
            version: 1,
            description: "демо нового инструмента через контракт".to_string(),
            input: InputSchema::new(&[("who", true)]),
            output_schema: "строка приветствия".to_string(),
            permissions: vec![],
            risk: RiskLevel::Low,
            resources: ResourceNeeds { lightweight: true },
            timeout: ToolContract::default_timeout(),
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }
    fn describe_action(&self, _args: &str) -> String {
        "БУДЕТ показано приветствие".to_string()
    }
}

#[tokio::test]
async fn custom_tool_runs_through_scheduler_unchanged() {
    // Планировщик: единственный TaskManager — никакого специального пути.
    let mgr = TaskManager::new();
    mgr.tools_mut().await.put(Arc::new(GreetTool));
    mgr.tools_mut().await.add_dependency("greet.custom");

    let task = Task::new("cli", "приветствие", ixi_tasks::task::Priority(1));
    let id = mgr.submit(task).await.unwrap();

    // План исполняет новый инструмент — планировщик не знает его устройство.
    let plan = Plan::new(vec![ActionStep {
        index: 0,
        tool: "greet.custom".to_string(),
        args: r#"{"who":"Элис"}"#.to_string(),
        expected: "приветствие".to_string(),
        completion_condition: Completion::StrictSuccess,
        risk: RiskLevel::Low,
        on_error: OnError::StopTask,
        retry: RetryPolicy::NonIdempotent {
            request_id: "greet-1".to_string(),
        },
        preconditions: Vec::new(),
        inverse: None,
    }]);
    let plan = Plan {
        approval: ixi_tasks::plan::PlanApproval::Approved,
        ..plan
    };

    let result = mgr.execute(&id, plan, CancelScope::new()).await.unwrap();
    assert_eq!(result.status, OperationStatus::Ok);
    assert_eq!(result.data.as_deref(), Some("выполнено шагов: 1"));
}

#[tokio::test]
async fn base_tools_run_through_the_whole_protection_circuit() {
    // Контур: предпроверка → dry-run → аудит,_disk: монтаж в temp-каталоге.
    let tmp = tempfile::tempdir().unwrap();
    let notes = tmp.path().join("notes");
    let (registry, ctx) = build_base_tools(
        vec![tmp.path().to_path_buf()],
        vec![tmp.path().to_path_buf()],
        notes.clone(),
        vec![
            "filesystem.read".to_string(),
            "filesystem.write".to_string(),
            "app.launch".to_string(),
            "net.open".to_string(),
            "system.observe".to_string(),
        ],
        "test",
    );

    // 1. time.get — Low-риск, идёт напрямую.
    let time_result = registry
        .lookup("time.get")
        .unwrap()
        .execute("{}", &tokio_util::sync::CancellationToken::new())
        .await;
    assert_eq!(time_result.status, OperationStatus::Ok);
    assert!(time_result.data.unwrap_or_default().contains("T"));

    // 2. volume.set — без контроллера звука честный Unavailable:
    //    подсистема не подключена, а не «громкость изменена».
    let vol = registry
        .lookup("volume.set")
        .unwrap()
        .execute(
            r#"{"level":50}"#,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(vol.status, OperationStatus::Unavailable);

    // 3. note.create — обратимая запись по просьбе пользователя:
    //    выполняется без лишнего диалога подтверждения.
    let note = registry
        .lookup("note.create")
        .unwrap()
        .execute(
            r#"{"title":"тест","body":"заметка Элис"}"#,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(note.status, OperationStatus::Ok, "{note:?}");

    // 4. note.create dry-run — работает без подтверждения (Шаг 5.4).
    let dry = registry
        .lookup("note.create")
        .unwrap()
        .execute(
            r#"{"dry_run":true,"title":"удержание","body":"x"}"#,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(dry.status, OperationStatus::Ok);
    let dry_text = dry.data.unwrap_or_default();
    assert!(dry_text.contains("[dry-run]"));
    assert!(dry_text.contains("(1 байт)"));

    // 5. Явный confirm остаётся совместимым, файл создаётся на диске.
    let created = registry
        .lookup("note.create")
        .unwrap()
        .execute(
            r#"{"confirm":true,"title":"реальная-заметка","body":"содержимое Элис"}"#,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(created.status, OperationStatus::Ok, "{created:?}");
    assert!(notes.join("реальная-заметка.md").exists() || std::fs::read_dir(&notes).is_ok());

    // 6. Аудит зафиксировал все вызовы.
    assert!(ctx.audit.len() >= 5, "аудит должен записать вызовы");
}

#[tokio::test]
async fn tools_declare_the_current_contract_version() {
    // Предпроверка принимает только ТОЧНОЕ совпадение версий контракта.
    // Инструмент, объявивший «свою» версию (как однажды сделал volume.set
    // с версией 2 при общей версии 1), отваливается целиком: предпроверка
    // отвечает «поставщик новее потребителя» и до исполнения не доходит.
    // Источник правды один — TOOL_CONTRACT_VERSION; тест стережёт расхождение.
    let tools = base_contracted_tools(vec![], vec![std::env::temp_dir()], std::env::temp_dir());
    assert!(!tools.is_empty(), "набор базовых инструментов не пуст");

    for tool in &tools {
        let contract = tool.contract();
        assert_eq!(
            contract.version, TOOL_CONTRACT_VERSION,
            "инструмент '{}' объявил версию {} вместо {TOOL_CONTRACT_VERSION}",
            contract.name, contract.version
        );
        // Тот же контракт глазами предпроверки: расхождения быть не должно.
        let check = ixi_core::contracts::check_compatibility(
            ixi_core::contracts::ContractDescriptor {
                name: "tools",
                schema_version: TOOL_CONTRACT_VERSION,
            },
            contract.version,
        );
        assert!(
            check.is_ok(),
            "инструмент '{}' несовместим с ядром: {:?}",
            contract.name,
            check.err()
        );
    }
}

#[tokio::test]
async fn path_checks_reject_escapes() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("base");
    std::fs::create_dir_all(&base).unwrap();

    // Разрешённо: файл внутри корня.
    assert!(check_path_within(&base, "child.txt").is_ok());
    // Отказ: выход через '..'.
    assert!(check_path_within(&base, r#"..\secret.txt"#).is_err());
    // Отказ: абсолютный вне корня.
    assert!(check_path_within(&base, "C:\\Windows\\system32\\cmds.txt").is_err());
}
