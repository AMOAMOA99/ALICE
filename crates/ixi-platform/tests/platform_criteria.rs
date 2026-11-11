//! Интеграционный критерий Этапа 11 (раздел XIV спецификации).
//!
//! Здесь проверяется не «компилируется», а «работает на реальной системе»:
//! процессы, окна, громкость, файлы, сеть и удалённые хосты — настоящие вызовы
//! настоящей ОС. Там, где возможность зависит от окружения (нет аудиоустройства,
//! нет графической сессии, нет systemd), тест не выдумывает успех: он требует
//! `Unavailable` **с непустой причиной**.
//!
//! Шаг 11.7 соблюдается буквально: кроссплатформенность не объявляется по факту
//! успешной компиляции. На одном хосте отчёт о проверке всегда неполон, и это
//! утверждается тестом.
//!
//! Каждый сценарий имеет верхнюю границу времени.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::net::TcpListener;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use ixi_platform::apps::AppEntry;
use ixi_platform::capabilities::{
    detect_with, AudioSystem, DesktopEnvironment, DetectionRoots, DisplayServer, FixedCommandProbe,
    InitSystem, MapEnv, OsKind, PackageManager,
};
use ixi_platform::remote::{RemoteHostService, SshTransport, Transport, WinRmTransport};
// Методы `dyn Trait` доступны без импорта трейта, поэтому здесь только типы.
use ixi_platform::traits::{ProbeOutcome, CONTRACTS};
use ixi_platform::{
    current_os, verification_report, ConnectionMethod, HostRecord, Platform, PlatformError,
    RemoteHostRegistry, RemoteOperation, RemoteOperationKind, SecretRef, ServiceName,
    DEFAULT_MAX_READ, EVIDENCE_ENV,
};

/// Верхняя граница времени обычного сценария.
const LIMIT: Duration = Duration::from_secs(30);

/// Верхняя граница времени сценария с обращением к сети.
const NETWORK_LIMIT: Duration = Duration::from_secs(60);

/// Выполнить сценарий с верхней границей времени.
///
/// Сценарии синхронные, поэтому граница обеспечивается отдельным потоком и
/// ожиданием ответа с пределом: тест не может «повиснуть».
fn with_time_limit(name: &str, limit: Duration, body: impl FnOnce() + Send + 'static) {
    let (sender, receiver) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        body();
        let _ = sender.send(());
    });
    match receiver.recv_timeout(limit) {
        Ok(()) => {
            if let Err(payload) = handle.join() {
                std::panic::resume_unwind(payload);
            }
        }
        Err(RecvTimeoutError::Timeout) => {
            panic!("сценарий «{name}» не уложился в {limit:?}");
        }
        Err(RecvTimeoutError::Disconnected) => match handle.join() {
            Err(payload) => std::panic::resume_unwind(payload),
            Ok(()) => panic!("сценарий «{name}» завершился без результата"),
        },
    }
}

/// Платформа в отдельном временном каталоге.
fn platform() -> (tempfile::TempDir, Platform) {
    let temporary = tempfile::tempdir().expect("временный каталог");
    let platform = Platform::current_with(temporary.path(), DEFAULT_MAX_READ)
        .unwrap_or_else(|error| panic!("платформа: {error}"));
    (temporary, platform)
}

/// Недоступность возможности обязана объясняться.
fn assert_explained_unavailable(error: &PlatformError, what: &str) {
    match error {
        PlatformError::Unavailable { why, .. } => {
            assert!(
                !why.trim().is_empty(),
                "{what}: причина недоступности пуста"
            );
            eprintln!("{what}: недоступно — {why}");
        }
        other => panic!("{what}: ожидалась честная недоступность, получено {other}"),
    }
}

// ---------------------------------------------------------------------------
// Шаг 11.1 — общие контракты
// ---------------------------------------------------------------------------

#[test]
fn criterion_step_11_1_contract_surface_matches_the_specification() {
    with_time_limit("11.1 контракты", LIMIT, || {
        let (_temporary, platform) = platform();

        // Список интерфейсов из Шага 11.1 — буквально и по порядку.
        let expected_spec_names = [
            "приложения",
            "процессы",
            "окна",
            "файлы",
            "аудио",
            "системная информация",
            "сеть",
            "удалённые хосты",
        ];
        let actual: Vec<&str> = CONTRACTS.iter().map(|item| item.spec_name).collect();
        assert_eq!(actual, expected_spec_names);

        // Платформа обязана предоставить их все (пропуск ломает сборку).
        let present = platform.available_contracts();
        assert_eq!(present.len(), expected_spec_names.len());
        assert_eq!(present, CONTRACTS.map(|item| item.id));

        let status = platform.contract_status();
        assert_eq!(status.len(), 8);
        assert!(status.iter().all(|item| item.adapter_present));
        assert!(status
            .iter()
            .all(|item| !item.implementation.trim().is_empty()));
    });
}

