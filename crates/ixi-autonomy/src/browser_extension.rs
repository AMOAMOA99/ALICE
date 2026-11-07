//! Локальный мост между `InternetTool` и расширением IXI для Chrome.
//!
//! Слушаем только loopback. Расширение опрашивает очередь команд и возвращает
//! результат; веб-страницам endpoint недоступен из-за проверки Origin и токена.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

const ADDRESS: &str = "127.0.0.1:43444";
const TOKEN: &str = "1c7f4cd82e37b04a6e85acba4624890b";
const EXTENSION_ID: &str = "kkgccdhagghpjdlfkeplicjmgpapogfb";
const NEXT_WAIT: Duration = Duration::from_secs(8);
const ACTION_WAIT: Duration = Duration::from_secs(38);
const MAX_HTTP_BYTES: usize = 1_048_576;

/// Когда расширение последний раз спросило очередь команд (мс с эпохи).
static LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);

/// Сколько молчания расширения считаем «ещё онлайн».
///
/// Расшишение держит длинный опрос `/next` до 8 секунд, поэтому между
/// опросами проходит до 8 с. Страховка — будильник в service worker: он
/// поднимает воркер раз в 30 с, поэтому после выгрузки воркера зазор может
/// дойти до минуты. Окно в 90 с переживает и его.
const EXTENSION_ONLINE_WINDOW_MS: u64 = 90_000;

/// Сколько ждём первого опроса расширения, если мост поднялся только что.
const FIRST_POLL_WAIT: Duration = Duration::from_millis(3_000);

struct QueuedCommand {
    id: String,
    command: Value,
    reply: SyncSender<Result<String, String>>,
}

/// Команды, отданные расширению, но ещё не отвеченные: id → канал ответа и
/// момент выдачи (для чистки зависших записей).
type PendingCommands = HashMap<String, (SyncSender<Result<String, String>>, Instant)>;

struct BrowserExtensionBridge {
    commands: mpsc::Sender<QueuedCommand>,
    next_id: AtomicU64,
}

static BRIDGE: OnceLock<Result<BrowserExtensionBridge, String>> = OnceLock::new();

/// Поднять мост заранее, до первого действия.
///
/// Расширение подключается к мосту само (опрос раз в 1,5 с при неудаче), и
/// без раннего старта первый запрос ждал бы подключения. Возвращает `false`,
/// если порт занят — тогда работает запасной путь через браузер IXI.
pub fn start_bridge() -> bool {
    BRIDGE
        .get_or_init(BrowserExtensionBridge::start)
        .as_ref()
        .is_ok()
}

/// Работает ли расширение прямо сейчас.
///
/// Мост поднимается, если его ещё нет, и ждёт первого опроса расширения:
/// расширение после неудачного соединения повторяет запрос через 1,5 с, так
/// что трёх секунд хватает. Дальше «онлайн» определяется по последнему
/// опросу: пока расширение молчит дольше окна, браузером считается
/// отдельный браузер IXI.
pub fn extension_online() -> bool {
    if BRIDGE
        .get_or_init(BrowserExtensionBridge::start)
        .as_ref()
        .is_err()
    {
        return false;
    }
    let started = now_ms();
    loop {
        let last = LAST_POLL_MS.load(Ordering::Relaxed);
        if last > started {
            return true;
        }
        if now_ms().saturating_sub(started) >= FIRST_POLL_WAIT.as_millis() as u64 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    let last = LAST_POLL_MS.load(Ordering::Relaxed);
    last > 0 && now_ms().saturating_sub(last) < EXTENSION_ONLINE_WINDOW_MS
}

/// Текущее время в миллисекундах с эпохи.
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as u64)
        .unwrap_or(0)
}

