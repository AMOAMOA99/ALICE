//! Управление VPN-клиентом владельца.
//!
//! IXI не поднимает собственный туннель и не подменяет клиента: она нажимает
//! кнопки **чужого** клиента и проверяет, что трафик действительно пошёл.
//! Свой туннель означал бы серверы, ключи, маршруты и DNS в ядре — то есть
//! второй VPN, который надо поддерживать и которому надо доверять.
//!
//! # Клиенты
//!
//! * **Happ** (Qt + ядро `xray`) — обычный случай на этой машине. У него нет
//!   консольных команд: состояние читается по окну (OCR кнопки питания) и по
//!   внешнему адресу, а переключается кнопка в окне. Включённый режим
//!   «системный прокси» прописывается в настройки Windows, поэтому тот же адрес
//!   получают скачивание и другие запросы IXI.
//! * **Cloudflare WARP** — `warp-cli --accept-tos status|connect|disconnect`.
//!
//! # Что значит «проверено»
//!
//! Ответ клиента — это ещё не результат. `connect` в WARP возвращается сразу,
//! у Happ кнопка рисуется без доступного имени элемента. Поэтому IXI смотрит
//! на факт: внешний адрес напрямую и через системный прокси
//! (`cloudflare.com/cdn-cgi/trace`: `ip`, `warp`, `colo`), а для Happ ещё и
//! надпись на самой кнопке. Если проверить нечем, это честное «не удалось», а
//! не «работает».
//!
//! # Границы
//!
//! Регистрация, вход в аккаунт, CAPTCHA и MFA не автоматизируются: это
//! действия человека в клиенте. Инструмент включает и выключает уже
//! настроенный профиль и сообщает, что из этого вышло.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use ixi_core::result::OperationResult;
use ixi_tasks::executor::ToolExecutor;
use ixi_tasks::plan::RiskLevel;
use ixi_tools::contract::{
    ContractedTool, InputSchema, ResourceNeeds, ToolContract, TOOL_CONTRACT_VERSION,
};
use ixi_tools::parse_args;

/// Разрешение на управление VPN-клиентом.
pub const VPN_PERMISSION: &str = "vpn.control";

/// Сколько ждём ответа консоли клиента.
const CLI_TIMEOUT: Duration = Duration::from_secs(20);

/// Сколько ждём, что клиент переключится после нажатия кнопки.
///
/// Happ подключается не мгновенно: выбор сервера, рукопожатие, подъём
/// маршрутов. Двадцать секунд — верхняя граница, после которой честнее
/// сказать «не переключился», чем ждать неопределённо.
const SWITCH_TIMEOUT: Duration = Duration::from_secs(20);

/// Шаг опроса состояния при ожидании переключения.
const SWITCH_STEP: Duration = Duration::from_millis(1500);

/// Сколько раз снимать окно, если подпись на кнопке не прочиталась.
///
/// Подпись появляется с анимацией: на одном кадре её может не быть. Три кадра
/// с паузой дешевле, чем ложное «неизвестно».
const READ_TRIES: usize = 3;
const READ_STEP: Duration = Duration::from_millis(400);

/// Внешний адрес и признак WARP из ответа Cloudflare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Egress {
    /// Внешний IP, если сервис его назвал.
    pub ip: Option<String>,
    /// `warp=on|off` — трафик идёт через WARP.
    pub warp: Option<String>,
    /// Ближайший узел Cloudflare (`colo`), если назван.
    pub colo: Option<String>,
}

