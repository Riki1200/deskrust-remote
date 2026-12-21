//! Deskflow client: connect to a server, replay its input on a
//! [`ClientScreen`], reconnect when the connection drops.

mod modifiers;
mod session;

pub use modifiers::ModifierMap;
pub use session::{
    KEEP_ALIVE_RATE, KEEP_ALIVES_UNTIL_DEATH, KeyboardSettings, MacModifiers, SessionConfig,
    SessionEnd, run_session,
};

use deskrust_ipc::{ConnectProblem, ConnectionState, CoreEvent, Transport};
use deskrust_net::{ClientSecurity, Connection, Dialer, NetError, connect, connect_over};
use deskrust_platform::{ClientScreen, ScreenEvent};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;

/// Where the core's status goes: the IPC server in `deskrust-remote-core`.
pub type Notifier = Arc<dyn Fn(CoreEvent) + Send + Sync>;

/// A notifier that drops everything.
#[must_use]
pub fn no_notifier() -> Notifier {
    Arc::new(|_| {})
}

/// Wheel direction and speed, applied before the screen sees a wheel event
/// (C++ `ISecondaryComputer::applyScrollModifier`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollSettings {
    pub invert_x: bool,
    pub invert_y: bool,
    pub x_scale: f64,
    pub y_scale: f64,
}

impl Default for ScrollSettings {
    fn default() -> Self {
        Self {
            invert_x: false,
            invert_y: false,
            x_scale: 1.0,
            y_scale: 1.0,
        }
    }
}

impl ScrollSettings {
    /// Scales are clamped to 0.1..=10, as in C++.
    #[must_use]
    pub fn apply(&self, dx: i32, dy: i32) -> (i32, i32) {
        let scale = |v: i32, factor: f64, invert: bool| {
            let f = factor.clamp(0.1, 10.0);
            let v = f64::from(v) * if invert { -f } else { f };
            // Truncation toward zero, like the C++ static_cast.
            v.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
        };
        (
            scale(dx, self.x_scale, self.invert_x),
            scale(dy, self.y_scale, self.invert_y),
        )
    }
}

/// The pause before the next attempt: half a second for the first ten,
/// then [`retry_delay`].
#[must_use]
pub fn retry_pause(dynamic: bool, attempts: u32) -> Duration {
    if attempts <= 10 {
        Duration::from_millis(500)
    } else {
        Duration::from_secs(u64::from(retry_delay(dynamic, attempts)))
    }
}

/// Seconds before the next connection attempt (C++ `ClientApp::retryTime`):
/// every second, or with dynamic retry, slower and slower after 5 minutes,
/// up to every 5 minutes.
#[must_use]
pub fn retry_delay(dynamic: bool, attempts: u32) -> u32 {
    match attempts {
        _ if !dynamic => 1,
        0..300 => 1,
        300..360 => 5,
        360..390 => 10,
        390..410 => 30,
        410..420 => 60,
        420..430 => 120,
        _ => 300,
    }
}

/// Everything [`run_client`] needs.
#[derive(Debug, Clone)]
pub struct ClientOptions {
    /// Server as typed in the GUI: `host`, `host:port`, `1.2.3.4`, `::1`,
    /// `[::1]:24800`.
    pub server: String,
    /// Port when [`server`](Self::server) has none.
    pub port: u16,
    pub security: ClientSecurity,
    pub session: SessionConfig,
    pub dynamic_retry: bool,
    pub connect_timeout: Duration,
    /// Another way to reach the server (Bluetooth), tried only when the
    /// network fails. The network stays the first choice: while on the
    /// fallback, the client moves back as soon as the server answers on
    /// the network again.
    pub fallback: Option<Arc<dyn Dialer>>,
    /// While on the fallback, how often to check whether the network
    /// reaches the server again ([`NETWORK_PROBE_EVERY`]).
    pub network_probe: Duration,
}

/// How often a client on the fallback checks whether the network reaches
/// the server again. Each check is one TCP connection the server drops
/// quietly.
pub const NETWORK_PROBE_EVERY: Duration = Duration::from_secs(2);