/// Отправить действие в установленное Chrome-расширение и дождаться результата.
pub fn execute(command: Value) -> Result<String, String> {
    let bridge = BRIDGE
        .get_or_init(BrowserExtensionBridge::start)
        .as_ref()
        .map_err(Clone::clone)?;
    let id = bridge.next_id.fetch_add(1, Ordering::Relaxed).to_string();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    bridge
        .commands
        .send(QueuedCommand {
            id,
            command,
            reply: reply_tx,
        })
        .map_err(|_| "локальный мост Chrome остановлен".to_string())?;
    reply_rx
        .recv_timeout(ACTION_WAIT)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => {
                "расширение IXI в Chrome не ответило за 38 секунд; проверь, что оно включено"
                    .to_string()
            }
            mpsc::RecvTimeoutError::Disconnected => {
                "расширение IXI в Chrome отключилось".to_string()
            }
        })?
}

impl BrowserExtensionBridge {
    fn start() -> Result<Self, String> {
        let listener = TcpListener::bind(ADDRESS).map_err(|error| {
            format!("не удалось запустить локальный мост Chrome на {ADDRESS}: {error}")
        })?;
        let (commands, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("ixi-chrome-extension-bridge".to_string())
            .spawn(move || serve(listener, receiver))
            .map_err(|error| format!("не удалось запустить поток моста Chrome: {error}"))?;
        Ok(Self {
            commands,
            next_id: AtomicU64::new(1),
        })
    }
}

fn serve(listener: TcpListener, commands: Receiver<QueuedCommand>) {
    let mut pending: HashMap<String, (SyncSender<Result<String, String>>, Instant)> =
        HashMap::new();
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        pending.retain(|_, (_, created)| created.elapsed() < ACTION_WAIT + Duration::from_secs(10));
        let _ = handle_request(&mut stream, &commands, &mut pending);
    }
}

fn handle_request(
    stream: &mut TcpStream,
    commands: &Receiver<QueuedCommand>,
    pending: &mut PendingCommands,
) -> Result<(), String> {
    let request = read_request(stream)?;
    let origin = request
        .headers
        .get("origin")
        .map(String::as_str)
        .unwrap_or("");
    if !origin_allowed(origin) {
        return write_response(
            stream,
            403,
            origin,
            &json!({"error": "extension origin required"}),
        );
    }
    if !has_valid_token(&request.path) {
        return write_response(
            stream,
            403,
            origin,
            &json!({"error": "invalid bridge token"}),
        );
    }
    if request.method == "OPTIONS" {
        return write_preflight(stream, origin);
    }

    match (
        request.method.as_str(),
        request.path.split('?').next().unwrap_or_default(),
    ) {
        ("GET", "/status") => {
            let last = LAST_POLL_MS.load(Ordering::Relaxed);
            let online = last > 0 && now_ms().saturating_sub(last) < EXTENSION_ONLINE_WINDOW_MS;
            write_response(
                stream,
                200,
                origin,
                &json!({"extension": online, "last_poll_ms": last}),
            )
        }
        ("GET", "/next") => {
            // Опрос пришёл от расширения: оно живо и ждёт команду.
            LAST_POLL_MS.store(now_ms(), Ordering::Relaxed);
            match commands.recv_timeout(NEXT_WAIT) {
                Ok(command) => {
                    let payload = json!({"id": command.id, "command": command.command});
                    pending.insert(command.id, (command.reply, Instant::now()));
                    write_response(stream, 200, origin, &payload)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    write_response(stream, 200, origin, &json!({"empty": true}))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    write_response(stream, 503, origin, &json!({"error": "bridge stopped"}))
                }
            }
        }
        ("POST", "/result") => {
            let body: Value = serde_json::from_slice(&request.body)
                .map_err(|error| format!("invalid extension response JSON: {error}"))?;
            let Some(id) = body.get("id").and_then(Value::as_str) else {
                return write_response(stream, 400, origin, &json!({"error": "missing id"}));
            };
            let Some((reply, _)) = pending.remove(id) else {
                return write_response(
                    stream,
                    404,
                    origin,
                    &json!({"error": "unknown request id"}),
                );
            };
            let outcome = if body.get("ok").and_then(Value::as_bool) == Some(true) {
                Ok(body
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string())
            } else {
                Err(body
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Chrome extension action failed")
                    .to_string())
            };
            let _ = reply.send(outcome);
            write_response(stream, 200, origin, &json!({"ok": true}))
        }
        _ => write_response(stream, 404, origin, &json!({"error": "not found"})),
    }
}

