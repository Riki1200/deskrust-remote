//! IPC server: what the core (and the Windows daemon) run for the GUI.
//!
//! Behaviour kept from the C++ `IpcServer`: `hello` handshake with version
//! check, `noop` → `ok`, broadcasts queued while no GUI is connected and
//! replayed after its hello. Fixed:
//! - partial lines are kept until complete (C++ dropped them);
//! - arguments may contain `=`;
//! - broadcasts go only to clients that finished the hello, so a GUI still
//!   in its handshake does not lose them;
//! - the queue for an absent GUI is bounded;
//! - on Unix the core's socket is private to its user (C++ made it
//!   world-writable, so any local user could stop the core); a live socket
//!   of another running core is not deleted.

use crate::endpoint::Endpoint;
use crate::line::{Line, LineDecoder};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Server settings.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    /// Sent in the hello reply and compared with the client's.
    pub version_id: String,
    /// Let every local user connect: needed only when the server runs as
    /// another user than the GUI (the Windows daemon, as SYSTEM).
    pub world_access: bool,
    /// Broadcasts kept while no client is connected; the oldest are dropped.
    pub max_pending: usize,
}

impl ServerOptions {
    /// Private socket, 1000 queued messages.
    pub fn new(version_id: impl Into<String>) -> Self {
        Self {
            version_id: version_id.into(),
            world_access: false,
            max_pending: 1000,
        }
    }
}

/// One connected client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientId(u64);

/// A command from a client that the server itself does not handle
/// (anything but `hello` and `noop`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Who sent it: answer with [`IpcServer::send_to`].
    pub client: ClientId,
    /// The message.
    pub line: Line,
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type BoxIo = Box<dyn Io>;

#[derive(Default)]
struct State {
    /// Clients that finished the hello.
    ready: HashMap<ClientId, mpsc::UnboundedSender<Vec<u8>>>,
    pending: VecDeque<Line>,
}

struct Shared {
    options: ServerOptions,
    state: Mutex<State>,
    requests: mpsc::UnboundedSender<Request>,
    next_id: AtomicU64,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock cannot leave State inconsistent.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// A listening IPC server. Dropping it stops accepting, closes the
/// connections' writers and removes its Unix socket file.
pub struct IpcServer {
    shared: Arc<Shared>,
    endpoint: Endpoint,
    accept_task: JoinHandle<()>,
    #[cfg(unix)]
    socket_id: Option<(u64, u64)>,
}

impl std::fmt::Debug for IpcServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IpcServer")
            .field("endpoint", &self.endpoint)
            .field("clients", &self.client_count())
            .finish()
    }
}

