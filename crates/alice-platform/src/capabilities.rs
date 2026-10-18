//! Обнаружение возможностей системы (Шаг 11.4).
//!
//! Спека прямо запрещает предполагать, что разные системы Linux устроены
//! одинаково. Поэтому каждый признак (система инициализации, дисплейный сервер,
//! окружение рабочего стола, аудиосистема, пакетный менеджер, пути
//! конфигурации) не угадывается, а обнаруживается.
//!
//! Детекторы принимают свои входы явно ([`EnvView`], [`CommandProbe`],
//! [`DetectionRoots`]), поэтому проверяются на синтетических данных — это
//! важно, когда рядом нет второй операционной системы.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Вид операционной системы, под который построена платформенная часть.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OsKind {
    /// Windows.
    Windows,
    /// Linux.
    Linux,
    /// Иная система (адаптер ещё не предоставлен).
    Other,
}

impl OsKind {
    /// Короткое имя для журналов и диагностики.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Other => "other",
        }
    }
}

impl std::fmt::Display for OsKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Система инициализации (Linux).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InitSystem {
    /// systemd.
    Systemd,
    /// SysV init (`service`).
    SysVInit,
    /// OpenRC (Alpine, Gentoo).
    OpenRc,
    /// runit (Void).
    Runit,
    /// Обнаружить не удалось.
    Unknown,
    /// Признак неприменим к этой ОС.
    NotApplicable,
}

/// Дисплейный сервер (Linux).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayServer {
    /// X11.
    X11,
    /// Wayland.
    Wayland,
    /// Графической сессии нет (например, сервер).
    None,
    /// Определить не удалось.
    Unknown,
    /// Признак неприменим к этой ОС.
    NotApplicable,
}

/// Окружение рабочего стола (Linux).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopEnvironment {
    /// GNOME.
    Gnome,
    /// KDE Plasma.
    Kde,
    /// Xfce.
    Xfce,
    /// Sway.
    Sway,
    /// Hyprland.
    Hyprland,
    /// Иное окружение (имя как сообщила система).
    Other(String),
    /// Определить не удалось.
    Unknown,
    /// Признак неприменим к этой ОС.
    NotApplicable,
}

/// Аудиосистема.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioSystem {
    /// PulseAudio.
    PulseAudio,
    /// PipeWire (в том числе через `wpctl`).
    PipeWire,
    /// ALSA без звукового сервера.
    Alsa,
    /// Windows Core Audio.
    WinCoreAudio,
    /// Звуковой подсистемы не видно.
    Unknown,
    /// Признак неприменим к этой ОС.
    NotApplicable,
}

/// Пакетный менеджер.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageManager {
    /// APT (Debian, Ubuntu).
    Apt,
    /// DNF (Fedora, RHEL 8+).
    Dnf,
    /// YUM (RHEL 7).
    Yum,
    /// Pacman (Arch).
    Pacman,
    /// Zypper (openSUSE).
    Zypper,
    /// APK (Alpine).
    Apk,
    /// Иной менеджер (имя команды).
    Other(String),
    /// Обнаружить не удалось.
    Unknown,
    /// Признак неприменим к этой ОС.
    NotApplicable,
}

/// Срез возможностей, общий для адаптеров обеих платформ.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCapabilities {
    /// Операционная система.
    pub os: OsKind,
    /// Система инициализации.
    pub init_system: InitSystem,
    /// Дисплейный сервер.
    pub display_server: DisplayServer,
    /// Окружение рабочего стола.
    pub desktop: DesktopEnvironment,
    /// Аудиосистема.
    pub audio: AudioSystem,
    /// Пакетный менеджер.
    pub package_manager: PackageManager,
    /// Пути конфигурации (имя → путь).
    pub config_dirs: BTreeMap<String, PathBuf>,
    /// Чем система сама объясняет необнаруженные признаки.
    pub notes: Vec<String>,
}

impl PlatformCapabilities {
    /// Обнаружить возможности текущей машины.
    pub fn detect() -> Self {
        detect_with(
            &ProcessEnv,
            &PathCommandProbe,
            &DetectionRoots::for_this_os(),
            current_os(),
        )
    }

    /// Выдать запись о возможностях, отсутствующих в системе.
    pub fn missing(&self, wanted: &[&str]) -> Vec<String> {
        let mut result = Vec::new();
        for item in wanted {
            let known = match *item {
                "init" => !matches!(self.init_system, InitSystem::Unknown),
                "display" => !matches!(self.display_server, DisplayServer::Unknown),
                "audio" => !matches!(self.audio, AudioSystem::Unknown),
                "package" => !matches!(self.package_manager, PackageManager::Unknown),
                _ => true,
            };
            if !known {
                result.push((*item).to_string());
            }
        }
        result
    }
}

