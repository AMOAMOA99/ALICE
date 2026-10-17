//! Интеграционный критерий Этапа 10 (раздел XIII спецификации).
//!
//! «Сбой стороннего расширения не ломает ядро», и плагин безопасно
//! устанавливается и отключается без изменения ядра. Манифест проверяется,
//! доступ выдаётся явно, недоверенный код изолируется.
//!
//! Каждый сценарий имеет верхнюю границу времени.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use alice_plugins::{
    demo, Capability, Dependency, Diagnostics, Entry, IsolationPolicy, PackageOrigin, Permission,
    Plugin, PluginContext, PluginError, PluginManager, PluginManagerConfig, PluginManifest,
    PluginState, ResourceRequirements, ToolExport, UpdateOutcome, MANIFEST_FILE,
    SUPPORTED_MANIFEST_SCHEMA,
};

/// Верхняя граница времени одного сценария.
const LIMIT: Duration = Duration::from_secs(20);

/// Путь к вспомогательному процессу-плагину (собирается Cargo).
const HELPER: &str = env!("CARGO_BIN_EXE_plugin_helper");

fn config() -> PluginManagerConfig {
    PluginManagerConfig {
        core_version: alice_plugins::Version::new(0, 1, 0),
        core_tools: vec!["time.get".to_string()],
        policy: IsolationPolicy::allow([Capability::FileSystem]),
        trusted_keys: vec!["demo-key".to_string()],
        trusted_registries: Vec::new(),
        process_timeout: Duration::from_secs(5),
    }
}

fn write_package(dir: &Path, json: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join(MANIFEST_FILE), json).unwrap();
}

fn package_dir(root: &Path, id: &str, version: &str) -> PathBuf {
    root.join(id).join(version)
}

fn process_manifest(id: &str, version: &str, tool: &str, args: &[&str]) -> PluginManifest {
    PluginManifest {
        schema: SUPPORTED_MANIFEST_SCHEMA,
        id: id.to_string(),
        version: version.to_string(),
        description: "Внешний процесс-плагин".to_string(),
        core: "^0.1".to_string(),
        dependencies: Vec::new(),
        tools: vec![ToolExport {
            name: tool.to_string(),
            description: "convert".to_string(),
        }],
        config: BTreeMap::new(),
        permissions: Vec::new(),
        resources: ResourceRequirements::default(),
        entry: Entry {
            command: HELPER.to_string(),
            args: args.iter().map(|s| s.to_string()).collect(),
            stop: None,
        },
        diagnostics: vec!["health".to_string()],
        origin: PackageOrigin::Signed {
            key: "demo-key".to_string(),
            signature: "sig".to_string(),
        },
    }
}

fn register_demo_factories(manager: &mut PluginManager) {
    manager.register_factory(
        "demo.unit-converter",
        Arc::new(|_| Some(Box::new(demo::UnitConverterPlugin::new()))),
    );
    manager.register_factory(
        "demo.fs-probe",
        Arc::new(|_| Some(Box::new(demo::FileSystemProbePlugin::new()))),
    );
}

