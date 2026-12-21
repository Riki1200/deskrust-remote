//! Connections: TCP, optional TLS, fingerprint check, then framed messages.
//!
//! The only way to obtain a [`Connection`] over TLS is through [`connect`] or
//! [`Incoming::handshake`], and both check the peer fingerprint before
//! returning (C++ `SecureSocket::verifyCertFingerprint`). The trusted list is
//! re-read on every connection, so a fingerprint the user accepts in the GUI
//! takes effect on the next attempt.

use crate::fingerprint::{Fingerprint, FingerprintDb};
use crate::identity::Identity;
use crate::tls;
use crate::traffic::Traffic;
use deskrust_protocol::message::{EncodeError, Message};
use deskrust_protocol::{DecodeError, FrameDecoder, encode_frame};
use rustls::pki_types::ServerName;
use std::fmt;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, WriteHalf};
use tokio::net::{TcpListener, TcpStream, ToSocketAddrs};
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// Any byte stream a connection can run over: TCP, or a Bluetooth channel.
pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

/// A boxed [`Io`].
pub type BoxIo = Box<dyn Io>;

/// Who is at the other end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Peer {
    Tcp(SocketAddr),
    /// A Bluetooth device, by its address (`AA:BB:CC:DD:EE:FF`).
    Bluetooth(String),
}

impl Peer {
    /// The socket address, for a TCP peer.
    #[must_use]
    pub fn socket_addr(&self) -> Option<SocketAddr> {
        match self {
            Self::Tcp(a) => Some(*a),
            Self::Bluetooth(_) => None,
        }
    }

    #[must_use]
    pub fn is_bluetooth(&self) -> bool {
        matches!(self, Self::Bluetooth(_))
    }
}

impl fmt::Display for Peer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tcp(a) => write!(f, "{a}"),
            Self::Bluetooth(a) => write!(f, "{a} (Bluetooth)"),
        }
    }
}

/// What [`Dialer::dial`] returns.
pub type DialFuture<'a> = Pin<Box<dyn Future<Output = io::Result<(BoxIo, Peer)>> + Send + 'a>>;

/// Opens a byte stream to the server another way than TCP (Bluetooth).
/// The client tries it when the network fails.
pub trait Dialer: Send + Sync + fmt::Debug {
    /// What to call the server in logs and in the TLS server name.
    fn describe(&self) -> String;

    /// Open the stream.
    fn dial(&self) -> DialFuture<'_>;
}

/// Time allowed for TCP connect plus TLS handshake.
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// Client-side security (the C++ client always pins when TLS is on).
#[derive(Debug, Clone)]
pub enum ClientSecurity {
    PlainText,
    Tls {
        identity: Arc<Identity>,
        /// `tls/trusted-servers`.
        trusted_servers: PathBuf,
    },
    /// TLS, the server must be listed in any of these files (remote
    /// control trusts a computer known either way).
    TlsAny {
        identity: Arc<Identity>,
        trusted: Vec<PathBuf>,
    },
}

/// Server-side security (C++ `SecurityLevel`).
#[derive(Debug, Clone)]
pub enum ServerSecurity {
    PlainText,
    /// TLS, clients are not authenticated.
    Encrypted {
        identity: Arc<Identity>,
    },
    /// TLS, clients must present a certificate listed in `trusted_clients`.
    PeerAuth {
        identity: Arc<Identity>,
        /// `tls/trusted-clients`.
        trusted_clients: PathBuf,
    },
    /// TLS, clients must present a certificate listed in any of these
    /// files.
    PeerAuthAny {
        identity: Arc<Identity>,
        trusted: Vec<PathBuf>,
    },
}

