//! Local IPC between the Deskflow GUI, the core and (on Windows) the daemon.
//!
//! The wire format is the one the Qt GUI speaks today: UTF-8 lines ending in
//! `\n`, each `command` or `command=args`. The client opens with
//! `hello=<version>`; the server answers `hello=<version>`,
//! `versionMismatch=<version>` or `error=<detail>`.
//!
//! Transport, as `QLocalServer` places it:
//! - Unix: a socket file named `deskrust-remote-core` in `$TMPDIR` (or `/tmp`).
//! - Windows: the named pipe `\\.\pipe\deskrust-remote-core` (`deskrust-remote-daemon`).

mod client;
mod endpoint;
mod line;
mod messages;
mod server;
mod stats;

pub use client::{ClientError, Handshake, IpcClient};
pub use endpoint::{CORE_IPC_NAME, DAEMON_IPC_NAME, Endpoint};
pub use line::{Line, LineDecoder, LineError, MAX_LINE_LEN};
pub use messages::{
    ConnectProblem, ConnectionRefusal, ConnectionState, CoreEvent, DaemonCommand, Transport, reply,
};
pub use server::{ClientId, IpcServer, Request, ServerOptions};
pub use stats::{CursorStats, Flow, PeerStats, Role, Stats};

/// The version string both ends compare in the hello exchange: the C++
/// builds send `<version>+<git sha>`.
#[must_use]
pub fn version_id(version: &str, git_sha: &str) -> String {
    format!("{version}+{git_sha}")
}
