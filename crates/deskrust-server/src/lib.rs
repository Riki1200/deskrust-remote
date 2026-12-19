//! Deskflow server: accepts clients and moves the shared keyboard and mouse
//! between them (C++ `Server`, `ClientListener`, `ClientProxy*`).
//!
//! [`state::Server`] decides; this module does the networking: one task
//! per client connection (handshake, keepalive, clipboard reassembly) and
//! one loop that owns the state and feeds it events in order.

pub mod state;

pub use state::{ClientHandle, Notifier, Refusal, Server};

use deskrust_config::ServerConfig;
use deskrust_ipc::{ConnectionState, CoreEvent};
use deskrust_net::traffic::Traffic;
use deskrust_net::{BoxIo, FrameReader, FrameWriter, Listener, NetError, Peer, ServerSecurity};
use deskrust_platform::{ServerScreen, ServerScreenEvent};
use deskrust_protocol::about::{About, Link};
use deskrust_protocol::clipboard::{Assembler, ClipboardData, Outbox, Progress};
use deskrust_protocol::hello::{
    CLIENT_MIN_MINOR, Hello, HelloBack, NetworkProtocol, PROTOCOL_MAJOR, PROTOCOL_MINOR,
};
use deskrust_protocol::message::{ClipboardId, Message, ScreenInfo};
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::error::TryRecvError;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

/// Keepalive period (C++ `kKeepAliveRate`), for reference: Deskflow's
/// default.
pub const KEEP_ALIVE_RATE: Duration = Duration::from_secs(3);
/// Our keepalive period when the settings set no heartbeat: a lost client
/// is noticed in about three seconds, and the client, told through the
/// standard `HEARTBEAT` option (Deskflow clients read it too), notices a
/// lost server as fast.
pub const DEFAULT_KEEP_ALIVE: Duration = Duration::from_secs(1);

/// The keepalive period: the settings' heartbeat, or [`DEFAULT_KEEP_ALIVE`].
#[must_use]
pub fn keep_alive_rate(config: &ServerConfig) -> Duration {
    config
        .global_options
        .get(&deskrust_protocol::options::HEARTBEAT)
        .and_then(|&ms| u64::try_from(ms).ok())
        .filter(|&ms| ms > 0)
        .map_or(DEFAULT_KEEP_ALIVE, Duration::from_millis)
}
/// Missed keepalives before a client is dropped (C++ `kKeepAlivesUntilDeath`).
pub const KEEP_ALIVES_UNTIL_DEATH: u32 = 3;
/// Largest clipboard accepted from a client.
const MAX_CLIPBOARD: usize = 64 << 20;

/// How the server listens.
#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub address: SocketAddr,
    pub security: ServerSecurity,
    pub protocol: NetworkProtocol,
    /// TLS plus hello/info exchange.
    pub handshake_timeout: Duration,
}

/// A connection, from the client task to the server loop.
#[derive(Debug)]
enum FromClient {
    Ready {
        conn: u64,
        name: String,
        info: ScreenInfo,
        tx: UnboundedSender<Message>,
        refuse: tokio::sync::oneshot::Sender<Option<Message>>,
        meta: PeerMeta,
    },
    Info(u64, ScreenInfo),
    Grab(u64, ClipboardId, u32),
    Clipboard(u64, ClipboardId, u32, ClipboardData),
    /// What a DeskRust client says about itself.
    About(u64, About),
    Gone(u64),
}

/// What the activity page shows about a client besides its screen.
#[derive(Debug, Clone)]
struct PeerMeta {
    address: String,
    transport: deskrust_ipc::Transport,
    tls: String,
    minor: u16,
    traffic: std::sync::Arc<Traffic>,
    /// How this computer reaches the client.
    link: Link,
    interface: String,
    /// What the client says about itself (DeskRust clients only).
    about: Option<About>,
    /// To answer its about with ours.
    tx: UnboundedSender<Message>,
}

/// How often this computer's about is read again (the battery changes).
const ABOUT_EVERY: Duration = Duration::from_secs(60);

