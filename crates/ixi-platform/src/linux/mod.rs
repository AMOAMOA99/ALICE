//! Linux-адаптер (Шаг 11.3) с обнаружением различий (Шаг 11.4).
//!
//! Ничего не предполагается заранее: аудиосистема, дисплейный сервер, система
//! инициализации и набор программ приходят из [`PlatformCapabilities`]. Если
//! подходящей подсистемы нет, контракт отвечает `Unavailable` с причиной —
//! вызывающий видит реальное положение дел, а не «наиболее вероятное».
//!
//! Разбор вывода внешних программ вынесен в чистые функции и покрыт тестами на
//! настоящих образцах вывода: формат этих программ между сборками различается,
//! поэтому проверяем ровно то, что они сообщают.

use std::time::Duration;

use crate::capabilities::{
    AudioSystem, CommandProbe, DisplayServer, InitSystem, PathCommandProbe, PlatformCapabilities,
};
use crate::error::{PlatformError, Result};
use crate::exec;
use crate::remote::ServiceName;
use crate::traits::{
    validate_percent, AudioCapture, AudioService, HotkeyRegistration, HotkeyService, HotkeySpec,
    InputDevice, LogService, MicrophoneService, PcmFormat, ServiceControl, UnitStatus, VolumeState,
    WindowInfo, WindowService,
};

/// Верхняя граница времени для обращений к системным утилитам.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Максимальное число строк журнала за один запрос.
const MAX_LOG_LINES: u16 = 500;

// ---------------------------------------------------------------------------
// Окна
// ---------------------------------------------------------------------------

/// Окна через `wmctrl`/`xdotool` (X11).
#[derive(Clone, Debug)]
pub struct CliWindowService {
    display: DisplayServer,
}

impl CliWindowService {
    /// Адаптер, настроенный по обнаруженным возможностям.
    pub fn new(capabilities: &PlatformCapabilities) -> Self {
        Self {
            display: capabilities.display_server.clone(),
        }
    }

    /// Проверить, применим ли этот путь в текущей сессии.
    fn ensure(&self) -> Result<()> {
        match self.display {
            DisplayServer::X11 => {
                if !has("wmctrl") || !has("xdotool") {
                    return Err(PlatformError::unavailable(
                        "управление окнами",
                        "не найдены программы wmctrl/xdotool",
                    ));
                }
                Ok(())
            }
            DisplayServer::Wayland => Err(PlatformError::unavailable(
                "управление окнами",
                "сессия Wayland: протокол не даёт перечислять и активировать чужие окна",
            )),
            DisplayServer::None => Err(PlatformError::unavailable(
                "управление окнами",
                "графической сессии нет (например, сервер без дисплея)",
            )),
            DisplayServer::Unknown | DisplayServer::NotApplicable => Err(
                PlatformError::unavailable("управление окнами", "дисплейный сервер не обнаружен"),
            ),
        }
    }
}

impl WindowService for CliWindowService {
    fn list(&self) -> Result<Vec<WindowInfo>> {
        self.ensure()?;
        let output = exec::run("wmctrl", &["-lp".to_string()], COMMAND_TIMEOUT)?;
        if !output.success() {
            return Err(PlatformError::failed(format!(
                "wmctrl -lp: {}",
                output.stderr.trim()
            )));
        }
        Ok(parse_wmctrl_listing(&output.stdout))
    }

    fn active(&self) -> Result<Option<WindowInfo>> {
        self.ensure()?;
        let output = exec::run("xdotool", &["getactivewindow".to_string()], COMMAND_TIMEOUT)?;
        let Some(id) = parse_xdotool_active(&output.stdout) else {
            return Ok(None);
        };
        let mut windows = self.list()?;
        if let Some(window) = windows.iter_mut().find(|window| window.id == id) {
            window.active = true;
            return Ok(Some(window.clone()));
        }
        Ok(Some(WindowInfo {
            id,
            title: String::new(),
            process_id: None,
            visible: true,
            active: true,
        }))
    }