#[test]
fn criterion_step_11_1_network_probe_uses_real_sockets() {
    with_time_limit("11.1 сеть", NETWORK_LIMIT, || {
        let (_temporary, platform) = platform();
        let listener = TcpListener::bind("127.0.0.1:0").expect("слушатель");
        let port = listener.local_addr().expect("адрес").port();

        let reachable = platform
            .network()
            .probe("127.0.0.1", port, Duration::from_secs(3))
            .expect("проверка порта");
        assert_eq!(reachable, ProbeOutcome::Connected);

        drop(listener);
        let closed = platform
            .network()
            .probe("127.0.0.1", port, Duration::from_millis(900))
            .expect("проверка порта");
        eprintln!("закрытый порт → {closed:?}");
        assert_ne!(closed, ProbeOutcome::Connected);

        let unresolved = platform
            .network()
            .probe(
                "узел который не существует",
                443,
                Duration::from_millis(900),
            )
            .expect("проверка порта");
        assert_eq!(unresolved, ProbeOutcome::Unresolved);

        assert!(matches!(
            platform.network().probe("127.0.0.1", 0, LIMIT),
            Err(PlatformError::InvalidArgument(_))
        ));
        assert!(!platform
            .network()
            .local_hostname()
            .expect("имя узла")
            .is_empty());
    });
}

// ---------------------------------------------------------------------------
// Шаг 11.2 — Windows-адаптер
// ---------------------------------------------------------------------------

#[test]
fn criterion_step_11_2_applications_are_launched_for_real() {
    with_time_limit("11.2 приложения", LIMIT, || {
        let (_temporary, mut platform) = platform();

        let (program, args) = ixi_platform::apps::immediate_exit_program();
        let mut entry = AppEntry::new("criterion.exit", "Быстрый выход", program);
        for argument in args {
            entry = entry.with_arg(argument);
        }
        platform
            .apps_mut()
            .register(entry)
            .expect("регистрация приложения");
        assert_eq!(platform.apps().list().len(), 1);

        let outcome = platform
            .apps()
            .launch(&ixi_platform::LaunchRequest::new("criterion.exit").waiting())
            .expect("запуск приложения");
        assert_eq!(
            outcome.exit_code,
            Some(0),
            "приложение обязано завершиться успешно"
        );
        assert!(outcome.pid > 0);

        // Оболочка не участвует: посторонний идентификатор не запускается.
        let error = platform
            .apps()
            .launch(&ixi_platform::LaunchRequest::new("cmd /C whoami"))
            .expect_err("приложение не зарегистрировано");
        assert!(matches!(error, PlatformError::NotFound(_)), "{error}");
    });
}

#[test]
fn criterion_step_11_2_processes_are_enumerated_for_real() {
    with_time_limit("11.2 процессы", LIMIT, || {
        let (_temporary, platform) = platform();
        let own = std::process::id();

        let processes = platform.processes().list().expect("перечень процессов");
        assert!(
            processes.len() > 1,
            "в системе должен быть не только собственный процесс"
        );
        let me = processes
            .iter()
            .find(|process| process.pid == own)
            .expect("собственный процесс найден");
        assert!(!me.name.is_empty());

        let single = platform.processes().get(own).expect("сведения о процессе");
        assert_eq!(single.pid, own);
        assert!(platform.processes().exists(own).expect("существование"));

        let missing = platform.processes().get(4_000_000_000);
        assert!(matches!(missing, Err(PlatformError::NotFound(_))));
        assert!(!platform
            .processes()
            .exists(4_000_000_000)
            .expect("существование"));

        // Защита от самоубийства: собственный процесс не завершается.
        let error = platform
            .processes()
            .terminate(own, false)
            .expect_err("себя завершать нельзя");
        assert!(matches!(error, PlatformError::Denied(_)), "{error}");
    });
}

