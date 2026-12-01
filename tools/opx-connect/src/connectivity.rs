use std::{
    net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

pub const TCP_TIMEOUT: Duration = Duration::from_secs(5);
pub const SSH_TIMEOUT: Duration = Duration::from_secs(10);
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(15);
pub const INFO_TIMEOUT: Duration = Duration::from_secs(10);
const DNS_TIMEOUT: Duration = Duration::from_secs(5);
static DNS_RESOLUTION_PENDING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerDetails {
    pub name: String,
    pub host: String,
    pub username: String,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionError {
    pub code: &'static str,
    pub message: &'static str,
    pub exit_code: u8,
}

impl From<ConnectionError> for crate::error::Error {
    fn from(error: ConnectionError) -> Self {
        error.into_error()
    }
}

impl ConnectionError {
    pub const fn new(code: &'static str, message: &'static str, exit_code: u8) -> Self {
        Self {
            code,
            message,
            exit_code,
        }
    }

    pub fn into_error(self) -> crate::error::Error {
        crate::error::Error(self.exit_code, self.code, self.message, None)
    }
}

pub fn validate(details: &ServerDetails) -> Result<(), ConnectionError> {
    let invalid = || {
        ConnectionError::new(
            "INVALID_SERVER_DETAILS",
            "Server details are invalid. Check the name, hostname, username and SSH port.",
            8,
        )
    };
    let name = details.name.trim();
    if name.is_empty() || name.chars().any(char::is_control) || name.len() > 128 {
        return Err(invalid());
    }
    if details.port == 0 {
        return Err(invalid());
    }
    let host = details.host.as_str();
    if host.is_empty() || host.len() > 253 || host.chars().any(char::is_control) {
        return Err(invalid());
    }
    if host.parse::<IpAddr>().is_err() {
        let numeric_ipv4 = host.split('.').count() == 4
            && host
                .split('.')
                .all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit()));
        let dns = host.strip_suffix('.').unwrap_or(host);
        if numeric_ipv4
            || dns.is_empty()
            || dns.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(invalid());
        }
    }
    let user = details.username.as_str();
    if user.is_empty()
        || user.len() > 64
        || !user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
        || user.starts_with('-')
    {
        return Err(invalid());
    }
    Ok(())
}

pub fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, ConnectionError> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    if DNS_RESOLUTION_PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return Err(ConnectionError::new(
            "HOST_RESOLUTION_FAILED",
            "A previous hostname lookup has not completed; retry after checking local DNS availability.",
            9,
        ));
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let owned = host.to_owned();
    if thread::Builder::new()
        .name("opx-dns-resolution".into())
        .spawn(move || {
            let result = (owned.as_str(), port)
                .to_socket_addrs()
                .map(|addrs| addrs.collect::<Vec<_>>());
            DNS_RESOLUTION_PENDING.store(false, Ordering::Release);
            let _ = tx.send(result);
        })
        .is_err()
    {
        DNS_RESOLUTION_PENDING.store(false, Ordering::Release);
        return Err(ConnectionError::new(
            "HOST_RESOLUTION_FAILED",
            "The hostname resolver could not be started.",
            9,
        ));
    }
    match rx.recv_timeout(DNS_TIMEOUT) {
        Ok(Ok(addrs)) if !addrs.is_empty() => Ok(addrs),
        Ok(_) => Err(ConnectionError::new(
            "HOST_RESOLUTION_FAILED",
            "The hostname could not be resolved. Verify the hostname and network DNS settings.",
            9,
        )),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(ConnectionError::new(
            "HOST_RESOLUTION_FAILED",
            "Hostname resolution timed out. Verify the hostname and network DNS settings.",
            9,
        )),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(ConnectionError::new(
            "HOST_RESOLUTION_FAILED",
            "The hostname could not be resolved. Verify the hostname and network DNS settings.",
            9,
        )),
    }
}

pub fn check_tcp(addresses: &[SocketAddr]) -> Result<(), ConnectionError> {
    let started = Instant::now();
    let mut last = None;
    for address in addresses {
        let Some(remaining) = TCP_TIMEOUT.checked_sub(started.elapsed()) else {
            return Err(ConnectionError::new(
                "CONNECTION_TIMEOUT",
                "The connection timed out. Check network connectivity, server availability and firewall settings.",
                10,
            ));
        };
        match TcpStream::connect_timeout(address, remaining) {
            Ok(stream) => {
                drop(stream);
                return Ok(());
            }
            Err(error) => last = Some(error.kind()),
        }
    }
    Err(classify_tcp_error(last))
}

fn classify_tcp_error(kind: Option<std::io::ErrorKind>) -> ConnectionError {
    use std::io::ErrorKind;
    match kind {
        Some(ErrorKind::ConnectionRefused) => ConnectionError::new(
            "CONNECTION_REFUSED",
            "The server refused the connection. Verify that SSH is listening on the configured port.",
            11,
        ),
        Some(ErrorKind::TimedOut) => ConnectionError::new(
            "CONNECTION_TIMEOUT",
            "The connection timed out. Check network connectivity, server availability and firewall settings.",
            10,
        ),
        Some(ErrorKind::NetworkUnreachable | ErrorKind::HostUnreachable) => ConnectionError::new(
            "NETWORK_UNREACHABLE",
            "The server network is unreachable. Check the network route and firewall settings.",
            12,
        ),
        _ => ConnectionError::new(
            "UNKNOWN_CONNECTION_ERROR",
            "Could not establish a TCP connection to the server.",
            13,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(host: &str, username: &str, port: u16) -> ServerDetails {
        ServerDetails {
            name: "My server".into(),
            host: host.into(),
            username: username.into(),
            port,
        }
    }

    #[test]
    fn accepts_ip_versions_and_dns_names() {
        for host in ["203.0.113.10", "2001:db8::1", "my-vps.example", "nas.local"] {
            assert!(validate(&details(host, "root", 22)).is_ok(), "{host}");
        }
    }

    #[test]
    fn rejects_options_injection_and_invalid_details() {
        for host in [
            "-oProxyCommand=bad",
            "host;id",
            "host name",
            "bad..name",
            "999.999.999.999",
        ] {
            assert!(validate(&details(host, "root", 22)).is_err(), "{host}");
        }
        for username in ["-oProxyCommand=bad", "user;id", "two words", ""] {
            assert!(
                validate(&details("host.local", username, 22)).is_err(),
                "{username}"
            );
        }
        assert!(validate(&details("host.local", "root", 0)).is_err());
        assert!(validate(&details("host.local", "root", 65535)).is_ok());
    }

    #[test]
    fn distinguishes_connection_refused() {
        let error = classify_tcp_error(Some(std::io::ErrorKind::ConnectionRefused));
        assert_eq!(error.code, "CONNECTION_REFUSED");
    }
}