    fn focus(&self, id: u64) -> Result<()> {
        self.ensure()?;
        let output = exec::run(
            "xdotool",
            &["windowactivate".to_string(), id.to_string()],
            COMMAND_TIMEOUT,
        )?;
        if output.success() {
            Ok(())
        } else {
            Err(PlatformError::denied(format!(
                "xdotool windowactivate {id}: {}",
                output.stderr.trim()
            )))
        }
    }
}

/// Разобрать вывод `wmctrl -lp`.
pub fn parse_wmctrl_listing(text: &str) -> Vec<WindowInfo> {
    let mut windows = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        let Some(id) = parse_hex_id(parts[0]) else {
            continue;
        };
        windows.push(WindowInfo {
            id,
            title: parts[4..].join(" "),
            process_id: parts[2].parse::<u32>().ok(),
            visible: true,
            active: false,
        });
    }
    windows
}

/// Разобрать вывод `xdotool getactivewindow`.
///
/// Разные сборки `xdotool` печатают идентификатор по-разному, поэтому
/// принимается и шестнадцатеричная, и десятичная запись.
pub fn parse_xdotool_active(text: &str) -> Option<u64> {
    let value = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    if let Some(hex) = value.strip_prefix("0x") {
        return u64::from_str_radix(hex, 16).ok();
    }
    value
        .parse::<u64>()
        .ok()
        .or_else(|| u64::from_str_radix(value, 16).ok())
}

fn parse_hex_id(value: &str) -> Option<u64> {
    let trimmed = value.trim_start_matches("0x");
    u64::from_str_radix(trimmed, 16).ok()
}

// ---------------------------------------------------------------------------
// Аудио
// ---------------------------------------------------------------------------

/// Громкость через `wpctl` (PipeWire), `pactl` (PulseAudio) или `amixer` (ALSA).
#[derive(Clone, Debug)]
pub struct CliAudioService {
    system: AudioSystem,
}

impl CliAudioService {
    /// Адаптер, настроенный по обнаруженной аудиосистеме.
    pub fn new(capabilities: &PlatformCapabilities) -> Self {
        Self {
            system: capabilities.audio.clone(),
        }
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<exec::CommandOutput> {
        if !has(program) {
            return Err(PlatformError::unavailable(
                "управление громкостью",
                format!("программа {program} не найдена"),
            ));
        }
        let args: Vec<String> = args.iter().map(|value| (*value).to_string()).collect();
        exec::run(program, &args, COMMAND_TIMEOUT)
    }
}

impl AudioService for CliAudioService {
    fn state(&self) -> Result<VolumeState> {
        match &self.system {
            AudioSystem::PipeWire => {
                let output = self.run("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"])?;
                parse_wpctl_volume(&output.stdout)
            }
            AudioSystem::PulseAudio => {
                let volume = self.run("pactl", &["get-sink-volume", "@DEFAULT_SINK@"])?;
                let percent = parse_pactl_volume(&volume.stdout)?;
                let mute = self.run("pactl", &["get-sink-mute", "@DEFAULT_SINK@"])?;
                Ok(VolumeState {
                    percent,
                    muted: parse_pactl_mute(&mute.stdout),
                })
            }
            AudioSystem::Alsa => {
                let output = self.run("amixer", &["-M", "get", "Master"])?;
                parse_amixer_state(&output.stdout)
            }
            other => Err(PlatformError::unavailable(
                "управление громкостью",
                format!("аудиосистема не поддержана адаптером: {other:?}"),
            )),
        }
    }

    fn set_percent(&self, percent: f32) -> Result<VolumeState> {
        validate_percent(percent)?;
        let rounded = percent.round() as u32;
        let target = format!("{rounded}%");
        match &self.system {
            AudioSystem::PipeWire => {
                self.run("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &target])?;
            }
            AudioSystem::PulseAudio => {
                self.run("pactl", &["set-sink-volume", "@DEFAULT_SINK@", &target])?;
            }
            AudioSystem::Alsa => {
                self.run("amixer", &["-M", "set", "Master", &target])?;
            }
            other => {
                return Err(PlatformError::unavailable(
                    "управление громкостью",
                    format!("аудиосистема не поддержана адаптером: {other:?}"),
                ))
            }
        }
        self.state()
    }

    fn set_muted(&self, muted: bool) -> Result<VolumeState> {
        let flag = if muted { "1" } else { "0" };
        match &self.system {
            AudioSystem::PipeWire => {
                self.run("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", flag])?;
            }
            AudioSystem::PulseAudio => {
                self.run("pactl", &["set-sink-mute", "@DEFAULT_SINK@", flag])?;
            }
            AudioSystem::Alsa => {
                let action = if muted { "mute" } else { "unmute" };
                self.run("amixer", &["-M", "set", "Master", action])?;
            }
            other => {
                return Err(PlatformError::unavailable(
                    "управление громкостью",
                    format!("аудиосистема не поддержана адаптером: {other:?}"),
                ))
            }
        }
        self.state()
    }
}