#[test]
fn criterion_step_11_2_windows_are_accessible_for_real() {
    with_time_limit("11.2 окна", LIMIT, || {
        let (_temporary, platform) = platform();

        match platform.windows().list() {
            Ok(windows) => {
                eprintln!("окон найдено: {}", windows.len());
                assert!(windows
                    .iter()
                    .all(|window| !window.title.is_empty() && window.visible));
                match platform.windows().active() {
                    Ok(Some(window)) => {
                        assert!(window.active);
                        // Вывод на передний план: система может отказать
                        // приложению, не владеющему окном, — это допустимо, но
                        // ошибка обязана быть типизированной.
                        match platform.windows().focus(window.id) {
                            Ok(()) => eprintln!("окно {} выведено на передний план", window.id),
                            Err(error) => eprintln!("окно {}: {error}", window.id),
                        }
                    }
                    Ok(None) => eprintln!("активного окна нет (нет графической сессии)"),
                    Err(error) => assert_explained_unavailable(&error, "активное окно"),
                }
            }
            Err(error) => assert_explained_unavailable(&error, "перечень окон"),
        }

        // Несуществующее окно — типизированная ошибка, не паника.
        let error = platform
            .windows()
            .focus(0)
            .expect_err("окна 0 не существует");
        assert!(
            matches!(error, PlatformError::NotFound(_))
                || matches!(error, PlatformError::Denied(_))
                || matches!(error, PlatformError::Unsupported(_))
                || error.is_unavailable(),
            "{error}"
        );
    });
}

#[test]
fn criterion_step_11_2_system_information_is_real() {
    with_time_limit(
        "11.2 системная информация",
        LIMIT,
        || {
            let (_temporary, platform) = platform();
            let info = platform.system().info().expect("системная информация");

            assert_eq!(info.os, current_os());
            assert_eq!(info.os, platform.os);
            assert!(info.cpu_count >= 1, "процессоров: {}", info.cpu_count);
            assert!(info.total_memory > 0, "память: {}", info.total_memory);
            assert!(info.available_memory <= info.total_memory);
            assert!(!info.hostname.trim().is_empty());
            assert!(!info.os_name.trim().is_empty());
            assert_eq!(info.capabilities.os, current_os());
            for disk in &info.disks {
                assert!(disk.available <= disk.total, "накопитель {}", disk.mount);
            }
            eprintln!(
                "ОС: {} {} ({} процессоров, {} МиБ памяти, накопителей: {})",
                info.os_name,
                info.os_version,
                info.cpu_count,
                info.total_memory / 1024 / 1024,
                info.disks.len()
            );
        },
    );
}

#[test]
fn criterion_step_11_2_volume_can_be_read_and_changed() {
    with_time_limit("11.2 громкость", LIMIT, || {
        let (_temporary, platform) = platform();

        // Недопустимое значение отвергается всегда — независимо от устройства.
        assert!(matches!(
            platform.audio().set_percent(150.0),
            Err(PlatformError::InvalidArgument(_))
        ));

        let original = match platform.audio().state() {
            Ok(state) => state,
            Err(error) => {
                assert_explained_unavailable(&error, "громкость");
                return;
            }
        };
        eprintln!(
            "громкость до проверки: {:.1}%, режим «без звука»: {}",
            original.percent, original.muted
        );

        let target = if (original.percent - 37.0).abs() < 1.0 {
            42.0
        } else {
            37.0
        };
        let changed = platform
            .audio()
            .set_percent(target)
            .expect("установка громкости");
        assert!(
            (changed.percent - target).abs() <= 2.0,
            "громкость не изменилась: {:.1}% вместо {target}%",
            changed.percent
        );

        let muted = platform.audio().set_muted(true).expect("режим «без звука»");
        assert!(muted.muted, "режим «без звука» не включился");

        // Возвращаем систему в исходное состояние.
        platform
            .audio()
            .set_muted(original.muted)
            .expect("восстановление режима «без звука»");
        let restored = platform
            .audio()
            .set_percent(original.percent)
            .expect("восстановление громкости");
        assert!(
            (restored.percent - original.percent).abs() <= 2.0,
            "громкость не восстановлена: {:.1}% вместо {:.1}%",
            restored.percent,
            original.percent
        );
    });
}

