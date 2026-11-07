//! Инструменты файлового менеджера (поверх [`crate::fileops`]).
//!
//! | Инструмент | Что делает | Риск |
//! |---|---|---|
//! | `file.list` | каталог: сортировка, фильтр, скрытые | чтение |
//! | `file.info` | сведения о файле или каталоге | чтение |
//! | `file.mkdir` | создать каталог | изменение |
//! | `file.copy` | копировать, политика конфликтов | изменение |
//! | `file.move` | переносить, политика конфликтов | изменение |
//! | `file.rename` | переименовать в каталоге | изменение |
//! | `file.trash` | убрать в корзину IXI | изменение |
//! | `file.undo` | отменить операцию или показать журнал | изменение |
//!
//! Все изменения обратимы и записываются в журнал; постоянного удаления нет.
//! Операции над несколькими объектами, каталогами, заменой или большим
//! объёмом сначала возвращают **предпросмотр** и выполняются только при
//! `apply=true`: человек видит, что произойдёт, до того как оно произойдёт.
//!
//! Тяжёлая работа с диском идёт в блокирующем пуле, чтобы копирование
//! гигабайтов не занимало поток асинхронного исполнителя.
//!
//! Ошибка здесь — единый контрактный `OperationResult` ядра (144 байта), тот
//! самый, что уходит в шину как есть: `Box` поменял бы публичный контракт
//! инструментов ради размера стека, поэтому крупный `Err` оставлен осознанно.
#![allow(clippy::result_large_err)]

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;

use crate::base::{args_or_fail, boxed, str_field};
use crate::contract::{
    ContractedTool, InputSchema, Postcondition, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION,
};
use crate::fileops::{
    execute_transfer, execute_trash, format_ms, human_size, list_dir, make_dir, plan_transfer,
    rename_path, shown, tally, trash_paths, undo, Conflict, Jail, OpKind, Report, SortKey, Store,
    MAX_LIST,
};

type Res = Result<OperationResult<String>, OperationResult<String>>;
type Exec = Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>;

fn fail(summary: &str, reason: impl Into<String>) -> OperationResult<String> {
    OperationResult::failure(summary, reason)
}

fn bool_field(map: &Map<String, Value>, key: &str) -> Option<bool> {
    map.get(key).and_then(Value::as_bool)
}

fn count_field(map: &Map<String, Value>, key: &str) -> Option<usize> {
    map.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
}

/// Список строк из поля-массива либо из одиночной строки.
fn string_list(
    map: &Map<String, Value>,
    plural: &str,
    single: &str,
) -> Result<Vec<String>, OperationResult<String>> {
    if let Some(value) = map.get(plural) {
        return match value {
            Value::Array(items) => items
                .iter()
                .map(|item| {
                    item.as_str().map(str::to_string).ok_or_else(|| {
                        fail(
                            "аргументы неверны",
                            format!("'{plural}' должен содержать строки"),
                        )
                    })
                })
                .collect(),
            Value::String(text) => Ok(vec![text.clone()]),
            _ => Err(fail(
                "аргументы неверны",
                format!("'{plural}' — массив строк"),
            )),
        };
    }
    match str_field(map, single) {
        Some(text) => Ok(vec![text.to_string()]),
        None => Err(fail(
            "не указан путь",
            format!("нужно поле '{plural}' или '{single}'"),
        )),
    }
}

/// Общее состояние инструментов: границы и корзина.
pub struct FileManager {
    read: Jail,
    write: Jail,
    store: Store,
}