/// Разобрать вывод `wpctl get-volume`.
pub fn parse_wpctl_volume(text: &str) -> Result<VolumeState> {
    let line = text
        .lines()
        .find(|line| line.contains("Volume:"))
        .ok_or_else(|| {
            PlatformError::failed(format!("wpctl: неожиданный вывод: {}", text.trim()))
        })?;
    let rest = line
        .split_once("Volume:")
        .map(|(_, value)| value.trim())
        .unwrap_or_default();
    let number = rest
        .split_whitespace()
        .next()
        .and_then(|value| value.parse::<f32>().ok())
        .ok_or_else(|| PlatformError::failed(format!("wpctl: не разобрана громкость: {line}")))?;
    Ok(VolumeState {
        percent: (number * 100.0).clamp(0.0, 100.0),
        muted: line.contains("[MUTED]"),
    })
}

/// Разобрать вывод `pactl get-sink-volume`.
pub fn parse_pactl_volume(text: &str) -> Result<f32> {
    let index = text
        .find('%')
        .ok_or_else(|| PlatformError::failed(format!("pactl: нет процентов: {}", text.trim())))?;
    let prefix = &text[..index];
    let number: String = prefix
        .chars()
        .rev()
        .take_while(|symbol| symbol.is_ascii_digit() || *symbol == '.')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    number
        .parse::<f32>()
        .map(|value| value.clamp(0.0, 100.0))
        .map_err(|_| PlatformError::failed(format!("pactl: не разобрана громкость: {number:?}")))
}

/// Разобрать вывод `pactl get-sink-mute`.
pub fn parse_pactl_mute(text: &str) -> bool {
    text.lines()
        .find_map(|line| line.split_once("Mute:"))
        .map(|(_, value)| value.trim().eq_ignore_ascii_case("yes"))
        .unwrap_or(false)
}

/// Разобрать вывод `amixer -M get Master`.
pub fn parse_amixer_state(text: &str) -> Result<VolumeState> {
    let start = text
        .find('[')
        .ok_or_else(|| PlatformError::failed(format!("amixer: нет скобок: {}", text.trim())))?;
    let rest = &text[start + 1..];
    let end = rest
        .find('%')
        .ok_or_else(|| PlatformError::failed(format!("amixer: нет процентов: {}", text.trim())))?;
    let percent = rest[..end].trim().parse::<f32>().map_err(|_| {
        PlatformError::failed(format!("amixer: не разобрана громкость: {}", text.trim()))
    })?;
    Ok(VolumeState {
        percent: percent.clamp(0.0, 100.0),
        muted: text.contains("[off]"),
    })
}

// ---------------------------------------------------------------------------
// Службы
// ---------------------------------------------------------------------------

/// Управление службами через systemd.
#[derive(Clone, Debug)]
pub struct SystemdServiceControl {
    available: bool,
}

impl SystemdServiceControl {
    /// Адаптер, настроенный по обнаруженной системе инициализации.
    pub fn new(capabilities: &PlatformCapabilities) -> Self {
        Self {
            available: capabilities.init_system == InitSystem::Systemd,
        }
    }

    fn ensure(&self) -> Result<()> {
        if self.available {
            Ok(())
        } else {
            Err(PlatformError::unsupported(
                "управление службами: systemd не обнаружен",
            ))
        }
    }