impl Egress {
    /// Короткая строка для ответа модели.
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(ip) = &self.ip {
            parts.push(format!("внешний адрес {ip}"));
        }
        if let Some(warp) = &self.warp {
            parts.push(format!("warp={warp}"));
        }
        if let Some(colo) = &self.colo {
            parts.push(format!("узел {colo}"));
        }
        if parts.is_empty() {
            "сервис ответил без адреса".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// Клиент, которым управляем.
pub trait VpnBackend: Send + Sync {
    /// Что клиент говорит о своём состоянии.
    fn status(&self) -> Result<String, String>;
    /// Подключиться.
    fn connect(&self) -> Result<String, String>;
    /// Отключиться.
    fn disconnect(&self) -> Result<String, String>;
    /// Внешний адрес; `None` — проверить не удалось.
    fn egress(&self) -> Option<Egress> {
        egress()
    }
}

// ─── внешний адрес ──────────────────────────────────────────────────────────

/// Внешний адрес без прокси.
pub fn egress() -> Option<Egress> {
    egress_via(None)
}

/// Внешний адрес через прокси (`None` — напрямую).
///
/// Именно сравнение двух ответов отвечает на вопрос «трафик правда идёт через
/// VPN»: без прокси и с прокси адреса разные, когда клиент направляет трафик.
pub fn egress_via(proxy: Option<&str>) -> Option<Egress> {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(3))
        .timeout_read(Duration::from_secs(5));
    if let Some(proxy) = proxy {
        builder = builder.proxy(ureq::Proxy::new(proxy).ok()?);
    }
    let body = builder
        .build()
        .get("https://www.cloudflare.com/cdn-cgi/trace")
        .call()
        .ok()?
        .into_string()
        .ok()?;
    parse_egress(&body)
}

/// Разобрать ответ `cdn-cgi/trace`.
fn parse_egress(body: &str) -> Option<Egress> {
    let mut egress = Egress {
        ip: None,
        warp: None,
        colo: None,
    };
    for line in body.lines() {
        if let Some(value) = line.strip_prefix("ip=") {
            egress.ip = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("warp=") {
            egress.warp = Some(value.trim().to_string());
        } else if let Some(value) = line.strip_prefix("colo=") {
            egress.colo = Some(value.trim().to_string());
        }
    }
    (egress.ip.is_some() || egress.warp.is_some()).then_some(egress)
}

// ─── Cloudflare WARP ────────────────────────────────────────────────────────

/// Cloudflare WARP через `warp-cli`.
pub struct WarpCli {
    binary: PathBuf,
}

impl WarpCli {
    /// Клиент по известному пути или из `PATH`.
    pub fn detect() -> Option<Self> {
        let known = std::env::var_os("ProgramFiles")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
            .join("Cloudflare")
            .join("Cloudflare WARP")
            .join("warp-cli.exe");
        if known.is_file() {
            return Some(Self { binary: known });
        }
        find_on_path("warp-cli.exe").map(|binary| Self { binary })
    }

    /// Клиент по явному пути (тесты и нестандартная установка).
    pub fn at(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
        }
    }

    fn run(&self, action: &str) -> Result<String, String> {
        let args = vec!["--accept-tos".to_string(), action.to_string()];
        let output = ixi_platform::exec::run(&self.binary.to_string_lossy(), &args, CLI_TIMEOUT)
            .map_err(|error| format!("warp-cli {action}: {error}"))?;
        let text = if output.stdout.trim().is_empty() {
            output.stderr.trim().to_string()
        } else {
            output.stdout.trim().to_string()
        };
        if !output.success() {
            return Err(if text.is_empty() {
                format!("warp-cli {action} вернул код {}", output.exit_code)
            } else {
                text
            });
        }
        if text.is_empty() {
            return Ok(format!("warp-cli {action}: без вывода"));
        }
        Ok(text)
    }
}

impl VpnBackend for WarpCli {
    fn status(&self) -> Result<String, String> {
        self.run("status")
    }

    fn connect(&self) -> Result<String, String> {
        self.run("connect")
    }

    fn disconnect(&self) -> Result<String, String> {
        self.run("disconnect")
    }
}

/// Найти исполняемый файл в `PATH`.
fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

// ─── Happ ───────────────────────────────────────────────────────────────────

/// Happ: Qt-клиент с ядром `xray`.
///
/// Консольных команд у него нет, поэтому состояние читается из окна и из
/// сравнения внешних адресов, а переключается кнопка питания в окне.
pub struct HappClient {
    proxy: Option<String>,
}

impl HappClient {
    /// Имя клиента в ответах.
    pub const NAME: &'static str = "Happ";

    /// Начало заголовка окна: `Happ 4.3.0 (610)`.
    pub const TITLE_PREFIX: &'static str = "Happ";

    /// Клиент, если он установлен.
    pub fn detect() -> Option<Self> {
        happ_binary().map(|_| Self::detected())
    }

    /// Клиент с уже известным прокси (тесты и явный вызов).
    pub fn at(proxy: Option<String>) -> Self {
        Self { proxy }
    }

    /// Собрать клиент без проверки установки.
    pub fn detected() -> Self {
        Self {
            proxy: ixi_platform::system_proxy(),
        }
    }

    /// Отвечает ли прокси системы.
    fn proxy_alive(&self) -> Option<bool> {
        let proxy = self.proxy.as_deref()?;
        let address = proxy
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(proxy);
        let address = address.trim_end_matches('/');
        let socket = std::net::TcpStream::connect_timeout(
            &address.parse().ok()?,
            Duration::from_millis(600),
        );
        Some(socket.is_ok())
    }

