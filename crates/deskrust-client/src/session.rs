//! One connection to a server, from hello to disconnect (C++ `Client` and
//! `ServerProxy`).

use crate::modifiers::ModifierMap;
use crate::{Notifier, ScrollSettings};
use deskrust_ipc::{ConnectionRefusal, ConnectionState, CoreEvent};
use deskrust_net::{Connection, FrameReader, FrameWriter, NetError};
use deskrust_platform::{ClientScreen, ScreenEvent};
use deskrust_protocol::about::{About, Link};
use deskrust_protocol::clipboard::{self, Assembler, ClipboardData, Outbox, Progress};
use deskrust_protocol::hello::{ClientNegotiation, PROTOCOL_MAJOR, negotiate_client};
use deskrust_protocol::message::{CLIPBOARD_COUNT, ClipboardId};
use deskrust_protocol::options::{self, OptionId, OptionValue};
use deskrust_protocol::{Hello, HelloBack, Message, ScreenInfo};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::Instant;

/// Keep-alive period until the server says otherwise (`kKeepAliveRate`).
pub const KEEP_ALIVE_RATE: Duration = Duration::from_secs(3);
/// Missed keep-alives before the server is declared dead.
pub const KEEP_ALIVES_UNTIL_DEATH: u32 = 3;

/// What a session needs besides the connection.
#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// This computer's name, as the server's layout knows it.
    pub name: String,
    pub scroll: ScrollSettings,
    /// How long to wait for the server's hello.
    pub hello_timeout: Duration,
    /// How this computer's keyboard behaves; its own choice, not the
    /// server's.
    pub keyboard: KeyboardSettings,
}

impl SessionConfig {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            scroll: ScrollSettings::default(),
            hello_timeout: Duration::from_secs(30),
            keyboard: KeyboardSettings::default(),
        }
    }
}

/// How a Mac takes a PC keyboard's Ctrl, Windows and Alt keys, when the
/// server is not a Mac. Whichever it is, the server's own modifier
/// remapping is not used on a Mac: the Mac decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacModifiers {
    /// As this Mac's own settings say (System Settings → Keyboard →
    /// Keyboard Shortcuts → Modifier Keys), read when the core starts.
    /// Unchanged, it is how macOS takes any PC keyboard: Ctrl is Control,
    /// the Windows key Command, Alt Option.
    System(ModifierMap),
    /// Ctrl works as Command, the Windows key as Control.
    CtrlAsCommand,
    /// By position, as on a Mac keyboard: Alt is Command, the Windows key
    /// Option, Ctrl Control.
    ByPosition,
}

impl MacModifiers {
    /// `system`, `ctrl-command` or `position` (`client/macModifiers`);
    /// anything else is `system`. `system_pairs` are this Mac's settings.
    #[must_use]
    pub fn from_setting(value: &str, system_pairs: &[(i32, i32)]) -> Self {
        match value {
            "ctrl-command" => Self::CtrlAsCommand,
            "position" => Self::ByPosition,
            _ => Self::System(ModifierMap::from_pairs(system_pairs)),
        }
    }

    /// The remapping to apply.
    #[must_use]
    pub fn map(self) -> ModifierMap {
        match self {
            Self::System(m) => m,
            Self::CtrlAsCommand => ModifierMap::ctrl_as_command(),
            Self::ByPosition => ModifierMap::by_position(),
        }
    }
}

/// This computer's keyboard settings, set on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyboardSettings {
    /// Type the server's physical keys with this computer's layout, when
    /// the server says which system it runs (DeskRust servers do).
    pub own_layout: bool,
    /// On a Mac with a server that is not a Mac: how the PC keyboard's
    /// modifiers work.
    pub mac: MacModifiers,
}

impl Default for KeyboardSettings {
    fn default() -> Self {
        Self {
            own_layout: true,
            mac: MacModifiers::System(ModifierMap::default()),
        }
    }
}

/// Why a session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEnd {
    /// The server said goodbye or closed the connection.
    Closed,
    /// The server turned us away during the handshake.
    Refused {
        reason: ConnectionRefusal,
        message: String,
    },
    /// Anything else: protocol error, timeout, I/O.
    Failed(String),
    /// This computer changed networks; reconnect at once.
    NetworkChanged,
}