impl FileManager {
    /// Менеджер с корнями чтения и записи и каталогом корзины.
    pub fn new(read_roots: &[PathBuf], write_roots: &[PathBuf], trash_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            read: Jail::new(read_roots),
            write: Jail::new(write_roots),
            store: Store::new(trash_dir),
        })
    }

    fn list(&self, map: &Map<String, Value>) -> Res {
        let path = str_field(map, "path").unwrap_or(".");
        let dir = self
            .read
            .resolve_existing(path)
            .map_err(|error| fail("путь недоступен", error))?;
        if !dir.is_dir() {
            return Err(fail("это не каталог", shown(&dir)));
        }
        if self.store.protects(&dir) {
            return Err(fail("корзина IXI скрыта", "используйте file.undo"));
        }
        let sort = SortKey::parse(str_field(map, "sort"))
            .map_err(|error| fail("аргументы неверны", error))?;
        let limit = count_field(map, "limit").unwrap_or(100).min(MAX_LIST);
        let (entries, total) = list_dir(
            &dir,
            sort,
            bool_field(map, "desc").unwrap_or(false),
            str_field(map, "filter"),
            bool_field(map, "hidden").unwrap_or(false),
            limit,
        )
        .map_err(|error| fail("каталог не прочитан", error))?;
        if entries.is_empty() {
            return Ok(OperationResult::success(format!("{}: пусто", shown(&dir))));
        }
        let mut text = format!("{}: {total} записей (UTC)", shown(&dir));
        for entry in &entries {
            let tag = if entry.link {
                "L"
            } else if entry.is_dir {
                "D"
            } else {
                "F"
            };
            let size = if entry.is_dir || entry.link {
                String::new()
            } else {
                human_size(entry.size)
            };
            text.push_str(&format!(
                "\n[{tag}] {}\t{size}\t{}",
                entry.name,
                format_ms(entry.modified_ms)
            ));
        }
        if total > entries.len() {
            text.push_str(&format!(
                "\n… показано {} из {total}; уточните filter или limit",
                entries.len()
            ));
        }
        Ok(OperationResult::success(text))
    }

    fn info(&self, map: &Map<String, Value>) -> Res {
        let raw =
            str_field(map, "path").ok_or_else(|| fail("не указан путь", "нет поля 'path'"))?;
        let path = self
            .read
            .resolve_existing(raw)
            .map_err(|error| fail("путь недоступен", error))?;
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|error| fail("сведения недоступны", error.to_string()))?;
        let mut text = format!(
            "{}\nтип: {}",
            shown(&path),
            if meta.is_dir() {
                "каталог"
            } else {
                "файл"
            }
        );
        if meta.is_dir() {
            let counted = tally(&path);
            text.push_str(&format!(
                "\nфайлов: {}{}\nкаталогов: {}\nразмер: {}",
                counted.files,
                if counted.truncated {
                    " (подсчёт неполный)"
                } else {
                    ""
                },
                counted.dirs,
                human_size(counted.bytes)
            ));
            if counted.links > 0 {
                text.push_str(&format!("\nссылок пропущено: {}", counted.links));
            }
        } else {
            text.push_str(&format!(
                "\nразмер: {} ({} байт)",
                human_size(meta.len()),
                meta.len()
            ));
        }
        if let Ok(modified) = meta.modified() {
            if let Ok(elapsed) = modified.duration_since(std::time::UNIX_EPOCH) {
                text.push_str(&format!(
                    "\nизменён: {} UTC",
                    format_ms(elapsed.as_millis())
                ));
            }
        }
        text.push_str(&format!(
            "\nтолько чтение: {}",
            if meta.permissions().readonly() {
                "да"
            } else {
                "нет"
            }
        ));
        Ok(OperationResult::success(text))
    }

    fn mkdir(&self, map: &Map<String, Value>) -> Res {
        let raw =
            str_field(map, "path").ok_or_else(|| fail("не указан путь", "нет поля 'path'"))?;
        let (dir, op) = make_dir(&self.write, &self.store, raw)
            .map_err(|error| fail("каталог не создан", error))?;
        Ok(OperationResult::success(format!(
            "создан каталог {} (операция {op}; отмена: file.undo)",
            shown(&dir)
        )))
    }

    fn transfer(&self, kind: OpKind, map: &Map<String, Value>) -> Res {
        let sources = string_list(map, "sources", "source")?;
        let dest = str_field(map, "dest")
            .ok_or_else(|| fail("не указано назначение", "нет поля 'dest'"))?;
        let conflict = Conflict::parse(str_field(map, "conflict"))
            .map_err(|error| fail("аргументы неверны", error))?;
        let plan = plan_transfer(
            &self.read,
            &self.write,
            &self.store,
            kind,
            &sources,
            dest,
            conflict,
        )
        .map_err(|error| fail("операция не запланирована", error))?;
        let verb = if kind == OpKind::Copy {
            "будет скопировано"
        } else {
            "будет перенесено"
        };
        if plan.items.is_empty() {
            return Ok(OperationResult::partial(
                "ничего не сделано".to_string(),
                plan.skipped.join("; "),
            ));
        }
        if plan.needs_preview() && bool_field(map, "apply") != Some(true) {
            return Ok(OperationResult::partial(
                format!(
                    "ПРЕДПРОСМОТР, ничего не изменено.\n{}\nЧтобы выполнить, повторите вызов с apply=true.",
                    plan.describe(verb)
                ),
                "ждёт apply=true".to_string(),
            ));
        }
        Ok(summarize(
            &execute_transfer(&self.store, &plan),
            if kind == OpKind::Copy {
                "скопировано"
            } else {
                "перенесено"
            },
            &plan.skipped,
        ))
    }

    fn rename(&self, map: &Map<String, Value>) -> Res {
        let raw =
            str_field(map, "path").ok_or_else(|| fail("не указан путь", "нет поля 'path'"))?;
        let name = str_field(map, "new_name")
            .ok_or_else(|| fail("не указано имя", "нет поля 'new_name'"))?;
        let (from, to, op) = rename_path(&self.write, &self.store, raw, name)
            .map_err(|error| fail("не переименовано", error))?;
        Ok(OperationResult::success(format!(
            "{} → {} (операция {op}; отмена: file.undo)",
            shown(&from),
            shown(&to)
        )))
    }

    fn trash(&self, map: &Map<String, Value>) -> Res {
        let paths = string_list(map, "paths", "path")?;
        let (plan, targets) = trash_paths(&self.write, &self.store, &paths)
            .map_err(|error| fail("не запланировано", error))?;
        if targets.is_empty() {
            return Ok(OperationResult::partial(
                "ничего не сделано".to_string(),
                plan.skipped.join("; "),
            ));
        }
        if plan.needs_preview() && bool_field(map, "apply") != Some(true) {
            let mut text = format!(
                "ПРЕДПРОСМОТР, ничего не изменено.\nбудет убрано в корзину IXI: {} объектов, файлов {}, {}",
                plan.items.len(),
                plan.files(),
                human_size(plan.bytes())
            );
            for item in plan.items.iter().take(20) {
                text.push_str(&format!("\n  {}", shown(&item.from)));
            }
            text.push_str(
                "\nЭто обратимо (file.undo). Чтобы выполнить, повторите вызов с apply=true.",
            );
            return Ok(OperationResult::partial(
                text,
                "ждёт apply=true".to_string(),
            ));
        }
        Ok(summarize(
            &execute_trash(&self.store, &targets),
            "убрано в корзину",
            &plan.skipped,
        ))
    }

    fn undo(&self, map: &Map<String, Value>) -> Res {
        if bool_field(map, "list") == Some(true) {
            let ops = self.store.list_ops(count_field(map, "limit").unwrap_or(10));
            if ops.is_empty() {
                return Ok(OperationResult::success("журнал операций пуст".to_string()));
            }
            let mut text = String::from("последние операции (новые первыми):");
            for record in ops {
                let id = record.get("id").and_then(Value::as_str).unwrap_or("?");
                let kind = record.get("kind").and_then(Value::as_str).unwrap_or("?");
                let count = record
                    .get("entries")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let undone = record.get("undone").and_then(Value::as_bool) == Some(true);
                text.push_str(&format!(
                    "\n  {id}  {kind}  объектов {count}{}",
                    if undone { "  [отменена]" } else { "" }
                ));
            }
            return Ok(OperationResult::success(text));
        }
        undo(&self.write, &self.store, str_field(map, "op"))
            .map(OperationResult::success)
            .map_err(|error| fail("отмена не выполнена", error))
    }
}