    fn run(&self, args: &[&str]) -> Result<exec::CommandOutput> {
        if !has("systemctl") {
            return Err(PlatformError::unavailable(
                "управление службами",
                "программа systemctl не найдена",
            ));
        }
        let args: Vec<String> = args.iter().map(|value| (*value).to_string()).collect();
        exec::run("systemctl", &args, COMMAND_TIMEOUT)
    }
}

impl ServiceControl for SystemdServiceControl {
    fn backend(&self) -> &'static str {
        "systemd"
    }

    fn status(&self, unit: &str) -> Result<UnitStatus> {
        self.ensure()?;
        let name = ServiceName::parse(unit)?;
        let output = self.run(&["is-active", name.as_str()])?;
        let state = output.first_line().unwrap_or("unknown").to_string();
        let active = state == "active";
        if !active && !matches!(output.exit_code, 0 | 3) && output.stdout.trim().is_empty() {
            return Err(PlatformError::failed(format!(
                "systemctl is-active {}: {}",
                name.as_str(),
                output.stderr.trim()
            )));
        }
        Ok(UnitStatus {
            unit: name.as_str().to_string(),
            active,
            state,
        })
    }

    fn restart(&self, unit: &str) -> Result<()> {
        self.ensure()?;
        let name = ServiceName::parse(unit)?;
        let output = self.run(&["restart", name.as_str()])?;
        if output.success() {
            return Ok(());
        }
        let text = format!("{}{}", output.stderr, output.stdout).to_ascii_lowercase();
        if text.contains("permission") || text.contains("not permitted") || text.contains("denied")
        {
            return Err(PlatformError::denied(format!(
                "перезапуск службы {} отклонён системой",
                name.as_str()
            )));
        }
        Err(PlatformError::failed(format!(
            "systemctl restart {}: {}",
            name.as_str(),
            output.stderr.trim()
        )))
    }

    fn units(&self) -> Result<Vec<UnitStatus>> {
        self.ensure()?;
        let output = self.run(&[
            "list-units",
            "--type=service",
            "--all",
            "--no-pager",
            "--plain",
            "--no-legend",
        ])?;
        if !output.success() {
            return Err(PlatformError::failed(format!(
                "systemctl list-units: {}",
                output.stderr.trim()
            )));
        }
        Ok(parse_systemd_units(&output.stdout))
    }
}

/// Разобрать вывод `systemctl list-units`.
pub fn parse_systemd_units(text: &str) -> Vec<UnitStatus> {
    let mut units = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        // systemd помечает сбойные строки маркером «●» в начале.
        let offset = usize::from(parts[0] == "●");
        if parts.len() < offset + 4 {
            continue;
        }
        let unit = parts[offset];
        if !unit.contains('.') {
            continue;
        }
        let active = parts[offset + 2];
        let sub = parts[offset + 3];
        units.push(UnitStatus {
            unit: unit.to_string(),
            active: active == "active",
            state: format!("{active}/{sub}"),
        });
    }
    units
}

// ---------------------------------------------------------------------------
// Журналы
// ---------------------------------------------------------------------------

/// Чтение журнала через `journalctl`.
#[derive(Clone, Debug)]
pub struct JournaldLogService {
    available: bool,
}

impl JournaldLogService {
    /// Адаптер, настроенный по обнаруженной системе инициализации.
    pub fn new(capabilities: &PlatformCapabilities) -> Self {
        Self {
            available: capabilities.init_system == InitSystem::Systemd && has("journalctl"),
        }
    }
}

impl LogService for JournaldLogService {
    fn backend(&self) -> &'static str {
        "journald"
    }

    fn tail(&self, unit: Option<&str>, lines: u16) -> Result<Vec<String>> {
        if !self.available {
            return Err(PlatformError::unavailable(
                "чтение журнала",
                "systemd/journalctl не обнаружены",
            ));
        }
        if lines == 0 || lines > MAX_LOG_LINES {
            return Err(PlatformError::invalid(format!(
                "число строк журнала вне диапазона 1…{MAX_LOG_LINES}: {lines}"
            )));
        }
        let mut args: Vec<String> = vec![
            "--no-pager".to_string(),
            "-n".to_string(),
            lines.to_string(),
        ];
        if let Some(unit) = unit {
            let name = ServiceName::parse(unit)?;
            args.push("-u".to_string());
            args.push(name.as_str().to_string());
        }
        let output = exec::run("journalctl", &args, COMMAND_TIMEOUT)?;
        if !output.success() && output.stdout.trim().is_empty() {
            return Err(PlatformError::failed(format!(
                "journalctl: {}",
                output.stderr.trim()
            )));
        }
        Ok(output.stdout.lines().map(|line| line.to_string()).collect())
    }
}