/// Run a session on an established connection until it ends.
///
/// The screen is enabled once the handshake completes and disabled when the
/// session ends, also if this future is dropped.
pub async fn run_session<S: ClientScreen + ?Sized>(
    conn: Connection,
    screen: &mut S,
    events: &mut UnboundedReceiver<ScreenEvent>,
    config: &SessionConfig,
    notify: &Notifier,
) -> SessionEnd {
    let lost = deskrust_net::netwatch::path_lost(
        conn.socket_addrs(),
        deskrust_net::netwatch::Watch::Route,
    );
    let peer = conn.peer().clone();
    let tls = conn.tls_version().unwrap_or_default().to_owned();
    let (link, interface) = link_for(&peer, conn.socket_addrs()).await;
    let (mut rx, mut tx) = conn.split();
    let minor = match handshake(&mut rx, &mut tx, config).await {
        Ok(minor) => minor,
        Err(end) => return end,
    };
    log::info!("connected to server, protocol 1.{minor}");
    let mut session = Session::new(minor, config.scroll, notify);
    session.keyboard = config.keyboard;
    // Until the server says what it is, type its characters.
    screen.physical_keys(None);
    session.stats_meta = Some(StatsMeta {
        name: config.name.clone(),
        address: peer.to_string(),
        transport: if peer.is_bluetooth() {
            deskrust_ipc::Transport::Bluetooth
        } else {
            deskrust_ipc::Transport::Network
        },
        tls,
        traffic: std::sync::Arc::clone(rx.traffic()),
        since: Instant::now(),
        link,
        interface,
    });
    session.about = Some(about_feed());
    let mut screen = Enabled {
        screen,
        enabled: false,
    };
    let end = tokio::select! {
        end = session.run(&mut rx, &mut tx, &mut screen, events) => end,
        () = lost => {
            log::info!("the network changed");
            SessionEnd::NetworkChanged
        }
    };
    if matches!(end, SessionEnd::Failed(_)) {
        // Best effort, as the C++ does for protocol errors.
        let _ = tx.shutdown().await;
    }
    end
}

async fn handshake(
    rx: &mut FrameReader,
    tx: &mut FrameWriter,
    config: &SessionConfig,
) -> Result<u16, SessionEnd> {
    let frame = match tokio::time::timeout(config.hello_timeout, rx.next_frame()).await {
        Err(_) => return Err(SessionEnd::Failed("server did not say hello".into())),
        Ok(Err(e)) => return Err(SessionEnd::Failed(e.to_string())),
        Ok(Ok(None)) => return Err(SessionEnd::Closed),
        Ok(Ok(Some(f))) => f,
    };
    let Ok(hello) = Hello::decode(&frame) else {
        return Err(SessionEnd::Failed(
            "got invalid hello message from server".into(),
        ));
    };
    let ClientNegotiation::Use(minor) = negotiate_client(&hello) else {
        return Err(SessionEnd::Failed(format!(
            "server has incompatible version {}.{}",
            hello.major, hello.minor
        )));
    };
    let back = HelloBack {
        protocol: hello.protocol,
        major: PROTOCOL_MAJOR,
        minor,
        name: config.name.clone(),
    };
    tx.send_frame(&back.encode()).await.map_err(fail)?;
    Ok(minor)
}

fn fail(e: NetError) -> SessionEnd {
    SessionEnd::Failed(e.to_string())
}

/// Disables the screen on drop if it was enabled.
struct Enabled<'a, S: ClientScreen + ?Sized> {
    screen: &'a mut S,
    enabled: bool,
}

impl<S: ClientScreen + ?Sized> Enabled<'_, S> {
    fn enable(&mut self) {
        if !self.enabled {
            self.screen.enable();
            self.enabled = true;
        }
    }
}

impl<S: ClientScreen + ?Sized> Drop for Enabled<'_, S> {
    fn drop(&mut self) {
        if self.enabled {
            self.screen.disable();
        }
    }
}

struct Session<'n> {
    minor: u16,
    notify: &'n Notifier,
    scroll: ScrollSettings,
    ready: bool,
    active: bool,
    seq: u32,
    ignore_mouse: bool,
    pending_move: Option<(i32, i32)>,
    pending_rel: Option<(i32, i32)>,
    death_after: Option<Duration>,
    deadline: Option<Instant>,
    /// The server's modifier remapping (`DSOP`).
    modifiers: ModifierMap,
    keyboard: KeyboardSettings,
    /// The server's system, once it says (DeskRust servers only).
    server_system: Option<deskrust_protocol::about::System>,
    clipboard_enabled: bool,
    /// Limit in KiB, as the server sends it.
    clipboard_max_kib: u64,
    assembler: Assembler,
    own: [bool; CLIPBOARD_COUNT as usize],
    sent: [Option<Vec<u8>>; CLIPBOARD_COUNT as usize],
    /// Clipboard chunks still to send, one per turn of the loop when
    /// nothing else is waiting, so input is never held back by them.
    outbox: Outbox,
    relative_moves: bool,
    restore: Option<(i32, i32)>,
    oversize_logged: bool,
    stats_meta: Option<StatsMeta>,
    last_stats: Option<(deskrust_ipc::Stats, Instant)>,
    /// This computer's about, refreshed every minute.
    about: Option<tokio::sync::watch::Receiver<About>>,
    /// The server is DeskRust Remote and reads our about.
    about_wanted: bool,
    /// What the server says about itself.
    server_about: Option<About>,
}