#[test]
fn criterion_step_11_2_files_are_worked_with_inside_the_sandbox() {
    with_time_limit("11.2 файлы", LIMIT, || {
        let (temporary, platform) = platform();
        let files = platform.files();

        let expected_root = temporary.path().canonicalize().expect("канонический путь");
        assert_eq!(files.root(), expected_root.as_path());

        let written = files
            .write_text(Path::new("журнал/сводка.txt"), "строки 1\nстроки 2\n")
            .expect("запись файла");
        assert!(written.starts_with(files.root()));
        let text = files
            .read_text(Path::new("журнал/сводка.txt"), 4096)
            .expect("чтение файла");
        assert_eq!(text.lines().count(), 2);

        let listing = files.list(Path::new("журнал")).expect("перечень каталога");
        assert_eq!(listing.len(), 1);
        assert_eq!(listing[0].name, "сводка.txt");
        assert!(files.exists(Path::new("журнал/сводка.txt")));
        let metadata = files
            .metadata(Path::new("журнал/сводка.txt"))
            .expect("сведения о файле");
        assert!(!metadata.is_dir);

        // Отказы: выход за песочницу, предел чтения, отсутствие файла.
        let escape = files
            .read_text(Path::new("../вне-песочницы.txt"), 16)
            .expect_err("переход вверх запрещён");
        assert!(matches!(escape, PlatformError::Denied(_)), "{escape}");
        let write_escape = files
            .write_text(Path::new("../вне-песочницы.txt"), "нет")
            .expect_err("запись вверх запрещена");
        assert!(
            matches!(write_escape, PlatformError::Denied(_)),
            "{write_escape}"
        );
        assert!(
            !temporary
                .path()
                .parent()
                .expect("родитель")
                .join("вне-песочницы.txt")
                .exists(),
            "попытка записи не должна создавать файлы снаружи"
        );

        let oversized = files
            .read_text(Path::new("журнал/сводка.txt"), 2)
            .expect_err("превышен предел чтения");
        assert!(matches!(oversized, PlatformError::Denied(_)), "{oversized}");
        let absent = files
            .read_text(Path::new("нет-такого.txt"), 16)
            .expect_err("файла нет");
        assert!(matches!(absent, PlatformError::NotFound(_)), "{absent}");

        files
            .remove(Path::new("журнал/сводка.txt"))
            .expect("удаление");
        assert!(!files.exists(Path::new("журнал/сводка.txt")));
    });
}

#[test]
fn criterion_step_11_2_system_api_failures_are_reported_not_faked() {
    with_time_limit("11.2 отказы API", LIMIT, || {
        let (_temporary, platform) = platform();

        // Каждый отказ — типизированная ошибка, а не паника и не «успех».
        let unknown_app = platform
            .apps()
            .launch(&ixi_platform::LaunchRequest::new("нет.такого"))
            .expect_err("приложения нет");
        assert!(matches!(unknown_app, PlatformError::NotFound(_)));

        let outside_file = platform
            .files()
            .read_text(Path::new("../../../etc/passwd"), 16)
            .expect_err("внешний путь запрещён");
        assert!(matches!(outside_file, PlatformError::Denied(_)));

        let bad_port = platform
            .network()
            .probe("127.0.0.1", 0, Duration::from_millis(100))
            .expect_err("нулевой порт запрещён");
        assert!(matches!(bad_port, PlatformError::InvalidArgument(_)));

        let bad_volume = platform
            .audio()
            .set_percent(f32::NAN)
            .expect_err("нечисловая громкость запрещена");
        assert!(matches!(bad_volume, PlatformError::InvalidArgument(_)));

        let unknown_remote = platform
            .remote()
            .execute(
                "нет-такого-хоста",
                &RemoteOperation::SystemInfo,
                Duration::from_millis(100),
            )
            .expect_err("хоста нет в реестре");
        assert!(matches!(unknown_remote, PlatformError::NotFound(_)));

        let bad_lines = RemoteOperation::log_tail(None, 0).expect_err("нуль строк");
        assert!(matches!(bad_lines, PlatformError::InvalidArgument(_)));
    });
}

// ---------------------------------------------------------------------------
// Шаги 11.3–11.4 — Linux-адаптер и обнаружение различий
// ---------------------------------------------------------------------------