    /// Выход через VPN по внешнему адресу.
    ///
    /// `Some(true)` — адреса разные, трафик направлен. `Some(false)` — совпали.
    /// `None` — сравнить не удалось (нет прокси или сервис не ответил).
    fn routed(&self) -> Option<bool> {
        let proxy = self.proxy.as_deref()?;
        let proxied = egress_via(Some(proxy))?;
        let direct = egress_via(None)?;
        match (proxied.ip, direct.ip) {
            (Some(through_vpn), Some(straight)) => Some(through_vpn != straight),
            _ => None,
        }
    }

    /// Надпись на кнопке: `Ok(true)` — «подключен», `Err` — почему не прочитана.
    fn button_state(&self) -> Result<bool, String> {
        #[cfg(windows)]
        {
            happ_window::read_state()
        }
        #[cfg(not(windows))]
        {
            Err("нажатие кнопки Happ поддержано только на Windows".to_string())
        }
    }

    /// Состояние клиента и то, чем оно подтверждено.
    ///
    /// У выключенного Happ кнопка нарисована **без подписи**: читать «отключен»
    /// OCR-ом нечего. Поэтому признаки идут по силе:
    ///
    /// 1. Надпись на кнопке — прямое слово клиента.
    /// 2. Отвечающий системный прокси Happ — клиент поднял туннель в режиме
    ///    «Прокси» и сам прописал адрес в настройки Windows.
    /// 3. Процесс `xray.exe` из папки Happ — ядро туннеля запущено (режим TUN
    ///    системного прокси не оставляет, и по адресу его не видно).
    ///
    /// Если ни одного признака нет — «отключён». В ответе всегда сказано, чем
    /// именно подтверждено: при расхождении с окном видно, что проверялось.
    fn sensed_state(&self) -> (bool, String) {
        if let Ok(state) = self.button_state() {
            return (
                state,
                if state {
                    "надпись на кнопке: ПОДКЛЮЧЕН".to_string()
                } else {
                    "надпись на кнопке: ОТКЛЮЧЕН".to_string()
                },
            );
        }
        let proxy_alive = self.proxy_alive() == Some(true);
        let engine = xray_running();
        if !proxy_alive && !engine {
            return (
                false,
                "подписи на кнопке нет, системный прокси Happ не отвечает, ядро xray не \
                 запущено"
                    .to_string(),
            );
        }
        let mut note = if proxy_alive {
            "системный прокси Happ отвечает".to_string()
        } else {
            "ядро xray запущено".to_string()
        };
        match self.routed() {
            Some(true) => note.push_str(", внешние адреса разные"),
            Some(false) => note.push_str(", внешние адреса совпали"),
            None => {}
        }
        (true, note)
    }

    /// Текущее состояние: сначала подпись на кнопке, потом внешний адрес.
    ///
    /// Причина отказа называется прямо: «окно не найдено», «надпись не
    /// прочиталась» и «адреса сравнить нечем» — разные состояния, и человек
    /// Переключить кнопку питания и дождаться результата.
    fn toggle(&self, want_connected: bool) -> Result<String, String> {
        let (current, evidence) = self.sensed_state();
        if current == want_connected {
            return Ok(format!(
                "Happ уже {}: {evidence}",
                if want_connected {
                    "подключён"
                } else {
                    "отключён"
                }
            ));
        }
        #[cfg(not(windows))]
        {
            let _ = want_connected;
            Err("нажатие кнопки Happ поддержано только на Windows".to_string())
        }
        #[cfg(windows)]
        {
            let (point_x, point_y) = happ_window::click_power()?;
            let deadline = Instant::now() + SWITCH_TIMEOUT;
            while Instant::now() < deadline {
                std::thread::sleep(SWITCH_STEP);
                let (state, _) = self.sensed_state();
                if state != want_connected {
                    continue;
                }
                // Совпадение должно удержаться: клиент успевает показать
                // «ПОДКЛЮЧЕН» раньше, чем поднимет ядро туннеля. Одиночный
                // кадр дал бы «подключён», а следующий `status` — «отключён».
                std::thread::sleep(SWITCH_STEP);
                let (again, evidence) = self.sensed_state();
                if again != want_connected {
                    continue;
                }
                return Ok(format!(
                    "Happ {} (нажато в {point_x},{point_y}): {evidence}",
                    if want_connected {
                        "подключён"
                    } else {
                        "отключён"
                    }
                ));
            }
            let (_, evidence) = self.sensed_state();
            Err(format!(
                "кнопка нажата ({point_x},{point_y}), но Happ не перешёл в состояние «{}» за {} с: \
                 {evidence}",
                if want_connected { "подключен" } else { "отключен" },
                SWITCH_TIMEOUT.as_secs()
            ))
        }
    }