#[tokio::test]
async fn criterion_manifest_validation_gates_installation() {
    let work = async {
        let temp = tempfile::tempdir().unwrap();
        let mut manager = PluginManager::open(temp.path(), config()).unwrap();

        let mut bad = demo::unit_converter_manifest().unwrap();

        // Некорректная структура/идентификатор.
        bad.id = "Bad Id".to_string();
        let dir = package_dir(temp.path(), "bad", "1.0.0");
        write_package(&dir, &serde_json::to_string(&bad).unwrap());
        assert!(manager.install(&dir).is_err());

        // Несовместимость с ядром.
        let mut bad = demo::unit_converter_manifest().unwrap();
        bad.core = "^9.0".to_string();
        let dir = package_dir(temp.path(), "bad2", "1.0.0");
        write_package(&dir, &serde_json::to_string(&bad).unwrap());
        assert!(manager.install(&dir).is_err());

        // Отсутствующая зависимость.
        let mut bad = demo::unit_converter_manifest().unwrap();
        bad.dependencies = vec![alice_plugins::Dependency {
            id: "demo.missing".to_string(),
            version: "^1.0".to_string(),
        }];
        let dir = package_dir(temp.path(), "bad3", "1.0.0");
        write_package(&dir, &serde_json::to_string(&bad).unwrap());
        assert!(manager.install(&dir).is_err());

        // Недопустимое разрешение (политика разрешает только файловую систему).
        let mut bad = demo::unit_converter_manifest().unwrap();
        bad.permissions = vec![Permission::Network];
        let dir = package_dir(temp.path(), "bad4", "1.0.0");
        write_package(&dir, &serde_json::to_string(&bad).unwrap());
        assert!(manager.install(&dir).is_err());

        // Конфликт имени инструмента с ядром.
        let mut bad = demo::unit_converter_manifest().unwrap();
        bad.tools = vec![ToolExport {
            name: "time.get".to_string(),
            description: "копия ядра".to_string(),
        }];
        let dir = package_dir(temp.path(), "bad5", "1.0.0");
        write_package(&dir, &serde_json::to_string(&bad).unwrap());
        assert!(manager.install(&dir).is_err());

        // Недоверенное происхождение.
        let mut bad = demo::unit_converter_manifest().unwrap();
        bad.origin = PackageOrigin::Signed {
            key: "unknown-key".to_string(),
            signature: "sig".to_string(),
        };
        let dir = package_dir(temp.path(), "bad6", "1.0.0");
        write_package(&dir, &serde_json::to_string(&bad).unwrap());
        assert!(manager.install(&dir).is_err());

        // Ни один отклонённый пакет не установлен.
        assert!(manager.records().is_empty(), "реестр пуст после отказов");
        assert!(matches!(
            manager.install(&package_dir(temp.path(), "missing", "1.0.0")),
            Err(PluginError::Manifest(_))
        ));
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_example_plugin_installs_and_uninstalls_without_core_change() {
    let work = async {
        let temp = tempfile::tempdir().unwrap();
        let mut manager = PluginManager::open(temp.path(), config()).unwrap();
        register_demo_factories(&mut manager);

        // Пакет берём из встроенного файла примера (без изменения ядра).
        let dir = package_dir(temp.path(), "demo.unit-converter", "1.0.0");
        write_package(&dir, demo::UNIT_CONVERTER_MANIFEST_JSON);

        // Обнаружение и проверка.
        let discovered = manager.discover().unwrap();
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].id, "demo.unit-converter");
        manager.verify(&dir).unwrap();

        // Установка → активация → вызов → диагностика → отключение → удаление.
        let record = manager.install(&dir).unwrap();
        assert_eq!(record.state, PluginState::Installed);

        manager.activate("demo.unit-converter").unwrap();
        assert_eq!(
            manager.state("demo.unit-converter"),
            Some(PluginState::Active)
        );
        assert_eq!(
            manager
                .invoke("demo.unit-converter", "unit.convert", "1 km mi")
                .unwrap(),
            "0.621"
        );
        assert!(manager.diagnostics("demo.unit-converter").unwrap().healthy);

        manager.deactivate("demo.unit-converter").unwrap();
        assert_eq!(
            manager.state("demo.unit-converter"),
            Some(PluginState::Disabled)
        );
        assert!(manager
            .invoke("demo.unit-converter", "unit.convert", "1 km mi")
            .is_err());

        manager.remove("demo.unit-converter").unwrap();
        assert!(manager.record("demo.unit-converter").is_none());
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_manifest_alone_is_not_enough_permission_is_checked() {
    let work = async {
        let temp = tempfile::tempdir().unwrap();
        let mut manager = PluginManager::open(temp.path(), config()).unwrap();
        register_demo_factories(&mut manager);

        let dir = package_dir(temp.path(), "demo.fs-probe", "1.0.0");
        let manifest = demo::fs_probe_manifest("1.0.0", "^0.1");
        write_package(&dir, &serde_json::to_string(&manifest).unwrap());

        manager.install(&dir).unwrap();
        manager.activate("demo.fs-probe").unwrap();

        // Объявленный доступ работает.
        assert_eq!(
            manager.invoke("demo.fs-probe", "probe.fs", "fs").unwrap(),
            "fs-allowed"
        );
        // Необъявленная возможность отклоняется в момент вызова,
        // хотя манифест корректен.
        let err = manager
            .invoke("demo.fs-probe", "probe.fs", "network")
            .unwrap_err();
        assert!(matches!(err, PluginError::CapabilityDenied(_)));
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_update_verified_separately_and_rolled_back() {
    let work = async {
        let temp = tempfile::tempdir().unwrap();
        let mut manager = PluginManager::open(temp.path(), config()).unwrap();
        register_demo_factories(&mut manager);

        let base = package_dir(temp.path(), "demo.unit-converter", "1.0.0");
        write_package(
            &base,
            &serde_json::to_string(&demo::unit_converter_manifest().unwrap()).unwrap(),
        );
        manager.install(&base).unwrap();
        manager.activate("demo.unit-converter").unwrap();

        let incoming = tempfile::tempdir().unwrap();

        // Плохое обновление: недопустимое разрешение — отклонено в отдельном
        // окружении, старая версия продолжает работать.
        let mut bad = demo::unit_converter_manifest().unwrap();
        bad.version = "1.1.0".to_string();
        bad.permissions = vec![Permission::Network];
        let bad_dir = package_dir(incoming.path(), "demo.unit-converter", "1.1.0");
        write_package(&bad_dir, &serde_json::to_string(&bad).unwrap());
        let outcome = manager.update("demo.unit-converter", &bad_dir).unwrap();
        assert!(matches!(outcome, UpdateOutcome::Rejected { .. }));
        assert_eq!(
            manager.record("demo.unit-converter").unwrap().version,
            alice_plugins::Version::new(1, 0, 0),
            "старая версия сохранена"
        );
        assert_eq!(
            manager
                .invoke("demo.unit-converter", "unit.convert", "1 km mi")
                .unwrap(),
            "0.621"
        );

        // Хорошее обновление принимается.
        let mut good = demo::unit_converter_manifest().unwrap();
        good.version = "1.2.0".to_string();
        let good_dir = package_dir(incoming.path(), "demo.unit-converter", "1.2.0");
        write_package(&good_dir, &serde_json::to_string(&good).unwrap());
        let outcome = manager.update("demo.unit-converter", &good_dir).unwrap();
        assert!(matches!(outcome, UpdateOutcome::Updated { .. }));
        assert_eq!(
            manager.record("demo.unit-converter").unwrap().version,
            alice_plugins::Version::new(1, 2, 0)
        );
        assert_eq!(
            manager.state("demo.unit-converter"),
            Some(PluginState::Active)
        );

        // Откат возвращает предыдущую версию.
        let restored = manager.rollback("demo.unit-converter").unwrap();
        assert_eq!(restored, alice_plugins::Version::new(1, 0, 0));
        assert_eq!(
            manager
                .invoke("demo.unit-converter", "unit.convert", "1 km mi")
                .unwrap(),
            "0.621"
        );
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_plugin_crash_does_not_break_core() {
    let work = async {
        let temp = tempfile::tempdir().unwrap();
        let mut manager = PluginManager::open(temp.path(), config()).unwrap();
        register_demo_factories(&mut manager);

        // Плагин, аварийно завершающийся при инициализации.
        let crash = package_dir(temp.path(), "demo.crash", "1.0.0");
        write_package(
            &crash,
            &serde_json::to_string(&process_manifest(
                "demo.crash",
                "1.0.0",
                "crash.convert",
                &["--crash-on-init"],
            ))
            .unwrap(),
        );
        manager.install(&crash).unwrap();
        let err = manager.activate("demo.crash").unwrap_err();
        assert!(
            matches!(err, PluginError::Crashed(_) | PluginError::InitFailed(_)),
            "сбой изолирован: {err:?}"
        );
        assert_eq!(manager.state("demo.crash"), Some(PluginState::Failed));

        // Ядро живо: устанавливаем и используем исправный плагин.
        let good = package_dir(temp.path(), "demo.unit-converter", "1.0.0");
        write_package(&good, demo::UNIT_CONVERTER_MANIFEST_JSON);
        manager.install(&good).unwrap();
        manager.activate("demo.unit-converter").unwrap();
        assert_eq!(
            manager
                .invoke("demo.unit-converter", "unit.convert", "1 km mi")
                .unwrap(),
            "0.621"
        );

        // Плагин, падающий при вызове: ошибка вызова, но ядро цело.
        let panic = package_dir(temp.path(), "demo.panic", "1.0.0");
        write_package(
            &panic,
            &serde_json::to_string(&process_manifest(
                "demo.panic",
                "1.0.0",
                "panic.convert",
                &["--panic-on-invoke"],
            ))
            .unwrap(),
        );
        manager.install(&panic).unwrap();
        manager.activate("demo.panic").unwrap();
        assert!(manager
            .invoke("demo.panic", "panic.convert", "1 km mi")
            .is_err());
        // Исправный плагин по-прежнему работает.
        assert_eq!(
            manager
                .invoke("demo.unit-converter", "unit.convert", "100 c f")
                .unwrap(),
            "212.000"
        );
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_process_isolation_clears_environment() {
    let work = async {
        let temp = tempfile::tempdir().unwrap();
        let mut manager = PluginManager::open(temp.path(), config()).unwrap();

        let dir = package_dir(temp.path(), "demo.proc", "1.0.0");
        write_package(
            &dir,
            &serde_json::to_string(&process_manifest(
                "demo.proc",
                "1.0.0",
                "process.convert",
                &[],
            ))
            .unwrap(),
        );
        manager.install(&dir).unwrap();
        manager.activate("demo.proc").unwrap();
        assert_eq!(
            manager.runner_kind("demo.proc"),
            Some(alice_plugins::RunKind::Process)
        );

        let diagnostics = manager.diagnostics("demo.proc").unwrap();
        assert!(diagnostics.healthy);
        assert!(
            diagnostics.detail.contains("isolated=1"),
            "процесс помечен изолированным: {}",
            diagnostics.detail
        );
        assert!(
            diagnostics.detail.contains("path=false"),
            "окружение ядра не унаследовано: {}",
            diagnostics.detail
        );

        // Обмен через границу процесса работает по-настоящему.
        assert_eq!(
            manager
                .invoke("demo.proc", "process.convert", "2 kg lb")
                .unwrap(),
            "4.409"
        );
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

#[tokio::test]
async fn criterion_hanging_plugin_is_timed_out() {
    let work = async {
        let temp = tempfile::tempdir().unwrap();
        let mut config = config();
        config.process_timeout = Duration::from_millis(300);
        let mut manager = PluginManager::open(temp.path(), config).unwrap();

        let dir = package_dir(temp.path(), "demo.hang", "1.0.0");
        write_package(
            &dir,
            &serde_json::to_string(&process_manifest(
                "demo.hang",
                "1.0.0",
                "hang.convert",
                &["--hang"],
            ))
            .unwrap(),
        );
        manager.install(&dir).unwrap();

        let err = manager.activate("demo.hang").unwrap_err();
        assert!(
            matches!(err, PluginError::Timeout(_) | PluginError::InitFailed(_)),
            "зависание ограничено временем: {err:?}"
        );
        assert_eq!(manager.state("demo.hang"), Some(PluginState::Failed));

        // Ядро живо.
        register_demo_factories(&mut manager);
        let good = package_dir(temp.path(), "demo.unit-converter", "1.0.0");
        write_package(&good, demo::UNIT_CONVERTER_MANIFEST_JSON);
        manager.install(&good).unwrap();
        manager.activate("demo.unit-converter").unwrap();
        assert_eq!(
            manager
                .invoke("demo.unit-converter", "unit.convert", "1 km mi")
                .unwrap(),
            "0.621"
        );
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}

/// Плагин, который не может инициализироваться.
struct FailingInitPlugin;

impl Plugin for FailingInitPlugin {
    fn init(&mut self, _ctx: &PluginContext) -> Result<(), PluginError> {
        Err(PluginError::InitFailed("нет ресурса".to_string()))
    }

    fn invoke(
        &mut self,
        _tool: &str,
        _args: &str,
        _ctx: &PluginContext,
    ) -> Result<String, PluginError> {
        Ok(String::new())
    }

    fn diagnostics(&self) -> Diagnostics {
        Diagnostics::new("demo.init-fail", false, "не инициализирован")
    }

    fn stop(&mut self) -> Result<(), PluginError> {
        Ok(())
    }
}

#[tokio::test]
async fn criterion_compatibility_checklist_step_10_6() {
    let work = async {
        let manifest = demo::unit_converter_manifest().unwrap();
        let incoming = tempfile::tempdir().unwrap();
        let package = package_dir(incoming.path(), "demo.unit-converter", "1.0.0");
        write_package(&package, &serde_json::to_string(&manifest).unwrap());

        // 1. Старый плагин с новой (совместимой) версией ядра.
        let newer_root = tempfile::tempdir().unwrap();
        let mut newer_config = config();
        newer_config.core_version = alice_plugins::Version::new(0, 1, 7);
        let mut newer = PluginManager::open(newer_root.path(), newer_config).unwrap();
        assert!(
            newer.install(&package).is_ok(),
            "старый плагин совместим с ядром 0.1.7"
        );

        // 2. Несовместимый плагин: другая мажорная версия ядра.
        let incompatible_root = tempfile::tempdir().unwrap();
        let mut incompatible_config = config();
        incompatible_config.core_version = alice_plugins::Version::new(0, 2, 0);
        let incompatible =
            PluginManager::open(incompatible_root.path(), incompatible_config).unwrap();
        assert!(matches!(
            incompatible.verify(&package),
            Err(PluginError::Manifest(_))
        ));

        // 3. Отсутствующая зависимость.
        let dep_root = tempfile::tempdir().unwrap();
        let dep_manager = PluginManager::open(dep_root.path(), config()).unwrap();
        let mut with_dep = manifest.clone();
        with_dep.dependencies = vec![Dependency {
            id: "demo.absent".to_string(),
            version: "^1.0".to_string(),
        }];
        let dep_package = package_dir(incoming.path(), "demo.with-dep", "1.0.0");
        write_package(&dep_package, &serde_json::to_string(&with_dep).unwrap());
        assert!(matches!(
            dep_manager.verify(&dep_package),
            Err(PluginError::Manifest(_))
        ));

        // 4. Ошибка инициализации не ломает ядро.
        let init_root = tempfile::tempdir().unwrap();
        let mut init_manager = PluginManager::open(init_root.path(), config()).unwrap();
        init_manager.register_factory(
            "demo.unit-converter",
            Arc::new(|_| Some(Box::new(FailingInitPlugin))),
        );
        init_manager.install(&package).unwrap();
        assert!(matches!(
            init_manager.activate("demo.unit-converter"),
            Err(PluginError::InitFailed(_))
        ));
        assert_eq!(
            init_manager.state("demo.unit-converter"),
            Some(PluginState::Failed)
        );
        assert!(
            init_manager.record("demo.unit-converter").is_some(),
            "менеджер продолжает работать"
        );

        // 5. Конфликт имён и повтор установки.
        let clash_root = tempfile::tempdir().unwrap();
        let mut clash = PluginManager::open(clash_root.path(), config()).unwrap();
        clash.install(&package).unwrap();
        let mut clash_manifest = manifest.clone();
        clash_manifest.id = "demo.clash".to_string();
        let clash_package = package_dir(incoming.path(), "demo.clash", "1.0.0");
        write_package(
            &clash_package,
            &serde_json::to_string(&clash_manifest).unwrap(),
        );
        assert!(
            matches!(clash.install(&clash_package), Err(PluginError::Manifest(_))),
            "конфликт имени инструмента"
        );
        assert!(
            matches!(clash.install(&package), Err(PluginError::State(_))),
            "повторная установка запрещена"
        );

        // 6. Некорректный манифест.
        let broken_package = package_dir(incoming.path(), "demo.broken", "1.0.0");
        write_package(&broken_package, "{ это не json");
        assert!(clash.install(&broken_package).is_err());
    };
    tokio::time::timeout(LIMIT, work)
        .await
        .expect("сценарий уложился в границу времени");
}
