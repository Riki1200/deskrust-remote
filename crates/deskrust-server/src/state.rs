//! Which screen has the cursor, and moving it between screens: the
//! network-free part of the C++ `Server` (screen switching, jump zones,
//! switch delay and double tap, corners, locking, clipboard ownership,
//! hotkey rules).
//!
//! Synchronous on purpose: the async runner feeds it events and timer
//! ticks, and tests drive it directly.
//!
//! Differences from the C++:
//! - a ring of linked screens none of which is connected no longer hangs
//!   the server (`getNeighbor` looped forever);
//! - the check that cancels a pending switch uses the same formula on all
//!   four edges (the C++ has `+ zoneSize` on the bottom one, a typo with no
//!   visible effect: that code only runs outside every jump zone);
//! - an empty clipboard is not pushed to the server's own screen while the
//!   real contents are still on their way.

use deskrust_config::server_config::{Action, Condition, Mode, Targets};
use deskrust_config::{Direction, ServerConfig};
use deskrust_ipc::{ConnectionState, CoreEvent};
use deskrust_platform::{Rect, ServerScreen, ServerScreenEvent, sides};
use deskrust_protocol::clipboard::{self, ClipboardData};
use deskrust_protocol::keys::{
    KeyButton, KeyId, MOD_ALT, MOD_ALT_GR, MOD_CONTROL, MOD_META, MOD_SCROLL_LOCK, MOD_SHIFT,
    MOD_SUPER, ModifierMask,
};
use deskrust_protocol::message::{CLIPBOARD_COUNT, ClipboardId, Message, ScreenInfo};
use deskrust_protocol::options::{self, OptionId, OptionValue, corner as corners};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// Same as the client crate's: how core events reach the GUI.
pub type Notifier = Arc<dyn Fn(CoreEvent) + Send + Sync>;

const CLIPS: usize = CLIPBOARD_COUNT as usize;
/// C++ `m_switchTwoTapZone`.
const TWO_TAP_ZONE: i32 = 3;
/// Longest chain of linked screens followed to find a connected one.
const MAX_HOPS: usize = 64;

/// Why a client is turned away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Its name is not in the layout (`EUNK`).
    UnknownClient,
    /// A client with that name is connected (`EBSY`).
    AlreadyConnected,
}

/// A connected client, as the network layer hands it over.
#[derive(Debug, Clone)]
pub struct ClientHandle {
    /// Messages for the client; the connection task encodes them.
    pub tx: UnboundedSender<Message>,
    pub info: ScreenInfo,
}

#[derive(Debug)]
struct Client {
    tx: UnboundedSender<Message>,
    shape: Rect,
    cursor: (i32, i32),
    jump: (i32, i32),
    dirty: [bool; CLIPS],
    /// Sequence number of the last enter.
    seq: u32,
}

impl Client {
    fn send(&self, msg: Message) {
        let _ = self.tx.send(msg);
    }
}

#[derive(Debug, Clone, Default)]
struct ClipInfo {
    owner: String,
    seq: u32,
    data: ClipboardData,
    marshalled: Vec<u8>,
}

#[derive(Debug, Default)]
struct Switch {
    dir: Option<Direction>,
    target: Option<String>,
    two_tap_engaged: bool,
    two_tap_armed: bool,
    two_tap_since: Option<Instant>,
    wait: Option<(Instant, i32, i32)>,
}

#[derive(Debug, Clone, Copy)]
struct Opts {
    switch_delay: Duration,
    two_tap: Duration,
    relative_moves: bool,
    default_lock: bool,
    disable_lock: bool,
    clipboard: bool,
    clipboard_kib: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            switch_delay: Duration::ZERO,
            two_tap: Duration::ZERO,
            relative_moves: false,
            default_lock: false,
            disable_lock: false,
            clipboard: true,
            clipboard_kib: 3 * 1024,
        }
    }
}

fn millis(v: OptionValue) -> Duration {
    Duration::from_millis(u64::try_from(v).unwrap_or(0))
}

/// Modifiers a hotkey compares (locks are ignored).
const HOTKEY_MODS: ModifierMask =
    MOD_SHIFT | MOD_CONTROL | MOD_ALT | MOD_META | MOD_SUPER | MOD_ALT_GR;

/// The server.
pub struct Server<S: ServerScreen> {
    config: ServerConfig,
    primary_name: String,
    primary: S,
    primary_jump: (i32, i32),
    primary_dirty: [bool; CLIPS],
    clients: BTreeMap<String, Client>,
    active: String,
    x: i32,
    y: i32,
    delta: (i32, i32),
    delta2: (i32, i32),
    seq: u32,
    switch: Switch,
    opts: Opts,
    locked: bool,
    clipboards: [ClipInfo; CLIPS],
    /// Screens every key goes to, while broadcasting.
    broadcast: Option<BTreeSet<String>>,
    /// Hotkeys held: key id → rule index, for the release actions.
    held_hotkeys: BTreeMap<KeyId, usize>,
    saver: Option<(String, i32, i32)>,
    mouse_adjust: Option<f64>,
    notify: Notifier,
}