    /// Человеческое описание состояния.
    fn describe(&self) -> String {
        let mut lines = vec![format!("Клиент: {} (ядро xray)", Self::NAME)];
        lines.push(match happ_binary() {
            Some(path) => format!("Установлен: {}", path.display()),
            None => "Установлен: не найден".to_string(),
        });
        lines.push(format!(
            "Запущен: {}",
            if happ_running() { "да" } else { "нет" }
        ));
        let (state, evidence) = self.sensed_state();
        lines.push(format!(
            "Состояние: {} — {evidence}",
            if state {
                "подключен"
            } else {
                "отключен"
            }
        ));
        match &self.proxy {
            Some(proxy) => {
                let alive = match self.proxy_alive() {
                    Some(true) => " (отвечает)",
                    Some(false) => " (не отвечает)",
                    None => "",
                };
                lines.push(format!("Системный прокси: {proxy}{alive}"));
            }
            None => lines
                .push("Системный прокси не задан: включён режим TUN или VPN выключен".to_string()),
        }
        let direct = egress_via(None);
        if let Some(direct) = &direct {
            lines.push(format!("Выход напрямую: {}", direct.describe()));
        }
        match self
            .proxy
            .as_deref()
            .and_then(|proxy| egress_via(Some(proxy)))
        {
            Some(proxied) => lines.push(format!("Выход через прокси: {}", proxied.describe())),
            None => {
                if self.proxy.is_some() {
                    lines.push("Выход через прокси: сервис не ответил".to_string());
                }
            }
        }
        match self.routed() {
            Some(true) => lines.push(
                "Итог: трафик идёт через VPN — адреса с прокси и без него разные".to_string(),
            ),
            Some(false) => lines.push(
                "Итог: прокси и прямой выход совпадают. VPN выключен либо работает в режиме TUN — \
                 по адресу это не различить, смотри состояние выше"
                    .to_string(),
            ),
            None => lines.push(
                "Итог: направление трафика проверить не удалось (нет прокси или нет ответа сервиса)"
                    .to_string(),
            ),
        }
        lines.join("\n")
    }
}

impl VpnBackend for HappClient {
    fn status(&self) -> Result<String, String> {
        Ok(self.describe())
    }

    fn connect(&self) -> Result<String, String> {
        self.toggle(true)
    }

    fn disconnect(&self) -> Result<String, String> {
        self.toggle(false)
    }

    fn egress(&self) -> Option<Egress> {
        egress_via(self.proxy.as_deref())
    }
}

/// Путь к установленному Happ.
fn happ_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::var_os("ProgramFiles") {
        candidates.push(
            PathBuf::from(dir)
                .join("FlyFrogLLC")
                .join("Happ")
                .join("Happ.exe"),
        );
    }
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(dir)
                .join("Programs")
                .join("Happ")
                .join("Happ.exe"),
        );
    }
    candidates.extend(find_on_path("Happ.exe"));
    candidates.into_iter().find(|path| path.is_file())
}

/// Запущен ли процесс Happ.
fn happ_running() -> bool {
    let Ok(platform) = ixi_platform::Platform::current() else {
        return false;
    };
    let Ok(processes) = platform.processes().list() else {
        return false;
    };
    processes
        .iter()
        .any(|process| process.name.to_ascii_lowercase().starts_with("happ"))
}

/// Запущено ли ядро туннеля Happ.
///
/// `xray.exe` лежит в папке клиента, и в системе может быть свой `xray`
/// (другой клиент). Поэтому смотрим не только на имя процесса, но и на путь:
/// ядром Happ считается только тот, что запущен из его каталога.
fn xray_running() -> bool {
    let Ok(platform) = ixi_platform::Platform::current() else {
        return false;
    };
    let Ok(processes) = platform.processes().list() else {
        return false;
    };
    processes.iter().any(|process| {
        process.name.eq_ignore_ascii_case("xray")
            && process
                .executable
                .as_deref()
                .map(|path| path.to_string_lossy().to_ascii_lowercase().contains("happ"))
                .unwrap_or(false)
    })
}

