//! Сетевые проверки на реальных сокетах.
//!
//! Проверка доступности выполняется обычным TCP-соединением с обязательной
//! верхней границей времени. Итог — не «истина/ложь», а [`ProbeOutcome`]:
//! «узел отказал» и «узел не ответил» — разные состояния, и вызывающий должен
//! иметь возможность их различить.

use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use crate::error::{PlatformError, Result};
use crate::traits::{NetworkService, ProbeOutcome};

/// Сетевые проверки средствами стандартной библиотеки.
#[derive(Clone, Copy, Debug, Default)]
pub struct TcpNetworkService;

impl NetworkService for TcpNetworkService {
    fn probe(&self, host: &str, port: u16, timeout: Duration) -> Result<ProbeOutcome> {
        if host.trim().is_empty() {
            return Err(PlatformError::invalid("пустое имя узла"));
        }
        if port == 0 {
            return Err(PlatformError::invalid("порт 0 недопустим"));
        }
        if timeout.is_zero() {
            return Err(PlatformError::invalid("нулевая верхняя граница времени"));
        }
        let addresses: Vec<SocketAddr> = match (host, port).to_socket_addrs() {
            Ok(addresses) => addresses.collect(),
            Err(_) => return Ok(ProbeOutcome::Unresolved),
        };
        if addresses.is_empty() {
            return Ok(ProbeOutcome::Unresolved);
        }

        let deadline = Instant::now() + timeout;
        let mut outcome = ProbeOutcome::TimedOut;
        for address in addresses {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                outcome = ProbeOutcome::TimedOut;
                break;
            }
            match TcpStream::connect_timeout(&address, remaining) {
                Ok(_) => return Ok(ProbeOutcome::Connected),
                Err(error) => outcome = classify_connect_error(&error),
            }
        }
        Ok(outcome)
    }

    fn local_hostname(&self) -> Result<String> {
        if let Some(name) = sysinfo::System::host_name() {
            if !name.trim().is_empty() {
                return Ok(name);
            }
        }
        for variable in ["COMPUTERNAME", "HOSTNAME"] {
            if let Ok(value) = std::env::var(variable) {
                if !value.trim().is_empty() {
                    return Ok(value);
                }
            }
        }
        Err(PlatformError::unavailable(
            "имя узла",
            "система не сообщила имя и переменные окружения пусты",
        ))
    }
}

/// Как системный отказ соединения превращается в исход проверки.
///
/// «Узел отказал» (`ConnectionRefused`) и «узел молчит» (`TimedOut`) — разные
/// состояния. Прочие коды (например, «сеть недостижима») относятся к молчанию:
/// для вызывающего важно лишь то, что узел не ответил.
pub fn classify_connect_error(error: &std::io::Error) -> ProbeOutcome {
    match error.kind() {
        std::io::ErrorKind::ConnectionRefused => ProbeOutcome::Refused,
        _ => ProbeOutcome::TimedOut,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const SHORT: Duration = Duration::from_millis(700);

    #[test]
    fn reachable_port_is_reported_as_connected() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("слушатель");
        let port = listener.local_addr().expect("адрес").port();
        let service = TcpNetworkService;
        let outcome = service.probe("127.0.0.1", port, SHORT).expect("проверка");
        assert_eq!(outcome, ProbeOutcome::Connected);
    }

    #[test]
    fn closed_port_is_never_reported_as_connected() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("слушатель");
        let port = listener.local_addr().expect("адрес").port();
        drop(listener);
        let service = TcpNetworkService;
        let outcome = service.probe("127.0.0.1", port, SHORT).expect("проверка");
        // Отказ и молчание — оба «недоступен». Что именно сообщит система,
        // зависит от неё (на некоторых хостах закрытый порт отбрасывается
        // межсетевым экраном, и приходит молчание), поэтому фиксируем оба
        // допустимых исхода и печатаем фактический.
        eprintln!("закрытый порт 127.0.0.1:{port} → {outcome:?}");
        assert!(
            matches!(outcome, ProbeOutcome::Refused | ProbeOutcome::TimedOut),
            "{outcome:?}"
        );
    }

    #[test]
    fn refusal_and_silence_are_distinguished_by_the_classifier() {
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        assert_eq!(classify_connect_error(&refused), ProbeOutcome::Refused);
        let timed = std::io::Error::from(std::io::ErrorKind::TimedOut);
        assert_eq!(classify_connect_error(&timed), ProbeOutcome::TimedOut);
        let other = std::io::Error::from(std::io::ErrorKind::Other);
        assert_eq!(classify_connect_error(&other), ProbeOutcome::TimedOut);
    }

    #[test]
    fn unresolvable_host_is_reported_without_error() {
        let service = TcpNetworkService;
        let outcome = service
            .probe("узел который не существует", 443, SHORT)
            .expect("проверка");
        assert_eq!(outcome, ProbeOutcome::Unresolved);
    }

    #[test]
    fn invalid_arguments_are_rejected() {
        let service = TcpNetworkService;
        assert!(matches!(
            service.probe("", 80, SHORT),
            Err(PlatformError::InvalidArgument(_))
        ));
        assert!(matches!(
            service.probe("127.0.0.1", 0, SHORT),
            Err(PlatformError::InvalidArgument(_))
        ));
        assert!(matches!(
            service.probe("127.0.0.1", 80, Duration::ZERO),
            Err(PlatformError::InvalidArgument(_))
        ));
    }

    /// Зависит от глобальной маршрутизации хоста: TEST-NET-2 (198.51.100.0/24)
    /// по замыслу не маршрутизируется, но при прозрачном прокси/VPN адрес
    /// может отвечать, и тогда `probe` возвращает Connected. На этой машине
    /// так и есть, поэтому тест недетерминирован на разных сетях. Помечен
    /// ручным, а не выдаётся за зелёный.
    ///
    /// Ручной запуск:
    /// `cargo test -p alice-platform --lib network::tests::unreachable_address_is_not_reported_as_connected -- --ignored --nocapture`
    #[test]
    #[ignore = "зависит от маршрутизации хоста: на сетях с прозрачным прокси даёт Connected"]
    fn unreachable_address_is_not_reported_as_connected() {
        // 198.51.100.0/24 (TEST-NET-2) не маршрутизируется в обычных сетях.
        let service = TcpNetworkService;
        let outcome = service
            .probe("198.51.100.1", 65000, Duration::from_millis(900))
            .expect("проверка");
        assert_ne!(outcome, ProbeOutcome::Connected);
    }

    #[test]
    fn hostname_is_available() {
        let service = TcpNetworkService;
        let name = service.local_hostname().expect("имя узла");
        assert!(!name.trim().is_empty());
    }
}