/// The network's head start over the fallback: on a LAN a connection is
/// made in milliseconds, so after this long without one the fallback is
/// tried at the same time.
pub const NETWORK_HEAD_START: Duration = Duration::from_secs(1);

/// Network first, then the fallback: the network gets a head start, then
/// both are tried at once and the first to connect wins (the network if
/// both do). A server that answers but is not trusted is not retried
/// another way: that needs the user.
async fn connect_any(
    host: &str,
    port: u16,
    options: &ClientOptions,
) -> Result<Connection, NetError> {
    let tcp = connect(
        (host, port),
        host,
        &options.security,
        options.connect_timeout,
    );
    let Some(dialer) = options.fallback.as_deref() else {
        return tcp.await;
    };
    tokio::pin!(tcp);
    let mut net_error = None;
    tokio::select! {
        biased;
        r = &mut tcp => match r {
            Err(e) if !matches!(e, NetError::UntrustedPeer { .. }) => net_error = Some(e),
            done => return done,
        },
        () = tokio::time::sleep(NETWORK_HEAD_START) => {}
    }
    log::info!(
        "network: {}; trying {} too",
        net_error
            .as_ref()
            .map_or_else(|| "no answer yet".to_owned(), ToString::to_string),
        dialer.describe()
    );
    let fallback = async {
        let attempt = async {
            let (io, peer) = dialer.dial().await?;
            connect_over(io, peer, host, &options.security, options.connect_timeout).await
        };
        match tokio::time::timeout(options.connect_timeout, attempt).await {
            Ok(r) => r,
            Err(_) => Err(NetError::Timeout),
        }
    };
    tokio::pin!(fallback);
    let fallback_failed = |e: &NetError| log::warn!("{}: {e}", dialer.describe());
    if let Some(net_error) = net_error {
        return match fallback.await {
            Ok(conn) => Ok(conn),
            Err(e @ NetError::UntrustedPeer { .. }) => Err(e),
            Err(e) => {
                fallback_failed(&e);
                Err(net_error)
            }
        };
    }
    tokio::select! {
        biased;
        r = &mut tcp => match r {
            Err(e) if !matches!(e, NetError::UntrustedPeer { .. }) => match fallback.await {
                Ok(conn) => Ok(conn),
                Err(f @ NetError::UntrustedPeer { .. }) => Err(f),
                Err(f) => {
                    fallback_failed(&f);
                    Err(e)
                }
            },
            done => done,
        },
        r = &mut fallback => match r {
            Ok(conn) => Ok(conn),
            Err(e @ NetError::UntrustedPeer { .. }) => Err(e),
            Err(e) => {
                fallback_failed(&e);
                tcp.await
            }
        },
    }
}

/// Completes once a plain TCP connection to the server succeeds again.
async fn network_back(host: &str, port: u16, every: Duration) {
    loop {
        tokio::time::sleep(every).await;
        let probe = tokio::net::TcpStream::connect((host, port));
        if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_secs(2), probe).await {
            return;
        }
    }
}

/// Split `server` into host and port, defaulting to `port`.
#[must_use]
pub fn parse_server(server: &str, port: u16) -> (String, u16) {
    let s = server.trim();
    if let Some(rest) = s.strip_prefix('[') {
        if let Some((host, tail)) = rest.split_once(']') {
            let port = tail
                .strip_prefix(':')
                .and_then(|p| p.parse().ok())
                .unwrap_or(port);
            return (host.to_owned(), port);
        }
    }
    // One colon: host:port. More: a bare IPv6 address.
    if s.matches(':').count() == 1 {
        if let Some((host, p)) = s.split_once(':') {
            if let Ok(p) = p.parse() {
                return (host.to_owned(), p);
            }
        }
    }
    (s.to_owned(), port)
}