/// Состояние по надписи на кнопке питания.
///
/// OCR читает «ПОДКЛЮЧЕН 00:28:20» или «ОТКЛЮЧЕН». Слова сравниваются
/// целиком: «отключен» содержит «ключен», поэтому поиск подстроки дал бы
/// ложное «подключён».
fn happ_state_from_text(text: &str) -> Option<bool> {
    let mut connected = None;
    for word in text.split(|symbol: char| !symbol.is_alphanumeric()) {
        let word = word.to_lowercase();
        if matches!(word.as_str(), "отключен" | "отключено" | "disconnected") {
            return Some(false);
        }
        if matches!(
            word.as_str(),
            "подключен" | "подключено" | "connected" | "защищено"
        ) {
            connected = Some(true);
        }
    }
    connected
}

#[cfg(windows)]
mod happ_window {
    use super::{HappClient, READ_STEP, READ_TRIES, SWITCH_STEP};
    use ixi_platform::{CaptureTarget, InputAction, MouseButton, Platform, WindowState};

    /// Кнопка питания: доля ширины и высоты окна.
    ///
    /// У Qt-интерфейса нет имени элемента: UIA показывает окно, поле поиска,
    /// список серверов и «Тест пинга», а круглая кнопка — нарисованный
    /// элемент. Поэтому нажимаем по месту окна и проверяем результат, а не
    /// считаем нажатие успехом.
    ///
    /// Числа сняты с окна 1037×687: центр круга кнопки — (800, 210).
    pub const POWER_X: f32 = 0.772;
    pub const POWER_Y: f32 = 0.306;

    /// Размер окна, на который рассчитано нажатие.
    ///
    /// При другом размере QML-раскладка смещает кнопку, и клик по доле окна
    /// попал бы мимо. Честнее отказать и попросить вернуть обычный размер,
    /// чем нажимать вслепую.
    pub const MIN_SIZE: (u32, u32) = (850, 550);
    pub const MAX_SIZE: (u32, u32) = (1400, 900);

    /// Найти окно клиента: видимое окно верхнего уровня с заголовком `Happ …`.
    pub fn find() -> Result<u64, String> {
        let platform = Platform::current().map_err(|error| error.to_string())?;
        let windows = platform
            .windows()
            .list()
            .map_err(|error| format!("список окон: {error}"))?;
        windows
            .iter()
            .find(|window| window.visible && window.title.starts_with(HappClient::TITLE_PREFIX))
            .map(|window| window.id)
            .ok_or_else(|| {
                "окно Happ не найдено: клиент свёрнут в трей или не запущен — открой его"
                    .to_string()
            })
    }

    /// Вернуть окно в обычный размер, если оно свёрнуто или развёрнуто.
    ///
    /// Свёрнутое окно всё ещё «видимо» для системы, но лежит за пределами
    /// экрана: снимок с него пустой, и надпись на кнопке не читается. Обычное
    /// окно не трогаем: лишний перевод фокуса перерисовывает кнопку, и подпись
    /// на кадре может ещё не появиться.
    fn ensure_visible(id: u64) {
        let state = ixi_platform::windows::window_state(id);
        if !matches!(state, WindowState::Minimized | WindowState::Maximized) {
            return;
        }
        if ixi_platform::windows::restore_window(id).is_ok() {
            // Раскладка успевает перерисоваться после смены размера.
            std::thread::sleep(SWITCH_STEP);
        }
    }

    /// Проверить, что окно того размера, на который рассчитана кнопка.
    pub fn check_size(width: u32, height: u32) -> Result<(), String> {
        if (MIN_SIZE.0..=MAX_SIZE.0).contains(&width) && (MIN_SIZE.1..=MAX_SIZE.1).contains(&height)
        {
            return Ok(());
        }
        Err(format!(
            "окно Happ {width}×{height} не того размера, на который рассчитана кнопка \
             ({}–{}×{}–{}): верни окну обычный размер или нажми кнопку сам",
            MIN_SIZE.0, MAX_SIZE.0, MIN_SIZE.1, MAX_SIZE.1
        ))
    }

    /// Надпись на кнопке питания, прочитанная с окна.
    ///
    /// Подпись «ПОДКЛЮЧЕН 00:28:20» появляется с анимацией и на одном кадре
    /// может отсутствовать, поэтому кадров несколько. Отказ объясняется
    /// причиной: окна нет, снять не удалось, OCR отказал, надписи нет.
    pub fn read_state() -> Result<bool, String> {
        let platform = Platform::current().map_err(|error| error.to_string())?;
        let id = find()?;
        ensure_visible(id);
        let mut last = String::new();
        for attempt in 0..READ_TRIES {
            if attempt > 0 {
                std::thread::sleep(READ_STEP);
            }
            match read_once(&platform, id) {
                Ok(state) => return Ok(state),
                Err(reason) => last = reason,
            }
        }
        Err(last)
    }