/// Провести обнаружение на явно заданных входах (используется тестами).
pub fn detect_with(
    env: &dyn EnvView,
    commands: &dyn CommandProbe,
    roots: &DetectionRoots,
    os: OsKind,
) -> PlatformCapabilities {
    match os {
        OsKind::Windows => detect_windows(env, commands),
        OsKind::Linux => detect_linux(env, commands, roots),
        OsKind::Other => PlatformCapabilities {
            os,
            init_system: InitSystem::NotApplicable,
            display_server: DisplayServer::NotApplicable,
            desktop: DesktopEnvironment::NotApplicable,
            audio: AudioSystem::NotApplicable,
            package_manager: PackageManager::NotApplicable,
            config_dirs: BTreeMap::new(),
            notes: vec!["адаптер для этой системы ещё не предоставлен".to_string()],
        },
    }
}

fn detect_linux(
    env: &dyn EnvView,
    commands: &dyn CommandProbe,
    roots: &DetectionRoots,
) -> PlatformCapabilities {
    let mut notes = Vec::new();
    let init_system = detect_init_system(&roots.run_root, commands);
    if matches!(init_system, InitSystem::Unknown) {
        notes.push(
            "система инициализации не обнаружена: службы и журнал могут быть недоступны"
                .to_string(),
        );
    }
    let display_server = detect_display_server(env);
    let desktop = detect_desktop_environment(env);
    let audio = detect_audio_system(env, commands, &roots.dev_snd);
    let package_manager = detect_package_manager(commands);
    PlatformCapabilities {
        os: OsKind::Linux,
        init_system,
        display_server,
        desktop,
        audio,
        package_manager,
        config_dirs: detect_config_dirs(env),
        notes,
    }
}

fn detect_windows(env: &dyn EnvView, commands: &dyn CommandProbe) -> PlatformCapabilities {
    let mut notes = vec![
        "аудио: Windows Core Audio; наличие устройства проверяется при вызове".to_string(),
        "службы и журналы: интерфейсы systemd на Windows неприменимы".to_string(),
    ];
    let package_manager = detect_windows_package_manager(commands);
    if matches!(package_manager, PackageManager::Unknown) {
        notes.push("пакетный менеджер Windows не обнаружен".to_string());
    }
    let mut config_dirs = BTreeMap::new();
    for (name, variable) in [
        ("roaming", "APPDATA"),
        ("local", "LOCALAPPDATA"),
        ("program_data", "PROGRAMDATA"),
    ] {
        if let Some(value) = env.var(variable) {
            config_dirs.insert(name.to_string(), PathBuf::from(value));
        }
    }
    PlatformCapabilities {
        os: OsKind::Windows,
        init_system: InitSystem::NotApplicable,
        display_server: DisplayServer::NotApplicable,
        desktop: DesktopEnvironment::NotApplicable,
        audio: AudioSystem::WinCoreAudio,
        package_manager,
        config_dirs,
        notes,
    }
}

fn detect_windows_package_manager(commands: &dyn CommandProbe) -> PackageManager {
    for (command, name) in [
        ("winget", "winget"),
        ("choco", "chocolatey"),
        ("scoop", "scoop"),
    ] {
        if commands.has_command(command) {
            return PackageManager::Other(name.to_string());
        }
    }
    PackageManager::Unknown
}

/// Обнаружить систему инициализации.
pub fn detect_init_system(run_root: &Path, commands: &dyn CommandProbe) -> InitSystem {
    if run_root.join("systemd").join("system").exists() {
        return InitSystem::Systemd;
    }
    if commands.has_command("openrc") || commands.has_command("rc-service") {
        return InitSystem::OpenRc;
    }
    if commands.has_command("sv") && commands.has_command("runsv") {
        return InitSystem::Runit;
    }
    if commands.has_command("service") {
        return InitSystem::SysVInit;
    }
    InitSystem::Unknown
}

/// Обнаружить дисплейный сервер по переменным окружения сессии.
pub fn detect_display_server(env: &dyn EnvView) -> DisplayServer {
    let session = env.var("XDG_SESSION_TYPE").unwrap_or_default();
    let session = session.to_ascii_lowercase();
    if session == "wayland" || env.var("WAYLAND_DISPLAY").is_some() {
        return DisplayServer::Wayland;
    }
    if session == "x11" || env.var("DISPLAY").is_some() {
        return DisplayServer::X11;
    }
    if session == "tty" {
        return DisplayServer::None;
    }
    DisplayServer::Unknown
}

