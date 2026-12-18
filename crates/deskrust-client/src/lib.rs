//! Deskflow client: connect to a server, replay its input on a
//! [`ClientScreen`], reconnect when the connection drops.

mod modifiers;
mod session;

pub use modifiers::ModifierMap;
pub use session::{
    KEEP_ALIVE_RATE, KEEP_ALIVES_UNTIL_DEATH, SessionConfig, SessionEnd, run_session,
};

use deskrust_ipc::{ConnectionState, CoreEvent};
use deskrust_net::{ClientSecurity, NetError, connect};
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
        match connect(
            (host.as_str(), port),
            &host,
            &options.security,
            options.connect_timeout,
        )
        .await
        {
            Ok(conn) => {
                attempts = 0;
                if let Some(fp) = conn.peer_fingerprint() {
                    notify(CoreEvent::PeerFingerprint(fp.to_hex(false)));
                }
                if let Some(v) = conn.tls_version() {
                    notify(CoreEvent::SecureSocket(v.to_owned()));
                }
                // Drop screen events from before this session.
                while events.try_recv().is_ok() {}
                match run_session(conn, screen, events, &options.session, notify).await {
                    SessionEnd::Closed => log::info!("disconnected from server"),
                    SessionEnd::Failed(why) => log::warn!("disconnected from server: {why}"),
                    SessionEnd::Refused { reason, message } => {
                        log::warn!("connection refused: {message}");
                        notify(CoreEvent::ConnectionRefused(reason));
                    }
                }
                notify(CoreEvent::ConnectionState(ConnectionState::Disconnected));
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
                notify(CoreEvent::ConnectionState(ConnectionState::Disconnected));
            }
        }
        attempts = attempts.saturating_add(1);
        let delay = retry_delay(options.dynamic_retry, attempts);
        log::debug!("retry in {delay} seconds");
        notify(CoreEvent::RetryIn(delay));
        tokio::time::sleep(Duration::from_secs(u64::from(delay))).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