impl IpcServer {
    /// Listen on `endpoint`. Requests arrive on the returned receiver.
    /// Must be called inside a tokio runtime.
    ///
    /// # Errors
    /// `AddrInUse` if another server is live on the endpoint; `AlreadyExists`
    /// if a non-socket file is in the way; other I/O errors.
    pub async fn bind(
        endpoint: Endpoint,
        options: ServerOptions,
    ) -> io::Result<(Self, mpsc::UnboundedReceiver<Request>)> {
        let (tx, rx) = mpsc::unbounded_channel();
        let shared = Arc::new(Shared {
            options,
            state: Mutex::new(State::default()),
            requests: tx,
            next_id: AtomicU64::new(1),
        });
        let mut acceptor = Acceptor::bind(&endpoint, shared.options.world_access).await?;
        #[cfg(unix)]
        let socket_id = acceptor.socket_id();
        let task_shared = Arc::clone(&shared);
        let accept_task = tokio::spawn(async move {
            loop {
                match acceptor.accept().await {
                    Ok(io) => {
                        let id = ClientId(task_shared.next_id.fetch_add(1, Ordering::Relaxed));
                        tokio::spawn(serve_client(io, id, Arc::clone(&task_shared)));
                    }
                    // Per-connection failures (e.g. the peer went away
                    // before accept finished) must not stop the server.
                    Err(e) if is_transient(&e) => {}
                    Err(_) => {
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
            }
        });
        Ok((
            Self {
                shared,
                endpoint,
                accept_task,
                #[cfg(unix)]
                socket_id,
            },
            rx,
        ))
    }

    /// Where it listens.
    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Clients that finished the hello.
    #[must_use]
    pub fn client_count(&self) -> usize {
        self.shared.state().ready.len()
    }

    /// Send to every client, or queue until one connects.
    pub fn broadcast(&self, line: &Line) {
        let mut state = self.shared.state();
        let wire = line.to_wire();
        state.ready.retain(|_, tx| tx.send(wire.clone()).is_ok());
        if state.ready.is_empty() {
            // A GUI that connects late only needs the latest state, not
            // every retry since the core started.
            if is_state(&line.command) {
                state.pending.retain(|l| l.command != line.command);
            }
            if state.pending.len() >= self.shared.options.max_pending.max(1) {
                state.pending.pop_front();
            }
            state.pending.push_back(line.clone());
        }
    }

    /// Send to one client. `false` if it is gone.
    pub fn send_to(&self, client: ClientId, line: &Line) -> bool {
        let mut state = self.shared.state();
        match state.ready.get(&client) {
            Some(tx) if tx.send(line.to_wire()).is_ok() => true,
            Some(_) => {
                state.ready.remove(&client);
                false
            }
            None => false,
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.accept_task.abort();
        self.shared.state().ready.clear();
        #[cfg(unix)]
        if let (Endpoint::Path(path), Some(id)) = (&self.endpoint, self.socket_id) {
            unix::remove_if_ours(path, id);
        }
    }
}

fn is_transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionAborted
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::Interrupted
            | io::ErrorKind::BrokenPipe
    )
}

async fn serve_client(io: BoxIo, id: ClientId, shared: Arc<Shared>) {
    let (mut reader, mut writer) = tokio::io::split(io);
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let write_task = tokio::spawn(async move {
        while let Some(bytes) = rx.recv().await {
            if writer.write_all(&bytes).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
        let _ = writer.shutdown().await;
    });

    let mut decoder = LineDecoder::default();
    let mut buf = vec![0u8; 8192];
    let mut greeted = false;
    'read: loop {
        let n = match reader.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        decoder.push(&buf[..n]);
        while let Some(next) = decoder.next_line() {
            let Ok(line) = next else {
                let _ = tx.send(crate::reply::error().to_wire());
                continue;
            };
            match line.command.as_str() {
                "hello" => match line.args.as_deref() {
                    Some(version) if !version.is_empty() => {
                        greet(&shared, id, &tx, version);
                        greeted = true;
                    }
                    _ => {
                        let _ = tx.send(Line::with_args("error", "missing version").to_wire());
                        break 'read;
                    }
                },
                "noop" => {
                    let _ = tx.send(crate::reply::ok().to_wire());
                }
                _ if !greeted => {
                    let _ = tx.send(Line::with_args("error", "hello expected").to_wire());
                    break 'read;
                }
                _ => {
                    let _ = shared.requests.send(Request { client: id, line });
                }
            }
        }
    }
    shared.state().ready.remove(&id);
    drop(tx);
    let _ = write_task.await;
}

/// Answer a hello and register the client for broadcasts. Both happen under
/// the lock, so no broadcast can slip in between the reply and the replay.
fn greet(shared: &Shared, id: ClientId, tx: &mpsc::UnboundedSender<Vec<u8>>, version: &str) {
    let ours = &shared.options.version_id;
    let reply = if version == ours {
        Line::with_args("hello", ours.as_str())
    } else {
        // The C++ server still treats such a client as connected, and the
        // GUI carries on after showing a warning.
        Line::with_args("versionMismatch", ours.as_str())
    };
    let mut state = shared.state();
    let _ = tx.send(reply.to_wire());
    for line in state.pending.drain(..) {
        let _ = tx.send(line.to_wire());
    }
    state.ready.insert(id, tx.clone());
}

enum Acceptor {
    #[cfg(unix)]
    Unix {
        listener: tokio::net::UnixListener,
        id: (u64, u64),
    },
    #[cfg(windows)]
    Pipe {
        name: String,
        next: tokio::net::windows::named_pipe::NamedPipeServer,
    },
}

impl Acceptor {
    #[allow(clippy::unused_async)] // async on Unix only for the liveness probe
    async fn bind(endpoint: &Endpoint, world_access: bool) -> io::Result<Self> {
        match endpoint {
            #[cfg(unix)]
            Endpoint::Path(path) => {
                let (listener, id) = unix::bind(path, world_access).await?;
                Ok(Self::Unix { listener, id })
            }
            #[cfg(windows)]
            Endpoint::Pipe(name) => {
                // Default pipe security: the creating user, SYSTEM and
                // administrators. World access for the daemon needs a custom
                // DACL, which belongs to the Windows platform backend.
                let _ = world_access;
                let next = tokio::net::windows::named_pipe::ServerOptions::new()
                    .first_pipe_instance(true)
                    .create(name)
                    .map_err(|e| {
                        if e.kind() == io::ErrorKind::PermissionDenied {
                            io::Error::new(io::ErrorKind::AddrInUse, "ipc pipe already in use")
                        } else {
                            e
                        }
                    })?;
                Ok(Self::Pipe {
                    name: name.clone(),
                    next,
                })
            }
            #[allow(unreachable_patterns)]
            _ => {
                let _ = world_access;
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this endpoint kind does not exist on this OS",
                ))
            }
        }
    }

    #[cfg(unix)]
    fn socket_id(&self) -> Option<(u64, u64)> {
        match self {
            Self::Unix { id, .. } => Some(*id),
        }
    }

    async fn accept(&mut self) -> io::Result<BoxIo> {
        match self {
            #[cfg(unix)]
            Self::Unix { listener, .. } => {
                let (stream, _) = listener.accept().await?;
                Ok(Box::new(stream))
            }
            #[cfg(windows)]
            Self::Pipe { name, next } => {
                next.connect().await?;
                let fresh = tokio::net::windows::named_pipe::ServerOptions::new().create(&*name)?;
                let connected = std::mem::replace(next, fresh);
                Ok(Box::new(connected))
            }
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::io;
    use std::os::unix::fs::{
        DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, PermissionsExt as _,
    };
    use std::path::Path;
    use tokio::net::{UnixListener, UnixStream};

    /// Bind like `QLocalServer` with the socket mode set before the socket
    /// becomes visible: bind inside a private directory, chmod, rename into
    /// place. Returns the socket's (device, inode) to recognise it later.
    pub(super) async fn bind(
        path: &Path,
        world_access: bool,
    ) -> io::Result<(UnixListener, (u64, u64))> {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} exists and is not a socket", path.display()),
                ));
            }
            if UnixStream::connect(path).await.is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another process is listening on {}", path.display()),
                ));
            }
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }

        let parent = path.parent().unwrap_or(Path::new("."));
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        // Short on purpose: socket paths are limited to 104 bytes on macOS
        // (108 on Linux), and $TMPDIR is already long there.
        let private = parent.join(format!(".ipc{:x}{nanos:x}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&private)?;
        let staged = private.join("s");
        let result = (|| {
            let listener = UnixListener::bind(&staged)?;
            let mode = if world_access { 0o777 } else { 0o600 };
            std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(mode))?;
            std::fs::rename(&staged, path)?;
            let meta = std::fs::symlink_metadata(path)?;
            Ok((listener, (meta.dev(), meta.ino())))
        })();
        let _ = std::fs::remove_file(&staged);
        let _ = std::fs::remove_dir(&private);
        result
    }

    /// Remove the socket file unless another server has replaced it.
    pub(super) fn remove_if_ours(path: &Path, id: (u64, u64)) {
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if (meta.dev(), meta.ino()) == id {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// Events whose last value replaces the earlier ones.
fn is_state(command: &str) -> bool {
    matches!(
        command,
        "connectionState" | "retryIn" | "connectedClients" | "secureSocket" | "remoteViewers"
    )
}