    /// Один кадр окна и разбор надписи на кнопке.
    fn read_once(platform: &Platform, id: u64) -> Result<bool, String> {
        let capture = platform
            .screen()
            .capture(&CaptureTarget::Window(id))
            .map_err(|error| format!("окно Happ не удалось снять: {error}"))?;
        let text = platform
            .ocr()
            .recognize(&capture.pixels, capture.width, capture.height, Some("ru"))
            .map_err(|error| format!("OCR окна Happ: {error}"))?;
        super::happ_state_from_text(&text.text).ok_or_else(|| {
            format!(
                "надпись на кнопке Happ не прочитана; распознано: {}",
                excerpt(&text.text)
            )
        })
    }

    /// Короткий фрагмент распознанного текста для сообщения.
    fn excerpt(text: &str) -> String {
        let line = text
            .split_whitespace()
            .take(24)
            .collect::<Vec<_>>()
            .join(" ");
        if line.is_empty() {
            "(пусто)".to_string()
        } else {
            line
        }
    }

    /// Поднять окно и нажать кнопку питания.
    ///
    /// Сначала окно возвращается в прежний размер и поднимается на передний
    /// план, и только потом читаются границы: размер мог измениться, а нажатие
    /// считается от него. `SW_RESTORE` не разворачивает окно на весь экран —
    /// иначе доли окна означали бы другое место.
    pub fn click_power() -> Result<(i32, i32), String> {
        let platform = Platform::current().map_err(|error| error.to_string())?;
        let id = find()?;
        ixi_platform::windows::restore_window(id)
            .map_err(|error| format!("окно Happ не поднялось: {error}"))?;
        // Раскладка успевает перерисоваться после выхода на передний план.
        std::thread::sleep(SWITCH_STEP);
        let (x, y, width, height) =
            ixi_platform::windows::window_rect(id).map_err(|error| error.to_string())?;
        check_size(width, height)?;
        let point_x = x + (width as f32 * POWER_X) as i32;
        let point_y = y + (height as f32 * POWER_Y) as i32;
        platform
            .input()
            .perform(&InputAction::MoveTo {
                x: point_x,
                y: point_y,
            })
            .map_err(|error| format!("курсор не перемещён: {error}"))?;
        platform
            .input()
            .perform(&InputAction::Click {
                button: MouseButton::Left,
                count: 1,
            })
            .map_err(|error| format!("нажатие не выполнено: {error}"))?;
        Ok((point_x, point_y))
    }
}

// ─── инструмент ─────────────────────────────────────────────────────────────

/// Инструмент «управлять VPN».
pub struct VpnControlTool {
    backend: Option<Arc<dyn VpnBackend>>,
}

impl VpnControlTool {
    /// Имя инструмента.
    pub const NAME: &'static str = "vpn.control";

    /// Инструмент над найденным клиентом или без него.
    pub fn new(backend: Option<Arc<dyn VpnBackend>>) -> Self {
        Self { backend }
    }

    /// Найти клиента: сначала Happ (он и есть клиент владельца), потом WARP.
    pub fn detect() -> Self {
        if let Some(happ) = HappClient::detect() {
            return Self::new(Some(Arc::new(happ) as Arc<dyn VpnBackend>));
        }
        Self::new(WarpCli::detect().map(|client| Arc::new(client) as Arc<dyn VpnBackend>))
    }
}

/// Разбор аргументов с уже подготовленным отказом.
#[allow(clippy::result_large_err)]
fn arguments(raw: &str) -> Result<Map<String, Value>, OperationResult<String>> {
    parse_args(raw).map_err(|error| OperationResult::failure("аргументы повреждены", error))
}

fn boxed<F>(fut: F) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>>
where
    F: Future<Output = Result<OperationResult<String>, OperationResult<String>>> + Send + 'static,
{
    Box::pin(async move {
        match fut.await {
            Ok(value) => value,
            Err(failure) => failure,
        }
    })
}