/// This computer's about, read now and every [`ABOUT_EVERY`], off the
/// async threads. Ends when the receiver is gone.
fn about_feed() -> tokio::sync::watch::Receiver<About> {
    let (tx, rx) = tokio::sync::watch::channel(About::default());
    tokio::spawn(async move {
        loop {
            let read = tokio::task::spawn_blocking(deskrust_platform::about::this_computer).await;
            if read.is_ok_and(|about| tx.send(about).is_err()) {
                return;
            }
            tokio::time::sleep(ABOUT_EVERY).await;
        }
    });
    rx
}

/// How this computer reaches a peer: Bluetooth, or the interface holding
/// the connection's local address.
async fn link_for(peer: &Peer, addrs: Option<(SocketAddr, SocketAddr)>) -> (Link, String) {
    if peer.is_bluetooth() {
        return (Link::Bluetooth, String::new());
    }
    let Some((local, _)) = addrs else {
        return (Link::Unknown, String::new());
    };
    tokio::task::spawn_blocking(move || deskrust_platform::about::link_of(local.ip()))
        .await
        .unwrap_or_default()
}

/// How often the core sends the activity page its picture, when it changed.
const STATS_EVERY: Duration = Duration::from_millis(500);
/// Sent this often even unchanged, so the page knows the core is alive.
const STATS_AT_LEAST_EVERY: Duration = Duration::from_secs(2);

fn flow(c: deskrust_net::traffic::Counts) -> deskrust_ipc::Flow {
    deskrust_ipc::Flow {
        bytes: c.bytes,
        mouse: c.mouse,
        keys: c.keys,
        clipboard: c.clipboard,
        other: c.other,
    }
}

/// Our about for one client: this computer, the screen it shares and the
/// link as seen from our side.
fn our_about<S: ServerScreen>(server: &Server<S>, meta: &PeerMeta, about: &About) -> Message {
    let me = server.primary_name().to_owned();
    let shape = server.screen_shape(&me);
    let mut ours = about.clone();
    ours.link = meta.link;
    ours.interface = meta.interface.clone();
    ours.width = shape.width;
    ours.height = shape.height;
    ours.name = me;
    fill_monitors(server, &mut ours);
    Message::Unknown {
        code: deskrust_protocol::about::ABOUT,
        payload: ours.encode(),
    }
}

/// What the screen knows when the system query did not (Wayland): the
/// monitors and the keyboard layout.
fn fill_monitors<S: ServerScreen>(server: &Server<S>, about: &mut About) {
    if about.screens.is_empty() {
        about.use_monitors(server.primary_monitors());
    }
    if about.keyboard.is_empty() {
        about.keyboard = server.primary_keyboard_layout();
    }
}