#[test]
fn criterion_step_11_3_platform_specific_contracts_report_their_state() {
    with_time_limit("11.3 специфика платформы", LIMIT, || {
        let (_temporary, platform) = platform();

        // Службы: на Windows работают через sc.exe, на Linux по обнаружению
        // systemd. Журнал Windows сознательно не поддерживается.
        let service_result = platform.services().status("definitely-not-a-real-unit");
        let log_result = platform.logs().tail(None, 5);

        #[cfg(windows)]
        {
            // Несуществующая служба не может быть найдена: ответ — типизированная
            // ошибка, а не «успех» и не молчаливая заглушка.
            service_result.expect_err("несуществующая служба не может быть найдена");
            let error = log_result.expect_err("журнал Windows не поддерживается");
            assert!(error.is_unsupported(), "{error}");
        }
        #[cfg(target_os = "linux")]
        {
            match service_result {
                Ok(_) => panic!("несуществующая служба не может быть найдена"),
                Err(error) => assert!(
                    error.is_unsupported()
                        || error.is_unavailable()
                        || matches!(error, PlatformError::Failed(_)),
                    "службы: {error}"
                ),
            }
            match log_result {
                Ok(lines) => {
                    // journalctl может не отдать строк, но вызов обязан быть осмысленным.
                    eprintln!("строк журнала: {}", lines.len());
                }
                Err(error) => assert_explained_unavailable(&error, "журнал"),
            }
            // Права доступа: административная операция обязана быть отклонена
            // либо типизированно провалиться, а не «пройти молча».
            let restart = platform.services().restart("definitely-not-a-real-unit");
            assert!(
                restart.is_err(),
                "перезапуск несуществующей службы не может быть успешным"
            );
        }

        assert!(!platform.services().backend().is_empty());
        assert!(!platform.logs().backend().is_empty());
    });
}

#[test]
fn criterion_step_11_4_linux_differences_are_detected_not_assumed() {
    with_time_limit("11.4 различия Linux", LIMIT, || {
        let temporary = tempfile::tempdir().expect("каталог");
        let run_root = temporary.path().join("run");
        let empty_root = temporary.path().join("run-empty");
        std::fs::create_dir_all(run_root.join("systemd").join("system")).expect("каталог systemd");
        std::fs::create_dir_all(&empty_root).expect("пустой каталог");
        let snd_root = temporary.path().join("snd");

        // systemd определяется по /run/systemd/system, а не по «обычности» Linux.
        let commands = FixedCommandProbe(Vec::new());
        let roots = DetectionRoots::new(&run_root, &snd_root);
        let with_systemd = detect_with(&MapEnv::default(), &commands, &roots, OsKind::Linux);
        assert_eq!(with_systemd.init_system, InitSystem::Systemd);

        // Пустой /run и пустой PATH — признаки обязаны остаться неизвестными.
        let empty_roots = DetectionRoots::new(&empty_root, &snd_root);
        let barren = detect_with(&MapEnv::default(), &commands, &empty_roots, OsKind::Linux);
        assert_eq!(barren.init_system, InitSystem::Unknown);
        assert_eq!(barren.audio, AudioSystem::Unknown);
        assert_eq!(barren.package_manager, PackageManager::Unknown);
        assert_eq!(barren.display_server, DisplayServer::Unknown);
        assert_eq!(barren.desktop, DesktopEnvironment::Unknown);
        let missing = barren.missing(&["init", "display", "audio", "package"]);
        assert_eq!(
            missing.len(),
            4,
            "неизвестное обязано попадать в перечень: {missing:?}"
        );

        // Разные наборы программ — разные обнаруженные возможности.
        let alpine_env = MapEnv::from_pairs(&[("XDG_SESSION_TYPE", "wayland"), ("HOME", "/root")]);
        let alpine_commands = FixedCommandProbe(vec![
            "openrc".to_string(),
            "wpctl".to_string(),
            "apk".to_string(),
        ]);
        let alpine = detect_with(&alpine_env, &alpine_commands, &empty_roots, OsKind::Linux);
        assert_eq!(alpine.display_server, DisplayServer::Wayland);
        assert_eq!(alpine.audio, AudioSystem::PipeWire);
        assert_eq!(alpine.package_manager, PackageManager::Apk);
        assert_eq!(alpine.init_system, InitSystem::OpenRc);
        assert!(alpine
            .missing(&["init", "display", "audio", "package"])
            .is_empty());

        let debian_env = MapEnv::from_pairs(&[("XDG_SESSION_TYPE", "x11"), ("HOME", "/home/ixi")]);
        let debian_commands = FixedCommandProbe(vec![
            "service".to_string(),
            "pactl".to_string(),
            "apt-get".to_string(),
        ]);
        let debian = detect_with(&debian_env, &debian_commands, &empty_roots, OsKind::Linux);
        assert_eq!(debian.display_server, DisplayServer::X11);
        assert_eq!(debian.audio, AudioSystem::PulseAudio);
        assert_eq!(debian.package_manager, PackageManager::Apt);
        assert_eq!(debian.init_system, InitSystem::SysVInit);

        // На Windows применимые признаки не подставляются:
        // специальные поля помечены как неприменимые, а не «угаданные».
        let windows_capabilities =
            detect_with(&MapEnv::default(), &commands, &empty_roots, OsKind::Windows);
        assert_eq!(windows_capabilities.os, OsKind::Windows);
        assert_eq!(windows_capabilities.init_system, InitSystem::NotApplicable);
        assert_eq!(
            windows_capabilities.display_server,
            DisplayServer::NotApplicable
        );
        assert_eq!(
            windows_capabilities.desktop,
            DesktopEnvironment::NotApplicable
        );

        // Живая платформа сообщает о себе то же самое, что и обнаружение.
        let (_temporary, platform) = platform();
        assert_eq!(platform.capabilities.os, current_os());
    });
}