/// Обнаружить окружение рабочего стола.
pub fn detect_desktop_environment(env: &dyn EnvView) -> DesktopEnvironment {
    let raw = env
        .var("XDG_CURRENT_DESKTOP")
        .or_else(|| env.var("DESKTOP_SESSION"))
        .unwrap_or_default();
    let value = raw.to_ascii_lowercase();
    if value.is_empty() {
        return DesktopEnvironment::Unknown;
    }
    if value.contains("gnome") {
        return DesktopEnvironment::Gnome;
    }
    if value.contains("kde") || value.contains("plasma") {
        return DesktopEnvironment::Kde;
    }
    if value.contains("xfce") {
        return DesktopEnvironment::Xfce;
    }
    if value.contains("sway") {
        return DesktopEnvironment::Sway;
    }
    if value.contains("hyprland") {
        return DesktopEnvironment::Hyprland;
    }
    DesktopEnvironment::Other(raw)
}

/// Обнаружить аудиосистему (звуковой сервер или «голое» ALSA).
pub fn detect_audio_system(
    env: &dyn EnvView,
    commands: &dyn CommandProbe,
    dev_snd: &Path,
) -> AudioSystem {
    if commands.has_command("wpctl") || commands.has_command("pipewire") {
        return AudioSystem::PipeWire;
    }
    if commands.has_command("pactl") || commands.has_command("pulseaudio") {
        return AudioSystem::PulseAudio;
    }
    if env.var("PULSE_SERVER").is_some() {
        return AudioSystem::PulseAudio;
    }
    if commands.has_command("amixer") || commands.has_command("aplay") || dev_snd.exists() {
        return AudioSystem::Alsa;
    }
    AudioSystem::Unknown
}

/// Обнаружить пакетный менеджер.
pub fn detect_package_manager(commands: &dyn CommandProbe) -> PackageManager {
    for (command, manager) in [
        ("apt-get", PackageManager::Apt),
        ("dnf", PackageManager::Dnf),
        ("yum", PackageManager::Yum),
        ("pacman", PackageManager::Pacman),
        ("zypper", PackageManager::Zypper),
        ("apk", PackageManager::Apk),
    ] {
        if commands.has_command(command) {
            return manager;
        }
    }
    PackageManager::Unknown
}

/// Обнаружить пути конфигурации (XDG, если переменные не заданы).
pub fn detect_config_dirs(env: &dyn EnvView) -> BTreeMap<String, PathBuf> {
    let home = env
        .var("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    let mut dirs = BTreeMap::new();
    dirs.insert(
        "config".to_string(),
        env.var("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config")),
    );
    dirs.insert(
        "data".to_string(),
        env.var("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share")),
    );
    dirs.insert(
        "state".to_string(),
        env.var("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("state")),
    );
    dirs.insert(
        "cache".to_string(),
        env.var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache")),
    );
    dirs
}

/// Корневые пути, из которых считываются признаки окружения.
#[derive(Clone, Debug)]
pub struct DetectionRoots {
    /// Каталог `/run` (по нему распознаётся systemd).
    pub run_root: PathBuf,
    /// Каталог `/dev/snd` (признак присутствия ALSA-устройств).
    pub dev_snd: PathBuf,
}

impl DetectionRoots {
    /// Корневые пути реальной системы.
    pub fn for_this_os() -> Self {
        Self {
            run_root: PathBuf::from("/run"),
            dev_snd: PathBuf::from("/dev/snd"),
        }
    }

    /// Произвольные корневые пути (для тестов).
    pub fn new(run_root: impl Into<PathBuf>, dev_snd: impl Into<PathBuf>) -> Self {
        Self {
            run_root: run_root.into(),
            dev_snd: dev_snd.into(),
        }
    }
}

/// Чтение переменных окружения.
pub trait EnvView: Send + Sync {
    /// Значение переменной, если она задана и не пуста.
    fn var(&self, name: &str) -> Option<String>;
}

/// Переменные окружения текущего процесса.
pub struct ProcessEnv;

impl EnvView for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|value| !value.is_empty())
    }
}

/// Подстановка переменных окружения (тесты).
#[derive(Clone, Debug, Default)]
pub struct MapEnv(pub BTreeMap<String, String>);

