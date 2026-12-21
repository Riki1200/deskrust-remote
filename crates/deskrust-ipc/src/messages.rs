//! Typed forms of the messages the C++ core, daemon and GUI exchange.
//! Names and argument formats are the ones in `CoreIpc.cpp`,
//! `DaemonIpcServer.cpp` and `CoreProcess::onCoreIpcMessageReceived`.

use crate::line::Line;

/// `deskflow::core::ConnectionState`; sent by its Qt enum key name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Listening,
}

impl ConnectionState {
    /// The Qt enum key.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Disconnected => "Disconnected",
            Self::Connecting => "Connecting",
            Self::Connected => "Connected",
            Self::Listening => "Listening",
        }
    }

    /// From the Qt enum key (`QMetaEnum::keyToValue` is case-sensitive).
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        [
            Self::Disconnected,
            Self::Connecting,
            Self::Connected,
            Self::Listening,
        ]
        .into_iter()
        .find(|s| s.key() == key)
    }
}

/// `deskflow::core::ConnectionRefusal`: why a server turned a client away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectionRefusal {
    IncompatibleVersion,
    AlreadyConnected,
    UnknownClient,
    ProtocolError,
}

impl ConnectionRefusal {
    /// The Qt enum key.
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::IncompatibleVersion => "IncompatibleVersion",
            Self::AlreadyConnected => "AlreadyConnected",
            Self::UnknownClient => "UnknownClient",
            Self::ProtocolError => "ProtocolError",
        }
    }

    /// From the Qt enum key.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        [
            Self::IncompatibleVersion,
            Self::AlreadyConnected,
            Self::UnknownClient,
            Self::ProtocolError,
        ]
        .into_iter()
        .find(|s| s.key() == key)
    }
}

/// What a connection runs over. Rust core only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Transport {
    /// Wi-Fi or cable (TCP). The default and the first choice.
    Network,
    /// Bluetooth, when the network does not reach the other computer.
    Bluetooth,
}

impl Transport {
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Bluetooth => "bluetooth",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "network" => Some(Self::Network),
            "bluetooth" => Some(Self::Bluetooth),
            _ => None,
        }
    }
}

/// Why connecting to the server failed, so the GUI can say what to check.
/// Rust core only: the Qt GUI shows these lines as unknown and moves on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConnectProblem {
    /// The server computer answered, but nothing listens on the port.
    Refused,
    /// No route to the server, or it is down (also what macOS reports
    /// when the app may not use the local network).
    Unreachable,
    /// No answer in time.
    TimedOut,
    /// The server's name could not be resolved.
    NameNotFound,
    /// The connection was made but the TLS handshake failed.
    Tls,
    Other,
}

impl ConnectProblem {
    const ALL: [Self; 6] = [
        Self::Refused,
        Self::Unreachable,
        Self::TimedOut,
        Self::NameNotFound,
        Self::Tls,
        Self::Other,
    ];

    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Refused => "refused",
            Self::Unreachable => "unreachable",
            Self::TimedOut => "timedOut",
            Self::NameNotFound => "nameNotFound",
            Self::Tls => "tls",
            Self::Other => "other",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }
}

/// What the core tells the GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreEvent {
    ConnectionState(ConnectionState),
    /// Client side: the server refused this computer.
    ConnectionRefused(ConnectionRefusal),
    /// Client side: next connection attempt in this many seconds.
    RetryIn(u32),
    /// Client side: why the last attempt failed (Rust core only).
    ConnectFailed(ConnectProblem),
    /// The desktop is asking the user to allow sharing (a Wayland portal
    /// dialog); nothing happens until they answer (Rust core only).
    WaitingForPermission,
    /// Client side: what the connection to the server runs over, sent once
    /// it is up (Rust core only).
    Transport(Transport),
    /// Client side: keyboard layouts the server has and this computer lacks.
    MissingKeyboardLayouts(String),
    /// SHA-256 of the peer certificate, upper-case hex without separators,
    /// sent on every TLS connection (the GUI decides whether to ask).
    PeerFingerprint(String),
    /// The TLS version in use, e.g. `TLSv1.3`.
    SecureSocket(String),
    /// Server side: a computer that is not in the layout tried to connect.
    UnrecognisedClient(String),
    /// Server side: names of the connected computers.
    ConnectedClients(Vec<String>),
    /// Names of the computers seeing and controlling this screen now; empty
    /// when nobody is (Rust core only).
    RemoteViewers(Vec<String>),
    /// The activity page's picture, about twice a second (Rust core only).
    Stats(Box<crate::Stats>),
    /// The core is shutting down.
    Bye,
    /// A message this version does not know.
    Other(Line),
}