// ---------------------------------------------------------------------------
// Шаги 11.5–11.6 — удалённый доступ и безопасные операции
// ---------------------------------------------------------------------------

#[test]
fn criterion_step_11_5_remote_hosts_hold_no_plaintext_secrets() {
    with_time_limit("11.5 реестр хостов", NETWORK_LIMIT, || {
        let temporary = tempfile::tempdir().expect("каталог");
        let path = temporary.path().join("hosts.json");
        let registry = RemoteHostRegistry::open(&path).expect("реестр");

        let secret_value = "секрет-который-не-должен-появиться-в-файле";
        std::env::set_var("IXI_CRITERION_SECRET", secret_value);

        let host = HostRecord::new(
            "prod-1",
            "203.0.113.10",
            OsKind::Linux,
            ConnectionMethod::Ssh,
            "ixi",
        )
        .with_secret(SecretRef::Env {
            var: "IXI_CRITERION_SECRET".to_string(),
        })
        .allow(RemoteOperationKind::SystemInfo)
        .allow(RemoteOperationKind::ServiceStatus);
        registry.register(host).expect("регистрация");

        let text = std::fs::read_to_string(&path).expect("файл реестра");
        assert!(
            !text.contains(secret_value),
            "значение секрета не должно попадать в файл реестра"
        );
        assert!(
            text.contains("IXI_CRITERION_SECRET"),
            "ссылка на секрет теряется"
        );

        let stored = registry.host("prod-1").expect("хост в реестре");
        assert_eq!(stored.os, OsKind::Linux);
        assert_eq!(stored.method, ConnectionMethod::Ssh);
        assert_eq!(stored.state, ixi_platform::ConnectionState::Unknown);
        assert!(stored.last_check.is_none());
        assert!(stored.restrictions.is_empty());

        // Проверка соединения с заведомо недостижимым адресом (TEST-NET-3).
        let state = registry.check("prod-1", Duration::from_secs(12));
        match state {
            Ok(state) => {
                eprintln!("состояние соединения: {}", state.as_str());
                assert_ne!(state, ixi_platform::ConnectionState::Reachable);
                let updated = registry.host("prod-1").expect("хост");
                assert!(
                    updated.last_check.is_some(),
                    "время проверки обязано сохраняться"
                );
                assert_eq!(updated.state, state);
            }
            Err(error) => {
                // Клиента нет или он не смог запуститься — это тоже честный итог.
                eprintln!("проверка соединения: {error}");
                assert!(!error.to_string().is_empty());
            }
        }

        // Забывание хоста удаляет запись.
        registry.forget("prod-1").expect("удаление хоста");
        assert!(registry.host("prod-1").is_none());
        std::env::remove_var("IXI_CRITERION_SECRET");
    });
}