/// Connect, run sessions and reconnect forever. Drop the future to stop.
pub async fn run_client<S: ClientScreen + ?Sized>(
    options: &ClientOptions,
    screen: &mut S,
    events: &mut UnboundedReceiver<ScreenEvent>,
    notify: &Notifier,
) {
    let (host, port) = parse_server(&options.server, options.port);
    let mut attempts: u32 = 0;
    loop {
        log::info!("connecting to '{host}' port {port}");
        notify(CoreEvent::ConnectionState(ConnectionState::Connecting));
        match connect_any(&host, port, options).await {
            Ok(conn) => {
                attempts = 0;
                let mut network_changed = false;
                if let Some(fp) = conn.peer_fingerprint() {
                    notify(CoreEvent::PeerFingerprint(fp.to_hex(false)));
                }
                if let Some(v) = conn.tls_version() {
                    notify(CoreEvent::SecureSocket(v.to_owned()));
                }
                let fallback = conn.peer().is_bluetooth();
                if fallback {
                    log::info!("connected over Bluetooth: {}", conn.peer());
                }
                notify(CoreEvent::Transport(if fallback {
                    Transport::Bluetooth
                } else {
                    Transport::Network
                }));
                // Drop screen events from before this session.
                while events.try_recv().is_ok() {}
                let session = run_session(conn, screen, events, &options.session, notify);
                let end = tokio::select! {
                    end = session => end,
                    () = network_back(&host, port, options.network_probe), if fallback => {
                        log::info!("the network reaches the server again");
                        SessionEnd::NetworkChanged
                    }
                };
                match end {
                    SessionEnd::Closed => log::info!("disconnected from server"),
                    SessionEnd::Failed(why) => log::warn!("disconnected from server: {why}"),
                    SessionEnd::NetworkChanged => {
                        log::info!("reconnecting on the new network");
                        network_changed = true;
                    }
                    SessionEnd::Refused { reason, message } => {
                        log::warn!("connection refused: {message}");
                        notify(CoreEvent::ConnectionRefused(reason));
                    }
                }
                notify(CoreEvent::ConnectionState(ConnectionState::Disconnected));
                if network_changed {
                    continue;
                }
            }
            Err(NetError::UntrustedPeer { fingerprint }) => {
                log::warn!(
                    "server fingerprint is not trusted: {}",
                    fingerprint.to_hex(true)
                );
                // The GUI asks the user and adds it; the next attempt passes.
                notify(CoreEvent::PeerFingerprint(fingerprint.to_hex(false)));
                notify(CoreEvent::ConnectionState(ConnectionState::Disconnected));
            }
            Err(e) => {
                log::warn!("failed to connect to server: {e}");
                notify(CoreEvent::ConnectFailed(connect_problem(&e)));
                notify(CoreEvent::ConnectionState(ConnectionState::Disconnected));
            }
        }
        attempts = attempts.saturating_add(1);
        let delay = retry_pause(options.dynamic_retry, attempts);
        log::debug!("retry in {} ms", delay.as_millis());
        notify(CoreEvent::RetryIn(
            u32::try_from(delay.as_secs() + u64::from(delay.subsec_nanos() > 0)).unwrap_or(1),
        ));
        // A network that comes or changes is worth trying at once.
        let changed = async {
            match host.parse::<std::net::IpAddr>() {
                Ok(ip) => deskrust_net::netwatch::route_changed(ip).await,
                Err(_) => std::future::pending().await,
            }
        };
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = changed => log::info!("the network changed; trying again now"),
        }
    }
}

/// `EHOSTDOWN`, which `std` does not map to an error kind. macOS returns it
/// when the server is gone from the network and when the app may not use
/// the local network.
const EHOSTDOWN: i32 = if cfg!(windows) {
    10064 // WSAEHOSTDOWN
} else if cfg!(any(target_os = "linux", target_os = "android")) {
    112
} else {
    64 // macOS and the BSDs
};

/// Windows' "no such host" and "name server not reachable".
const WSAHOST_NOT_FOUND: i32 = 11001;
const WSATRY_AGAIN: i32 = 11002;

/// What went wrong, in terms of what the user can check.
#[must_use]
pub fn connect_problem(e: &NetError) -> ConnectProblem {
    match e {
        NetError::Timeout => ConnectProblem::TimedOut,
        NetError::Tls(_) | NetError::NoPeerCertificate => ConnectProblem::Tls,
        NetError::Io(io) => io_problem(io),
        _ => ConnectProblem::Other,
    }
}