enum Flow {
    Continue,
    End(SessionEnd),
}

/// How often the activity page gets a picture of the session, when it
/// changed.
const STATS_EVERY: Duration = Duration::from_millis(500);
/// Sent this often even unchanged, so the page knows the core is alive.
const STATS_AT_LEAST_EVERY: Duration = Duration::from_secs(2);

/// What the activity page shows about the connection to the server.
struct StatsMeta {
    /// This computer's screen name.
    name: String,
    address: String,
    transport: deskrust_ipc::Transport,
    tls: String,
    traffic: std::sync::Arc<deskrust_net::traffic::Traffic>,
    since: Instant,
    /// How this computer reaches the server.
    link: Link,
    interface: String,
}

/// How often our about goes to the server again (the battery changes).
const ABOUT_EVERY: Duration = Duration::from_secs(60);

/// How this computer types the server's keys, for its about.
fn typing_mode(keyboard: KeyboardSettings) -> String {
    use deskrust_protocol::about::{
        System, TYPING_CHARS, TYPING_CMD, TYPING_MAC, TYPING_OWN, TYPING_POS,
    };
    let mut mode = if keyboard.own_layout {
        TYPING_OWN
    } else {
        TYPING_CHARS
    }
    .to_owned();
    if System::this() == System::MacOs {
        mode.push_str(match keyboard.mac {
            MacModifiers::System(_) => TYPING_MAC,
            MacModifiers::CtrlAsCommand => TYPING_CMD,
            MacModifiers::ByPosition => TYPING_POS,
        });
    }
    mode
}

/// Say how this computer types the server's keys, once per server.
fn log_keyboard(keyboard: KeyboardSettings, server: deskrust_protocol::about::System) {
    use deskrust_protocol::about::System;
    let layout = if keyboard.own_layout {
        "this computer's keyboard layout"
    } else {
        "the characters the server sends"
    };
    if System::this() == System::MacOs {
        let ctrl = if server == System::MacOs {
            "the server is a Mac too, Command stays Command"
        } else {
            match keyboard.mac {
                MacModifiers::System(m) if m == ModifierMap::default() => {
                    "modifiers as on any PC keyboard on a Mac: Ctrl is Control, Windows is Command, Alt is Option"
                }
                MacModifiers::System(_) => "modifiers as this Mac's Modifier Keys settings say",
                MacModifiers::CtrlAsCommand => "Ctrl works as Command, Windows as Control",
                MacModifiers::ByPosition => {
                    "modifiers by position: Alt is Command, Windows is Option, Ctrl is Control"
                }
            }
        };
        log::info!("keyboard: typing with {layout}; {ctrl}");
    } else {
        log::info!("keyboard: typing with {layout}");
    }
}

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

