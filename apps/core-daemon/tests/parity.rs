//! Паритет команд: каждая из 154 команд доступна через процесс ядра.
//!
//! Тест поднимает настоящий `ixi-core-daemon` с изолированным `LOCALAPPDATA`
//! и проверяет JSON-контракт: те же имена, те же аргументы `camelCase`, те же
//! формы ответов и честные ошибки. Живые `send_command`/`synthesize_speech`
//! здесь не вызываются: им нужны модель и Qwen-TTS — это проверяется отдельно.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use serde_json::{json, Value};

const CALL_TIMEOUT: Duration = Duration::from_secs(90);

struct Daemon {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    next_id: i64,
    _dir: tempfile::TempDir,
}

impl Daemon {
    fn start() -> Self {
        let dir = tempfile::tempdir().expect("временный каталог");
        let mut child = Command::new(env!("CARGO_BIN_EXE_ixi-core-daemon"))
            .env("LOCALAPPDATA", dir.path())
            .env_remove("IXI_MODEL_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("процесс ядра запускается");
        let stdin = child.stdin.take().expect("stdin ядра");
        let stdout = child.stdout.take().expect("stdout ядра");
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });

        let daemon = Self {
            child,
            stdin,
            lines,
            next_id: 1,
            _dir: dir,
        };
        let ready = daemon.read_line(Duration::from_secs(60));
        assert!(
            ready.contains("core_ready"),
            "ядро не сообщило о готовности: {ready}"
        );
        daemon
    }

    fn read_line(&self, timeout: Duration) -> String {
        self.lines
            .recv_timeout(timeout)
            .expect("ядро ответило вовремя")
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        writeln!(self.stdin, "{request}").expect("запрос записан");
        self.stdin.flush().expect("stdin сброшен");

        loop {
            let line = self.read_line(CALL_TIMEOUT);
            let reply: Value = serde_json::from_str(&line).expect("ответ — JSON");
            if reply.get("id").and_then(Value::as_i64) != Some(id) {
                continue;
            }
            if let Some(error) = reply.get("error") {
                return Err(error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("ошибка без текста")
                    .to_string());
            }
            return Ok(reply.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    fn ok(&mut self, method: &str, params: Value) -> Value {
        match self.call(method, params) {
            Ok(value) => value,
            Err(error) => panic!("{method} вернула ошибку: {error}"),
        }
    }

    fn err(&mut self, method: &str, params: Value) -> String {
        match self.call(method, params) {
            Ok(value) => panic!("{method} должна была отказать, вернула {value}"),
            Err(error) => error,
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn array_len(value: &Value) -> usize {
    value
        .as_array()
        .map(|items| items.len())
        .unwrap_or_else(|| panic!("ожидался массив, получено {value}"))
}

#[test]
fn every_command_answers_over_json_rpc() {
    let mut daemon = Daemon::start();

    // Служебный статус: совпадает с реестром контракта (154 команды).
    let status = daemon.ok("core_status", json!({}));
    assert_eq!(status["state"], "ready");
    assert_eq!(
        array_len(&status["commands"]),
        ixi_contract::COMMAND_NAMES.len()
    );
    let exposed = status["commands"]
        .as_array()
        .expect("команды ядра — массив")
        .iter()
        .filter_map(Value::as_str)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(exposed.len(), ixi_contract::COMMAND_NAMES.len());
    for name in ixi_contract::COMMAND_NAMES {
        assert!(exposed.contains(name), "ядро не объявило команду {name}");
    }
    assert_eq!(status["version"], env!("CARGO_PKG_VERSION"));

    // Снимки и журналы.
    let state = daemon.ok("system_state", json!({}));
    assert_eq!(state["schemaVersion"], 1);
    assert!(state["core"]["status"].is_string());
    assert!(state["memory"]["domains"].is_number());
    assert!(state["voice"]["engine"].is_string());
    assert!(state["capturedAt"].is_number());

    let telemetry = daemon.ok("telemetry", json!({}));
    assert!(telemetry.is_null() || telemetry["capturedAt"].is_number());

    assert!(daemon.ok("events", json!({ "limit": 5 })).is_array());
    assert!(daemon.ok("tasks", json!({}))["items"].is_array());
    assert!(daemon.ok("voice_settings", json!({}))["language"].is_string());

    // Панель состояния: вердикт и компоненты на месте. Кнопка «исправить»
    // проверяется отказом: неизвестное действие — ошибка, а не «ничего».
    let health = daemon.ok("health", json!({}));
    assert!(health["verdict"].is_string());
    assert!(health["components"].is_array());
    assert!(health["total"].is_number());
    let unknown_fix = daemon.err("health_fix", json!({ "id": "reset_everything" }));
    assert!(
        unknown_fix.contains("Неизвестное действие"),
        "ошибка: {unknown_fix}"
    );

    // Мастер первого запуска: состояние собирается, а неизвестные профиль и
    // модель отвергаются. Само скачивание не проверяется — оно запускает
    // загрузку на несколько гигабайт.
    let onboarding = daemon.ok("onboarding", json!({}));
    assert!(onboarding["step"].is_string());
    assert!(onboarding["machine"]["gpu"].is_boolean());
    assert!(onboarding["profile"]["options"].is_array());
    assert!(onboarding["profile"]["reason"].is_string());
    assert!(onboarding["models"]["dialogue"]["id"].is_string());
    assert!(onboarding["voice"]["present"].is_boolean());
    // Загрузку никто не начинал: состояние не выдумывается, а отсутствует.
    assert!(
        onboarding["download"].is_null(),
        "download: {}",
        onboarding["download"]
    );
    let bad_profile = daemon.err("onboarding_profile", json!({ "name": "Турбо" }));
    assert!(
        bad_profile.contains("Профиль не выбран"),
        "ошибка: {bad_profile}"
    );
    let bad_model = daemon.err("onboarding_models", json!({ "model": "qwen9-нет-такой" }));
    assert!(bad_model.contains("каталоге"), "ошибка: {bad_model}");
    // Пополнение графа: пустая тема — ошибка до сети, без единого запроса.
    let bad_topic = daemon.err("knowledge_feed", json!({ "topic": "  " }));
    assert!(bad_topic.contains("не указана тема"), "ошибка: {bad_topic}");
    // Фоновое чтение: по умолчанию выключено, включение видно сразу.
    let reading = daemon.ok("background_reading", json!({}));
    assert_eq!(reading["enabled"], false, "по умолчанию фон выключен");
    let turned_on = daemon.ok("background_reading", json!({ "enabled": true }));
    assert_eq!(turned_on["enabled"], true);
    let turned_off = daemon.ok("background_reading", json!({ "enabled": false }));
    assert_eq!(turned_off["enabled"], false);
    // Ошибки: пустой список на чистой установке и честный отказ искать
    // нечего — без единого запроса в сеть.
    assert!(daemon.ok("errors_recent", json!({})).is_array());
    let no_error = daemon.err("error_help", json!({}));
    assert!(no_error.contains("нечего"), "ошибка: {no_error}");
    // Предложение исправления без ошибки — честный отказ: предлагать нечего.
    let no_fix = daemon.err("error_fix", json!({}));
    assert!(no_fix.contains("нечего"), "ошибка: {no_fix}");
    // Применение: неизвестное действие — отказ, а не «ничего не сделал».
    let bad_action = daemon.err("error_apply", json!({ "action": "install_ai_extra" }));
    assert!(
        bad_action.contains("неизвестное действие"),
        "ошибка: {bad_action}"
    );
    let nothing = daemon.err("error_apply", json!({ "action": "none" }));
    assert!(nothing.contains("нечего"), "ошибка: {nothing}");
    // Подтверждение улучшения: без применённого исправления подтверждать нечего.
    let no_confirm = daemon.err("error_confirm", json!({}));
    assert!(
        no_confirm.contains("нечего") || no_confirm.contains("не применялось"),
        "ошибка: {no_confirm}"
    );
    // Состав компонентов: на чистой установке — честный ответ, а не ошибка.
    let components = daemon.ok("components_report", json!({}));
    assert!(components["server"].is_boolean());
    assert!(components["models"].is_array());
    assert!(components["orphans"].is_array());
    assert!(
        components["note"]
            .as_str()
            .is_some_and(|note| !note.is_empty()),
        "у состава компонентов нет итога: {components}"
    );
    assert!(daemon
        .ok("sentinel_history", json!({ "limit": 5 }))
        .is_array());
    assert!(daemon.ok("sentinel_integrity", json!({})).is_array());
    assert!(daemon.ok("sentinel_defender", json!({}))["available"].is_boolean());
    let policy = daemon.ok("sentinel_policy", json!({}));
    assert!(policy["detectors"].is_number());
    assert!(policy["policy"].is_array());

    // Learning Core.
    assert!(daemon.ok("learning_skills", json!({})).is_array());
    assert!(daemon.ok("learning_experiments", json!({})).is_array());
    assert!(daemon.ok("learning_candidates", json!({})).is_array());
    assert!(daemon.ok("learning_rules", json!({})).is_array());
    assert!(daemon
        .ok("learning_dataset", json!({ "limit": 5 }))
        .is_array());
    assert!(daemon.ok("performance_metrics", json!({}))["points"].is_array());

    // Evolution Engine: снимок профиля/навыков/квестов.
    let evolution = daemon.ok("evolution_snapshot", json!({}));
    assert!(evolution["overall"].is_number());
    assert!(evolution["skills"].is_array());
    assert!(evolution["quests"].is_array());
    assert!(evolution["dimensions"].is_array());

    // Медиа и погода: либо реальные данные, либо честный отказ.
    let media = daemon.ok("media_now_playing", json!({}));
    assert!(media.is_null() || media["title"].is_string());
    let weather = daemon.ok("weather", json!({}));
    assert_eq!(weather["status"], "unavailable");
    assert!(weather["note"].is_string());

    // Обновления: проверка ходит в GitHub, поэтому честный ответ — либо
    // «доступна новая версия», либо «обновление недоступно» с причиной.
    // Молчаливого «обновлений нет» быть не должно.
    let update = daemon.ok("update_check", json!({}));
    assert!(!update["currentVersion"]
        .as_str()
        .unwrap_or_default()
        .is_empty());
    assert!(["upToDate", "available", "unavailable", "error"]
        .contains(&update["status"].as_str().unwrap_or_default()));
    if update["status"] == "unavailable" {
        assert!(
            update["note"].is_string(),
            "недоступность обновлений должна объясняться"
        );
    }

    // Безопасная команда без моделей.
    assert!(daemon.ok("stop_speech", json!({})).is_null());

    // Подтверждения: очередь пуста, а ответ на несуществующий запрос —
    // честная ошибка, а не «ок».
    assert!(daemon.ok("permission_pending", json!({})).is_array());
    let unknown = daemon.err("permission_answer", json!({ "id": 999_999, "allow": true }));
    assert!(
        unknown.contains("не найден") || unknown.contains("неизвестн"),
        "ошибка: {unknown}"
    );

    // Подогрев голоса: либо запущенная загрузка (`true`/`false`), либо
    // честный отказ, если Qwen3-TTS в изолированном профиле не установлен.
    match daemon.call("warm_voice", json!({})) {
        Ok(value) => assert!(value.is_boolean(), "warm_voice вернул {value}"),
        Err(error) => assert!(error.contains("недоступен"), "ошибка: {error}"),
    }
}

#[test]
fn memory_commands_round_trip_on_isolated_storage() {
    let mut daemon = Daemon::start();

    let entry = daemon.ok(
        "memory_remember",
        json!({ "category": "preferences", "key": "parity", "value": "ok" }),
    );
    let id = entry["id"].as_i64().expect("id записи");
    assert_eq!(entry["source"], "command-center");
    assert_eq!(entry["value"], "ok");

    let found = daemon.ok("memory_entries", json!({ "query": "parity" }));
    assert_eq!(array_len(&found), 1);
    assert_eq!(found[0]["id"], json!(id));
    assert!(daemon
        .ok("memory_similar", json!({ "query": "parity" }))
        .is_array());

    assert_eq!(
        daemon.ok(
            "memory_set_entry_disabled",
            json!({ "id": id, "disabled": true })
        ),
        json!(true)
    );
    assert_eq!(
        array_len(&daemon.ok("memory_entries", json!({ "query": "parity" }))),
        0
    );
    let hidden = daemon.ok(
        "memory_entries",
        json!({ "query": "parity", "includeDisabled": true }),
    );
    assert_eq!(array_len(&hidden), 1);
    assert_eq!(hidden[0]["disabled"], json!(true));

    assert_eq!(
        daemon.ok(
            "memory_set_domain",
            json!({ "domain": "notes", "enabled": false })
        ),
        json!(true)
    );
    assert_eq!(
        daemon.ok(
            "memory_set_domain",
            json!({ "domain": "notes", "enabled": true })
        ),
        json!(true)
    );

    let exported = daemon.ok("memory_export_json", json!({}));
    let document = exported.as_str().expect("экспорт — строка JSON");
    assert!(document.contains("parity"));

    let report = daemon.ok(
        "memory_import_json",
        json!({ "json": document, "replace": false, "confirmReplace": false }),
    );
    assert_eq!(report["mode"], "merge");
    assert!(report["backupPath"].is_string());

    let refused = daemon.err(
        "memory_import_json",
        json!({ "json": document, "replace": true, "confirmReplace": false }),
    );
    assert!(refused.contains("подтвержд"), "ожидался отказ: {refused}");

    let pruned = daemon.ok("memory_prune", json!({ "days": 3650 }));
    assert!(pruned["backupPath"].is_string());
    assert!(pruned["cutoffMs"].is_number());

    // Отчёт о дубликатах: отчёт, а не удаление. На пустом хранилище — ноль.
    let dedup = daemon.ok("memory_duplicates", json!({}));
    assert_eq!(dedup["totalDuplicates"], 0);
    assert!(dedup["entryGroups"].is_array());
    assert!(dedup["noteGroups"].is_array());

    // Журнал решений о разрешениях: массив, очистка — идемпотентна.
    let history = daemon.ok("permission_history", json!({}));
    assert!(history.is_array());
    assert_eq!(daemon.ok("permission_clear", json!({})), json!(null));
    assert!(daemon.ok("permission_history", json!({})).is_array());

    // Метрика защитного контура: числа; неверный вердикт отклоняется.
    let metrics = daemon.ok("guard_metrics", json!({}));
    assert!(metrics["total"].is_number());
    assert!(metrics["falsePositiveRate"].is_number());
    assert_eq!(
        daemon.ok("guard_classify", json!({ "verdict": "confirmed" })),
        json!(null)
    );
    assert!(daemon.ok("guard_metrics", json!({}))["confirmed"].is_number());
    let bad = daemon.err("guard_classify", json!({ "verdict": "maybe" }));
    assert!(bad.contains("Вердикт"), "ожидался отказ: {bad}");

    // Реестр источников автономного обучения: добавление → индексация → сброс → удаление.
    let sources = daemon.ok("learning_sources", json!({}));
    assert!(sources.is_array());
    let note_path = std::env::temp_dir().join(format!(
        "ixi-parity-source-{}-{}.md",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("время")
            .as_millis()
    ));
    std::fs::write(&note_path, "Первый абзац.\n\nВторой абзац о памяти.\n").expect("запись файла");
    let note_uri = note_path.to_string_lossy().to_string();
    let added = daemon.ok(
        "learning_source_add",
        json!({ "uri": note_uri, "kind": "local_file", "title": "Заметки", "license": "", "trust": "fact" }),
    );
    assert_eq!(added["uri"], note_uri);
    assert_eq!(added["status"], "registered");
    assert_eq!(added["chunks"], 0);
    let source_id = added["id"].as_i64().expect("id источника");
    // Статус не может опережать реальную индексацию.
    let premature = daemon.err(
        "learning_source_set_status",
        json!({ "id": source_id, "status": "indexed" }),
    );
    assert!(
        premature.contains("проиндексируйте"),
        "ожидался отказ: {premature}"
    );
    let indexed = daemon.ok("learning_index_source", json!({ "id": source_id }));
    assert_eq!(indexed["source"]["status"], "indexed");
    assert_eq!(indexed["chunks"], 2);
    assert!(indexed["source"]["checksum"]
        .as_str()
        .is_some_and(|value| value.len() == 16));
    assert_eq!(array_len(&daemon.ok("learning_sources", json!({}))), 1);
    // Поиск по индексу находит проиндексированный текст.
    let search = daemon.ok("learning_search", json!({ "query": "памяти" }));
    assert!(array_len(&search) > 0, "поиск должен найти фрагмент");
    assert!(search[0]["text"].is_string());
    // Сводка по опыту: структура с паттернами и статистикой.
    let experience = daemon.ok("learning_experience", json!({}));
    assert!(experience["patterns"].is_array());
    assert!(experience["stats"]["totalPatterns"].is_number());
    // Планировщик простоя: возвращает сводку и число записанных паттернов.
    let maintenance = daemon.ok("learning_idle_maintenance", json!({}));
    assert!(maintenance["writtenPatterns"].is_number());
    assert!(maintenance["stats"]["totalPatterns"].is_number());
    let reset = daemon.ok(
        "learning_source_set_status",
        json!({ "id": source_id, "status": "registered" }),
    );
    assert_eq!(reset["status"], "registered");
    assert_eq!(reset["chunks"], 0);
    assert_eq!(
        daemon.ok("learning_source_remove", json!({ "id": source_id })),
        json!(true)
    );
    let _ = std::fs::remove_file(&note_path);
    assert_eq!(array_len(&daemon.ok("learning_sources", json!({}))), 0);

    assert_eq!(daemon.ok("memory_forget", json!({ "id": id })), json!(true));
    assert_eq!(
        array_len(&daemon.ok(
            "memory_entries",
            json!({ "query": "parity", "includeDisabled": true })
        )),
        0
    );
}

#[test]
fn local_features_round_trip_and_unsupported_integrations_fail_closed() {
    let mut daemon = Daemon::start();

    // Личная история включена по умолчанию (локально, в шифрованной базе)
    // и поддерживает сохранённые настройки.
    let history = daemon.ok("memory_history_status", json!({}));
    assert_eq!(history["enabled"], true);
    let enabled = daemon.ok("memory_history_settings", json!({ "enabled": true }));
    assert_eq!(enabled["enabled"], true);
    assert_eq!(
        daemon.ok("memory_history_retention", json!({ "days": 90 })),
        json!(0)
    );
    assert!(daemon
        .ok("memory_history_search", json!({ "query": "not-found" }))
        .is_array());
    assert_eq!(
        daemon.ok("memory_history_settings", json!({ "enabled": false }))["count"],
        0
    );

    // Личный граф хранит только явно подтверждённые связи и provenance.
    let remembered_fact = daemon.ok(
        "memory_graph_remember",
        json!({
            "subject": "Parity User",
            "predicate": "prefers",
            "object": "local tests",
        }),
    );
    assert_eq!(remembered_fact["provenance"], "explicit-user");
    let relation_id = remembered_fact["relationId"].as_i64().expect("id связи");
    let personal_graph = daemon.ok("memory_graph_query", json!({ "subject": "Parity User" }));
    assert_eq!(array_len(&personal_graph["facts"]), 1);
    assert_eq!(personal_graph["facts"][0]["predicate"], "prefers");
    assert_eq!(personal_graph["facts"][0]["objectValue"], "local tests");
    assert_eq!(
        daemon.ok(
            "memory_graph_alias",
            json!({ "canonicalName": "Parity User", "alias": "Test User" }),
        ),
        json!(true)
    );
    assert_eq!(
        daemon.ok("memory_graph_forget", json!({ "relationId": relation_id }),),
        json!(true)
    );

    // Wiki создаёт только явные страницы; ссылки не превращаются в заглушки.
    let page = daemon.ok(
        "memory_wiki_save",
        json!({
            "title": "Parity Notes",
            "body": "Локальная страница [[missing-target]].",
            "source": "parity-test",
        }),
    );
    let slug = page["slug"].as_str().expect("slug страницы").to_string();
    assert_eq!(page["source"], "parity-test");
    assert_eq!(
        array_len(&daemon.ok("memory_wiki_search", json!({ "query": "Parity" }))),
        1
    );
    assert_eq!(
        daemon.ok("memory_wiki_page", json!({ "slug": slug }))["backlinks"],
        json!([])
    );
    assert_eq!(
        daemon.ok("memory_wiki_delete", json!({ "slug": slug })),
        json!(true)
    );
    assert_eq!(
        array_len(&daemon.ok("memory_wiki_search", json!({ "query": "Parity" }))),
        0
    );

    // Clipboard privacy settings persist. Keep background polling disabled in
    // parity tests so they never read the developer's real system clipboard.
    let clipboard = daemon.ok("clipboard_history_status", json!({}));
    assert_eq!(clipboard["enabled"], false);
    assert_eq!(
        daemon.ok(
            "clipboard_history_settings",
            json!({
                "enabled": true, "retentionDays": 14, "maxItems": 100,
            })
        )["maxItems"],
        100
    );
    assert_eq!(
        daemon.ok("clipboard_history_auto_status", json!({}))["enabled"],
        false
    );
    assert_eq!(
        daemon.ok(
            "clipboard_history_auto_capture",
            json!({ "enabled": false })
        )["enabled"],
        false
    );
    assert!(daemon
        .ok("clipboard_history_search", json!({ "query": "not-found" }))
        .is_array());
    assert_eq!(
        daemon.ok("clipboard_history_settings", json!({ "enabled": false }))["enabled"],
        false
    );

    // Макросы сохраняются выключенными; включение — явное согласие человека,
    // запуск идёт через исполнитель с allowlist и матрицей разрешений.
    let user_macro = daemon.ok(
        "macro_save",
        json!({
            "name": "safe draft",
            "stepsJson": "[{\"tool\":\"time.get\",\"args\":{}}]",
        }),
    );
    assert_eq!(user_macro["enabled"], false);
    let preview = daemon.ok("macro_preview", json!({ "id": user_macro["id"] }));
    assert_eq!(preview["executable"], false);
    daemon.ok(
        "macro_set_enabled",
        json!({ "id": user_macro["id"], "enabled": true }),
    );
    let preview = daemon.ok("macro_preview", json!({ "id": user_macro["id"] }));
    assert_eq!(preview["executable"], true);
    let report = daemon.ok(
        "macro_run",
        json!({ "id": user_macro["id"], "confirm": true }),
    );
    assert_eq!(report["total"], 1, "{report}");
    assert_eq!(report["ok"], true, "{report}");

    // Одноразовые уведомления и черновики интеграций хранятся локально; сеть
    // не включается от сохранения endpoint.
    let schedule_time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("системное время после Unix epoch")
        .as_millis() as i64
        + 60_000;
    let unsupported_power = daemon.err(
        "power_schedule_add",
        json!({ "action": "sleep", "atMs": schedule_time }),
    );
    assert!(
        unsupported_power.contains("не поддержано"),
        "{unsupported_power}"
    );
    let unknown_power = daemon.err(
        "power_schedule_add",
        json!({ "action": "shutdown", "atMs": schedule_time }),
    );
    assert!(
        unknown_power.contains("sleep и hibernate"),
        "{unknown_power}"
    );
    assert!(daemon.ok("power_schedule_list", json!({})).is_array());
    assert!(daemon
        .err("power_schedule_remove", json!({ "id": 1 }))
        .contains("удалять нечего"));

    let stale_power = daemon.ok("power_schedule_list", json!({}));
    assert!(stale_power.as_array().is_some_and(Vec::is_empty));

    let reminder_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("системное время после Unix epoch")
        .as_millis() as i64
        + 900;
    let reminder_id = daemon.ok(
        "evolution_schedule",
        json!({
            "name": "Parity notification",
            "specification": serde_json::json!({
                "trigger": { "kind": "at", "atMs": reminder_at },
                "action": { "kind": "notify", "args": { "message": "Parity reminder delivered" } },
            }).to_string(),
        }),
    );
    assert_eq!(
        daemon.ok(
            "evolution_schedule_set",
            json!({ "id": reminder_id, "enabled": true })
        ),
        json!(true)
    );
    let mut delivered = false;
    for _ in 0..50 {
        let events = daemon.ok("events", json!({ "limit": 256 }));
        delivered = events.as_array().is_some_and(|items| {
            items.iter().any(|event| {
                event["kind"] == "schedule_notification"
                    && event["message"]
                        .as_str()
                        .is_some_and(|message| message.contains("Parity reminder delivered"))
            })
        });
        if delivered {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        delivered,
        "одноразовое уведомление должно попасть в event feed ядра"
    );
    assert!(daemon
        .err(
            "integration_configure",
            json!({
                "kind": "caldav", "endpoint": "https://example.invalid", "enabled": true,
            })
        )
        .contains("не реализованы"));
    let integration_id = daemon.ok(
        "integration_configure",
        json!({
            "kind": "caldav", "endpoint": "https://example.invalid", "enabled": false,
        }),
    );
    assert_eq!(
        daemon.ok("integration_remove", json!({ "id": integration_id })),
        json!(true)
    );
    assert!(daemon
        .err("calendar_events", json!({ "fromMs": 100, "toMs": 100 }))
        .contains("fromMs < toMs"));

    let temperature = daemon.ok("system_temperature", json!({}));
    assert!(temperature["available"].is_boolean());
    assert!(temperature["sensors"].is_array());
    if temperature["available"] == true {
        assert!(!temperature["sensors"].as_array().unwrap().is_empty());
        assert!(temperature["sensors"][0]["celsius"].is_number());
        assert!(temperature["sensors"][0]["source"].is_string());
    }
}

#[test]
fn learning_and_voice_commands_validate_their_input() {
    let mut daemon = Daemon::start();

    let experiment = daemon.ok(
        "learning_record_experiment",
        json!({
            "hypothesis": "паритет",
            "metric": "accuracy",
            "baseline": 0.5,
            "candidate": 0.7,
            "higherIsBetter": true,
            "minGain": 0.1,
        }),
    );
    assert!(experiment["id"].is_string());
    assert!(experiment["gain"].is_number());

    let missing_skill = daemon.err(
        "learning_skill_transition",
        json!({ "id": "no-such-skill", "action": "test" }),
    );
    assert!(!missing_skill.is_empty());
    let missing_rule = daemon.err("learning_evaluate_rule", json!({ "name": "no-such-rule" }));
    assert!(!missing_rule.is_empty());

    let changed = daemon.ok(
        "set_voice_setting",
        json!({ "key": "voice_language", "value": "ru" }),
    );
    assert_eq!(changed["language"], "ru");
    let restored = daemon.ok(
        "set_voice_setting",
        json!({ "key": "voice_language", "value": "auto" }),
    );
    assert_eq!(restored["language"], "auto");
    let invalid = daemon.err(
        "set_voice_setting",
        json!({ "key": "voice_language", "value": "de" }),
    );
    assert!(
        invalid.contains("auto"),
        "ожидался список языков: {invalid}"
    );
}

#[test]
fn protocol_rejects_unknown_commands_and_bad_arguments() {
    let mut daemon = Daemon::start();

    let unknown = daemon.err("rm_rf", json!({}));
    assert!(unknown.contains("Неизвестная команда"), "{unknown}");

    let bad_type = daemon.err("memory_forget", json!({ "id": "nope" }));
    assert!(bad_type.contains("id"), "{bad_type}");

    // send_command без текста обязан отказать до вызова модели.
    let missing = daemon.err("send_command", json!({}));
    assert!(missing.contains("text"), "{missing}");

    // Вход голосового диалога: без Vosk/модели — честная ошибка, не пустой текст.
    let asr = daemon.err("transcribe_audio", json!({ "pcm": "AAAA" }));
    assert!(asr.contains("Распознавание"), "{asr}");
    let no_pcm = daemon.err("transcribe_audio", json!({}));
    assert!(no_pcm.contains("pcm"), "{no_pcm}");

    // Потоковое распознавание: тот же честный отказ и та же проверка аргумента.
    let stream = daemon.err("voice_stream", json!({ "pcm": "AAAA" }));
    assert!(stream.contains("Распознавание"), "{stream}");
    let no_stream_pcm = daemon.err("voice_stream", json!({}));
    assert!(no_stream_pcm.contains("pcm"), "{no_stream_pcm}");

    // Неизвестное имя метода не должно выглядеть успехом.
    let bad_method = daemon.err("weather_now", json!({}));
    assert!(bad_method.contains("Неизвестная команда"), "{bad_method}");
}