impl MapEnv {
    /// Собрать подстановку из пар «имя, значение».
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        let mut map = BTreeMap::new();
        for (name, value) in pairs {
            map.insert((*name).to_string(), (*value).to_string());
        }
        Self(map)
    }
}

impl EnvView for MapEnv {
    fn var(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned().filter(|value| !value.is_empty())
    }
}

/// Проверка наличия программы в системе.
pub trait CommandProbe: Send + Sync {
    /// Программа доступна для запуска?
    fn has_command(&self, command: &str) -> bool;
}

/// Поиск программы по `PATH` (и `PATHEXT` в Windows).
pub struct PathCommandProbe;

impl CommandProbe for PathCommandProbe {
    fn has_command(&self, command: &str) -> bool {
        let Some(path) = std::env::var_os("PATH") else {
            return false;
        };
        let extensions: Vec<String> = if cfg!(windows) {
            std::env::var("PATHEXT")
                .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
                .split(';')
                .map(|part| part.to_ascii_lowercase())
                .collect()
        } else {
            vec![String::new()]
        };
        for directory in std::env::split_paths(&path) {
            for extension in &extensions {
                let candidate = if extension.is_empty() {
                    directory.join(command)
                } else {
                    directory.join(format!("{command}{extension}"))
                };
                if candidate.is_file() {
                    return true;
                }
            }
        }
        false
    }
}

/// Подстановка «какие команды есть» (тесты).
#[derive(Clone, Debug, Default)]
pub struct FixedCommandProbe(pub Vec<String>);

impl CommandProbe for FixedCommandProbe {
    fn has_command(&self, command: &str) -> bool {
        self.0.iter().any(|known| known == command)
    }
}