/// Everything that can end a connection attempt or a connection.
#[derive(Debug)]
pub enum NetError {
    Io(io::Error),
    Tls(rustls::Error),
    Timeout,
    /// TLS completed but the peer sent no certificate.
    NoPeerCertificate,
    /// The peer's fingerprint is not in the trusted list. Show it to the user.
    UntrustedPeer {
        fingerprint: Fingerprint,
    },
    /// The trusted list exists but could not be read, or is empty while present.
    TrustStore {
        path: PathBuf,
        reason: String,
    },
    Frame(DecodeError),
    Encode(EncodeError),
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "network error: {e}"),
            Self::Tls(e) => write!(f, "tls error: {e}"),
            Self::Timeout => f.write_str("connection timed out"),
            Self::NoPeerCertificate => f.write_str("peer sent no certificate"),
            Self::UntrustedPeer { fingerprint } => {
                write!(f, "untrusted peer fingerprint {}", fingerprint.to_hex(true))
            }
            Self::TrustStore { path, reason } => {
                write!(f, "trusted fingerprints file {}: {reason}", path.display())
            }
            Self::Frame(e) => write!(f, "protocol error: {e}"),
            Self::Encode(e) => write!(f, "cannot send message: {e}"),
        }
    }
}

impl std::error::Error for NetError {}

impl From<io::Error> for NetError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<rustls::Error> for NetError {
    fn from(e: rustls::Error) -> Self {
        Self::Tls(e)
    }
}

impl From<DecodeError> for NetError {
    fn from(e: DecodeError) -> Self {
        Self::Frame(e)
    }
}

impl From<EncodeError> for NetError {
    fn from(e: EncodeError) -> Self {
        Self::Encode(e)
    }
}

/// Byte stream, plain or TLS.
pub enum Stream {
    Plain(BoxIo),
    Client(Box<tokio_rustls::client::TlsStream<BoxIo>>),
    Server(Box<tokio_rustls::server::TlsStream<BoxIo>>),
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Plain(_) => "Stream::Plain",
            Self::Client(_) => "Stream::Client",
            Self::Server(_) => "Stream::Server",
        })
    }
}