#[test]
fn criterion_step_11_6_remote_operations_are_predefined_and_validated() {
    with_time_limit("11.6 безопасные операции", LIMIT, || {
        let temporary = tempfile::tempdir().expect("каталог");
        let registry =
            RemoteHostRegistry::open(temporary.path().join("hosts.json")).expect("реестр");
        let host = HostRecord::new(
            "prod-2",
            "203.0.113.11",
            OsKind::Linux,
            ConnectionMethod::Ssh,
            "ixi",
        );
        let status = RemoteOperation::ServiceStatus(ServiceName::parse("nginx").expect("имя"));

        // Административная операция без отдельного разрешения не выполняется.
        let restart = RemoteOperation::ServiceRestart(ServiceName::parse("nginx").expect("имя"));
        assert!(restart.requires_admin());
        registry
            .register(
                HostRecord::new(
                    "prod-2",
                    "203.0.113.11",
                    OsKind::Linux,
                    ConnectionMethod::Ssh,
                    "ixi",
                )
                .allow(RemoteOperationKind::ServiceRestart),
            )
            .expect("регистрация");
        let denied = registry
            .execute("prod-2", &restart, Duration::from_millis(100))
            .expect_err("нет разрешения на административные действия");
        assert!(matches!(denied, PlatformError::Denied(_)), "{denied}");

        // Произвольный текст пользователя в оболочку не передаётся: имя службы
        // проходит проверку символов до подстановки в команду.
        for injection in [
            "nginx; rm -rf /",
            "nginx$(id)",
            "nginx`id`",
            "nginx && whoami",
            "nginx|cat /etc/passwd",
            "nginx'quote'",
            "nginx\nid",
        ] {
            let error =
                ServiceName::parse(injection).expect_err("инъекция обязана быть отвергнута");
            assert!(
                matches!(error, PlatformError::InvalidArgument(_)),
                "{injection}: {error}"
            );
        }

        // Шаблоны фиксированы, проверенные аргументы подставляются как данные.
        let transport = SshTransport;
        let command = transport.remote_command(&status).expect("шаблон");
        assert_eq!(command, "systemctl is-active 'nginx'");
        let argv = transport.build_argv(&host, &status).expect("argv");
        assert_eq!(argv[0], "-o");
        assert!(argv.iter().any(|item| item == "BatchMode=yes"));
        assert!(argv.iter().any(|item| item == "NumberOfPasswordPrompts=0"));
        assert!(argv.iter().any(|item| item == "StrictHostKeyChecking=yes"));
        assert!(!argv.iter().any(|item| item.contains("sh -c")));
        assert_eq!(
            argv.last().map(String::as_str),
            Some("systemctl is-active 'nginx'")
        );

        // Команда Windows-хоста также собирается из фиксированного шаблона.
        let windows_transport = WinRmTransport;
        let windows_command = windows_transport
            .remote_command(&RemoteOperation::ServiceStatus(
                ServiceName::parse("Spooler").expect("имя"),
            ))
            .expect("шаблон");
        assert!(windows_command.contains("Get-Service -Name 'Spooler'"));

        // Ни один транспорт не помещает секрет в командную строку.
        std::env::set_var("IXI_CRITERION_WIN_SECRET", "пароль-не-для-журнала");
        let windows_host = HostRecord::new(
            "win-1",
            "203.0.113.12",
            OsKind::Windows,
            ConnectionMethod::WinRm,
            "ixi",
        )
        .with_secret(SecretRef::Env {
            var: "IXI_CRITERION_WIN_SECRET".to_string(),
        });
        let windows_argv = windows_transport
            .build_argv(&windows_host, &RemoteOperation::SystemInfo)
            .expect("argv");
        let joined = windows_argv.join(" ");
        assert!(!joined.contains("пароль-не-для-журнала"));
        assert!(joined.contains(WinRmTransport::SECRET_ENV));
        std::env::remove_var("IXI_CRITERION_WIN_SECRET");

        // Операция, не разрешённая хосту, отклоняется явно.
        let incomplete =
            RemoteHostRegistry::open(temporary.path().join("hosts2.json")).expect("реестр");
        incomplete
            .register(HostRecord::new(
                "prod-3",
                "203.0.113.13",
                OsKind::Linux,
                ConnectionMethod::Ssh,
                "ixi",
            ))
            .expect("регистрация");
        let denied = incomplete
            .execute("prod-3", &status, Duration::from_millis(100))
            .expect_err("операция не разрешена");
        assert!(matches!(denied, PlatformError::Denied(_)), "{denied}");
        // Проверка соединения разрешена всегда и ничего не меняет в системе.
        assert!(incomplete
            .host("prod-3")
            .expect("хост")
            .allows(&RemoteOperation::Probe));
    });
}

// ---------------------------------------------------------------------------
// Шаг 11.7 — интеграционная проверка на реальных системах
// ---------------------------------------------------------------------------