/// Наличие программы (через обнаружение возможностей).
fn has(program: &str) -> bool {
    PathCommandProbe.has_command(program)
}

// ---------------------------------------------------------------------------
// Микрофон и горячие клавиши на Linux (Шаг 12.4)
// ---------------------------------------------------------------------------

/// Захват звука на Linux.
///
/// Реального адаптера нет: контракт присутствует, чтобы ядро не зависело от
/// ОС, но вызовы честно сообщают `Unavailable`, а не имитируют запись.
#[derive(Clone, Copy, Debug, Default)]
pub struct CliMicrophoneService;

impl MicrophoneService for CliMicrophoneService {
    fn devices(&self) -> Result<Vec<InputDevice>> {
        Err(PlatformError::unavailable(
            "перечисление микрофонов",
            "захват звука на Linux ещё не реализован (Шаг 11.7 не подтверждён прогоном)",
        ))
    }

    fn start(&self, _device: Option<&str>, _format: PcmFormat) -> Result<Box<dyn AudioCapture>> {
        Err(PlatformError::unavailable(
            "захват звука",
            "захват звука на Linux ещё не реализован (Шаг 11.7 не подтверждён прогоном)",
        ))
    }
}

/// Глобальные горячие клавиши на Linux.
#[derive(Clone, Copy, Debug, Default)]
pub struct X11HotkeyService;