fn trusted_origin(origin: &str) -> bool {
    origin.strip_prefix("chrome-extension://") == Some(EXTENSION_ID)
}

fn has_valid_token(path: &str) -> bool {
    path.split_once('?')
        .map(|(_, query)| {
            query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .any(|(key, value)| key == "token" && value == TOKEN)
        })
        .unwrap_or(false)
}

struct HttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, String> {
    let mut bytes = Vec::new();
    let header_end = loop {
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
        if bytes.len() >= MAX_HTTP_BYTES {
            return Err("request headers exceed limit".to_string());
        }
        let mut chunk = [0u8; 4096];
        let count = stream.read(&mut chunk).map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("connection ended before request headers".to_string());
        }
        bytes.extend_from_slice(&chunk[..count]);
    };
    let header_text = String::from_utf8_lossy(&bytes[..header_end - 4]);
    let mut lines = header_text.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let path = request_line.next().unwrap_or_default().to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let body_len = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    if body_len > MAX_HTTP_BYTES {
        return Err("request body exceeds limit".to_string());
    }
    while bytes.len() < header_end + body_len {
        let mut chunk = [0u8; 4096];
        let count = stream.read(&mut chunk).map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("connection ended before request body".to_string());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    Ok(HttpRequest {
        method,
        path,
        headers,
        body: bytes[header_end..header_end + body_len].to_vec(),
    })
}

/// Гейт Origin: запрос service worker приходит без Origin — пропускаем,
/// подлинность проверяет токен; непустой Origin сверяется по whitelist.
fn origin_allowed(origin: &str) -> bool {
    origin.is_empty() || trusted_origin(origin)
}

fn write_preflight(stream: &mut TcpStream, origin: &str) -> Result<(), String> {
    let response = format!(
        "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Private-Network: true\r\nVary: Origin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|error| error.to_string())
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    origin: &str,
    payload: &Value,
) -> Result<(), String> {
    let body = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
    let label = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Service Unavailable",
    };
    // Заголовки CORS нужны только ответам с известным Origin; запросы service
    // worker без Origin их не читают, а пустой ACAO только путает.
    let cors = if origin.is_empty() {
        String::new()
    } else {
        format!("Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Private-Network: true\r\nVary: Origin\r\n")
    };
    let response = format!(
        "HTTP/1.1 {status} {label}\r\nContent-Type: application/json; charset=utf-8\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .and_then(|()| stream.write_all(&body))
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_binds_only_loopback_and_uses_a_local_extension_origin() {
        assert!(ADDRESS.starts_with("127.0.0.1:"));
        assert!(trusted_origin(&format!(
            "chrome-extension://{EXTENSION_ID}"
        )));
        assert!(!trusted_origin("chrome-extension://abcdefghijklmnop"));
        assert!(!trusted_origin("https://example.com"));
        // Service worker шлёт запросы без Origin: гейт пропускает только
        // пустой, всё остальное — по trusted_origin.
        assert!(origin_allowed(""));
        assert!(origin_allowed(&format!(
            "chrome-extension://{EXTENSION_ID}"
        )));
        assert!(!origin_allowed("chrome-extension://abcdefghijklmnop"));
        assert!(has_valid_token(&format!("/next?token={TOKEN}")));
        assert!(has_valid_token(&format!("/result?x=1&token={TOKEN}")));
        assert!(!has_valid_token("/next?token=wrong"));
    }
}