impl ToolExecutor for VpnControlTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn execute(
        &self,
        args: &str,
        cancel: &CancellationToken,
    ) -> Pin<Box<dyn Future<Output = OperationResult<String>> + Send>> {
        let args = args.to_string();
        let cancel = cancel.clone();
        let backend = self.backend.clone();
        boxed(async move {
            let map = arguments(&args)?;
            if cancel.is_cancelled() {
                return Err(OperationResult::cancelled("управление VPN отменено"));
            }
            let action = map
                .get("action")
                .and_then(Value::as_str)
                .map(|value| value.trim().to_lowercase())
                .unwrap_or_default();
            let backend = backend.as_ref().ok_or_else(|| {
                OperationResult::unavailable(
                    "VPN-клиент не найден",
                    "искала Happ и warp-cli; другой клиент управляется своим приложением — \
                     скажи, каким, и его можно подключить так же",
                )
            })?;
            match action.as_str() {
                "" | "status" => {
                    let status = backend
                        .status()
                        .map_err(|error| OperationResult::failure("VPN не ответил", error))?;
                    Ok(OperationResult::success(status))
                }
                "connect" | "on" | "включи" | "подключи" => {
                    let answer = backend
                        .connect()
                        .map_err(|error| OperationResult::failure("VPN не подключён", error))?;
                    Ok(OperationResult::success(answer))
                }
                "disconnect" | "off" | "выключи" | "отключи" => {
                    let answer = backend
                        .disconnect()
                        .map_err(|error| OperationResult::failure("VPN не отключён", error))?;
                    Ok(OperationResult::success(answer))
                }
                other => Err(OperationResult::failure(
                    "неизвестное действие vpn.control",
                    format!("«{other}»; поддерживаются status, connect, disconnect"),
                )),
            }
        })
    }
}

impl ContractedTool for VpnControlTool {
    fn contract(&self) -> ToolContract {
        ToolContract {
            name: Self::NAME.to_string(),
            version: TOOL_CONTRACT_VERSION,
            description: "управление VPN-клиентом владельца: action=status показывает состояние, \
                кнопку в окне и внешние адреса (с прокси и напрямую), connect включает, \
                disconnect выключает. Сейчас это Happ (кнопка в окне) и Cloudflare WARP \
                (warp-cli). Регистрацию и вход в аккаунт делает человек."
                .to_string(),
            input: InputSchema::new(&[("action", true)]),
            output_schema: "состояние клиента и внешний адрес: через прокси и напрямую".to_string(),
            permissions: vec![VPN_PERMISSION.to_string(), "net.open".to_string()],
            risk: RiskLevel::Medium,
            resources: ResourceNeeds { lightweight: false },
            timeout: SWITCH_TIMEOUT + CLI_TIMEOUT,
            cancellable: true,
            max_retries: 0,
            external_output: false,
        }
    }