/// Вид операционной системы, на которой собран текущий код.
pub fn current_os() -> OsKind {
    if cfg!(windows) {
        OsKind::Windows
    } else if cfg!(target_os = "linux") {
        OsKind::Linux
    } else {
        OsKind::Other
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_system_is_taken_from_run_root_not_from_assumption() {
        let temporary = tempfile::tempdir().expect("каталог");
        let run = temporary.path();
        std::fs::create_dir_all(run.join("systemd").join("system")).expect("каталог systemd");

        let none = FixedCommandProbe(Vec::new());
        assert_eq!(detect_init_system(run, &none), InitSystem::Systemd);

        // Пустой /run без признаков — не systemd.
        let empty = tempfile::tempdir().expect("каталог");
        assert_eq!(detect_init_system(empty.path(), &none), InitSystem::Unknown);
    }

    #[test]
    fn init_system_recognizes_openrc_and_sysv() {
        let empty = tempfile::tempdir().expect("каталог");
        let openrc = FixedCommandProbe(vec!["rc-service".to_string()]);
        assert_eq!(
            detect_init_system(empty.path(), &openrc),
            InitSystem::OpenRc
        );

        let sysv = FixedCommandProbe(vec!["service".to_string()]);
        assert_eq!(
            detect_init_system(empty.path(), &sysv),
            InitSystem::SysVInit
        );
    }

    #[test]
    fn display_server_comes_from_session_environment() {
        let wayland = MapEnv::from_pairs(&[("XDG_SESSION_TYPE", "wayland")]);
        assert_eq!(detect_display_server(&wayland), DisplayServer::Wayland);

        let x11 = MapEnv::from_pairs(&[("DISPLAY", ":0")]);
        assert_eq!(detect_display_server(&x11), DisplayServer::X11);

        let tty = MapEnv::from_pairs(&[("XDG_SESSION_TYPE", "tty")]);
        assert_eq!(detect_display_server(&tty), DisplayServer::None);

        let unknown = MapEnv::default();
        assert_eq!(detect_display_server(&unknown), DisplayServer::Unknown);
    }

    #[test]
    fn wayland_display_variable_wins_over_xwayland_display() {
        let mixed = MapEnv::from_pairs(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")]);
        assert_eq!(detect_display_server(&mixed), DisplayServer::Wayland);
    }

    #[test]
    fn desktop_environment_is_mapped_or_reported_as_unknown_name() {
        let gnome = MapEnv::from_pairs(&[("XDG_CURRENT_DESKTOP", "ubuntu:GNOME")]);
        assert_eq!(
            detect_desktop_environment(&gnome),
            DesktopEnvironment::Gnome
        );

        let plasma = MapEnv::from_pairs(&[("XDG_CURRENT_DESKTOP", "KDE")]);
        assert_eq!(detect_desktop_environment(&plasma), DesktopEnvironment::Kde);

        let custom = MapEnv::from_pairs(&[("XDG_CURRENT_DESKTOP", "MyShell")]);
        assert_eq!(
            detect_desktop_environment(&custom),
            DesktopEnvironment::Other("MyShell".to_string())
        );

        let none = MapEnv::default();
        assert_eq!(
            detect_desktop_environment(&none),
            DesktopEnvironment::Unknown
        );
    }

    #[test]
    fn audio_system_distinguishes_pipewire_pulse_and_alsa() {
        let empty_env = MapEnv::default();
        let missing = PathBuf::from("нет-такого-каталога");

        let pipewire = FixedCommandProbe(vec!["wpctl".to_string()]);
        assert_eq!(
            detect_audio_system(&empty_env, &pipewire, &missing),
            AudioSystem::PipeWire
        );

        let pulse = FixedCommandProbe(vec!["pactl".to_string()]);
        assert_eq!(
            detect_audio_system(&empty_env, &pulse, &missing),
            AudioSystem::PulseAudio
        );

        let alsa = FixedCommandProbe(vec!["amixer".to_string()]);
        assert_eq!(
            detect_audio_system(&empty_env, &alsa, &missing),
            AudioSystem::Alsa
        );

        let nothing = FixedCommandProbe(Vec::new());
        assert_eq!(
            detect_audio_system(&empty_env, &nothing, &missing),
            AudioSystem::Unknown
        );
    }

    #[test]
    fn package_manager_is_detected_or_unknown() {
        let arch = FixedCommandProbe(vec!["pacman".to_string()]);
        assert_eq!(detect_package_manager(&arch), PackageManager::Pacman);

        let debian = FixedCommandProbe(vec!["apt-get".to_string(), "dnf".to_string()]);
        assert_eq!(detect_package_manager(&debian), PackageManager::Apt);

        let none = FixedCommandProbe(Vec::new());
        assert_eq!(detect_package_manager(&none), PackageManager::Unknown);
    }

    #[test]
    fn config_dirs_fall_back_to_xdg_defaults() {
        let env = MapEnv::from_pairs(&[("HOME", "/home/alice")]);
        let dirs = detect_config_dirs(&env);
        assert_eq!(
            dirs.get("config"),
            Some(&PathBuf::from("/home/alice/.config"))
        );
        assert_eq!(
            dirs.get("cache"),
            Some(&PathBuf::from("/home/alice/.cache"))
        );
    }

    #[test]
    fn config_dirs_respect_explicit_xdg_variables() {
        let env = MapEnv::from_pairs(&[("HOME", "/home/alice"), ("XDG_CONFIG_HOME", "/tmp/cfg")]);
        let dirs = detect_config_dirs(&env);
        assert_eq!(dirs.get("config"), Some(&PathBuf::from("/tmp/cfg")));
    }

    #[test]
    fn linux_detection_reports_notes_instead_of_guessing() {
        let empty = MapEnv::default();
        let commands = FixedCommandProbe(Vec::new());
        let temporary = tempfile::tempdir().expect("каталог");
        let roots = DetectionRoots::new(temporary.path(), temporary.path().join("snd"));

        let capabilities = detect_with(&empty, &commands, &roots, OsKind::Linux);
        assert_eq!(capabilities.os, OsKind::Linux);
        assert_eq!(capabilities.init_system, InitSystem::Unknown);
        assert_eq!(capabilities.package_manager, PackageManager::Unknown);
        assert!(capabilities
            .missing(&["init", "package"])
            .contains(&"init".to_string()));
        assert!(!capabilities.notes.is_empty());
    }

    #[test]
    fn linux_marks_only_detected_features_as_present() {
        let env = MapEnv::from_pairs(&[("XDG_SESSION_TYPE", "wayland"), ("HOME", "/root")]);
        let commands = FixedCommandProbe(vec![
            "wpctl".to_string(),
            "pacman".to_string(),
            "rc-service".to_string(),
        ]);
        let temporary = tempfile::tempdir().expect("каталог");
        let roots = DetectionRoots::new(temporary.path(), temporary.path().join("snd"));

        let capabilities = detect_with(&env, &commands, &roots, OsKind::Linux);
        assert_eq!(capabilities.display_server, DisplayServer::Wayland);
        assert_eq!(capabilities.audio, AudioSystem::PipeWire);
        assert_eq!(capabilities.package_manager, PackageManager::Pacman);
        assert_eq!(capabilities.init_system, InitSystem::OpenRc);
        assert!(capabilities
            .missing(&["init", "display", "audio", "package"])
            .is_empty());
    }
}