fn server_stats<S: ServerScreen>(
    server: &Server<S>,
    peers: &std::collections::HashMap<String, (Instant, PeerMeta)>,
    about: &About,
) -> deskrust_ipc::Stats {
    let me = server.primary_name().to_owned();
    let own = server.screen_shape(&me);
    let mut about = about.clone();
    about.width = own.width;
    about.height = own.height;
    about.name.clone_from(&me);
    fill_monitors(server, &mut about);
    let (x, y) = server.cursor();
    let mut list: Vec<deskrust_ipc::PeerStats> = peers
        .iter()
        .map(|(name, (since, m))| {
            let shape = server.screen_shape(name);
            deskrust_ipc::PeerStats {
                name: name.clone(),
                address: m.address.clone(),
                transport: Some(m.transport),
                tls: m.tls.clone(),
                protocol_minor: m.minor,
                width: shape.width,
                height: shape.height,
                connected_secs: since.elapsed().as_secs(),
                rtt_ms: m
                    .traffic
                    .round_trip()
                    .map(|d| u32::try_from(d.as_millis()).unwrap_or(u32::MAX)),
                received: flow(m.traffic.received()),
                sent: flow(m.traffic.sent()),
                about: m.about.clone(),
                link: m.link,
                interface: m.interface.clone(),
            }
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    deskrust_ipc::Stats {
        role: deskrust_ipc::Role::Server,
        name: me,
        width: own.width,
        height: own.height,
        cursor: Some(deskrust_ipc::CursorStats {
            screen: server.active().to_owned(),
            x,
            y,
        }),
        peers: list,
        about: Some(about),
    }
}

/// Listen and serve until the screen's event stream ends or `stop` fires.
///
/// # Errors
/// The address cannot be bound.
pub async fn run_server<S: ServerScreen>(
    config: ServerConfig,
    name: &str,
    screen: S,
    screen_events: UnboundedReceiver<ServerScreenEvent>,
    options: ServerOptions,
    notify: Notifier,
) -> Result<(), NetError> {
    run_server_with(config, name, screen, screen_events, options, None, notify).await
}

/// Streams accepted another way than TCP (Bluetooth), each with its peer.
pub type ExtraIncoming = UnboundedReceiver<(BoxIo, Peer)>;

/// [`run_server`], also taking clients from `extra` (Bluetooth). They go
/// through the same TLS, trust check and handshake as TCP clients.
///
/// # Errors
/// The address cannot be bound.
pub async fn run_server_with<S: ServerScreen>(
    config: ServerConfig,
    name: &str,
    screen: S,
    mut screen_events: UnboundedReceiver<ServerScreenEvent>,
    options: ServerOptions,
    mut extra: Option<ExtraIncoming>,
    notify: Notifier,
) -> Result<(), NetError> {
    let listener = Listener::bind(options.address, &options.security).await?;
    log::info!(
        "started server, waiting for clients on {}",
        listener.local_addr()?
    );
    notify(CoreEvent::ConnectionState(ConnectionState::Listening));
    // Sent to protocol 1.8 clients, which warn about layouts they lack.
    let languages: std::sync::Arc<str> = screen.languages().concat().into();
    if !languages.is_empty() {
        log::debug!("keyboard layouts: {languages}");
    }
    let timing = Timing {
        protocol: options.protocol,
        handshake: options.handshake_timeout,
        keep_alive: keep_alive_rate(&config),
    };
    let mut server = Server::new(config, name, screen, notify.clone());

    let (from_tx, mut from_rx) = mpsc::unbounded_channel::<FromClient>();
    // Connection id → client name, once adopted.
    let mut names: std::collections::HashMap<u64, String> = std::collections::HashMap::new();
    // Client name → when it connected, and its connection.
    let mut peers: std::collections::HashMap<String, (Instant, PeerMeta)> =
        std::collections::HashMap::new();
    let mut next_conn = 0u64;
    let mut stats_tick = tokio::time::interval(STATS_EVERY);
    stats_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_stats: Option<(deskrust_ipc::Stats, Instant)> = None;
    let mut about = about_feed();

    loop {
        let deadline = server.deadline();
        tokio::select! {
            accepted = listener.accept() => {
                let incoming = match accepted {
                    Ok(i) => i,
                    Err(e) => {
                        log::warn!("accept failed: {e}");
                        continue;
                    }
                };
                next_conn += 1;
                tokio::spawn(client_task(
                    next_conn,
                    incoming,
                    std::sync::Arc::clone(&languages),
                    timing,
                    from_tx.clone(),
                    notify.clone(),
                ));
            }
            Some((io, peer)) = next_extra(&mut extra) => {
                next_conn += 1;
                tokio::spawn(client_task(
                    next_conn,
                    listener.incoming_from(io, peer),
                    std::sync::Arc::clone(&languages),
                    timing,
                    from_tx.clone(),
                    notify.clone(),
                ));
            }
            Some(msg) = from_rx.recv() => match msg {
                FromClient::Ready { conn, name, info, tx, refuse, meta } => {
                    match server.add_client(&name, ClientHandle { tx, info }) {
                        Ok(canonical) => {
                            peers.insert(canonical.clone(), (Instant::now(), meta));
                            names.insert(conn, canonical);
                            let _ = refuse.send(None);
                        }
                        Err(Refusal::UnknownClient) => {
                            let _ = refuse.send(Some(Message::UnknownClient));
                        }
                        Err(Refusal::AlreadyConnected) => {
                            let _ = refuse.send(Some(Message::Busy));
                        }
                    }
                }
                FromClient::Info(conn, info) => {
                    if let Some(n) = names.get(&conn) {
                        server.client_info(&n.clone(), info);
                    }
                }
                FromClient::Grab(conn, id, seq) => {
                    if let Some(n) = names.get(&conn) {
                        server.client_grab_clipboard(&n.clone(), id, seq);
                    }
                }
                FromClient::Clipboard(conn, id, seq, data) => {
                    if let Some(n) = names.get(&conn) {
                        server.client_clipboard(&n.clone(), id, seq, data);
                    }
                }
                FromClient::About(conn, theirs) => {
                    if let Some((_, meta)) = names.get(&conn).and_then(|n| peers.get_mut(n)) {
                        meta.about = Some(theirs);
                        let _ = meta.tx.send(our_about(&server, meta, &about.borrow()));
                    }
                }
                FromClient::Gone(conn) => {
                    if let Some(n) = names.remove(&conn) {
                        peers.remove(&n);
                        server.remove_client(&n);
                    }
                }
            },
            event = screen_events.recv() => match event {
                Some(event) => server.on_event(event, Instant::now()),
                None => {
                    log::info!("the server screen closed");
                    break;
                }
            },
            () = sleep_until(deadline) => server.on_timer(Instant::now()),
            // This computer was read again (the first time can take a
            // moment): the DeskRust clients get the new picture.
            Ok(()) = about.changed() => {
                let now = about.borrow_and_update().clone();
                for (_, meta) in peers.values().filter(|(_, m)| m.about.is_some()) {
                    let _ = meta.tx.send(our_about(&server, meta, &now));
                }
            }
            _ = stats_tick.tick() => {
                let stats = server_stats(&server, &peers, &about.borrow());
                let due = last_stats.as_ref().is_none_or(|(s, at)| {
                    *s != stats || at.elapsed() >= STATS_AT_LEAST_EVERY
                });
                if due {
                    notify(CoreEvent::Stats(Box::new(stats.clone())));
                    last_stats = Some((stats, Instant::now()));
                }
            }
        }
    }
    server.primary().disable();
    Ok(())
}

/// The next extra stream; never, without a source or once it closed.
async fn next_extra(extra: &mut Option<ExtraIncoming>) -> Option<(BoxIo, Peer)> {
    match extra {
        Some(rx) => match rx.recv().await {
            Some(v) => Some(v),
            None => {
                *extra = None;
                std::future::pending().await
            }
        },
        None => std::future::pending().await,
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d.into()).await,
        None => std::future::pending().await,
    }
}

/// The other side hung up before saying anything: a reachability probe.
fn closed_early(e: &NetError) -> bool {
    use std::io::ErrorKind as K;
    match e {
        NetError::Io(io) => matches!(
            io.kind(),
            K::UnexpectedEof | K::ConnectionReset | K::ConnectionAborted | K::BrokenPipe
        ),
        _ => false,
    }
}

/// How a connection is set up and kept.
#[derive(Debug, Clone, Copy)]
struct Timing {
    protocol: NetworkProtocol,
    /// For TLS and the hello.
    handshake: Duration,
    /// Keepalive period; three missed and the client is gone.
    keep_alive: Duration,
}

async fn client_task(
    conn: u64,
    incoming: deskrust_net::Incoming,
    languages: std::sync::Arc<str>,
    timing: Timing,
    to_server: UnboundedSender<FromClient>,
    notify: Notifier,
) {
    let Timing {
        protocol,
        handshake: timeout,
        keep_alive,
    } = timing;
    let peer = incoming.peer().clone();
    // Logged once the handshake works: a client checking whether the
    // network reaches us again opens and closes a connection every few
    // seconds, and those would fill the log.
    log::debug!("connection from {peer}");
    let connection = match incoming.handshake(timeout).await {
        Ok(c) => c,
        Err(NetError::UntrustedPeer { fingerprint }) => {
            log::warn!(
                "client {peer} is not trusted: fingerprint {}",
                fingerprint.to_hex(true)
            );
            notify(CoreEvent::PeerFingerprint(fingerprint.to_hex(false)));
            return;
        }
        Err(e) if closed_early(&e) => {
            log::debug!("client {peer} closed before the handshake: {e}");
            return;
        }
        Err(e) => {
            log::warn!("client {peer}: {e}");
            return;
        }
    };
    log::info!("accepted client connection from {peer}");
    if let Some(fp) = connection.peer_fingerprint() {
        notify(CoreEvent::PeerFingerprint(fp.to_hex(false)));
    }
    if let Some(v) = connection.tls_version() {
        notify(CoreEvent::SecureSocket(v.to_owned()));
    }
    let lost = deskrust_net::netwatch::path_lost(
        connection.socket_addrs(),
        deskrust_net::netwatch::Watch::Address,
    );
    let tls = connection.tls_version().unwrap_or_default().to_owned();
    let (link, interface) = link_for(&peer, connection.socket_addrs()).await;
    let (mut reader, mut writer) = connection.split();
    let traffic = std::sync::Arc::clone(reader.traffic());
    let (name, minor, info) =
        match tokio::time::timeout(timeout, handshake(&mut reader, &mut writer, protocol)).await {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => {
                log::warn!("client {peer}: {e}");
                let _ = writer.shutdown().await;
                return;
            }
            Err(_) => {
                log::warn!("client {peer} did not finish the handshake in time");
                let _ = writer.shutdown().await;
                return;
            }
        };

    let (tx, rx) = mpsc::unbounded_channel();
    let (refuse_tx, refuse_rx) = tokio::sync::oneshot::channel();
    if to_server
        .send(FromClient::Ready {
            conn,
            name: name.clone(),
            info,
            tx: tx.clone(),
            refuse: refuse_tx,
            meta: PeerMeta {
                address: peer.to_string(),
                transport: if peer.is_bluetooth() {
                    deskrust_ipc::Transport::Bluetooth
                } else {
                    deskrust_ipc::Transport::Network
                },
                tls,
                minor,
                traffic,
                link,
                interface,
                about: None,
                tx,
            },
        })
        .is_err()
    {
        return;
    }
    if let Ok(Some(refusal)) = refuse_rx.await {
        let _ = writer.send_message(&refusal, minor).await;
        let _ = writer.shutdown().await;
        return;
    }
    // C++ `ClientProxy1_8::synchronizeLanguages`.
    let sync = Message::LanguageSync {
        languages: languages.to_string(),
    };
    if !languages.is_empty() && minor >= sync.min_minor() {
        let _ = writer.send_message(&sync, minor).await;
    }

    let write = writer_loop(writer, rx, minor, keep_alive);
    let read = reader_loop(conn, &name, reader, minor, keep_alive, &to_server);
    tokio::select! {
        () = write => {}
        () = read => {}
        () = lost => log::info!("client \"{name}\": this computer changed networks"),
    }
    let _ = to_server.send(FromClient::Gone(conn));
}

/// `Hello` → `HelloBack` → `QINF` → `DINF` → `CIAK` (C++ `ClientProxyUnknown`
/// and `ClientProxy1_0::parseHandshakeMessage`).
async fn handshake(
    reader: &mut FrameReader,
    writer: &mut FrameWriter,
    protocol: NetworkProtocol,
) -> Result<(String, u16, ScreenInfo), String> {
    writer
        .send_frame(&Hello::current(protocol).encode())
        .await
        .map_err(|e| e.to_string())?;
    let frame = reader
        .next_frame()
        .await
        .map_err(|e| e.to_string())?
        .ok_or("closed before saying hello")?;
    let back = HelloBack::decode(&frame).map_err(|e| format!("bad hello: {e}"))?;
    if back.protocol != protocol {
        let _ = writer.send_message(&Message::Bad, PROTOCOL_MINOR).await;
        return Err("client speaks a different protocol".into());
    }
    if back.major != PROTOCOL_MAJOR || back.minor > PROTOCOL_MINOR || back.minor < CLIENT_MIN_MINOR
    {
        let _ = writer
            .send_message(
                &Message::Incompatible {
                    major: PROTOCOL_MAJOR,
                    minor: PROTOCOL_MINOR,
                },
                PROTOCOL_MINOR,
            )
            .await;
        return Err(format!(
            "client \"{}\" has incompatible version {}.{}",
            back.name, back.major, back.minor
        ));
    }
    let minor = back.minor;
    writer
        .send_message(&Message::QueryInfo, minor)
        .await
        .map_err(|e| e.to_string())?;
    loop {
        match reader.next_message(minor).await {
            Ok(Some(Message::Info(info))) => {
                writer
                    .send_message(&Message::InfoAck, minor)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok((back.name, minor, info));
            }
            Ok(Some(Message::Noop | Message::KeepAlive)) => {}
            Ok(Some(other)) => return Err(format!("unexpected {other:?} during handshake")),
            Ok(None) => return Err("closed during handshake".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Sends what the server queues for one client. Input goes before
/// clipboard chunks (see [`Outbox`]), so a large clipboard never holds the
/// mouse back.
async fn writer_loop(
    mut writer: FrameWriter,
    mut rx: UnboundedReceiver<Message>,
    minor: u16,
    keep_alive: Duration,
) {
    // Every few seconds even while a clipboard is being sent: the client
    // answers each one, and the server drops a client it does not hear from.
    let mut next_keepalive = tokio::time::Instant::now() + keep_alive;
    let mut outbox = Outbox::new();
    let mut open = true;
    loop {
        // Everything already queued, so input can pass clipboard chunks.
        while open {
            match rx.try_recv() {
                Ok(m) => outbox.push(m),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    open = false;
                    // Removed by the server: no point finishing a clipboard.
                    outbox.drop_bulk();
                }
            }
        }
        if open && tokio::time::Instant::now() >= next_keepalive {
            // Clients echo it: the answer gives the round trip.
            writer.traffic().ping_sent();
            outbox.push(Message::KeepAlive);
            next_keepalive = tokio::time::Instant::now() + keep_alive;
        }
        let msg = match outbox.pop() {
            Some(m) => m,
            None if !open => {
                let _ = writer.send_message(&Message::Close, minor).await;
                let _ = writer.shutdown().await;
                return;
            }
            None => tokio::select! {
                m = rx.recv() => {
                    match m {
                        Some(m) => outbox.push(m),
                        None => open = false,
                    }
                    continue;
                }
                () = tokio::time::sleep_until(next_keepalive) => continue,
            },
        };
        if msg.min_minor() > minor {
            continue; // e.g. relative moves for a 1.1 client
        }
        if let Err(e) = writer.send_message(&msg, minor).await {
            log::warn!("cannot write to client: {e}");
            return;
        }
    }
}

async fn reader_loop(
    conn: u64,
    name: &str,
    mut reader: FrameReader,
    minor: u16,
    keep_alive: Duration,
    to_server: &UnboundedSender<FromClient>,
) {
    let death = keep_alive * KEEP_ALIVES_UNTIL_DEATH;
    let mut assembler = Assembler::new(MAX_CLIPBOARD);
    loop {
        let msg = match tokio::time::timeout(death, reader.next_message(minor)).await {
            Err(_) => {
                log::warn!("client \"{name}\" is dead");
                return;
            }
            Ok(Ok(Some(m))) => m,
            Ok(Ok(None)) => return,
            Ok(Err(e)) => {
                log::warn!("client \"{name}\": {e}");
                return;
            }
        };
        let sent = match msg {
            Message::Info(info) => to_server.send(FromClient::Info(conn, info)),
            Message::GrabClipboard { id, seq } => to_server.send(FromClient::Grab(conn, id, seq)),
            Message::Clipboard {
                id,
                seq,
                mark,
                data,
            } => match assembler.push(id, seq, mark, &data) {
                Progress::Finished {
                    id,
                    seq,
                    data: bytes,
                } => {
                    let (data, warning) = ClipboardData::unmarshal(&bytes);
                    if let Some(w) = warning {
                        log::warn!("clipboard from \"{name}\": {w:?}");
                    }
                    to_server.send(FromClient::Clipboard(conn, id, seq, data))
                }
                Progress::Error(e) => {
                    log::warn!("clipboard from \"{name}\": {e:?}");
                    Ok(())
                }
                Progress::Oversize { announced, limit } => {
                    log::warn!(
                        "clipboard from \"{name}\" is {announced} bytes, over {limit}: dropped"
                    );
                    Ok(())
                }
                Progress::Started | Progress::InProgress => Ok(()),
            },
            Message::Noop | Message::KeepAlive => Ok(()),
            Message::Unknown { code, payload } if code == deskrust_protocol::about::ABOUT => {
                match About::decode(&payload) {
                    Some(about) => to_server.send(FromClient::About(conn, about)),
                    None => Ok(()),
                }
            }
            other => {
                log::debug!("client \"{name}\" sent {other:?}");
                Ok(())
            }
        };
        if sent.is_err() {
            return;
        }
    }
}