/// Итог операции для ответа: успех, частичный успех или отказ.
fn summarize(report: &Report, verb: &str, skipped: &[String]) -> OperationResult<String> {
    let mut text = format!(
        "{verb}: {} объектов, файлов {}, {}",
        report.done,
        report.files,
        human_size(report.bytes)
    );
    if !report.op_id.is_empty() {
        text.push_str(&format!("\nоперация {} (отмена: file.undo)", report.op_id));
    }
    let mut notes: Vec<String> = skipped
        .iter()
        .map(|note| format!("пропущено: {note}"))
        .collect();
    notes.extend(report.failed.iter().map(|note| format!("ошибка: {note}")));
    if report.done == 0 {
        return OperationResult::failure("ничего не выполнено", notes.join("; "));
    }
    if notes.is_empty() {
        OperationResult::success(text)
    } else {
        OperationResult::partial(text, notes.join("; "))
    }
}

/// Исполнитель: проверка аргументов, отмена, затем работа в блокирующем пуле.
fn run<F>(manager: &Arc<FileManager>, args: &str, cancel: &CancellationToken, op: F) -> Exec
where
    F: FnOnce(&FileManager, &Map<String, Value>) -> Res + Send + 'static,
{
    let manager = Arc::clone(manager);
    let args = args.to_string();
    let cancel = cancel.clone();
    boxed(async move {
        let map = args_or_fail(&args)?;
        if cancel.is_cancelled() {
            return Err(OperationResult::cancelled("операция отменена до начала"));
        }
        tokio::task::spawn_blocking(move || op(&manager, &map))
            .await
            .map_err(|error| fail("операция прервана", error.to_string()))?
    })
}