impl<S: ServerScreen> std::fmt::Debug for Server<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("primary", &self.primary_name)
            .field("active", &self.active)
            .field("clients", &self.clients.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl<S: ServerScreen> Server<S> {
    /// `primary_name` must be a screen of `config` (C++ checks this before).
    pub fn new(config: ServerConfig, primary_name: &str, mut primary: S, notify: Notifier) -> Self {
        let primary_name = config
            .canonical_name(primary_name)
            .unwrap_or(primary_name)
            .to_owned();
        primary.enable();
        let (x, y) = primary.cursor_pos();
        let mouse_adjust = std::env::var("DESKFLOW_MOUSE_ADJUSTMENT")
            .ok()
            .and_then(|v| match v.trim().parse::<f64>() {
                Ok(m) if m.is_finite() => Some(m),
                _ => {
                    log::error!("invalid DESKFLOW_MOUSE_ADJUSTMENT value: {v}");
                    None
                }
            });
        let mut server = Self {
            config,
            primary_name: primary_name.clone(),
            primary,
            primary_jump: (x, y),
            primary_dirty: [false; CLIPS],
            clients: BTreeMap::new(),
            active: primary_name,
            x,
            y,
            delta: (0, 0),
            delta2: (0, 0),
            seq: 0,
            switch: Switch::default(),
            opts: Opts::default(),
            locked: false,
            clipboards: Default::default(),
            broadcast: None,
            held_hotkeys: BTreeMap::new(),
            saver: None,
            mouse_adjust,
            notify,
        };
        server.process_options();
        if !server.opts.disable_lock
            && (server.primary.toggle_mask() & MOD_SCROLL_LOCK != 0 || server.opts.default_lock)
        {
            log::info!("cursor lock is on, locking cursor to computer");
            server.locked = true;
        }
        let sides = server.active_primary_sides();
        server.primary.reconfigure(sides);
        server
    }

    pub fn primary(&mut self) -> &mut S {
        &mut self.primary
    }

    #[must_use]
    /// Where this computer's monitors are, when its screen knows.
    pub fn primary_monitors(&self) -> Vec<deskrust_protocol::about::Monitor> {
        self.primary.monitors()
    }

    /// This computer's keyboard layout, when its screen knows.
    pub fn primary_keyboard_layout(&self) -> String {
        self.primary.keyboard_layout()
    }

    pub fn primary_name(&self) -> &str {
        &self.primary_name
    }

    /// The screen that has the cursor.
    #[must_use]
    pub fn active(&self) -> &str {
        &self.active
    }

    #[must_use]
    pub fn cursor(&self) -> (i32, i32) {
        (self.x, self.y)
    }

    #[must_use]
    pub fn client_names(&self) -> Vec<String> {
        self.clients.keys().cloned().collect()
    }

    #[must_use]
    pub fn config(&self) -> &ServerConfig {
        &self.config
    }

    fn process_options(&mut self) {
        let mut opts = Opts::default();
        for (&id, &value) in &self.config.global_options {
            match id {
                options::SWITCH_DELAY => opts.switch_delay = millis(value),
                options::SWITCH_TWO_TAP => opts.two_tap = millis(value),
                options::RELATIVE_MOUSE_MOVES => opts.relative_moves = value != 0,
                options::DEFAULT_LOCK_TO_SCREEN_STATE => opts.default_lock = value != 0,
                options::DISABLE_LOCK_TO_SCREEN => opts.disable_lock = value != 0,
                options::CLIPBOARD_SHARING => opts.clipboard = value != 0,
                options::CLIPBOARD_SHARING_SIZE => {
                    opts.clipboard_kib = usize::try_from(value).unwrap_or(0);
                }
                _ => {}
            }
        }
        if !opts.clipboard {
            log::info!("clipboard sharing is disabled");
        } else if opts.clipboard_kib == 0 {
            log::info!(
                "clipboard sharing is disabled because the maximum shared clipboard size is set to 0"
            );
        }
        self.opts = opts;
    }

    fn clipboard_on(&self) -> bool {
        self.opts.clipboard && self.opts.clipboard_kib > 0
    }

    // ---- screens, primary or client, by name ------------------------------

    fn is_primary(&self, name: &str) -> bool {
        name == self.primary_name
    }

    fn connected(&self, name: &str) -> bool {
        self.is_primary(name) || self.clients.contains_key(name)
    }

    /// A connected screen's size and place; empty when unknown.
    #[must_use]
    pub fn screen_shape(&self, name: &str) -> Rect {
        self.shape(name)
    }

    fn shape(&self, name: &str) -> Rect {
        if self.is_primary(name) {
            self.primary.shape()
        } else {
            self.clients.get(name).map(|c| c.shape).unwrap_or_default()
        }
    }

    fn jump_zone(&self, name: &str) -> i32 {
        if self.is_primary(name) {
            self.primary.jump_zone_size()
        } else {
            0
        }
    }

    fn jump_pos(&self, name: &str) -> (i32, i32) {
        if self.is_primary(name) {
            self.primary_jump
        } else {
            self.clients.get(name).map_or((0, 0), |c| c.jump)
        }
    }

    fn set_jump_pos(&mut self, name: &str, pos: (i32, i32)) {
        if self.is_primary(name) {
            self.primary_jump = pos;
        } else if let Some(c) = self.clients.get_mut(name) {
            c.jump = pos;
        }
    }

    fn send(&self, name: &str, msg: Message) {
        if let Some(c) = self.clients.get(name) {
            c.send(msg);
        }
    }

    fn leave(&mut self, name: &str) -> bool {
        if self.is_primary(name) {
            self.primary.leave()
        } else {
            self.send(name, Message::Leave);
            true
        }
    }

    fn enter(&mut self, name: &str, x: i32, y: i32, mask: ModifierMask) {
        if self.is_primary(name) {
            self.primary.enter(x, y);
        } else if let Some(c) = self.clients.get_mut(name) {
            c.seq = self.seq;
            c.send(Message::Enter {
                x: clamp16(x),
                y: clamp16(y),
                seq: self.seq,
                mask: mask16(mask),
            });
        }
    }

    fn mouse_move(&mut self, name: &str, x: i32, y: i32) {
        if self.is_primary(name) {
            self.primary.warp(x, y);
        } else {
            self.send(
                name,
                Message::MouseMove {
                    x: clamp16(x),
                    y: clamp16(y),
                },
            );
        }
    }

    fn set_dirty(&mut self, name: &str, id: usize, dirty: bool) {
        if self.is_primary(name) {
            self.primary_dirty[id] = dirty;
        } else if let Some(c) = self.clients.get_mut(name) {
            c.dirty[id] = dirty;
        }
    }

    /// Give the screen the current clipboard if it has not got it.
    fn push_clipboard(&mut self, name: &str, id: usize) {
        let clip = &self.clipboards[id];
        if self.is_primary(name) {
            if !self.primary_dirty[id] {
                return;
            }
            self.primary_dirty[id] = false;
            if !clip.data.formats.is_empty() {
                self.primary.set_clipboard(cid(id), &clip.data);
            }
        } else if let Some(c) = self.clients.get_mut(name) {
            // Nobody copied anything yet: leave the client's clipboard alone.
            if !c.dirty[id] || clip.owner.is_empty() {
                return;
            }
            c.dirty[id] = false;
            for msg in clipboard::chunk(cid(id), c.seq, &clip.marshalled) {
                c.send(msg);
            }
        }
    }

    fn grab_clipboard_on(&mut self, name: &str, id: usize) {
        if !self.is_primary(name) {
            self.send(
                name,
                Message::GrabClipboard {
                    id: cid(id),
                    seq: 0,
                },
            );
        }
        self.set_dirty(name, id, true);
    }

    fn all_screens(&self) -> Vec<String> {
        std::iter::once(self.primary_name.clone())
            .chain(self.clients.keys().cloned())
            .collect()
    }

    // ---- clients -----------------------------------------------------------

    /// A client finished its handshake. Returns its name as the layout
    /// spells it.
    ///
    /// # Errors
    /// Not in the layout, or already connected.
    pub fn add_client(&mut self, name: &str, handle: ClientHandle) -> Result<String, Refusal> {
        let Some(canonical) = self.config.canonical_name(name).map(str::to_owned) else {
            log::warn!("unrecognised client name \"{name}\", check server config");
            (self.notify)(CoreEvent::UnrecognisedClient(name.to_owned()));
            return Err(Refusal::UnknownClient);
        };
        if self.connected(&canonical) {
            log::info!("a client with name \"{canonical}\" is already connected");
            return Err(Refusal::AlreadyConnected);
        }
        let info = handle.info;
        let cursor = (i32::from(info.mouse_x), i32::from(info.mouse_y));
        let client = Client {
            tx: handle.tx,
            shape: shape_of(&info),
            cursor,
            jump: cursor,
            dirty: [true; CLIPS],
            seq: 0,
        };
        // Options: the screen's own, then the global ones (C++ sendOptions).
        let mut list: Vec<(OptionId, OptionValue)> = self
            .config
            .screen(&canonical)
            .map(|s| s.options.iter().map(|(k, v)| (*k, *v)).collect())
            .unwrap_or_default();
        list.extend(self.config.global_options.iter().map(|(k, v)| (*k, *v)));
        // Tell the client how often keepalives come, so it notices a lost
        // server as fast as we notice a lost client.
        if !list.iter().any(|(k, _)| *k == options::HEARTBEAT) {
            let ms = crate::DEFAULT_KEEP_ALIVE.as_millis();
            list.push((options::HEARTBEAT, i32::try_from(ms).unwrap_or(1000)));
        }
        // Deskflow clients skip it; a DeskRust client answers with its about.
        list.push((deskrust_protocol::options::DESKRUST_ABOUT, 1));
        client.send(Message::ResetOptions);
        client.send(Message::SetOptions(list));
        self.clients.insert(canonical.clone(), client);
        log::info!("client \"{canonical}\" has connected");
        let sides = self.active_primary_sides();
        self.primary.reconfigure(sides);
        (self.notify)(CoreEvent::ConnectionState(ConnectionState::Connected));
        self.notify_clients();
        self.run_connect_rules(&canonical);
        Ok(canonical)
    }

    /// A client went away (closed, dead, or refused later).
    pub fn remove_client(&mut self, name: &str) {
        if self.clients.remove(name).is_none() {
            return;
        }
        log::info!("client \"{name}\" has disconnected");
        let active = self
            .saver
            .as_ref()
            .map_or(self.active.clone(), |s| s.0.clone());
        if active == name {
            let r = self.primary.shape();
            (self.x, self.y) = r.center();
            if self.switch.target.as_deref() == Some(name) {
                self.stop_switch();
            }
            self.active = self.primary_name.clone();
            if self.saver.is_none() {
                let (x, y) = (self.x, self.y);
                self.primary.enter(x, y);
            }
        }
        if self.saver.as_ref().is_some_and(|s| s.0 == name) {
            self.saver = None;
        }
        if let Some(set) = &mut self.broadcast {
            set.remove(name);
        }
        let sides = self.active_primary_sides();
        self.primary.reconfigure(sides);
        let state = if self.clients.is_empty() {
            ConnectionState::Listening
        } else {
            ConnectionState::Connected
        };
        (self.notify)(CoreEvent::ConnectionState(state));
        self.notify_clients();
    }

    fn notify_clients(&self) {
        (self.notify)(CoreEvent::ConnectedClients(self.client_names()));
    }

    /// `DINF` after the handshake: the client's screen changed.
    pub fn client_info(&mut self, name: &str, info: ScreenInfo) {
        let Some(c) = self.clients.get_mut(name) else {
            return;
        };
        c.shape = shape_of(&info);
        c.cursor = (i32::from(info.mouse_x), i32::from(info.mouse_y));
        c.jump = c.cursor;
        c.send(Message::InfoAck);
        if self.active == name {
            (self.x, self.y) = self.clients[name].cursor;
        }
    }

    /// `CCLP` from a client: an app there copied something.
    pub fn client_grab_clipboard(&mut self, name: &str, id: ClipboardId, seq: u32) {
        if self.clients.contains_key(name) {
            self.clipboard_grabbed(name, usize::from(id), seq);
        }
    }

    /// `DCLP` from a client, reassembled.
    pub fn client_clipboard(&mut self, name: &str, id: ClipboardId, seq: u32, data: ClipboardData) {
        if self.clients.contains_key(name) && usize::from(id) < CLIPS {
            self.clipboard_changed(name, usize::from(id), seq, Some(data));
        }
    }

    // ---- clipboard ---------------------------------------------------------

    fn clipboard_grabbed(&mut self, grabber: &str, id: usize, seq: u32) {
        if !self.clipboard_on() || id >= CLIPS {
            return;
        }
        let grabber_is_primary = self.is_primary(grabber);
        if !grabber_is_primary && seq < self.clipboards[id].seq {
            return;
        }
        log::info!(
            "computer \"{grabber}\" grabbed clipboard {id} from \"{}\"",
            self.clipboards[id].owner
        );
        let empty = ClipboardData::default();
        self.clipboards[id] = ClipInfo {
            owner: grabber.to_owned(),
            seq,
            marshalled: empty.marshal(),
            data: empty,
        };
        for name in self.all_screens() {
            if name == grabber {
                self.set_dirty(&name, id, false);
            } else {
                self.grab_clipboard_on(&name, id);
            }
        }
        if grabber_is_primary && !self.is_primary(&self.active.clone()) {
            self.clipboard_changed(grabber, id, seq, None);
        }
    }

    /// `data` is `None` for the server's own clipboard, read here.
    fn clipboard_changed(
        &mut self,
        sender: &str,
        id: usize,
        seq: u32,
        data: Option<ClipboardData>,
    ) {
        let clip = &self.clipboards[id];
        if seq < clip.seq {
            log::info!("ignored computer \"{sender}\" update of clipboard {id} (mis-sequenced)");
            return;
        }
        if clip.owner != sender {
            return;
        }
        let data = match data {
            Some(d) => d,
            None => match self.primary.clipboard(cid(id)) {
                Some(d) => d,
                None => return,
            },
        };
        let marshalled = data.marshal();
        if marshalled.len() > self.opts.clipboard_kib * 1024 {
            log::warn!(
                "not sending clipboard data, exceeds limit: {} KB",
                self.opts.clipboard_kib
            );
            return;
        }
        if marshalled == self.clipboards[id].marshalled {
            return;
        }
        log::info!("computer \"{sender}\" updated clipboard {id}");
        self.clipboards[id].data = data;
        self.clipboards[id].marshalled = marshalled;
        for name in self.all_screens() {
            let dirty = name != sender;
            self.set_dirty(&name, id, dirty);
        }
        let active = self.active.clone();
        self.push_clipboard(&active, id);
    }

    // ---- input from the primary screen -------------------------------------

    /// Something the server's screen saw.
    pub fn on_event(&mut self, event: ServerScreenEvent, now: Instant) {
        match event {
            ServerScreenEvent::MotionPrimary { x, y } => {
                self.on_motion_primary(x, y, now);
            }
            ServerScreenEvent::MotionSecondary { dx, dy } => self.on_motion_secondary(dx, dy, now),
            ServerScreenEvent::KeyDown {
                key,
                mask,
                button,
                language,
            } => self.on_key_down(key, mask, button, &language),
            ServerScreenEvent::KeyRepeat {
                key,
                mask,
                count,
                button,
                language,
            } => {
                if !self.held_hotkeys.contains_key(&key) {
                    self.send_active(Message::KeyRepeat {
                        key: key16(key),
                        mask: mask16(mask),
                        count,
                        button: button16(button),
                        language,
                    });
                }
            }
            ServerScreenEvent::KeyUp { key, mask, button } => self.on_key_up(key, mask, button),
            ServerScreenEvent::ButtonDown(b) => self.send_active(Message::MouseDown { button: b }),
            ServerScreenEvent::ButtonUp(b) => self.send_active(Message::MouseUp { button: b }),
            ServerScreenEvent::Wheel { x_delta, y_delta } => {
                self.send_active(Message::MouseWheel {
                    x_delta: clamp16(x_delta),
                    y_delta: clamp16(y_delta),
                })
            }
            ServerScreenEvent::Screensaver(on) => self.on_screensaver(on),
            ServerScreenEvent::CaptureEnded { x, y } => {
                if !self.is_primary(&self.active) {
                    log::info!("input came back to \"{}\"", self.primary_name);
                    let name = self.primary_name.clone();
                    self.switch_screen(&name, x, y, false);
                }
            }
            ServerScreenEvent::Screen(deskrust_platform::ScreenEvent::ShapeChanged) => {
                self.primary_shape_changed(now);
            }
            ServerScreenEvent::Screen(deskrust_platform::ScreenEvent::ClipboardGrabbed(id)) => {
                let (name, seq) = (self.primary_name.clone(), self.seq);
                self.clipboard_grabbed(&name, usize::from(id), seq);
            }
            ServerScreenEvent::Screen(deskrust_platform::ScreenEvent::Failed(why)) => {
                log::error!("the server screen stopped working: {why}");
            }
        }
    }

    fn send_active(&self, msg: Message) {
        self.send(&self.active, msg);
    }

    fn primary_shape_changed(&mut self, now: Instant) {
        let pos = self.primary.cursor_pos();
        self.primary_jump = pos;
        if self.is_primary(&self.active) {
            (self.x, self.y) = pos;
            self.on_motion_primary(pos.0, pos.1, now);
        } else {
            self.on_motion_secondary(0, 0, now);
        }
    }

    fn on_key_down(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton, language: &str) {
        if let Some(rule) = self.hotkey_rule(key, mask) {
            self.held_hotkeys.insert(key, rule);
            let actions = self.config.rules[rule].activate.clone();
            self.run_actions(&actions);
            return;
        }
        let msg = Message::KeyDown {
            key: key16(key),
            mask: mask16(mask),
            button: button16(button),
            language: language.to_owned(),
        };
        self.send_keys(msg);
    }

    fn on_key_up(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton) {
        if let Some(rule) = self.held_hotkeys.remove(&key) {
            let actions = self.config.rules[rule].deactivate.clone();
            self.run_actions(&actions);
            return;
        }
        self.send_keys(Message::KeyUp {
            key: key16(key),
            mask: mask16(mask),
            button: button16(button),
        });
    }

    fn send_keys(&self, msg: Message) {
        match &self.broadcast {
            None => self.send_active(msg),
            Some(set) => {
                for (name, c) in &self.clients {
                    if set.is_empty() || set.contains(name) {
                        c.send(msg.clone());
                    }
                }
            }
        }
    }

    fn hotkey_rule(&self, key: KeyId, mask: ModifierMask) -> Option<usize> {
        let fold = |k: KeyId| {
            char::from_u32(k).map_or(k, |c| c.to_lowercase().next().map_or(k, u32::from))
        };
        self.config.rules.iter().position(|r| match r.condition {
            Condition::Keystroke { key: k, mask: m } => {
                fold(k) == fold(key) && (m & HOTKEY_MODS) == (mask & HOTKEY_MODS)
            }
            _ => false,
        })
    }

    fn run_connect_rules(&mut self, client: &str) {
        let rules: Vec<_> = self
            .config
            .rules
            .iter()
            .filter(|r| match &r.condition {
                Condition::Connect { computer } => {
                    computer.is_empty() || computer.eq_ignore_ascii_case(client)
                }
                _ => false,
            })
            .map(|r| r.activate.clone())
            .collect();
        for actions in rules {
            self.run_actions(&actions);
        }
    }

    fn run_actions(&mut self, actions: &[Action]) {
        for action in actions {
            log::debug!("hotkey action: {action}");
            match action {
                Action::SwitchToScreen(name) => self.switch_to_named(name),
                Action::SwitchInDirection(dir) => self.switch_in_direction(*dir),
                Action::SwitchToNextScreen => self.switch_to_next(),
                Action::LockCursorToScreen(mode) => self.lock_cursor(*mode),
                Action::KeyboardBroadcast { mode, screens } => {
                    let on = match mode {
                        Mode::On => true,
                        Mode::Off => false,
                        Mode::Toggle => self.broadcast.is_none(),
                    };
                    self.broadcast = on.then(|| screens.clone());
                    log::info!("keyboard broadcasting {}", if on { "on" } else { "off" });
                }
                Action::Key {
                    key,
                    mask,
                    targets,
                    press,
                } => {
                    let names: Vec<String> = match targets {
                        Targets::Active => vec![self.active.clone()],
                        Targets::All => self.clients.keys().cloned().collect(),
                        Targets::Screens(set) => set.iter().cloned().collect(),
                    };
                    for name in names {
                        let msg = if *press {
                            Message::KeyDown {
                                key: key16(*key),
                                mask: mask16(*mask),
                                button: 0,
                                language: String::new(),
                            }
                        } else {
                            Message::KeyUp {
                                key: key16(*key),
                                mask: mask16(*mask),
                                button: 0,
                            }
                        };
                        self.send(&name, msg);
                    }
                }
                Action::MouseButton { button, press, .. } => {
                    let msg = if *press {
                        Message::MouseDown { button: *button }
                    } else {
                        Message::MouseUp { button: *button }
                    };
                    self.send_active(msg);
                }
                Action::RestartServer => {
                    log::warn!("restartServer is not supported; restart from the GUI");
                }
            }
        }
    }

    // ---- switching ---------------------------------------------------------

    fn is_locked(&self) -> bool {
        if self.opts.disable_lock {
            return false;
        }
        self.locked || self.primary.is_locked()
    }

    fn lock_cursor(&mut self, mode: Mode) {
        let new = match mode {
            Mode::On => true,
            Mode::Off => false,
            Mode::Toggle => !self.locked,
        };
        if new != self.locked {
            self.locked = new;
            log::info!(
                "cursor {} current computer",
                if new { "locked to" } else { "unlocked from" }
            );
            let sides = self.active_primary_sides();
            self.primary.reconfigure(sides);
        }
    }

    fn active_primary_sides(&self) -> u32 {
        if self.locked {
            return 0;
        }
        let mut out = 0;
        for (dir, bit) in [
            (Direction::Left, sides::LEFT),
            (Direction::Right, sides::RIGHT),
            (Direction::Up, sides::TOP),
            (Direction::Down, sides::BOTTOM),
        ] {
            if self.config.has_neighbor(&self.primary_name, dir, 0.0, 1.0) {
                out |= bit;
            }
        }
        out
    }

    fn switch_to_named(&mut self, name: &str) {
        let Some(name) = self.config.canonical_name(name).map(str::to_owned) else {
            log::warn!("switchToScreen: no screen \"{name}\"");
            return;
        };
        if self.connected(&name) {
            self.jump_to(&name);
        }
    }

    fn switch_in_direction(&mut self, dir: Direction) {
        let (mut x, mut y) = (self.x, self.y);
        let active = self.active.clone();
        if let Some(dst) = self.map_to_neighbor(&active, dir, &mut x, &mut y) {
            self.jump_to(&dst);
        }
    }

    fn switch_to_next(&mut self) {
        let screens = self.all_screens();
        if screens.len() < 2 {
            log::error!("not enough computers to toggle");
            return;
        }
        let i = screens.iter().position(|s| *s == self.active).unwrap_or(0);
        let next = screens[(i + 1) % screens.len()].clone();
        self.jump_to(&next);
    }

    fn jump_to(&mut self, dst: &str) {
        let active = self.active.clone();
        self.set_jump_pos(&active, (self.x, self.y));
        let (x, y) = self.jump_pos(dst);
        self.switch_screen(dst, x, y, false);
    }

    fn switch_screen(&mut self, dst: &str, x: i32, y: i32, for_screensaver: bool) {
        let r = self.shape(dst);
        if !r.contains(x, y) {
            log::warn!("on switch, {x},{y} is outside of \"{dst}\" ({r:?})");
        }
        log::info!("switch from \"{}\" to \"{dst}\" at {x},{y}", self.active);
        self.stop_switch();
        (self.x, self.y) = (x, y);
        self.delta = (0, 0);
        self.delta2 = (0, 0);
        if self.active == dst {
            self.mouse_move(dst, x, y);
            return;
        }
        let old = self.active.clone();
        if !self.leave(&old) {
            log::warn!("can't leave computer");
            return;
        }
        if self.is_primary(&old) && self.clipboard_on() {
            for id in 0..CLIPS {
                if self.clipboards[id].owner == old {
                    let seq = self.clipboards[id].seq;
                    self.clipboard_changed(&old, id, seq, None);
                }
            }
        }
        self.active = dst.to_owned();
        self.seq = self.seq.wrapping_add(1);
        let mask = self.primary.toggle_mask();
        self.enter(dst, x, y, mask);
        if self.clipboard_on() {
            for id in 0..CLIPS {
                if self.clipboards[id].marshalled.len() <= self.opts.clipboard_kib * 1024 {
                    self.push_clipboard(dst, id);
                }
            }
        }
        let _ = for_screensaver;
    }

    fn stop_switch(&mut self) {
        if self.switch.target.is_some() {
            self.switch.target = None;
            self.switch.dir = None;
            self.stop_two_tap();
            self.switch.wait = None;
        }
    }

    fn stop_two_tap(&mut self) {
        self.switch.two_tap_engaged = false;
        self.switch.two_tap_armed = false;
    }

    fn no_switch(&mut self, x: i32, y: i32, now: Instant) {
        self.arm_two_tap(x, y, now);
        self.switch.wait = None;
    }

    fn two_tap_elapsed(&self, now: Instant) -> Duration {
        self.switch
            .two_tap_since
            .map_or(Duration::MAX, |t| now.saturating_duration_since(t))
    }

    fn arm_two_tap(&mut self, x: i32, y: i32, now: Instant) {
        if !self.switch.two_tap_engaged {
            return;
        }
        if self.two_tap_elapsed(now) > self.opts.two_tap {
            self.stop_two_tap();
        } else if !self.switch.two_tap_armed {
            let a = self.shape(&self.active);
            let zone = self.primary.jump_zone_size().max(TWO_TAP_ZONE);
            if x >= a.x + zone
                && x < a.x + a.width - zone
                && y >= a.y + zone
                && y < a.y + a.height - zone
            {
                let (d, d2) = (self.delta, self.delta2);
                self.switch.two_tap_armed = match self.switch.dir {
                    Some(Direction::Left) => d.0 > 0 && d2.0 > 0,
                    Some(Direction::Right) => d.0 < 0 && d2.0 < 0,
                    Some(Direction::Up) => d.1 > 0 && d2.1 > 0,
                    Some(Direction::Down) => d.1 < 0 && d2.1 < 0,
                    None => false,
                };
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn is_switch_okay(
        &mut self,
        target: Option<&str>,
        dir: Direction,
        x: i32,
        y: i32,
        x_active: i32,
        y_active: i32,
        now: Instant,
    ) -> bool {
        let Some(target) = target else {
            self.stop_switch();
            return false;
        };
        let mut prevent = false;
        let mut allow = false;
        let new_dir = self.switch.dir != Some(dir);
        if new_dir || self.switch.target.is_none() {
            self.switch.dir = Some(dir);
            self.switch.target = Some(target.to_owned());
        }
        if self.opts.two_tap > Duration::ZERO {
            let should =
                self.switch.two_tap_armed && self.two_tap_elapsed(now) <= self.opts.two_tap;
            if new_dir || !self.switch.two_tap_engaged || !should {
                prevent = true;
                self.switch.two_tap_engaged = true;
                self.switch.two_tap_armed = false;
                self.switch.two_tap_since = Some(now);
            } else {
                allow = true;
            }
        }
        if !allow && self.opts.switch_delay > Duration::ZERO {
            if new_dir || self.switch.wait.is_none() {
                self.switch.wait = Some((now + self.opts.switch_delay, x, y));
            }
            prevent = true;
        }
        let opts = self.config.effective_options(&self.active);
        if let Some(&mask) = opts.get(&options::SWITCH_CORNERS) {
            let size = opts.get(&options::SWITCH_CORNER_SIZE).copied().unwrap_or(0);
            if self.corner(&self.active.clone(), x_active, y_active, size) & mask != 0 {
                prevent = true;
                self.stop_switch();
            }
        }
        if !prevent && self.is_locked() {
            prevent = true;
            self.stop_switch();
        }
        !prevent
    }

    fn corner(&self, name: &str, x: i32, y: i32, size: i32) -> i32 {
        let a = self.shape(name);
        let x_side = if x <= a.x {
            -1
        } else if x >= a.x + a.width - 1 {
            1
        } else {
            0
        };
        let y_side = if y <= a.y {
            -1
        } else if y >= a.y + a.height - 1 {
            1
        } else {
            0
        };
        if x_side != 0 {
            if y < a.y + size {
                return if x_side < 0 {
                    corners::TOP_LEFT
                } else {
                    corners::TOP_RIGHT
                };
            } else if y >= a.y + a.height - size {
                return if x_side < 0 {
                    corners::BOTTOM_LEFT
                } else {
                    corners::BOTTOM_RIGHT
                };
            }
        }
        if y_side != 0 {
            if x < a.x + size {
                return if y_side < 0 {
                    corners::TOP_LEFT
                } else {
                    corners::BOTTOM_LEFT
                };
            } else if x >= a.x + a.width - size {
                return if y_side < 0 {
                    corners::TOP_RIGHT
                } else {
                    corners::BOTTOM_RIGHT
                };
            }
        }
        corners::NONE
    }

    /// When a pending delayed switch is due.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        self.switch.wait.map(|w| w.0)
    }

    /// Call when [`Self::deadline`] passes.
    pub fn on_timer(&mut self, now: Instant) {
        let Some((due, x, y)) = self.switch.wait else {
            return;
        };
        if now < due {
            return;
        }
        self.switch.wait = None;
        if self.is_locked() {
            self.stop_switch();
            return;
        }
        if let Some(target) = self.switch.target.clone() {
            if self.connected(&target) {
                self.switch_screen(&target, x, y, false);
            }
        }
    }

    fn on_motion_primary(&mut self, x: i32, y: i32, now: Instant) -> bool {
        if !self.is_primary(&self.active) {
            return false;
        }
        self.delta2 = self.delta;
        self.delta = (x - self.x, y - self.y);
        (self.x, self.y) = (x, y);
        let a = self.primary.shape();
        let z = self.primary.jump_zone_size();
        let xc = if x < a.x + z {
            a.x
        } else if x >= a.x + a.width - z {
            a.x + a.width - 1
        } else {
            x
        };
        let yc = if y < a.y + z {
            a.y
        } else if y >= a.y + a.height - z {
            a.y + a.height - 1
        } else {
            y
        };
        let (mut dirh, mut xh) = (None, x);
        if x < a.x + z {
            xh -= z;
            dirh = Some(Direction::Left);
        } else if x >= a.x + a.width - z {
            xh += z;
            dirh = Some(Direction::Right);
        }
        let (mut dirv, mut yv) = (None, y);
        if y < a.y + z {
            yv -= z;
            dirv = Some(Direction::Up);
        } else if y >= a.y + a.height - z {
            yv += z;
            dirv = Some(Direction::Down);
        }
        if dirh.is_none() && dirv.is_none() {
            self.no_switch(x, y, now);
            return false;
        }
        for (dir, mut nx, mut ny) in [(dirh, xh, y), (dirv, x, yv)] {
            let Some(dir) = dir else { continue };
            let active = self.active.clone();
            let target = self.map_to_neighbor(&active, dir, &mut nx, &mut ny);
            if self.is_switch_okay(target.as_deref(), dir, nx, ny, xc, yc, now) {
                if let Some(target) = target {
                    self.switch_screen(&target, nx, ny, false);
                    return true;
                }
            }
        }
        false
    }

    fn on_motion_secondary(&mut self, dx: i32, dy: i32, now: Instant) {
        let (dx, dy) = match self.mouse_adjust {
            #[allow(clippy::cast_possible_truncation)]
            Some(m) => (
                (f64::from(dx) * m).round() as i32,
                (f64::from(dy) * m).round() as i32,
            ),
            None => (dx, dy),
        };
        if self.is_primary(&self.active) {
            return;
        }
        if self.opts.relative_moves && self.locked {
            self.send_active(Message::MouseRelMove {
                dx: clamp16(dx),
                dy: clamp16(dy),
            });
            return;
        }
        let (x_old, y_old) = (self.x, self.y);
        self.delta2 = self.delta;
        self.delta = (dx, dy);
        self.x += dx;
        self.y += dy;
        let a = self.shape(&self.active);
        let xc = self.x.clamp(a.x, a.x + a.width - 1);
        let yc = self.y.clamp(a.y, a.y + a.height - 1);
        let dir = if self.x < a.x {
            Some(Direction::Left)
        } else if self.x > a.x + a.width - 1 {
            Some(Direction::Right)
        } else if self.y < a.y {
            Some(Direction::Up)
        } else if self.y > a.y + a.height - 1 {
            Some(Direction::Down)
        } else {
            None
        };
        let mut jump_to = None;
        match dir {
            None => {
                if self.switch.target.is_some() {
                    let z = self.primary.jump_zone_size();
                    let clear = match self.switch.dir {
                        Some(Direction::Left) => self.x >= a.x + z,
                        Some(Direction::Right) => self.x <= a.x + a.width - 1 - z,
                        Some(Direction::Up) => self.y >= a.y + z,
                        Some(Direction::Down) => self.y <= a.y + a.height - 1 - z,
                        None => false,
                    };
                    if clear {
                        let (x, y) = (self.x, self.y);
                        self.no_switch(x, y, now);
                    }
                }
            }
            Some(dir) => {
                let (mut nx, mut ny) = (self.x, self.y);
                let active = self.active.clone();
                let target = self.map_to_neighbor(&active, dir, &mut nx, &mut ny);
                if self.is_switch_okay(target.as_deref(), dir, nx, ny, xc, yc, now) {
                    jump_to = target.map(|t| (t, nx, ny));
                }
            }
        }
        if let Some((target, x, y)) = jump_to {
            self.switch_screen(&target, x, y, false);
            return;
        }
        self.x = (x_old + dx).clamp(a.x, a.x + a.width - 1);
        self.y = (y_old + dy).clamp(a.y, a.y + a.height - 1);
        if (self.x, self.y) != (x_old, y_old) {
            let (active, x, y) = (self.active.clone(), self.x, self.y);
            self.mouse_move(&active, x, y);
        }
    }

    fn on_screensaver(&mut self, on: bool) {
        if on {
            self.saver = Some((self.active.clone(), self.x, self.y));
            if !self.is_primary(&self.active) {
                let name = self.primary_name.clone();
                self.switch_screen(&name, 0, 0, true);
            }
        } else {
            if let Some((name, mut x, mut y)) = self.saver.take() {
                if !self.is_primary(&name) && self.connected(&name) {
                    let r = self.shape(&name);
                    let z = self.jump_zone(&name);
                    x = x.clamp(r.x + z, (r.x + r.width - z - 1).max(r.x + z));
                    y = y.clamp(r.y + z, (r.y + r.height - z - 1).max(r.y + z));
                    self.switch_screen(&name, x, y, false);
                }
            }
        }
        for c in self.clients.values() {
            c.send(Message::ScreenSaver { active: on });
        }
    }

    // ---- geometry ----------------------------------------------------------

    #[allow(clippy::cast_precision_loss)]
    fn map_to_fraction(&self, name: &str, dir: Direction, x: i32, y: i32) -> f32 {
        let r = self.shape(name);
        match dir {
            Direction::Left | Direction::Right => ((y - r.y) as f32 + 0.5) / r.height.max(1) as f32,
            Direction::Up | Direction::Down => ((x - r.x) as f32 + 0.5) / r.width.max(1) as f32,
        }
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn map_to_pixel(&self, name: &str, dir: Direction, f: f32, x: &mut i32, y: &mut i32) {
        let r = self.shape(name);
        match dir {
            Direction::Left | Direction::Right => *y = (f * r.height as f32) as i32 + r.y,
            Direction::Up | Direction::Down => *x = (f * r.width as f32) as i32 + r.x,
        }
    }

    fn neighbor(&self, src: &str, dir: Direction, x: &mut i32, y: &mut i32) -> Option<String> {
        let mut t = self.map_to_fraction(src, dir, *x, *y);
        let mut from = src.to_owned();
        for _ in 0..MAX_HOPS {
            let (dst, t2) = self.config.neighbor(&from, dir, t)?;
            if self.connected(dst) {
                let dst = dst.to_owned();
                self.map_to_pixel(&dst, dir, t2, x, y);
                return Some(dst);
            }
            from = dst.to_owned();
            t = t2;
        }
        log::warn!("screen links from \"{src}\" loop without reaching a connected screen");
        None
    }

    fn map_to_neighbor(
        &self,
        src: &str,
        dir: Direction,
        x: &mut i32,
        y: &mut i32,
    ) -> Option<String> {
        let mut dst = self.neighbor(src, dir, x, y)?;
        let mut last = src.to_owned();
        let mut r = self.shape(&last);
        let mut hops = 0;
        match dir {
            Direction::Left => {
                *x -= r.x;
                let mut cur = Some(dst.clone());
                while let Some(d) = cur {
                    last = d;
                    r = self.shape(&last);
                    *x += r.width;
                    hops += 1;
                    if *x >= 0 || hops > MAX_HOPS {
                        break;
                    }
                    cur = self.neighbor(&last, dir, x, y);
                }
                *x += r.x;
            }
            Direction::Right => {
                *x -= r.x;
                let mut cur = Some(dst.clone());
                while let Some(d) = cur {
                    *x -= r.width;
                    last = d;
                    r = self.shape(&last);
                    hops += 1;
                    if *x < r.width || hops > MAX_HOPS {
                        break;
                    }
                    cur = self.neighbor(&last, dir, x, y);
                }
                *x += r.x;
            }
            Direction::Up => {
                *y -= r.y;
                let mut cur = Some(dst.clone());
                while let Some(d) = cur {
                    last = d;
                    r = self.shape(&last);
                    *y += r.height;
                    hops += 1;
                    if *y >= 0 || hops > MAX_HOPS {
                        break;
                    }
                    cur = self.neighbor(&last, dir, x, y);
                }
                *y += r.y;
            }
            Direction::Down => {
                *y -= r.y;
                let mut cur = Some(dst.clone());
                while let Some(d) = cur {
                    *y -= r.height;
                    last = d;
                    r = self.shape(&last);
                    hops += 1;
                    if *y < r.height || hops > MAX_HOPS {
                        break;
                    }
                    cur = self.neighbor(&last, dir, x, y);
                }
                *y += r.y;
            }
        }
        dst = last;
        self.avoid_jump_zone(&dst, dir, x, y);
        Some(dst)
    }

    fn avoid_jump_zone(&self, dst: &str, dir: Direction, x: &mut i32, y: &mut i32) {
        if !self.is_primary(dst) {
            return;
        }
        let r = self.shape(dst);
        let t = self.map_to_fraction(dst, dir, *x, *y);
        let z = self.jump_zone(dst);
        let back = |d: Direction| self.config.neighbor(dst, d, t).is_some();
        match dir {
            Direction::Left => {
                if back(Direction::Right) && *x > r.x + r.width - 1 - z {
                    *x = r.x + r.width - 1 - z;
                }
            }
            Direction::Right => {
                if back(Direction::Left) && *x < r.x + z {
                    *x = r.x + z;
                }
            }
            Direction::Up => {
                if back(Direction::Down) && *y > r.y + r.height - 1 - z {
                    *y = r.y + r.height - 1 - z;
                }
            }
            Direction::Down => {
                if back(Direction::Up) && *y < r.y + z {
                    *y = r.y + z;
                }
            }
        }
    }
}

fn shape_of(info: &ScreenInfo) -> Rect {
    Rect {
        x: i32::from(info.x),
        y: i32::from(info.y),
        width: i32::from(info.width),
        height: i32::from(info.height),
    }
}

fn clamp16(v: i32) -> i16 {
    i16::try_from(v).unwrap_or(if v < 0 { i16::MIN } else { i16::MAX })
}

fn mask16(m: ModifierMask) -> u16 {
    u16::try_from(m & 0xffff).unwrap_or(0)
}

fn key16(k: KeyId) -> u16 {
    u16::try_from(k).unwrap_or(0)
}

fn button16(b: KeyButton) -> u16 {
    b
}

fn cid(id: usize) -> ClipboardId {
    ClipboardId::try_from(id).unwrap_or(0)
}