impl CoreEvent {
    /// The line on the wire.
    #[must_use]
    pub fn to_line(&self) -> Line {
        match self {
            Self::ConnectionState(s) => Line::with_args("connectionState", s.key()),
            Self::ConnectionRefused(r) => Line::with_args("connectionRefused", r.key()),
            Self::RetryIn(secs) => Line::with_args("retryIn", secs.to_string()),
            Self::ConnectFailed(p) => Line::with_args("connectFailed", p.key()),
            Self::WaitingForPermission => Line::new("waitingForPermission"),
            Self::Transport(t) => Line::with_args("transport", t.key()),
            Self::MissingKeyboardLayouts(l) => {
                Line::with_args("missingKeyboardLayouts", l.as_str())
            }
            Self::PeerFingerprint(f) => Line::with_args("peerFingerprint", f.as_str()),
            Self::SecureSocket(v) => Line::with_args("secureSocket", v.as_str()),
            Self::UnrecognisedClient(n) => Line::with_args("unrecognisedClient", n.as_str()),
            Self::ConnectedClients(names) => Line::with_args("connectedClients", names.join(",")),
            Self::RemoteViewers(names) => Line::with_args("remoteViewers", names.join(",")),
            Self::Stats(s) => Line::with_args("stats", s.encode()),
            Self::Bye => Line::new("bye"),
            Self::Other(line) => line.clone(),
        }
    }

    /// Read a line from the core. Unknown commands and unparsable arguments
    /// come back as [`CoreEvent::Other`].
    #[must_use]
    pub fn from_line(line: &Line) -> Self {
        let args = line.args();
        let parsed = match line.command.as_str() {
            "connectionState" => ConnectionState::from_key(args).map(Self::ConnectionState),
            "connectionRefused" => ConnectionRefusal::from_key(args).map(Self::ConnectionRefused),
            // The C++ core formats a double with no decimals; accept "3.0" too.
            "retryIn" => args
                .parse::<u32>()
                .ok()
                .or_else(|| {
                    args.parse::<f64>()
                        .ok()
                        .filter(|v| (0.0..=f64::from(u32::MAX)).contains(v))
                        .map(|v| v.round() as u32)
                })
                .map(Self::RetryIn),
            "connectFailed" => ConnectProblem::from_key(args).map(Self::ConnectFailed),
            "waitingForPermission" => Some(Self::WaitingForPermission),
            "transport" => Transport::from_key(args).map(Self::Transport),
            "missingKeyboardLayouts" => Some(Self::MissingKeyboardLayouts(args.to_owned())),
            "peerFingerprint" => Some(Self::PeerFingerprint(args.to_owned())),
            "secureSocket" => Some(Self::SecureSocket(args.to_owned())),
            "unrecognisedClient" => Some(Self::UnrecognisedClient(args.to_owned())),
            "stats" => Some(Self::Stats(Box::new(crate::Stats::decode(args)))),
            "connectedClients" => Some(Self::ConnectedClients(if args.is_empty() {
                Vec::new()
            } else {
                args.split(',').map(str::to_owned).collect()
            })),
            "remoteViewers" => Some(Self::RemoteViewers(if args.is_empty() {
                Vec::new()
            } else {
                args.split(',').map(str::to_owned).collect()
            })),
            "bye" => Some(Self::Bye),
            _ => None,
        };
        parsed.unwrap_or_else(|| Self::Other(line.clone()))
    }
}

/// What the GUI asks the Windows daemon to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonCommand {
    /// Log level for the core it runs, e.g. `DEBUG`.
    LogLevel(String),
    /// Path of the settings file the core must use.
    ConfigFile(String),
    /// Start the core.
    Start,
    /// Stop the core.
    Stop,
    /// Ask for the daemon's log file; answered with `logPath=<path>`.
    LogPath,
    /// Reset the daemon's settings.
    ClearSettings,
}

impl DaemonCommand {
    /// The line on the wire.
    #[must_use]
    pub fn to_line(&self) -> Line {
        match self {
            Self::LogLevel(l) => Line::with_args("logLevel", l.as_str()),
            Self::ConfigFile(p) => Line::with_args("configFile", p.as_str()),
            Self::Start => Line::new("start"),
            Self::Stop => Line::new("stop"),
            Self::LogPath => Line::new("logPath"),
            Self::ClearSettings => Line::new("clearSettings"),
        }
    }