fn contract(
    name: &str,
    description: &str,
    fields: &[(&str, bool)],
    output: &str,
    writes: bool,
) -> ToolContract {
    ToolContract {
        name: name.to_string(),
        version: TOOL_CONTRACT_VERSION,
        description: description.to_string(),
        input: InputSchema::new(fields),
        output_schema: output.to_string(),
        permissions: vec![if writes {
            "filesystem.write"
        } else {
            "filesystem.read"
        }
        .to_string()],
        risk: if writes {
            RiskLevel::Medium
        } else {
            RiskLevel::Low
        },
        resources: ResourceNeeds { lightweight: false },
        timeout: Duration::from_secs(if writes { 600 } else { 30 }),
        cancellable: true,
        // Изменяющие операции не повторяются сами: повтор копирования — это
        // уже вторая копия.
        max_retries: u32::from(!writes),
        external_output: !writes,
    }
}

fn arg(args: &str, key: &str) -> String {
    serde_json::from_str::<Value>(args)
        .ok()
        .and_then(|value| value.get(key).and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| "?".to_string())
}

macro_rules! file_tool {
    ($(#[$doc:meta])* $name:ident, $tool:literal, $desc:literal, $fields:expr, $out:literal, $writes:literal,
     |$manager:ident, $map:ident| $body:expr, $describe:expr) => {
        $(#[$doc])*
        pub struct $name(pub Arc<FileManager>);

        impl ToolExecutor for $name {
            fn name(&self) -> &str {
                $tool
            }
            fn execute(&self, args: &str, cancel: &CancellationToken) -> Exec {
                run(&self.0, args, cancel, |$manager: &FileManager, $map: &Map<String, Value>| $body)
            }
        }

        impl ContractedTool for $name {
            fn contract(&self) -> ToolContract {
                contract($tool, $desc, $fields, $out, $writes)
            }
            fn describe_action(&self, args: &str) -> String {
                let describe: fn(&str) -> String = $describe;
                describe(args)
            }
            fn postcondition(&self) -> Postcondition {
                Postcondition::NoChange
            }
        }
    };
}

file_tool!(
    /// `file.list`: содержимое каталога.
    FileListTool, "file.list", "содержимое каталога: сортировка, фильтр, скрытые",
    &[("path", false), ("sort", false), ("desc", false), ("limit", false), ("filter", false), ("hidden", false)],
    "строки «[D|F|L] имя, размер, время UTC»", false,
    |manager, map| manager.list(map),
    |args| format!("БУДЕТ показан каталог {} (только чтение)", arg(args, "path"))
);

file_tool!(
    /// `file.info`: сведения о файле или каталоге.
    FileInfoTool, "file.info", "сведения о файле или каталоге: тип, размер, время, число файлов",
    &[("path", true)],
    "несколько строк сведений", false,
    |manager, map| manager.info(map),
    |args| format!("БУДУТ показаны сведения о {} (только чтение)", arg(args, "path"))
);

file_tool!(
    /// `file.mkdir`: создать каталог.
    FileMkdirTool, "file.mkdir", "создать каталог (отменяется через file.undo)",
    &[("path", true)],
    "путь созданного каталога и номер операции", true,
    |manager, map| manager.mkdir(map),
    |args| format!("БУДЕТ создан каталог {}", arg(args, "path"))
);

file_tool!(
    /// `file.copy`: копирование с предпросмотром.
    FileCopyTool, "file.copy",
    "копировать файлы и каталоги (sources или source, dest, conflict=skip|rename|overwrite, apply=true для выполнения крупных операций)",
    &[("sources", false), ("source", false), ("dest", true), ("conflict", false), ("apply", false)],
    "итог или предпросмотр; номер операции для file.undo", true,
    |manager, map| manager.transfer(OpKind::Copy, map),
    |args| format!("БУДЕТ скопировано в {} (крупные операции сначала покажут предпросмотр)", arg(args, "dest"))
);

file_tool!(
    /// `file.move`: перенос с предпросмотром.
    FileMoveTool, "file.move",
    "переносить файлы и каталоги (sources или source, dest, conflict=skip|rename|overwrite, apply=true для выполнения крупных операций)",
    &[("sources", false), ("source", false), ("dest", true), ("conflict", false), ("apply", false)],
    "итог или предпросмотр; номер операции для file.undo", true,
    |manager, map| manager.transfer(OpKind::Move, map),
    |args| format!("БУДЕТ перенесено в {} (крупные операции сначала покажут предпросмотр)", arg(args, "dest"))
);

file_tool!(
    /// `file.rename`: переименование.
    FileRenameTool, "file.rename", "переименовать файл или каталог в том же каталоге (существующее имя не заменяется)",
    &[("path", true), ("new_name", true)],
    "старый и новый путь, номер операции", true,
    |manager, map| manager.rename(map),
    |args| format!("БУДЕТ переименовано: {} → {}", arg(args, "path"), arg(args, "new_name"))
);

file_tool!(
    /// `file.trash`: в корзину IXI вместо удаления.
    FileTrashTool, "file.trash",
    "убрать файлы и каталоги в корзину IXI (path или paths, apply=true для нескольких объектов и каталогов); безвозвратного удаления нет",
    &[("paths", false), ("path", false), ("apply", false)],
    "итог или предпросмотр; номер операции для file.undo", true,
    |manager, map| manager.trash(map),
    |args| format!("БУДЕТ убрано в корзину IXI: {} (обратимо)", arg(args, "path"))
);

file_tool!(
    /// `file.undo`: отмена операции или журнал.
    FileUndoTool, "file.undo", "отменить последнюю операцию файлового менеджера (op — конкретную; list=true — показать журнал)",
    &[("op", false), ("list", false), ("limit", false)],
    "итог отмены либо список операций", true,
    |manager, map| manager.undo(map),
    |_args| "БУДЕТ отменена операция файлового менеджера".to_string()
);

/// Все инструменты файлового менеджера.
pub fn file_manager_tools(
    read_roots: &[PathBuf],
    write_roots: &[PathBuf],
    trash_dir: PathBuf,
) -> Vec<Arc<dyn ContractedTool>> {
    let manager = FileManager::new(read_roots, write_roots, trash_dir);
    vec![
        Arc::new(FileListTool(Arc::clone(&manager))),
        Arc::new(FileInfoTool(Arc::clone(&manager))),
        Arc::new(FileMkdirTool(Arc::clone(&manager))),
        Arc::new(FileCopyTool(Arc::clone(&manager))),
        Arc::new(FileMoveTool(Arc::clone(&manager))),
        Arc::new(FileRenameTool(Arc::clone(&manager))),
        Arc::new(FileTrashTool(Arc::clone(&manager))),
        Arc::new(FileUndoTool(manager)),
    ]
}

#[cfg(test)]
mod tests {
    #![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
    use super::*;
    use ixi_core::result::OperationStatus;

    struct Env {
        _dir: tempfile::TempDir,
        root: PathBuf,
        tools: Vec<Arc<dyn ContractedTool>>,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let root = base.join("work");
        std::fs::create_dir(&root).unwrap();
        let tools = file_manager_tools(
            std::slice::from_ref(&root),
            std::slice::from_ref(&root),
            base.join("trash"),
        );
        Env {
            _dir: dir,
            root,
            tools,
        }
    }

    fn call(env: &Env, name: &str, args: Value) -> OperationResult<String> {
        let tool = env
            .tools
            .iter()
            .find(|tool| tool.contract().name == name)
            .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(tool.execute(&args.to_string(), &CancellationToken::new()))
    }

    fn path(env: &Env, name: &str) -> String {
        env.root.join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn every_tool_declares_a_contract_with_the_current_version() {
        let env = env();
        let names: Vec<String> = env.tools.iter().map(|tool| tool.contract().name).collect();
        assert_eq!(
            names,
            [
                "file.list",
                "file.info",
                "file.mkdir",
                "file.copy",
                "file.move",
                "file.rename",
                "file.trash",
                "file.undo"
            ]
        );
        for tool in &env.tools {
            assert_eq!(tool.contract().version, TOOL_CONTRACT_VERSION);
        }
        let list = env.tools[0].contract();
        assert_eq!(list.risk, RiskLevel::Low);
        assert_eq!(env.tools[3].contract().risk, RiskLevel::Medium);
        assert_eq!(env.tools[3].contract().max_retries, 0);
    }

    #[test]
    fn single_file_copy_runs_and_directory_move_asks_for_preview() {
        let env = env();
        std::fs::write(env.root.join("a.txt"), "x").unwrap();
        std::fs::create_dir(env.root.join("dst")).unwrap();
        let copied = call(
            &env,
            "file.copy",
            serde_json::json!({"source": path(&env, "a.txt"), "dest": path(&env, "dst")}),
        );
        assert_eq!(copied.status, OperationStatus::Ok, "{copied:?}");
        assert!(env.root.join("dst/a.txt").exists());

        std::fs::create_dir(env.root.join("proj")).unwrap();
        let preview = call(
            &env,
            "file.move",
            serde_json::json!({"source": path(&env, "proj"), "dest": path(&env, "dst")}),
        );
        assert!(preview
            .data
            .as_deref()
            .unwrap_or_default()
            .contains("ПРЕДПРОСМОТР"));
        assert!(
            env.root.join("proj").exists(),
            "предпросмотр ничего не меняет"
        );
        let applied = call(
            &env,
            "file.move",
            serde_json::json!({"source": path(&env, "proj"), "dest": path(&env, "dst"), "apply": true}),
        );
        assert_eq!(applied.status, OperationStatus::Ok, "{applied:?}");
        assert!(env.root.join("dst/proj").exists());
    }

    #[test]
    fn trash_then_undo_brings_the_file_back() {
        let env = env();
        std::fs::write(env.root.join("old.txt"), "old").unwrap();
        let trashed = call(
            &env,
            "file.trash",
            serde_json::json!({"path": path(&env, "old.txt")}),
        );
        assert_eq!(trashed.status, OperationStatus::Ok, "{trashed:?}");
        assert!(!env.root.join("old.txt").exists());
        let history = call(&env, "file.undo", serde_json::json!({"list": true}));
        assert!(history
            .data
            .as_deref()
            .unwrap_or_default()
            .contains("trash"));
        let undone = call(&env, "file.undo", serde_json::json!({}));
        assert_eq!(undone.status, OperationStatus::Ok, "{undone:?}");
        assert!(env.root.join("old.txt").exists());
    }

    #[test]
    fn listing_and_info_work_and_outside_paths_are_refused() {
        let env = env();
        std::fs::write(env.root.join("a.txt"), "hello").unwrap();
        let listed = call(
            &env,
            "file.list",
            serde_json::json!({"path": env.root.to_string_lossy()}),
        );
        assert!(listed.data.as_deref().unwrap_or_default().contains("a.txt"));
        let info = call(
            &env,
            "file.info",
            serde_json::json!({"path": path(&env, "a.txt")}),
        );
        assert!(info.data.as_deref().unwrap_or_default().contains("5 байт"));
        let outside = env.root.parent().unwrap().to_string_lossy().into_owned();
        let refused = call(&env, "file.list", serde_json::json!({"path": outside}));
        assert_ne!(refused.status, OperationStatus::Ok);
    }
}