impl AsyncRead for Stream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Self::Client(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
            Self::Server(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Stream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Self::Client(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
            Self::Server(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_flush(cx),
            Self::Client(s) => Pin::new(s.as_mut()).poll_flush(cx),
            Self::Server(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Self::Client(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
            Self::Server(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

/// Compare `cert` with the trusted list at `path`. A missing or blank file
/// trusts nobody (the GUI then asks the user); a file that cannot be read,
/// or that has text but no valid fingerprint, is an error, since it is
/// probably damaged.
///
/// The C++ also fails on a blank file, so once the last trusted computer is
/// forgotten it never asks about a new one again; here it asks.
/// The peer's fingerprint when one of the `lists` trusts it. A list that
/// cannot be read fails only when no other list trusts the peer.
fn check_trusted_any(cert: Option<&[u8]>, lists: &[PathBuf]) -> Result<Fingerprint, NetError> {
    let cert = cert.ok_or(NetError::NoPeerCertificate)?;
    let fingerprint = Fingerprint::sha256_of(cert);
    let mut store_error = None;
    for path in lists {
        let error = |reason: String| NetError::TrustStore {
            path: path.clone(),
            reason,
        };
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => {
                store_error.get_or_insert(error(e.to_string()));
                continue;
            }
        };
        let db = FingerprintDb::parse(&text);
        if db.is_empty() && !text.trim().is_empty() {
            store_error.get_or_insert(error("no valid fingerprint in file".into()));
            continue;
        }
        if db.is_trusted(&fingerprint) {
            return Ok(fingerprint);
        }
    }
    Err(store_error.unwrap_or(NetError::UntrustedPeer { fingerprint }))
}

fn server_name(host: &str) -> ServerName<'static> {
    // Only used for SNI; the certificate name is never checked (pinning).
    ServerName::try_from(host.to_owned())
        .unwrap_or_else(|_| ServerName::try_from("deskrust-remote").expect("valid name"))
}

async fn with_timeout<T>(
    limit: Duration,
    f: impl Future<Output = Result<T, NetError>>,
) -> Result<T, NetError> {
    tokio::time::timeout(limit, f)
        .await
        .map_err(|_| NetError::Timeout)?
}

/// Connect to a server: TCP, then TLS and fingerprint check if enabled.
///
/// # Errors
/// Network, TLS, timeout, or [`NetError::UntrustedPeer`] with the server's
/// fingerprint.
pub async fn connect(
    addr: impl ToSocketAddrs,
    host: &str,
    security: &ClientSecurity,
    timeout: Duration,
) -> Result<Connection, NetError> {
    with_timeout(timeout, async {
        let tcp = TcpStream::connect(addr).await?;
        tcp.set_nodelay(true)?;
        let peer = Peer::Tcp(tcp.peer_addr()?);
        let local = tcp.local_addr().ok();
        secure_client(Box::new(tcp), peer, local, host, security).await
    })
    .await
}

/// Like [`connect`], over a stream opened another way (Bluetooth): TLS and
/// the fingerprint check run exactly as over TCP.
///
/// # Errors
/// As [`connect`].
pub async fn connect_over(
    io: BoxIo,
    peer: Peer,
    host: &str,
    security: &ClientSecurity,
    timeout: Duration,
) -> Result<Connection, NetError> {
    with_timeout(timeout, secure_client(io, peer, None, host, security)).await
}

async fn secure_client(
    io: BoxIo,
    peer: Peer,
    local: Option<SocketAddr>,
    host: &str,
    security: &ClientSecurity,
) -> Result<Connection, NetError> {
    match security {
        ClientSecurity::PlainText => Ok(Connection::new(Stream::Plain(io), peer, local, None)),
        ClientSecurity::Tls { identity, .. } | ClientSecurity::TlsAny { identity, .. } => {
            let lists: &[PathBuf] = match security {
                ClientSecurity::Tls {
                    trusted_servers, ..
                } => std::slice::from_ref(trusted_servers),
                ClientSecurity::TlsAny { trusted, .. } => trusted,
                ClientSecurity::PlainText => &[],
            };
            let config = Arc::new(tls::client_config(identity)?);
            let tls = TlsConnector::from(config)
                .connect(server_name(host), io)
                .await?;
            let cert = tls.get_ref().1.peer_certificates().and_then(|c| c.first());
            let fp = check_trusted_any(cert.map(|c| c.as_ref()), lists)?;
            Ok(Connection::new(
                Stream::Client(Box::new(tls)),
                peer,
                local,
                Some(fp),
            ))
        }
    }
}

/// A listening socket.
pub struct Listener {
    tcp: TcpListener,
    /// The acceptor and the trust lists clients must be in (none: any
    /// client).
    tls: Option<(TlsAcceptor, Vec<PathBuf>)>,
}

impl fmt::Debug for Listener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Listener")
            .field("local_addr", &self.tcp.local_addr().ok())
            .field("tls", &self.tls.is_some())
            .field("trusted_clients", &self.tls.as_ref().map(|t| &t.1))
            .finish()
    }
}

/// An accepted TCP connection whose handshake has not run yet.
/// Run [`Incoming::handshake`] in its own task so a slow peer cannot stall
/// the accept loop.
pub struct Incoming {
    io: BoxIo,
    peer: Peer,
    local: Option<SocketAddr>,
    tls: Option<(TlsAcceptor, Vec<PathBuf>)>,
}

impl fmt::Debug for Incoming {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Incoming")
            .field("peer", &self.peer)
            .field("tls", &self.tls.is_some())
            .finish()
    }
}

impl Listener {
    /// # Errors
    /// The address cannot be bound, or the identity is unusable.
    pub async fn bind(
        addr: impl ToSocketAddrs,
        security: &ServerSecurity,
    ) -> Result<Self, NetError> {
        let tls = match security {
            ServerSecurity::PlainText => None,
            ServerSecurity::Encrypted { identity } => Some((
                TlsAcceptor::from(Arc::new(tls::server_config(identity, false)?)),
                Vec::new(),
            )),
            ServerSecurity::PeerAuth {
                identity,
                trusted_clients,
            } => Some((
                TlsAcceptor::from(Arc::new(tls::server_config(identity, true)?)),
                vec![trusted_clients.clone()],
            )),
            ServerSecurity::PeerAuthAny { identity, trusted } => Some((
                TlsAcceptor::from(Arc::new(tls::server_config(identity, true)?)),
                trusted.clone(),
            )),
        };
        Ok(Self {
            tcp: TcpListener::bind(addr).await?,
            tls,
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }

    /// Wait for the next TCP connection. Cancel-safe.
    ///
    /// # Errors
    /// The listening socket failed.
    pub async fn accept(&self) -> io::Result<Incoming> {
        let (tcp, peer_addr) = self.tcp.accept().await?;
        tcp.set_nodelay(true)?;
        let local = tcp.local_addr().ok();
        Ok(Incoming {
            io: Box::new(tcp),
            peer: Peer::Tcp(peer_addr),
            local,
            tls: self.tls.clone(),
        })
    }

    /// A stream accepted another way (Bluetooth), to be secured with this
    /// listener's TLS settings.
    #[must_use]
    pub fn incoming_from(&self, io: BoxIo, peer: Peer) -> Incoming {
        Incoming {
            io,
            peer,
            local: None,
            tls: self.tls.clone(),
        }
    }
}

impl Incoming {
    pub fn peer(&self) -> &Peer {
        &self.peer
    }

    /// TLS handshake and client fingerprint check, as configured.
    ///
    /// # Errors
    /// TLS failure, timeout, or [`NetError::UntrustedPeer`] with the client's
    /// fingerprint.
    pub async fn handshake(self, timeout: Duration) -> Result<Connection, NetError> {
        let Some((acceptor, trusted)) = self.tls else {
            return Ok(Connection::new(
                Stream::Plain(self.io),
                self.peer,
                self.local,
                None,
            ));
        };
        with_timeout(timeout, async {
            let tls = acceptor.accept(self.io).await?;
            let fp = if trusted.is_empty() {
                None
            } else {
                let cert = tls.get_ref().1.peer_certificates().and_then(|c| c.first());
                Some(check_trusted_any(cert.map(|c| c.as_ref()), &trusted)?)
            };
            Ok(Connection::new(
                Stream::Server(Box::new(tls)),
                self.peer,
                self.local,
                fp,
            ))
        })
        .await
    }
}

/// Size of each socket read.
const READ_CHUNK: usize = 16 * 1024;

/// Receiving half: turns the byte stream into frames.
#[derive(Debug)]
pub struct FrameReader {
    half: ReadHalf<Stream>,
    decoder: FrameDecoder,
    buf: Box<[u8]>,
    traffic: Arc<Traffic>,
}

impl FrameReader {
    /// Next frame, or `None` when the peer closed the connection between
    /// frames. Cancel-safe: usable in `tokio::select!` without losing data.
    ///
    /// # Errors
    /// I/O failure, oversized frame, or a close in the middle of a frame.
    pub async fn next_frame(&mut self) -> Result<Option<Vec<u8>>, NetError> {
        loop {
            if let Some(frame) = self.decoder.next_frame()? {
                self.traffic.on_received(&frame);
                return Ok(Some(frame));
            }
            let n = match self.half.read(&mut self.buf).await {
                Ok(n) => n,
                // Peers built on OpenSSL may close without close_notify
                // (the C++ sets SSL_OP_IGNORE_UNEXPECTED_EOF).
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => 0,
                Err(e) => return Err(e.into()),
            };
            if n == 0 {
                return if self.decoder.buffered() == 0 {
                    Ok(None)
                } else {
                    Err(
                        io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed mid-frame")
                            .into(),
                    )
                };
            }
            self.decoder.push(&self.buf[..n]);
        }
    }

    /// The connection's counters.
    #[must_use]
    pub fn traffic(&self) -> &Arc<Traffic> {
        &self.traffic
    }

    /// A complete frame is already buffered: the next
    /// [`next_frame`](Self::next_frame) returns without waiting.
    #[must_use]
    pub fn has_buffered_frame(&self) -> bool {
        self.decoder.has_frame()
    }

    /// Next message for protocol 1.`minor`. Cancel-safe.
    ///
    /// # Errors
    /// See [`FrameReader::next_frame`], plus malformed messages.
    pub async fn next_message(&mut self, minor: u16) -> Result<Option<Message>, NetError> {
        match self.next_frame().await? {
            Some(f) => Ok(Some(Message::decode(&f, minor)?)),
            None => Ok(None),
        }
    }
}

/// Sending half.
#[derive(Debug)]
pub struct FrameWriter {
    half: WriteHalf<Stream>,
    traffic: Arc<Traffic>,
}

impl FrameWriter {
    /// Send one frame (length prefix and payload in a single write, so a TLS
    /// record never splits a small message). Not cancel-safe.
    ///
    /// # Errors
    /// Payload too large or I/O failure.
    /// The connection's counters.
    #[must_use]
    pub fn traffic(&self) -> &Arc<Traffic> {
        &self.traffic
    }

    pub async fn send_frame(&mut self, payload: &[u8]) -> Result<(), NetError> {
        let frame = encode_frame(payload)?;
        self.half.write_all(&frame).await?;
        self.traffic.on_sent(payload);
        self.half.flush().await?;
        Ok(())
    }

    /// # Errors
    /// The message does not exist at `minor`, or I/O failure.
    pub async fn send_message(&mut self, msg: &Message, minor: u16) -> Result<(), NetError> {
        self.send_frame(&msg.encode(minor)?).await
    }

    /// Close the sending direction (TLS close_notify, then TCP FIN).
    ///
    /// # Errors
    /// I/O failure.
    pub async fn shutdown(&mut self) -> Result<(), NetError> {
        self.half.shutdown().await?;
        Ok(())
    }
}

/// An established, checked connection.
#[derive(Debug)]
pub struct Connection {
    pub reader: FrameReader,
    pub writer: FrameWriter,
    peer: Peer,
    local_addr: Option<SocketAddr>,
    peer_fingerprint: Option<Fingerprint>,
    tls_version: Option<&'static str>,
}

/// The negotiated TLS version as the C++ core names it (`TLSv1.3`).
fn tls_version(stream: &Stream) -> Option<&'static str> {
    let v = match stream {
        Stream::Plain(_) => return None,
        Stream::Client(s) => s.get_ref().1.protocol_version(),
        Stream::Server(s) => s.get_ref().1.protocol_version(),
    }?;
    Some(match v {
        rustls::ProtocolVersion::TLSv1_3 => "TLSv1.3",
        rustls::ProtocolVersion::TLSv1_2 => "TLSv1.2",
        _ => "TLS",
    })
}

impl Connection {
    fn new(
        stream: Stream,
        peer: Peer,
        local_addr: Option<SocketAddr>,
        peer_fingerprint: Option<Fingerprint>,
    ) -> Self {
        let tls_version = tls_version(&stream);
        let (r, w) = tokio::io::split(stream);
        let traffic = Arc::new(Traffic::default());
        Self {
            reader: FrameReader {
                half: r,
                decoder: FrameDecoder::new(),
                buf: vec![0; READ_CHUNK].into_boxed_slice(),
                traffic: Arc::clone(&traffic),
            },
            writer: FrameWriter { half: w, traffic },
            peer,
            local_addr,
            peer_fingerprint,
            tls_version,
        }
    }

    /// `TLSv1.3` or `TLSv1.2`; `None` for a plain connection.
    pub fn tls_version(&self) -> Option<&'static str> {
        self.tls_version
    }

    pub fn peer(&self) -> &Peer {
        &self.peer
    }

    /// Both ends' socket addresses, for a TCP connection.
    pub fn socket_addrs(&self) -> Option<(SocketAddr, SocketAddr)> {
        Some((self.local_addr?, self.peer.socket_addr()?))
    }

    /// Fingerprint of the peer, when it was checked.
    pub fn peer_fingerprint(&self) -> Option<&Fingerprint> {
        self.peer_fingerprint.as_ref()
    }

    /// Split for concurrent reading and writing.
    pub fn split(self) -> (FrameReader, FrameWriter) {
        (self.reader, self.writer)
    }
}
