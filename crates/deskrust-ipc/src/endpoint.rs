//! Where the IPC server listens, matching `QLocalServer::listen(name)`.

use std::path::PathBuf;

/// The core's IPC name (`kCoreIpcName`).
pub const CORE_IPC_NAME: &str = "deskrust-remote-core";
/// The Windows daemon's IPC name (`kDaemonIpcName`).
pub const DAEMON_IPC_NAME: &str = "deskrust-remote-daemon";

/// A local socket address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    /// A Unix socket file.
    Path(PathBuf),
    /// A Windows named pipe, full form `\\.\pipe\<name>`.
    Pipe(String),
}

impl Endpoint {
    /// The address Qt uses for `name` on this OS: `$TMPDIR/<name>` (or
    /// `/tmp/<name>`) on Unix, `\\.\pipe\<name>` on Windows. A name that
    /// is already an absolute path or pipe path is used as is.
    #[must_use]
    pub fn named(name: &str) -> Self {
        if cfg!(windows) {
            return if name.starts_with(r"\\.\pipe\") {
                Self::Pipe(name.to_owned())
            } else {
                Self::Pipe(format!(r"\\.\pipe\{name}"))
            };
        }
        if name.starts_with('/') {
            return Self::Path(PathBuf::from(name));
        }
        Self::Path(temp_dir(std::env::var_os("TMPDIR")).join(name))
    }

    /// The core's endpoint.
    #[must_use]
    pub fn core() -> Self {
        Self::named(CORE_IPC_NAME)
    }

    /// The daemon's endpoint (Windows only in Deskflow today).
    #[must_use]
    pub fn daemon() -> Self {
        Self::named(DAEMON_IPC_NAME)
    }
}

/// `QDir::tempPath()` on Unix: `$TMPDIR` without trailing slashes, or `/tmp`.
fn temp_dir(tmpdir: Option<std::ffi::OsString>) -> PathBuf {
    match tmpdir {
        Some(dir) if !dir.is_empty() => {
            let dir = PathBuf::from(dir);
            // PathBuf::components drops trailing separators.
            dir.components().collect()
        }
        _ => PathBuf::from("/tmp"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_dir_like_qt() {
        assert_eq!(temp_dir(None), PathBuf::from("/tmp"));
        assert_eq!(temp_dir(Some("".into())), PathBuf::from("/tmp"));
        assert_eq!(
            temp_dir(Some("/var/folders/x/T/".into())),
            PathBuf::from("/var/folders/x/T")
        );
    }

    #[cfg(unix)]
    #[test]
    fn absolute_name_is_a_path() {
        assert_eq!(
            Endpoint::named("/run/x.sock"),
            Endpoint::Path("/run/x.sock".into())
        );
        match Endpoint::core() {
            Endpoint::Path(p) => assert!(p.ends_with(CORE_IPC_NAME)),
            Endpoint::Pipe(_) => unreachable!(),
        }
    }
}