#[test]
fn criterion_step_11_7_cross_platform_is_not_claimed_from_compilation() {
    with_time_limit(
        "11.7 интеграционная проверка",
        LIMIT,
        || {
            let report = verification_report();
            eprintln!("{}", report.summary());

            assert_eq!(report.running_on, current_os());
            assert!(report.verified.contains(&current_os()));

            if std::env::var(EVIDENCE_ENV).is_err() {
                // Компиляция сама по себе ничего не подтверждает.
                assert!(
                    !report.complete(),
                    "кроссплатформенная проверка не может считаться завершённой по компиляции"
                );
                let other = if current_os() == OsKind::Windows {
                    OsKind::Linux
                } else {
                    OsKind::Windows
                };
                assert!(report.missing.contains(&other), "{report:?}");
            }
        },
    );
}

#[test]
fn criterion_checklist_step_11() {
    with_time_limit("чек-лист Шага 11", NETWORK_LIMIT, || {
        let (_temporary, platform) = platform();
        let report = verification_report();
        let windows_verified = report.verified.contains(&OsKind::Windows);
        let linux_verified = report.verified.contains(&OsKind::Linux);

        // Обнаружение различий обязано быть честным: на Windows признаки
        // Linux-специфики помечены как неприменимые, а не «угаданные».
        let capabilities_honest = if current_os() == OsKind::Windows {
            platform.capabilities.init_system == InitSystem::NotApplicable
                && platform.capabilities.display_server == DisplayServer::NotApplicable
                && platform.capabilities.desktop == DesktopEnvironment::NotApplicable
        } else {
            platform.capabilities.init_system != InitSystem::NotApplicable
                && platform.capabilities.display_server != DisplayServer::NotApplicable
                && platform.capabilities.desktop != DesktopEnvironment::NotApplicable
        };

        let checklist: Vec<(&str, bool, String)> = vec![
            (
                "11.1 общие интерфейсы",
                platform.available_contracts().len() == 8,
                format!("контрактов: {}", platform.available_contracts().len()),
            ),
            (
                "11.2 Windows-адаптер",
                windows_verified,
                if windows_verified {
                    "подтверждено прогоном на Windows".to_string()
                } else {
                    "ожидается прогон на Windows".to_string()
                },
            ),
            (
                "11.3 Linux-адаптер",
                linux_verified,
                if linux_verified {
                    "подтверждено прогоном на Linux".to_string()
                } else {
                    "ожидается прогон на Linux".to_string()
                },
            ),
            (
                "11.4 различия Linux",
                capabilities_honest,
                format!(
                    "обнаружено на {}: инициализация {:?}, дисплей {:?}, звук {:?}",
                    platform.capabilities.os.as_str(),
                    platform.capabilities.init_system,
                    platform.capabilities.display_server,
                    platform.capabilities.audio
                ),
            ),
            (
                "11.5 удалённые хосты",
                platform.remote().hosts().is_empty(),
                "реестр хостов пуст и не содержит секретов".to_string(),
            ),
            (
                "11.6 безопасные операции",
                ServiceName::parse("nginx; id").is_err(),
                "произвольный текст отвергается до выполнения".to_string(),
            ),
            (
                "11.7 интеграционные тесты",
                !report.complete() || std::env::var(EVIDENCE_ENV).is_ok(),
                report.summary(),
            ),
        ];

        for (step, ok, note) in &checklist {
            eprintln!(
                "{step}: {} ({note})",
                if *ok {
                    "выполнено"
                } else {
                    "ожидается"
                }
            );
        }
        assert_eq!(checklist.len(), 7);

        // Обязательное на любой платформе.
        for index in [0usize, 3, 4, 5] {
            let (step, ok, note) = &checklist[index];
            assert!(*ok, "шаг не выполнен: {step} — {note}");
        }

        // Прогон на этой ОС подтверждён, а отчёт обязан быть согласован:
        // подтверждённое и недостающее дополняют друг друга.
        assert!(report.verified.contains(&current_os()));
        for kind in [OsKind::Windows, OsKind::Linux] {
            assert_eq!(
                report.verified.contains(&kind),
                !report.missing.contains(&kind),
                "отчёт несогласован: {report:?}"
            );
        }

        // Шаг 11.7: без отметки о прогоне на второй ОС проверка не может быть
        // объявлена завершённой.
        if std::env::var(EVIDENCE_ENV).is_err() {
            assert!(!report.complete(), "{}", report.summary());
            assert!(
                report.missing.contains(&OsKind::Windows)
                    || report.missing.contains(&OsKind::Linux)
            );
        }
    });
}