fn io_problem(e: &std::io::Error) -> ConnectProblem {
    use std::io::ErrorKind as K;
    let raw = e.raw_os_error();
    match e.kind() {
        K::ConnectionRefused => ConnectProblem::Refused,
        K::HostUnreachable | K::NetworkUnreachable | K::AddrNotAvailable => {
            ConnectProblem::Unreachable
        }
        K::TimedOut => ConnectProblem::TimedOut,
        // The TLS handshake read nothing: the other side is not a TLS
        // server (or closed at once).
        K::UnexpectedEof | K::ConnectionReset => ConnectProblem::Tls,
        _ if raw == Some(EHOSTDOWN) => ConnectProblem::Unreachable,
        _ if matches!(raw, Some(WSAHOST_NOT_FOUND | WSATRY_AGAIN))
            || e.to_string().contains("failed to lookup address") =>
        {
            ConnectProblem::NameNotFound
        }
        _ => ConnectProblem::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_problems() {
        use std::io::{Error, ErrorKind};
        let io = |e: Error| connect_problem(&NetError::Io(e));
        assert_eq!(
            io(ErrorKind::ConnectionRefused.into()),
            ConnectProblem::Refused
        );
        assert_eq!(
            io(ErrorKind::HostUnreachable.into()),
            ConnectProblem::Unreachable
        );
        assert_eq!(
            io(Error::from_raw_os_error(EHOSTDOWN)),
            ConnectProblem::Unreachable
        );
        assert_eq!(io(ErrorKind::UnexpectedEof.into()), ConnectProblem::Tls);
        assert_eq!(
            io(Error::other(
                "failed to lookup address information: Name or service not known"
            )),
            ConnectProblem::NameNotFound
        );
        assert_eq!(
            connect_problem(&NetError::Timeout),
            ConnectProblem::TimedOut
        );
        assert_eq!(
            io(ErrorKind::PermissionDenied.into()),
            ConnectProblem::Other
        );
    }

    #[tokio::test]
    async fn a_closed_port_is_refused() {
        // Bind and drop: nothing listens on that port any more.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let e = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap_err();
        assert_eq!(connect_problem(&NetError::Io(e)), ConnectProblem::Refused);
    }

    #[tokio::test]
    async fn an_unknown_name_is_not_found() {
        let e = tokio::net::TcpStream::connect(("no-such-host.invalid", 24800))
            .await
            .unwrap_err();
        assert_eq!(
            connect_problem(&NetError::Io(e)),
            ConnectProblem::NameNotFound
        );
    }

    #[test]
    fn scroll_like_cpp() {
        let s = ScrollSettings {
            invert_y: true,
            y_scale: 1.5,
            ..ScrollSettings::default()
        };
        assert_eq!(s.apply(120, 120), (120, -180));
        let s = ScrollSettings {
            x_scale: 100.0,
            y_scale: 0.0,
            ..ScrollSettings::default()
        };
        assert_eq!(s.apply(1, 120), (10, 12)); // clamped to 10 and 0.1
    }

    #[test]
    fn retry_schedule() {
        assert_eq!(retry_delay(false, 10_000), 1);
        assert_eq!(retry_delay(true, 299), 1);
        assert_eq!(retry_delay(true, 300), 5);
        assert_eq!(retry_delay(true, 415), 60);
        assert_eq!(retry_delay(true, 431), 300);
    }

    #[test]
    fn server_addresses() {
        assert_eq!(parse_server("desk", 24800), ("desk".into(), 24800));
        assert_eq!(parse_server(" desk:24801 ", 24800), ("desk".into(), 24801));
        assert_eq!(parse_server("::1", 24800), ("::1".into(), 24800));
        assert_eq!(parse_server("[fe80::1]:9", 24800), ("fe80::1".into(), 9));
        assert_eq!(parse_server("[fe80::1]", 24800), ("fe80::1".into(), 24800));
    }
}