    /// Read a request. `Err` carries the reply the C++ daemon gives: `error`
    /// for a missing or empty argument; `None` inside for an unknown command,
    /// which the C++ daemon ignores without replying.
    ///
    /// # Errors
    /// See above.
    pub fn from_line(line: &Line) -> Result<Self, Option<Line>> {
        let needs_arg = |make: fn(String) -> Self| match line.args.as_deref() {
            Some(arg) if !arg.is_empty() => Ok(make(arg.to_owned())),
            _ => Err(Some(reply::error())),
        };
        match line.command.as_str() {
            "logLevel" => needs_arg(Self::LogLevel),
            "configFile" => needs_arg(Self::ConfigFile),
            "start" => Ok(Self::Start),
            "stop" => Ok(Self::Stop),
            "logPath" => Ok(Self::LogPath),
            "clearSettings" => Ok(Self::ClearSettings),
            _ => Err(None),
        }
    }
}

/// Common replies.
pub mod reply {
    use crate::line::Line;

    /// Acknowledgement.
    #[must_use]
    pub fn ok() -> Line {
        Line::new("ok")
    }

    /// Bad request.
    #[must_use]
    pub fn error() -> Line {
        Line::new("error")
    }

    /// Answer to `logPath`.
    #[must_use]
    pub fn log_path(path: &str) -> Line {
        Line::with_args("logPath", path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_events_round_trip() {
        let events = [
            CoreEvent::ConnectionState(ConnectionState::Listening),
            CoreEvent::ConnectionRefused(ConnectionRefusal::UnknownClient),
            CoreEvent::RetryIn(3),
            CoreEvent::ConnectFailed(ConnectProblem::Unreachable),
            CoreEvent::ConnectFailed(ConnectProblem::NameNotFound),
            CoreEvent::WaitingForPermission,
            CoreEvent::Transport(Transport::Network),
            CoreEvent::Transport(Transport::Bluetooth),
            CoreEvent::MissingKeyboardLayouts("de, fr".into()),
            CoreEvent::PeerFingerprint("AB01".into()),
            CoreEvent::SecureSocket("TLSv1.3".into()),
            CoreEvent::UnrecognisedClient("laptop".into()),
            CoreEvent::ConnectedClients(vec!["a".into(), "b".into()]),
            CoreEvent::ConnectedClients(vec![]),
            CoreEvent::RemoteViewers(vec!["mac".into()]),
            CoreEvent::RemoteViewers(vec![]),
            CoreEvent::Bye,
        ];
        for event in events {
            let wire = event.to_line().to_wire();
            let text = std::str::from_utf8(&wire).unwrap().trim_end();
            assert_eq!(CoreEvent::from_line(&Line::parse(text)), event, "{text}");
        }
    }

    #[test]
    fn core_event_wire_text_matches_cpp() {
        assert_eq!(
            CoreEvent::ConnectionState(ConnectionState::Connected)
                .to_line()
                .to_string(),
            "connectionState=Connected"
        );
        assert_eq!(
            CoreEvent::ConnectedClients(vec!["a".into(), "b".into()])
                .to_line()
                .to_string(),
            "connectedClients=a,b"
        );
        assert_eq!(CoreEvent::Bye.to_line().to_string(), "bye");
    }

    #[test]
    fn unknown_or_bad_core_events_are_kept() {
        let line = Line::with_args("connectionState", "connected"); // wrong case
        assert_eq!(CoreEvent::from_line(&line), CoreEvent::Other(line.clone()));
        assert_eq!(
            CoreEvent::from_line(&Line::with_args("retryIn", "2.0")),
            CoreEvent::RetryIn(2)
        );
        let line = Line::with_args("retryIn", "-1");
        assert_eq!(CoreEvent::from_line(&line), CoreEvent::Other(line.clone()));
    }

    #[test]
    fn daemon_commands() {
        assert_eq!(
            DaemonCommand::from_line(&Line::parse("configFile=C:\\x=y.conf")),
            Ok(DaemonCommand::ConfigFile("C:\\x=y.conf".into()))
        );
        assert_eq!(
            DaemonCommand::from_line(&Line::parse("logLevel=")),
            Err(Some(reply::error()))
        );
        assert_eq!(
            DaemonCommand::from_line(&Line::parse("logLevel")),
            Err(Some(reply::error()))
        );
        assert_eq!(DaemonCommand::from_line(&Line::parse("dance")), Err(None));
        for cmd in [
            DaemonCommand::LogLevel("INFO".into()),
            DaemonCommand::Start,
            DaemonCommand::Stop,
            DaemonCommand::LogPath,
            DaemonCommand::ClearSettings,
        ] {
            assert_eq!(DaemonCommand::from_line(&cmd.to_line()), Ok(cmd));
        }
    }
}