/// How this computer reaches the server: Bluetooth, or the interface
/// holding the connection's local address.
async fn link_for(
    peer: &deskrust_net::Peer,
    addrs: Option<(std::net::SocketAddr, std::net::SocketAddr)>,
) -> (Link, String) {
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

fn flow_of(c: deskrust_net::traffic::Counts) -> deskrust_ipc::Flow {
    deskrust_ipc::Flow {
        bytes: c.bytes,
        mouse: c.mouse,
        keys: c.keys,
        clipboard: c.clipboard,
        other: c.other,
    }
}

impl<'n> Session<'n> {
    fn new(minor: u16, scroll: ScrollSettings, notify: &'n Notifier) -> Self {
        let max_kib = u64::from(i32::MAX as u32);
        let mut s = Self {
            minor,
            notify,
            scroll,
            ready: false,
            active: false,
            seq: 0,
            ignore_mouse: false,
            pending_move: None,
            pending_rel: None,
            death_after: None,
            deadline: None,
            modifiers: ModifierMap::default(),
            keyboard: KeyboardSettings::default(),
            server_system: None,
            clipboard_enabled: true,
            clipboard_max_kib: max_kib,
            assembler: Assembler::new(limit_bytes(max_kib)),
            own: [false; CLIPBOARD_COUNT as usize],
            sent: [None, None],
            outbox: Outbox::new(),
            relative_moves: false,
            restore: None,
            oversize_logged: false,
            stats_meta: None,
            last_stats: None,
            about: None,
            about_wanted: false,
            server_about: None,
        };
        s.set_keep_alive(KEEP_ALIVE_RATE.as_secs_f64());
        s
    }

    fn set_keep_alive(&mut self, rate_secs: f64) {
        self.death_after = (rate_secs > 0.0)
            .then(|| Duration::from_secs_f64(rate_secs * f64::from(KEEP_ALIVES_UNTIL_DEATH)));
        self.reset_alarm();
    }

    fn reset_alarm(&mut self) {
        self.deadline = self.death_after.map(|d| Instant::now() + d);
    }

    async fn run<S: ClientScreen + ?Sized>(
        &mut self,
        rx: &mut FrameReader,
        tx: &mut FrameWriter,
        screen: &mut Enabled<'_, S>,
        events: &mut UnboundedReceiver<ScreenEvent>,
    ) -> SessionEnd {
        let mut stats_tick = tokio::time::interval(STATS_EVERY);
        stats_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // The first tick is due at once: our about goes as soon as the
        // server says it reads it.
        let mut about_tick = tokio::time::interval(ABOUT_EVERY);
        about_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Reading this computer can take a moment (a Mac runs `pmset`):
        // when it is done, the server hears at once, not a minute later.
        let mut fresh = self.about.clone();
        loop {
            let about_wanted = self.about_wanted;
            let deadline = self.deadline;
            let alarm = async move {
                match deadline {
                    Some(d) => tokio::time::sleep_until(d).await,
                    None => std::future::pending().await,
                }
            };
            let sending = !self.outbox.is_empty();
            let flow = tokio::select! {
                // Messages from the server and local events first; a
                // clipboard chunk only when neither is waiting.
                biased;
                frame = rx.next_frame() => match frame {
                    Ok(Some(frame)) => self.on_frame(&frame, rx.has_buffered_frame(), tx, screen).await,
                    Ok(None) => Ok(Flow::End(SessionEnd::Closed)),
                    Err(e) => Ok(Flow::End(fail(e))),
                },
                Some(event) = events.recv() => self.on_screen_event(event, tx, screen.screen).await,
                () = alarm => {
                    log::warn!("server is dead");
                    Ok(Flow::End(SessionEnd::Failed("server is not responding".into())))
                }
                _ = stats_tick.tick() => {
                    self.send_stats(screen.screen);
                    Ok(Flow::Continue)
                }
                _ = about_tick.tick(), if about_wanted => self.send_about(tx, screen.screen).await,
                Ok(()) = async {
                    match fresh.as_mut() {
                        Some(r) => r.changed().await,
                        None => std::future::pending().await,
                    }
                }, if about_wanted => self.send_about(tx, screen.screen).await,
                () = std::future::ready(()), if sending => self.send_next_chunk(tx).await,
            };
            match flow {
                Ok(Flow::Continue) => {}
                Ok(Flow::End(end)) => return end,
                Err(e) => return fail(e),
            }
            if !rx.has_buffered_frame() {
                self.flush_mouse(screen.screen);
            }
        }
    }

    async fn on_frame<S: ClientScreen + ?Sized>(
        &mut self,
        frame: &[u8],
        more_buffered: bool,
        tx: &mut FrameWriter,
        screen: &mut Enabled<'_, S>,
    ) -> Result<Flow, NetError> {
        let msg = match Message::decode(frame, self.minor) {
            Ok(m) => m,
            Err(e) => {
                log::error!("protocol error from server: {e}");
                let _ = tx.send_message(&Message::Bad, self.minor).await;
                return Ok(Flow::End(SessionEnd::Failed(
                    "invalid message from server".into(),
                )));
            }
        };
        if !self.ready {
            return self.on_handshake_message(msg, tx, screen).await;
        }
        if !matches!(
            msg,
            Message::MouseMove { .. } | Message::MouseRelMove { .. }
        ) {
            self.flush_mouse(screen.screen);
        }
        let screen = &mut *screen.screen;
        match msg {
            Message::MouseMove { x, y } => {
                if self.ignore_mouse {
                    return Ok(Flow::Continue);
                }
                let (x, y) = (i32::from(x), i32::from(y));
                if more_buffered || self.pending_move.is_some() {
                    // More input is already here: keep only the last position.
                    self.pending_rel = None;
                    self.pending_move = Some((x, y));
                } else {
                    screen.mouse_move(x, y);
                }
            }
            Message::MouseRelMove { dx, dy } => {
                if self.ignore_mouse {
                    return Ok(Flow::Continue);
                }
                let (dx, dy) = (i32::from(dx), i32::from(dy));
                if more_buffered || self.pending_rel.is_some() {
                    let (px, py) = self.pending_rel.unwrap_or((0, 0));
                    self.pending_rel = Some((px + dx, py + dy));
                } else {
                    screen.mouse_relative_move(dx, dy);
                }
            }
            Message::MouseWheel { x_delta, y_delta } => {
                let (x, y) = self.scroll.apply(i32::from(x_delta), i32::from(y_delta));
                screen.mouse_wheel(x, y);
            }
            Message::MouseDown { button } => screen.mouse_down(button),
            Message::MouseUp { button } => screen.mouse_up(button),
            Message::KeyDown {
                key,
                mask,
                button,
                language,
            } => {
                let (key, mask) = self.translate(key, mask);
                screen.key_down(key, mask, button, &language);
            }
            Message::KeyRepeat {
                key,
                mask,
                count,
                button,
                language,
            } => {
                let (key, mask) = self.translate(key, mask);
                screen.key_repeat(key, mask, count, button, &language);
            }
            Message::KeyUp { key, mask, button } => {
                let (key, mask) = self.translate(key, mask);
                screen.key_up(key, mask, button);
            }
            Message::Enter { x, y, seq, mask } => {
                self.pending_move = None;
                self.pending_rel = None;
                self.seq = seq;
                self.active = true;
                let (x, y) = match (self.relative_moves, self.restore) {
                    (true, Some(pos)) => pos,
                    _ => (i32::from(x), i32::from(y)),
                };
                log::info!("the server's mouse came in at {x},{y}");
                screen.mouse_move(x, y);
                screen.enter(u32::from(mask));
            }
            Message::Leave => {
                if self.relative_moves {
                    self.restore = Some(screen.cursor_pos());
                }
                self.active = false;
                screen.leave();
                if self.clipboard_enabled {
                    for id in 0..CLIPBOARD_COUNT {
                        if self.own[usize::from(id)] {
                            self.queue_clipboard(id, screen);
                        }
                    }
                }
            }
            Message::GrabClipboard { id, .. } => {
                if id < CLIPBOARD_COUNT {
                    screen.grab_clipboard(id);
                    self.own[usize::from(id)] = false;
                    self.sent[usize::from(id)] = None;
                }
            }
            Message::Clipboard {
                id,
                seq,
                mark,
                data,
            } => {
                if let Some(end) = self.on_clipboard_chunk(id, seq, mark, &data, screen) {
                    return Ok(Flow::End(end));
                }
            }
            Message::ScreenSaver { active } => screen.screensaver(active),
            Message::LanguageSync { languages } => self.check_languages(&languages, screen),
            other => return self.on_common(other, tx, screen).await,
        }
        Ok(Flow::Continue)
    }

    /// Before the server's `DSOP`: only setup messages, as the C++ parser
    /// for that phase.
    async fn on_handshake_message<S: ClientScreen + ?Sized>(
        &mut self,
        msg: Message,
        tx: &mut FrameWriter,
        screen: &mut Enabled<'_, S>,
    ) -> Result<Flow, NetError> {
        let refused = |reason, message: &str| {
            log::error!("{message}");
            Ok(Flow::End(SessionEnd::Refused {
                reason,
                message: message.into(),
            }))
        };
        match msg {
            Message::SetOptions(pairs) => {
                self.set_options(&pairs, screen.screen);
                self.ready = true;
                screen.enable();
                if self.relative_moves && self.restore.is_none() {
                    self.restore = Some(screen.screen.cursor_pos());
                }
                (self.notify)(CoreEvent::ConnectionState(ConnectionState::Connected));
                Ok(Flow::Continue)
            }
            Message::Incompatible { major, minor } => refused(
                ConnectionRefusal::IncompatibleVersion,
                &format!("server has incompatible version {major}.{minor}"),
            ),
            Message::Busy => refused(
                ConnectionRefusal::AlreadyConnected,
                "server already has a connected client with our name",
            ),
            Message::UnknownClient => refused(
                ConnectionRefusal::UnknownClient,
                "server refused client with our name",
            ),
            Message::Bad => refused(
                ConnectionRefusal::ProtocolError,
                "server reported a protocol error",
            ),
            Message::LanguageSync { languages } => {
                self.check_languages(&languages, screen.screen);
                Ok(Flow::Continue)
            }
            Message::QueryInfo
            | Message::InfoAck
            | Message::ResetOptions
            | Message::KeepAlive
            | Message::Noop
            | Message::Close => self.on_common(msg, tx, screen.screen).await,
            other => {
                log::debug!(
                    "ignoring {:?} before handshake end",
                    code_of(&other, self.minor)
                );
                Ok(Flow::Continue)
            }
        }
    }

    /// Messages handled the same way in both phases.
    async fn on_common<S: ClientScreen + ?Sized>(
        &mut self,
        msg: Message,
        tx: &mut FrameWriter,
        screen: &mut S,
    ) -> Result<Flow, NetError> {
        match msg {
            Message::QueryInfo => self.send_info(tx, screen).await?,
            Message::InfoAck => self.ignore_mouse = false,
            Message::ResetOptions => {
                screen.reset_options();
                self.set_keep_alive(KEEP_ALIVE_RATE.as_secs_f64());
                self.modifiers = ModifierMap::default();
                self.relative_moves = false;
                self.restore = None;
            }
            Message::SetOptions(pairs) => self.set_options(&pairs, screen),
            Message::KeepAlive => {
                tx.send_message(&Message::KeepAlive, self.minor).await?;
                self.reset_alarm();
            }
            Message::Close => return Ok(Flow::End(SessionEnd::Closed)),
            Message::Bad => {
                log::error!("server disconnected due to a protocol error");
                return Ok(Flow::End(SessionEnd::Failed(
                    "server reported a protocol error".into(),
                )));
            }
            Message::Unknown { code, payload } if code == deskrust_protocol::about::ABOUT => {
                if let Some(about) = About::decode(&payload) {
                    if self.server_system != Some(about.system) {
                        self.server_system = Some(about.system);
                        if self.keyboard.own_layout {
                            screen.physical_keys(deskrust_platform::phys_keys::KeyOrigin::of(
                                about.system,
                            ));
                        }
                        log_keyboard(self.keyboard, about.system);
                    }
                    self.server_about = Some(about);
                }
            }
            Message::Noop
            | Message::SecureInput { .. }
            | Message::FileTransfer { .. }
            | Message::DragInfo { .. } => {}
            other => log::warn!(
                "unexpected message from server: {}",
                code_of(&other, self.minor)
            ),
        }
        Ok(Flow::Continue)
    }

    async fn on_screen_event<S: ClientScreen + ?Sized>(
        &mut self,
        event: ScreenEvent,
        tx: &mut FrameWriter,
        screen: &mut S,
    ) -> Result<Flow, NetError> {
        match event {
            ScreenEvent::ShapeChanged => {
                // Ignore motion until the server acknowledges the new shape.
                self.ignore_mouse = true;
                self.send_info(tx, screen).await?;
            }
            ScreenEvent::ClipboardGrabbed(id) => {
                if !self.ready
                    || !self.clipboard_enabled
                    || self.clipboard_max_kib == 0
                    || id >= CLIPBOARD_COUNT
                {
                    return Ok(Flow::Continue);
                }
                tx.send_message(&Message::GrabClipboard { id, seq: self.seq }, self.minor)
                    .await?;
                self.own[usize::from(id)] = true;
                self.sent[usize::from(id)] = None;
                if !self.active {
                    self.queue_clipboard(id, screen);
                }
            }
            ScreenEvent::Failed(why) => return Ok(Flow::End(SessionEnd::Failed(why))),
        }
        Ok(Flow::Continue)
    }

    fn translate(&self, key: u16, mask: u16) -> (u32, u32) {
        let map = self.effective_modifiers();
        (map.key(u32::from(key)), map.mask(u32::from(mask)))
    }

    /// This Mac's own Ctrl/Command choice when it applies, else the
    /// server's remapping.
    fn effective_modifiers(&self) -> ModifierMap {
        use deskrust_protocol::about::System;
        let mac_here = System::this() == System::MacOs;
        let mac_server = self.server_system == Some(System::MacOs);
        if mac_here && !mac_server {
            self.keyboard.mac.map()
        } else {
            self.modifiers
        }
    }

    fn flush_mouse<S: ClientScreen + ?Sized>(&mut self, screen: &mut S) {
        if let Some((x, y)) = self.pending_move.take() {
            screen.mouse_move(x, y);
        }
        if let Some((dx, dy)) = self.pending_rel.take() {
            screen.mouse_relative_move(dx, dy);
        }
    }

    async fn send_info<S: ClientScreen + ?Sized>(
        &mut self,
        tx: &mut FrameWriter,
        screen: &mut S,
    ) -> Result<(), NetError> {
        let shape = screen.shape();
        let (mx, my) = screen.cursor_pos();
        let info = ScreenInfo {
            x: clamp_i16(shape.x),
            y: clamp_i16(shape.y),
            width: clamp_u16(shape.width),
            height: clamp_u16(shape.height),
            mouse_x: clamp_i16(mx),
            mouse_y: clamp_i16(my),
        };
        tx.send_message(&Message::Info(info), self.minor).await
    }

    fn set_options<S: ClientScreen + ?Sized>(
        &mut self,
        pairs: &[(OptionId, OptionValue)],
        screen: &mut S,
    ) {
        for &(id, value) in pairs {
            if self.modifiers.apply_option(id, value) {
                continue;
            }
            match id {
                options::DESKRUST_ABOUT => self.about_wanted = value != 0,
                options::HEARTBEAT => self.set_keep_alive(f64::from(value) / 1000.0),
                options::CLIPBOARD_SHARING => {
                    if value == 0 {
                        log::info!("clipboard sharing disabled by server");
                    }
                    self.clipboard_enabled = value != 0;
                }
                options::CLIPBOARD_SHARING_SIZE => {
                    self.clipboard_max_kib = u64::try_from(value).unwrap_or(0);
                    self.assembler = Assembler::new(limit_bytes(self.clipboard_max_kib));
                }
                options::RELATIVE_MOUSE_MOVES => {
                    self.relative_moves = value != 0;
                    if self.relative_moves && self.ready && self.restore.is_none() {
                        self.restore = Some(screen.cursor_pos());
                    }
                }
                _ => {}
            }
        }
        if self.clipboard_enabled && self.clipboard_max_kib == 0 {
            self.clipboard_enabled = false;
            log::info!(
                "clipboard sharing is disabled because the server set the maximum clipboard size to 0"
            );
        }
        screen.set_options(pairs);
    }

    fn on_clipboard_chunk<S: ClientScreen + ?Sized>(
        &mut self,
        id: ClipboardId,
        seq: u32,
        mark: u8,
        data: &[u8],
        screen: &mut S,
    ) -> Option<SessionEnd> {
        match self.assembler.push(id, seq, mark, data) {
            Progress::Started => self.oversize_logged = false,
            Progress::InProgress => {}
            Progress::Finished { id, data, .. } => {
                if id >= CLIPBOARD_COUNT {
                    return None;
                }
                let (clipboard, warning) = ClipboardData::unmarshal(&data);
                if let Some(w) = warning {
                    log::warn!("clipboard data from server: {w:?}");
                }
                screen.set_clipboard(id, &clipboard);
                self.own[usize::from(id)] = false;
                self.sent[usize::from(id)] = None;
                log::info!("clipboard was updated");
            }
            Progress::Oversize { announced, limit } => {
                if !self.oversize_logged {
                    self.oversize_logged = true;
                    log::warn!("ignoring clipboard of {announced} bytes, limit is {limit}");
                }
            }
            Progress::Error(e) => {
                log::error!("invalid clipboard data from server: {e:?}");
                return Some(SessionEnd::Failed(
                    "invalid clipboard data from server".into(),
                ));
            }
        }
        None
    }

    /// Queue a clipboard we own for sending if it changed since we last
    /// sent it; the loop sends it a chunk at a time.
    fn queue_clipboard<S: ClientScreen + ?Sized>(&mut self, id: ClipboardId, screen: &mut S) {
        let Some(data) = screen.clipboard(id) else {
            return;
        };
        let bytes = data.marshal();
        if bytes.len() as u64 >= self.clipboard_max_kib.saturating_mul(1024) {
            log::warn!(
                "not sending clipboard data, exceeds limit: {} KB",
                self.clipboard_max_kib
            );
            return;
        }
        let slot = &mut self.sent[usize::from(id)];
        if slot.as_deref() == Some(bytes.as_slice()) {
            return;
        }
        for msg in clipboard::chunk(id, self.seq, &bytes) {
            self.outbox.push(msg);
        }
        *slot = Some(bytes);
    }

    /// Tell the GUI's activity page how the session is going, when it
    /// changed.
    fn send_stats<S: ClientScreen + ?Sized>(&mut self, screen: &S) {
        let Some(m) = &self.stats_meta else {
            return;
        };
        let shape = screen.shape();
        let cursor = self.active.then(|| {
            let (x, y) = screen.cursor_pos();
            deskrust_ipc::CursorStats {
                screen: m.name.clone(),
                x,
                y,
            }
        });
        let server = self.server_about.as_ref();
        let mut about = self.about.as_ref().map(|a| a.borrow().clone());
        if let Some(a) = &mut about {
            a.width = shape.width;
            a.height = shape.height;
            a.use_monitors(screen.monitors());
            a.typing = typing_mode(self.keyboard);
        }
        let stats = deskrust_ipc::Stats {
            role: deskrust_ipc::Role::Client,
            name: m.name.clone(),
            width: shape.width,
            height: shape.height,
            cursor,
            peers: vec![deskrust_ipc::PeerStats {
                name: String::new(),
                address: m.address.clone(),
                transport: Some(m.transport),
                tls: m.tls.clone(),
                protocol_minor: self.minor,
                width: server.map_or(0, |a| a.width),
                height: server.map_or(0, |a| a.height),
                connected_secs: m.since.elapsed().as_secs(),
                rtt_ms: None,
                received: flow_of(m.traffic.received()),
                sent: flow_of(m.traffic.sent()),
                about: server.cloned(),
                link: m.link,
                interface: m.interface.clone(),
            }],
            about,
        };
        let due = self
            .last_stats
            .as_ref()
            .is_none_or(|(s, at)| *s != stats || at.elapsed() >= STATS_AT_LEAST_EVERY);
        if due {
            (self.notify)(deskrust_ipc::CoreEvent::Stats(Box::new(stats.clone())));
            self.last_stats = Some((stats, Instant::now()));
        }
    }

    /// Tell a DeskRust server about this computer.
    async fn send_about<S: ClientScreen + ?Sized>(
        &mut self,
        tx: &mut FrameWriter,
        screen: &S,
    ) -> Result<Flow, NetError> {
        let (Some(feed), Some(m)) = (&self.about, &self.stats_meta) else {
            return Ok(Flow::Continue);
        };
        let mut about = feed.borrow().clone();
        let shape = screen.shape();
        about.use_monitors(screen.monitors());
        about.typing = typing_mode(self.keyboard);
        about.width = shape.width;
        about.height = shape.height;
        about.link = m.link;
        about.interface = m.interface.clone();
        about.name = m.name.clone();
        let msg = Message::Unknown {
            code: deskrust_protocol::about::ABOUT,
            payload: about.encode(),
        };
        tx.send_message(&msg, self.minor).await?;
        Ok(Flow::Continue)
    }

    async fn send_next_chunk(&mut self, tx: &mut FrameWriter) -> Result<Flow, NetError> {
        if let Some(msg) = self.outbox.pop() {
            tx.send_message(&msg, self.minor).await?;
        }
        Ok(Flow::Continue)
    }

    /// `LSYN`: two-letter codes run together, e.g. `enfrde`.
    fn check_languages<S: ClientScreen + ?Sized>(&self, remote: &str, screen: &S) {
        if !remote.len().is_multiple_of(2) || !remote.is_ascii() {
            log::error!("remote layouts are the incorrect size, can not process them");
            return;
        }
        let local = screen.languages();
        if local.is_empty() {
            return;
        }
        let missing: Vec<&str> = (0..remote.len())
            .step_by(2)
            .map(|i| &remote[i..i + 2])
            .filter(|code| !local.iter().any(|l| l == code))
            .collect();
        if !missing.is_empty() {
            let list = missing.join(", ");
            log::warn!("server layouts missing on this computer: {list}");
            (self.notify)(CoreEvent::MissingKeyboardLayouts(list));
        }
    }
}

fn limit_bytes(kib: u64) -> usize {
    usize::try_from(kib.saturating_mul(1024)).unwrap_or(usize::MAX)
}

fn clamp_i16(v: i32) -> i16 {
    i16::try_from(v).unwrap_or(if v < 0 { i16::MIN } else { i16::MAX })
}

fn clamp_u16(v: i32) -> u16 {
    u16::try_from(v.max(0)).unwrap_or(u16::MAX)
}

fn code_of(msg: &Message, minor: u16) -> String {
    String::from_utf8_lossy(&msg.code(minor)).into_owned()
}
