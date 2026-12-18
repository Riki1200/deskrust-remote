//! IPC client: what the GUI runs to talk to the core or the daemon.

use crate::endpoint::Endpoint;
use crate::line::{Line, LineDecoder};
use std::fmt;
use std::io;
use std::time::Duration;
use tokio::io::{
    AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, ReadHalf, WriteHalf,
};

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type BoxIo = Box<dyn Io>;

/// How the server took our hello.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Handshake {
    /// Same version.
    Accepted { server_version: String },
    /// Different version; the connection still works, as in the C++ GUI,
    /// which only shows a warning.
    VersionMismatch { server_version: String },
}

/// Connecting or talking failed.
#[derive(Debug)]
pub enum ClientError {
    Io(io::Error),
    /// The server answered `error=<detail>` to our hello.
    Rejected(String),
    /// The server closed the connection during the handshake.
    Closed,
    /// No answer in time.
    Timeout,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "ipc: {e}"),
            Self::Rejected(d) => write!(f, "ipc server rejected the connection: {d}"),
            Self::Closed => f.write_str("ipc server closed the connection"),
            Self::Timeout => f.write_str("ipc server did not answer in time"),
        }
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for ClientError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// A connection to an IPC server.
pub struct IpcClient {
    reader: ReadHalf<BoxIo>,
    writer: WriteHalf<BoxIo>,
    decoder: LineDecoder,
    buf: Vec<u8>,
}

impl fmt::Debug for IpcClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IpcClient").finish_non_exhaustive()
    }
}

impl IpcClient {
    /// Connect and say hello. Lines that arrive before the answer to the
    /// hello are skipped, as the C++ GUI does.
    ///
    /// # Errors
    /// See [`ClientError`].
    pub async fn connect(
        endpoint: &Endpoint,
        version_id: &str,
        timeout: Duration,
    ) -> Result<(Self, Handshake), ClientError> {
        let attempt = async {
            let io = open(endpoint).await?;
            let (reader, writer) = tokio::io::split(io);
            let mut client = Self {
                reader,
                writer,
                decoder: LineDecoder::default(),
                buf: vec![0; 8192],
            };
            client.send(&Line::with_args("hello", version_id)).await?;
            loop {
                let Some(line) = client.recv().await? else {
                    return Err(ClientError::Closed);
                };
                let detail = || line.args.clone().unwrap_or_else(|| "unknown".into());
                match line.command.as_str() {
                    "hello" if line.args.as_deref().is_some_and(|v| !v.is_empty()) => {
                        return Ok((
                            client,
                            Handshake::Accepted {
                                server_version: detail(),
                            },
                        ));
                    }
                    "hello" => return Err(ClientError::Rejected("hello without version".into())),
                    "versionMismatch" => {
                        return Ok((
                            client,
                            Handshake::VersionMismatch {
                                server_version: detail(),
                            },
                        ));
                    }
                    "error" => return Err(ClientError::Rejected(detail())),
                    _ => {}
                }
            }
        };
        tokio::time::timeout(timeout, attempt)
            .await
            .map_err(|_| ClientError::Timeout)?
    }

    /// [`connect`](Self::connect), retried like the C++ GUI: up to
    /// `attempts` times, `delay` apart, while the server is not there yet.
    /// A rejection is not retried.
    ///
    /// # Errors
    /// The last failure.
    pub async fn connect_with_retry(
        endpoint: &Endpoint,
        version_id: &str,
        attempts: u32,
        delay: Duration,
    ) -> Result<(Self, Handshake), ClientError> {
        let mut last = ClientError::Closed;
        for attempt in 0..attempts.max(1) {
            if attempt > 0 {
                tokio::time::sleep(delay).await;
            }
            match Self::connect(endpoint, version_id, Duration::from_secs(5)).await {
                Ok(ok) => return Ok(ok),
                Err(e @ ClientError::Rejected(_)) => return Err(e),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Send one message.
    ///
    /// # Errors
    /// The connection is gone.
    pub async fn send(&mut self, line: &Line) -> io::Result<()> {
        self.writer.write_all(&line.to_wire()).await?;
        self.writer.flush().await
    }

    /// The next message; `None` when the server closed the connection.
    /// Undecodable lines are skipped. Cancel-safe.
    ///
    /// # Errors
    /// Read failure.
    pub async fn recv(&mut self) -> io::Result<Option<Line>> {
        loop {
            while let Some(next) = self.decoder.next_line() {
                if let Ok(line) = next {
                    return Ok(Some(line));
                }
            }
            let n = self.reader.read(&mut self.buf).await?;
            if n == 0 {
                return Ok(None);
            }
            self.decoder.push(&self.buf[..n]);
        }
    }
}

async fn open(endpoint: &Endpoint) -> io::Result<BoxIo> {
    match endpoint {
        #[cfg(unix)]
        Endpoint::Path(path) => Ok(Box::new(tokio::net::UnixStream::connect(path).await?)),
        #[cfg(windows)]
        Endpoint::Pipe(name) => Ok(Box::new(
            tokio::net::windows::named_pipe::ClientOptions::new().open(name)?,
        )),
        #[allow(unreachable_patterns)]
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "this endpoint kind does not exist on this OS",
        )),
    }
}