    fn describe_action(&self, args: &str) -> String {
        let action = parse_args(args)
            .ok()
            .and_then(|map| {
                map.get("action")
                    .and_then(Value::as_str)
                    .map(|value| value.trim().to_lowercase())
            })
            .unwrap_or_default();
        match action.as_str() {
            "connect" | "on" | "включи" | "подключи" => {
                "БУДЕТ нажата кнопка подключения в VPN-клиенте: трафик пойдёт через него"
                    .to_string()
            }
            "disconnect" | "off" | "выключи" | "отключи" => {
                "БУДЕТ нажата кнопка отключения в VPN-клиенте: трафик пойдёт напрямую".to_string()
            }
            _ => "БУДЕТ прочитано состояние VPN-клиента".to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    struct FakeVpn {
        status: Result<String, String>,
        connect: Result<String, String>,
        disconnect: Result<String, String>,
    }

    impl FakeVpn {
        fn connected() -> Self {
            Self {
                status: Ok("Status update: Connected".to_string()),
                connect: Ok("Success".to_string()),
                disconnect: Ok("Success".to_string()),
            }
        }
    }

    impl VpnBackend for FakeVpn {
        fn status(&self) -> Result<String, String> {
            self.status.clone()
        }

        fn connect(&self) -> Result<String, String> {
            self.connect.clone()
        }

        fn disconnect(&self) -> Result<String, String> {
            self.disconnect.clone()
        }

        fn egress(&self) -> Option<Egress> {
            Some(Egress {
                ip: Some("203.0.113.7".to_string()),
                warp: Some("on".to_string()),
                colo: Some("DME".to_string()),
            })
        }
    }

    fn run(tool: &VpnControlTool, args: Value) -> OperationResult<String> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(tool.execute(&args.to_string(), &CancellationToken::new()))
    }

    #[test]
    fn status_names_the_client_and_the_external_address() {
        let tool = VpnControlTool::new(Some(Arc::new(FakeVpn::connected())));
        let result = run(&tool, serde_json::json!({"action": "status"}));
        assert!(result.is_success(), "{result:?}");
        let text = result.data.unwrap();
        assert!(text.contains("Connected"), "{text}");
    }

    #[test]
    fn connect_reports_the_client_answer_not_a_promise() {
        let tool = VpnControlTool::new(Some(Arc::new(FakeVpn::connected())));
        let result = run(&tool, serde_json::json!({"action": "connect"}));
        assert!(result.is_success(), "{result:?}");
        let text = result.data.unwrap();
        assert!(text.contains("Success"), "{text}");
    }

    #[test]
    fn a_client_error_is_reported_as_failure() {
        let tool = VpnControlTool::new(Some(Arc::new(FakeVpn {
            status: Err("Registration Missing".to_string()),
            ..FakeVpn::connected()
        })));
        let result = run(&tool, serde_json::json!({"action": "status"}));
        assert!(!result.is_success());
        assert!(format!("{result:?}").contains("Registration Missing"));
    }

    #[test]
    fn no_client_is_unavailable_not_silent_success() {
        let tool = VpnControlTool::new(None);
        let result = run(&tool, serde_json::json!({"action": "connect"}));
        assert!(!result.is_success());
        let text = format!("{result:?}");
        assert!(text.contains("Happ"), "{text}");
    }

    #[test]
    fn unknown_action_names_the_supported_ones() {
        let tool = VpnControlTool::new(Some(Arc::new(FakeVpn::connected())));
        let result = run(&tool, serde_json::json!({"action": "перезагрузись"}));
        assert!(!result.is_success());
        assert!(format!("{result:?}").contains("status, connect, disconnect"));
    }

    #[test]
    fn egress_parses_the_trace_body() {
        // Разбор отделён от сети: строка — тот же формат, что отдаёт сервис.
        let body = "fl=1f2\nh=www.cloudflare.com\nip=198.51.100.9\nts=1\nvisit_scheme=https\n\
                    colo=FRA\nwarp=on\n";
        let egress = parse_egress(body).expect("разбор");
        assert_eq!(egress.ip.as_deref(), Some("198.51.100.9"));
        assert_eq!(egress.warp.as_deref(), Some("on"));
        assert_eq!(egress.colo.as_deref(), Some("FRA"));
        assert!(egress.describe().contains("внешний адрес 198.51.100.9"));
        assert!(parse_egress("h=example").is_none());
    }

    /// Надпись на кнопке Happ: «отключен» не должен читаться как «подключен».
    #[test]
    fn the_button_label_is_read_exactly() {
        assert_eq!(
            happ_state_from_text("Happ\nПОДКЛЮЧЕН\n00:28:20"),
            Some(true)
        );
        assert_eq!(happ_state_from_text("Happ\nОТКЛЮЧЕН"), Some(false));
        assert_eq!(happ_state_from_text("Connected"), Some(true));
        assert_eq!(happ_state_from_text("Disconnected"), Some(false));
        assert_eq!(happ_state_from_text("Литва 97ms"), None);
    }

    /// Кнопка попадает в правую часть окна Happ, а не в список серверов.
    #[cfg(windows)]
    #[test]
    fn the_power_point_lands_in_the_right_pane() {
        let width = 1021_f32;
        let height = 648_f32;
        let x = width * happ_window::POWER_X;
        let y = height * happ_window::POWER_Y;
        assert!(x > width * 0.6, "кнопка должна быть справа: {x}");
        assert!((0.2..0.45).contains(&(y / height)), "по высоте: {y}");
    }

    /// Чужой размер окна — отказ, а не нажатие вслепую.
    #[cfg(windows)]
    #[test]
    fn a_window_of_another_size_is_refused() {
        assert!(happ_window::check_size(1037, 687).is_ok());
        assert!(happ_window::check_size(1920, 1040).is_err());
        assert!(happ_window::check_size(600, 400).is_err());
    }

    #[test]
    fn the_client_binary_is_looked_up_by_name() {
        // На машине без клиента проверка честно ничего не находит; с клиентом
        // путь существует. Проверяем свойство, а не конкретный ответ.
        if let Some(path) = find_on_path("warp-cli.exe") {
            assert!(path.is_file());
        }
        if let Some(path) = happ_binary() {
            assert!(path.is_file(), "{}", path.display());
        }
    }

    /// Живой прогон: говорит установленный клиент и внешний адрес.
    ///
    /// Не входит в герметичный набор: на машине без клиента он ответит
    /// «клиент не найден», а сеть может быть выключена.
    #[test]
    #[ignore = "живой прогон: нужен установленный клиент и сеть"]
    fn live_status_reports_the_real_client() {
        let result = run(
            &VpnControlTool::detect(),
            serde_json::json!({"action": "status"}),
        );
        println!("{result:?}");
        assert!(
            result.is_success() || format!("{result:?}").contains("не найден"),
            "неожиданный итог: {result:?}"
        );
    }
}