impl HotkeyService for X11HotkeyService {
    fn register(&self, _spec: HotkeySpec) -> Result<HotkeyRegistration> {
        Err(PlatformError::unsupported(
            "глобальные горячие клавиши на Linux: требуется X11-адаптер, \
             который ещё не реализован",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmctrl_listing_is_parsed_into_windows() {
        let sample = "0x03400007  0 1234   hostname Терминал\n\
                      0x04a00003 -1 5678   hostname Редактор кода\n\
                      мусорная строка\n";
        let windows = parse_wmctrl_listing(sample);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, 0x0340_0007);
        assert_eq!(windows[0].process_id, Some(1234));
        assert_eq!(windows[0].title, "Терминал");
        assert_eq!(windows[1].title, "Редактор кода");
    }

    #[test]
    fn xdotool_active_accepts_decimal_and_hexadecimal() {
        assert_eq!(parse_xdotool_active("62914564"), Some(62_914_564));
        assert_eq!(parse_xdotool_active("0x3c00004\n"), Some(0x03c0_0004));
        assert_eq!(parse_xdotool_active(""), None);
        assert_eq!(parse_xdotool_active("не число"), None);
    }

    #[test]
    fn wpctl_volume_is_parsed_with_and_without_mute() {
        let loud = parse_wpctl_volume("Volume: 0.50").expect("громкость");
        assert!((loud.percent - 50.0).abs() < 0.01);
        assert!(!loud.muted);

        let muted = parse_wpctl_volume("Volume: 0.35 [MUTED]").expect("громкость");
        assert!((muted.percent - 35.0).abs() < 0.01);
        assert!(muted.muted);
    }

    #[test]
    fn pactl_volume_and_mute_are_parsed() {
        let sample = "Volume: front-left: 65536 / 100% / 0.00 dB,   front-right: 65536 / 100% / 0.00 dB\n        balance 0.00\n";
        let percent = parse_pactl_volume(sample).expect("громкость");
        assert!((percent - 100.0).abs() < 0.01);

        let half = "Volume: front-left: 32768 /  50% / -18.06 dB\n";
        assert!((parse_pactl_volume(half).expect("громкость") - 50.0).abs() < 0.01);

        assert!(parse_pactl_mute("Mute: yes\n"));
        assert!(!parse_pactl_mute("Mute: no\n"));
    }

    #[test]
    fn amixer_state_is_parsed() {
        let sample = "Simple mixer control 'Master',0\n  Capabilities: pvolume pswitch\n  Playback channels: Front Left - Front Right\n  Limits: Playback 0 - 65536\n  Front Left: Playback 65536 [100%] [0.00dB] [on]\n  Front Right: Playback 65536 [100%] [0.00dB] [on]\n";
        let state = parse_amixer_state(sample).expect("состояние");
        assert!((state.percent - 100.0).abs() < 0.01);
        assert!(!state.muted);

        let off = "  Front Left: Playback 0 [0%] [-65.25dB] [off]\n";
        assert!(parse_amixer_state(off).expect("состояние").muted);
    }

    #[test]
    fn systemd_units_are_parsed_with_marker_lines() {
        let sample =
            "  nginx.service          loaded active running  A high performance web server\n\
                      ● broken.service         loaded failed failed   Broken unit\n\
                      \n\
                      2 loaded units listed.\n";
        let units = parse_systemd_units(sample);
        assert_eq!(units.len(), 2);
        assert_eq!(units[0].unit, "nginx.service");
        assert!(units[0].active);
        assert_eq!(units[0].state, "active/running");
        assert_eq!(units[1].unit, "broken.service");
        assert!(!units[1].active);
        assert_eq!(units[1].state, "failed/failed");
    }

    #[test]
    fn window_service_explains_why_it_is_unavailable() {
        let capabilities = PlatformCapabilities {
            os: crate::capabilities::OsKind::Linux,
            init_system: InitSystem::Unknown,
            display_server: DisplayServer::Wayland,
            desktop: crate::capabilities::DesktopEnvironment::Unknown,
            audio: AudioSystem::Unknown,
            package_manager: crate::capabilities::PackageManager::Unknown,
            config_dirs: Default::default(),
            notes: Vec::new(),
        };
        let windows = CliWindowService::new(&capabilities);
        let error = windows.list().expect_err("Wayland без поддержки");
        assert!(error.is_unavailable(), "{error}");

        let audio = CliAudioService::new(&capabilities);
        let error = audio.state().expect_err("аудиосистема неизвестна");
        assert!(error.is_unavailable(), "{error}");

        let services = SystemdServiceControl::new(&capabilities);
        let error = services.status("nginx").expect_err("systemd нет");
        assert!(error.is_unsupported(), "{error}");

        let logs = JournaldLogService::new(&capabilities);
        let error = logs.tail(None, 10).expect_err("journalctl нет");
        assert!(error.is_unavailable(), "{error}");
    }

    #[test]
    fn journal_lines_are_bounded_before_calling_the_tool() {
        let capabilities = PlatformCapabilities {
            os: crate::capabilities::OsKind::Linux,
            init_system: InitSystem::Systemd,
            display_server: DisplayServer::None,
            desktop: crate::capabilities::DesktopEnvironment::Unknown,
            audio: AudioSystem::Alsa,
            package_manager: crate::capabilities::PackageManager::Unknown,
            config_dirs: Default::default(),
            notes: Vec::new(),
        };
        let logs = JournaldLogService::new(&capabilities);
        let error = logs.tail(None, 0).expect_err("нуль строк");
        assert!(
            matches!(error, PlatformError::InvalidArgument(_)),
            "{error}"
        );
    }

    #[test]
    fn service_name_validation_applies_to_local_units_too() {
        let capabilities = PlatformCapabilities {
            os: crate::capabilities::OsKind::Linux,
            init_system: InitSystem::Systemd,
            display_server: DisplayServer::None,
            desktop: crate::capabilities::DesktopEnvironment::Unknown,
            audio: AudioSystem::Alsa,
            package_manager: crate::capabilities::PackageManager::Unknown,
            config_dirs: Default::default(),
            notes: Vec::new(),
        };
        let services = SystemdServiceControl::new(&capabilities);
        let error = services
            .status("nginx; rm -rf /")
            .expect_err("инъекция отвергнута");
        assert!(
            matches!(error, PlatformError::InvalidArgument(_)),
            "{error}"
        );
    }
}
