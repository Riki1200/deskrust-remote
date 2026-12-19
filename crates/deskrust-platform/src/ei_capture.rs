//! Wayland server backend: input capture through the InputCapture portal
//! and libei in receiver mode (C++ `EiScreen` as primary +
//! `PortalInputCapture`).
//!
//! The portal puts pointer barriers on the edges that lead to other
//! computers. When the pointer crosses one, the compositor stops moving the
//! local cursor and hands every input event to us over libei until we
//! release it, giving the position the cursor reappears at.
//!
//! Limits of the portal, not of this code: the user confirms the capture
//! once per login, and Wayland gives no clipboard to a capture session, so
//! copies made on this computer are not shared (the C++ has the same
//! limitation).

use crate::keysym::keysym_to_key_id;
use crate::{Rect, ServerScreen, ServerScreenEvent, ServerScreenEvents, sides};
use ashpd::desktop::Session;
use ashpd::desktop::input_capture::{Barrier, Capabilities, InputCapture};
use deskrust_protocol::clipboard::ClipboardData;
use deskrust_protocol::keys::{
    ButtonId, KEY_NONE, KeyButton, KeyId, MOD_ALT, MOD_ALT_GR, MOD_CAPS_LOCK, MOD_CONTROL,
    MOD_NUM_LOCK, MOD_SHIFT, MOD_SUPER, ModifierMask,
};
use deskrust_protocol::message::ClipboardId;
use futures_util::StreamExt as _;
use kbvm::lookup::LookupTable;
use kbvm::{GroupIndex, Keycode};
use reis::ei;
use reis::event::{DeviceCapability, EiEvent};
use std::collections::HashSet;
use std::num::NonZeroU32;
use std::os::unix::fs::FileExt as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const NAME: &str = "deskrust-remote";
/// How long a barrier hit waits for the server to take the cursor before
/// the capture is released (no connected neighbour, a lock, a delay).
const UNCLAIMED_RELEASE: Duration = Duration::from_millis(250);
/// Smooth scrolling: pixels per wheel notch (libinput's 15° detent).
const SCROLL_PX_PER_NOTCH: f32 = 15.0;
const NOTCH: f32 = 120.0;

/// evdev button codes (`linux/input-event-codes.h`) to protocol buttons.
#[must_use]
pub fn button_from_evdev(code: u32) -> Option<ButtonId> {
    match code {
        0x110 => Some(1),         // BTN_LEFT
        0x112 => Some(2),         // BTN_MIDDLE
        0x111 => Some(3),         // BTN_RIGHT
        0x113 | 0x116 => Some(4), // BTN_SIDE, BTN_BACK
        0x114 | 0x115 => Some(5), // BTN_EXTRA, BTN_FORWARD
        _ => None,
    }
}

/// Real XKB modifier bits (Shift, Lock, Control, Mod1-5 in that order, as
/// every XKB keymap defines them) to protocol bits.
#[must_use]
pub fn mask_from_xkb(mods: u32) -> ModifierMask {
    let mut m = 0;
    for (bit, flag) in [
        (0x01, MOD_SHIFT),
        (0x02, MOD_CAPS_LOCK),
        (0x04, MOD_CONTROL),
        (0x08, MOD_ALT),
        (0x10, MOD_NUM_LOCK),
        (0x40, MOD_SUPER),
        (0x80, MOD_ALT_GR),
    ] {
        if mods & bit != 0 {
            m |= flag;
        }
    }
    m
}

/// libei events of one frame, turned into protocol events.
#[derive(Default)]
pub struct Translator {
    table: Option<LookupTable>,
    mods: u32,
    group: u32,
    /// Sub-pixel motion carried to the next frame.
    motion: (f32, f32),
    /// Smooth scroll carried to the next notch.
    scroll: (f32, f32),
    frame_motion: (f32, f32),
    frame_discrete: Option<(i32, i32)>,
    frame_smooth: (f32, f32),
    pressed: HashSet<u32>,
}

impl std::fmt::Debug for Translator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Translator")
            .field("has_keymap", &self.table.is_some())
            .field("mods", &self.mods)
            .finish_non_exhaustive()
    }
}

impl Translator {
    /// Load the keymap the compositor sent (XKB text).
    ///
    /// # Errors
    /// The keymap does not parse.
    pub fn set_keymap(&mut self, text: &[u8]) -> Result<(), String> {
        let keymap = crate::xkb::keymap_from_text(text)?;
        self.table = Some(keymap.to_builder().build_lookup_table());
        Ok(())
    }

    pub fn set_modifiers(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.mods = depressed | latched | locked;
        self.group = group;
    }

    /// The protocol mask of the current modifiers.
    #[must_use]
    pub fn mask(&self) -> ModifierMask {
        mask_from_xkb(self.mods)
    }

    /// The key id an evdev key gives with the current modifiers.
    #[must_use]
    pub fn key_id(&self, evdev: u32) -> KeyId {
        let Some(table) = &self.table else {
            return KEY_NONE;
        };
        table
            .lookup(
                GroupIndex(self.group),
                kbvm::ModifierMask(self.mods),
                Keycode::from_evdev(evdev),
            )
            .into_iter()
            .next()
            .map_or(KEY_NONE, |p| keysym_to_key_id(p.keysym().0, p.char()))
    }

    pub fn key(&mut self, evdev: u32, down: bool) -> Option<ServerScreenEvent> {
        let key = self.key_id(evdev);
        let mask = self.mask();
        // The protocol carries X keycodes (evdev + 8), like the C++ EiKeyState.
        let button = KeyButton::try_from(evdev + 8).unwrap_or(0);
        if down {
            let repeat = !self.pressed.insert(evdev);
            if key == KEY_NONE {
                return None;
            }
            Some(if repeat {
                ServerScreenEvent::KeyRepeat {
                    key,
                    mask,
                    count: 1,
                    button,
                    language: String::new(),
                }
            } else {
                ServerScreenEvent::KeyDown {
                    key,
                    mask,
                    button,
                    language: String::new(),
                }
            })
        } else {
            self.pressed.remove(&evdev);
            Some(ServerScreenEvent::KeyUp { key, mask, button })
        }
    }

    pub fn motion(&mut self, dx: f32, dy: f32) {
        self.frame_motion.0 += dx;
        self.frame_motion.1 += dy;
    }

    pub fn scroll_discrete(&mut self, dx: i32, dy: i32) {
        let (x, y) = self.frame_discrete.unwrap_or((0, 0));
        self.frame_discrete = Some((x + dx, y + dy));
    }

    pub fn scroll_smooth(&mut self, dx: f32, dy: f32) {
        self.frame_smooth.0 += dx;
        self.frame_smooth.1 += dy;
    }

    /// End of a frame: motion and scroll of the frame, whole units only.
    #[allow(clippy::cast_possible_truncation)]
    pub fn frame(&mut self) -> Vec<ServerScreenEvent> {
        let mut out = Vec::new();
        self.motion.0 += std::mem::take(&mut self.frame_motion.0);
        self.motion.1 += std::mem::take(&mut self.frame_motion.1);
        let (dx, dy) = (self.motion.0.trunc(), self.motion.1.trunc());
        if dx != 0.0 || dy != 0.0 {
            self.motion.0 -= dx;
            self.motion.1 -= dy;
            out.push(ServerScreenEvent::MotionSecondary {
                dx: dx as i32,
                dy: dy as i32,
            });
        }
        let smooth = std::mem::take(&mut self.frame_smooth);
        // libei scrolls down and right with positive values; the protocol
        // scrolls up and left.
        if let Some((x, y)) = self.frame_discrete.take() {
            self.scroll = (0.0, 0.0);
            if x != 0 || y != 0 {
                out.push(ServerScreenEvent::Wheel {
                    x_delta: -x,
                    y_delta: -y,
                });
            }
        } else if smooth != (0.0, 0.0) {
            self.scroll.0 += smooth.0 / SCROLL_PX_PER_NOTCH * NOTCH;
            self.scroll.1 += smooth.1 / SCROLL_PX_PER_NOTCH * NOTCH;
            let (x, y) = (self.scroll.0.trunc(), self.scroll.1.trunc());
            if x != 0.0 || y != 0.0 {
                self.scroll.0 -= x;
                self.scroll.1 -= y;
                out.push(ServerScreenEvent::Wheel {
                    x_delta: -(x as i32),
                    y_delta: -(y as i32),
                });
            }
        }
        out
    }

    /// Keys still held when the capture ends.
    pub fn release_all(&mut self) -> Vec<ServerScreenEvent> {
        let held: Vec<u32> = self.pressed.iter().copied().collect();
        held.into_iter()
            .filter_map(|k| self.key(k, false))
            .collect()
    }
}

/// Why the capture backend could not start.
#[derive(Debug)]
pub struct CaptureError(String);

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CaptureError {}

enum Cmd {
    Barriers(u32),
    Release(i32, i32),
}

#[derive(Debug, Default)]
struct State {
    shape: Rect,
    /// The compositor's zones, one per monitor.
    monitors: Vec<deskrust_protocol::about::Monitor>,
    /// The keymap's layout name.
    layout: String,
    cursor: (i32, i32),
    /// The compositor handed input to us.
    active: bool,
    /// The server took the cursor to another screen.
    left: bool,
    toggle: ModifierMask,
}

/// The Wayland server screen.
pub struct EiCaptureScreen {
    state: Arc<Mutex<State>>,
    cmd: UnboundedSender<Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for EiCaptureScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EiCaptureScreen").finish_non_exhaustive()
    }
}

impl EiCaptureScreen {
    /// Start an InputCapture session. The desktop asks the user to allow it.
    ///
    /// # Errors
    /// No portal, the user refused, or libei failed.
    pub async fn open(events: ServerScreenEvents) -> Result<Self, CaptureError> {
        let state = Arc::new(Mutex::new(State::default()));
        let (cmd, cmd_rx) = unbounded_channel();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let thread = {
            let state = Arc::clone(&state);
            std::thread::Builder::new()
                .name("ei-capture".into())
                .spawn(move || capture_thread(state, events, cmd_rx, ready_tx))
                .map_err(|e| CaptureError(e.to_string()))?
        };
        match ready_rx.await {
            Ok(Ok(())) => Ok(Self {
                state,
                cmd,
                thread: Some(thread),
            }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(CaptureError("the capture thread stopped".into())),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for EiCaptureScreen {
    fn drop(&mut self) {
        // Closing the channel ends the thread, which closes the session.
        let (tx, _) = unbounded_channel();
        drop(std::mem::replace(&mut self.cmd, tx));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl ServerScreen for EiCaptureScreen {
    fn shape(&self) -> Rect {
        self.lock().shape
    }

    fn cursor_pos(&self) -> (i32, i32) {
        self.lock().cursor
    }

    fn monitors(&self) -> Vec<deskrust_protocol::about::Monitor> {
        self.lock().monitors.clone()
    }

    fn keyboard_layout(&self) -> String {
        self.lock().layout.clone()
    }

    fn enter(&mut self, x: i32, y: i32) {
        let mut s = self.lock();
        s.left = false;
        s.cursor = (x, y);
        if s.active {
            s.active = false;
            drop(s);
            let _ = self.cmd.send(Cmd::Release(x, y));
        }
    }

    fn leave(&mut self) -> bool {
        let mut s = self.lock();
        if s.active {
            s.left = true;
        }
        s.left
    }

    fn warp(&mut self, x: i32, y: i32) {
        // Wayland moves the cursor only when the capture is released.
        self.lock().cursor = (x, y);
    }

    fn reconfigure(&mut self, sides: u32) {
        let _ = self.cmd.send(Cmd::Barriers(sides));
    }

    fn toggle_mask(&self) -> ModifierMask {
        self.lock().toggle
    }

    fn set_clipboard(&mut self, _id: ClipboardId, _data: &ClipboardData) {
        // No clipboard access for capture sessions on Wayland.
    }

    fn clipboard(&mut self, _id: ClipboardId) -> Option<ClipboardData> {
        None
    }
}

type Ready = tokio::sync::oneshot::Sender<Result<(), CaptureError>>;

fn capture_thread(
    state: Arc<Mutex<State>>,
    events: ServerScreenEvents,
    cmd: UnboundedReceiver<Cmd>,
    ready: Ready,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ready.send(Err(CaptureError(e.to_string())));
            return;
        }
    };
    rt.block_on(run(state, events, cmd, ready));
}

/// Barriers along the edges named by `sides`, one per zone edge on the
/// outside of the desktop.
/// The portal's zones as monitors; the one at the origin is the main one.
fn monitors_of(zones: &[(i32, i32, i32, i32)]) -> Vec<deskrust_protocol::about::Monitor> {
    let mut list: Vec<_> = zones
        .iter()
        .filter(|z| z.2 > 0 && z.3 > 0)
        .map(|&(x, y, width, height)| deskrust_protocol::about::Monitor {
            x,
            y,
            width,
            height,
            main: false,
        })
        .collect();
    let main = list
        .iter()
        .position(|m| m.contains(0, 0))
        .or_else(|| (!list.is_empty()).then_some(0));
    if let Some(i) = main {
        list[i].main = true;
    }
    list
}

fn barriers(zones: &[(i32, i32, i32, i32)], sides: u32) -> Vec<Barrier> {
    let mut out = Vec::new();
    let mut id = 1u32;
    let mut add = |pos: (i32, i32, i32, i32)| {
        if let Some(nz) = NonZeroU32::new(id) {
            out.push(Barrier::new(nz, pos));
        }
        id += 1;
    };
    let (min_x, min_y, max_x, max_y) = zones.iter().fold(
        (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        |(a, b, c, d), &(x, y, w, h)| (a.min(x), b.min(y), c.max(x + w), d.max(y + h)),
    );
    for &(x, y, w, h) in zones {
        if sides & sides::LEFT != 0 && x == min_x {
            add((x, y, x, y + h - 1));
        }
        if sides & sides::RIGHT != 0 && x + w == max_x {
            add((x + w, y, x + w, y + h - 1));
        }
        if sides & sides::TOP != 0 && y == min_y {
            add((x, y, x + w - 1, y));
        }
        if sides & sides::BOTTOM != 0 && y + h == max_y {
            add((x, y + h, x + w - 1, y + h));
        }
    }
    out
}

/// Puts barriers on the edges named by `sides` and turns the capture on,
/// or leaves it off when no edge leads to another computer. Returns
/// whether the capture is on.
///
/// GNOME takes new barriers only while the capture is off, so it is
/// turned off first. The portal answers a refused barrier in its reply,
/// not as a call error, so the reply is read.
async fn apply_barriers(
    portal: &InputCapture<'_>,
    session: &Session<'_, InputCapture<'_>>,
    zones: &[(i32, i32, i32, i32)],
    zone_set: u32,
    sides: u32,
) -> bool {
    if let Err(e) = portal.disable(session).await {
        log::debug!("input capture was not on: {e}");
    }
    let list = barriers(zones, sides);
    if list.is_empty() {
        log::info!("input capture off: no other computer next to an edge of this screen");
        return false;
    }
    let refused = match portal.set_pointer_barriers(session, &list, zone_set).await {
        Err(e) => {
            log::warn!("cannot set pointer barriers: {e}");
            return false;
        }
        Ok(request) => match request.response() {
            Err(e) => {
                log::warn!("the desktop refused the pointer barriers: {e}");
                return false;
            }
            Ok(r) => r.failed_barriers().len(),
        },
    };
    if refused == list.len() {
        log::warn!("the desktop refused all {refused} pointer barriers");
        return false;
    }
    if refused > 0 {
        log::warn!(
            "the desktop refused {refused} of {} pointer barriers",
            list.len()
        );
    }
    match portal.enable(session).await {
        Ok(()) => {
            log::info!(
                "input capture on: {} pointer barriers on sides {sides:#x}",
                list.len() - refused
            );
            true
        }
        Err(e) => {
            log::warn!("cannot enable input capture: {e}");
            false
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn run(
    state: Arc<Mutex<State>>,
    events: ServerScreenEvents,
    mut cmd: UnboundedReceiver<Cmd>,
    ready: Ready,
) {
    let lock = || state.lock().unwrap_or_else(PoisonError::into_inner);
    let fail = |e: &dyn std::fmt::Display| CaptureError(format!("input capture portal: {e}"));

    let setup = async {
        let portal = InputCapture::new().await.map_err(|e| fail(&e))?;
        Ok::<_, CaptureError>(portal)
    };
    let portal = match setup.await {
        Ok(p) => p,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let session = match portal
        .create_session(None, Capabilities::Keyboard | Capabilities::Pointer)
        .await
    {
        Ok((s, _caps)) => s,
        Err(e) => {
            let _ = ready.send(Err(fail(&e)));
            return;
        }
    };
    let ei_setup = async {
        let fd = portal
            .connect_to_eis(&session)
            .await
            .map_err(|e| fail(&e))?;
        let socket = std::os::unix::net::UnixStream::from(fd);
        let ctx = ei::Context::new(socket).map_err(|e| fail(&e))?;
        ctx.handshake_tokio(NAME, ei::handshake::ContextType::Receiver)
            .await
            .map_err(|e| fail(&e))
    };
    let (conn, mut stream) = match ei_setup.await {
        Ok(v) => v,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let (Ok(mut activated), Ok(mut deactivated), Ok(mut disabled), Ok(mut zones_changed)) = (
        portal.receive_activated().await,
        portal.receive_deactivated().await,
        portal.receive_disabled().await,
        portal.receive_zones_changed().await,
    ) else {
        let _ = ready.send(Err(CaptureError("cannot follow the capture portal".into())));
        return;
    };

    let load_zones = || async {
        let zones = portal.zones(&session).await.ok()?.response().ok()?;
        let list: Vec<(i32, i32, i32, i32)> = zones
            .regions()
            .iter()
            .map(|r| {
                (
                    r.x_offset(),
                    r.y_offset(),
                    i32::try_from(r.width()).unwrap_or(0),
                    i32::try_from(r.height()).unwrap_or(0),
                )
            })
            .collect();
        Some((list, zones.zone_set()))
    };
    let Some((mut zones, mut zone_set)) = load_zones().await else {
        let _ = ready.send(Err(CaptureError("the portal gave no screen zones".into())));
        return;
    };
    let update_shape = |zones: &[(i32, i32, i32, i32)]| {
        let (x0, y0, x1, y1) = zones.iter().fold(
            (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
            |(a, b, c, d), &(x, y, w, h)| (a.min(x), b.min(y), c.max(x + w), d.max(y + h)),
        );
        let mut s = lock();
        s.shape = Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        s.monitors = monitors_of(zones);
        if s.cursor == (0, 0) {
            s.cursor = s.shape.center();
        }
    };
    update_shape(&zones);
    log::info!("input capture ready: {:?}", lock().shape);
    let _ = ready.send(Ok(()));

    let mut sides = 0u32;
    let mut activation: Option<u32> = None;
    let mut translator = Translator::default();
    let unclaimed = tokio::time::sleep(Duration::from_secs(3600));
    tokio::pin!(unclaimed);
    let mut unclaimed_armed = false;

    loop {
        tokio::select! {
            c = cmd.recv() => match c {
                None => break,
                Some(Cmd::Barriers(new)) => {
                    if new != sides {
                        sides = new;
                        apply_barriers(&portal, &session, &zones, zone_set, sides).await;
                    }
                }
                Some(Cmd::Release(x, y)) => {
                    for ev in translator.release_all() {
                        let _ = events.send(ev);
                    }
                    #[allow(clippy::cast_lossless)]
                    let pos = Some((f64::from(x), f64::from(y)));
                    if let Err(e) = portal.release(&session, activation.take(), pos).await {
                        log::warn!("cannot release the capture: {e}");
                    }
                }
            },
            Some(a) = activated.next() => {
                activation = a.activation_id();
                #[allow(clippy::cast_possible_truncation)]
                let (x, y) = a.cursor_position().map_or((0, 0), |(x, y)| (x as i32, y as i32));
                let edge = {
                    let mut s = lock();
                    s.active = true;
                    s.left = false;
                    let r = s.shape;
                    let edge = (x.clamp(r.x, r.x + r.width - 1), y.clamp(r.y, r.y + r.height - 1));
                    s.cursor = edge;
                    edge
                };
                log::debug!("input captured at {x},{y}");
                let _ = events.send(ServerScreenEvent::MotionPrimary { x: edge.0, y: edge.1 });
                unclaimed.as_mut().reset(tokio::time::Instant::now() + UNCLAIMED_RELEASE);
                unclaimed_armed = true;
            },
            () = &mut unclaimed, if unclaimed_armed => {
                unclaimed_armed = false;
                let release = {
                    let mut s = lock();
                    if s.active && !s.left {
                        s.active = false;
                        // A step back from the barrier.
                        let r = s.shape;
                        let (cx, cy) = r.center();
                        let (x, y) = s.cursor;
                        Some((x + (cx - x).signum(), y + (cy - y).signum()))
                    } else {
                        None
                    }
                };
                if let Some((x, y)) = release {
                    let pos = Some((f64::from(x), f64::from(y)));
                    let _ = portal.release(&session, activation.take(), pos).await;
                }
            },
            Some(_) = deactivated.next() => {
                let was_left = {
                    let mut s = lock();
                    let was = s.active && s.left;
                    s.active = false;
                    was
                };
                activation = None;
                for ev in translator.release_all() {
                    let _ = events.send(ev);
                }
                if was_left {
                    #[allow(clippy::cast_possible_truncation)]
                    let (x, y) = lock().cursor;
                    log::info!("the desktop ended the input capture");
                    let _ = events.send(ServerScreenEvent::CaptureEnded { x, y });
                }
            },
            Some(_) = disabled.next() => {
                // Also after our own Disable, before new barriers.
                log::debug!("input capture disabled");
            },
            Some(_) = zones_changed.next() => {
                if let Some((z, set)) = load_zones().await {
                    zones = z;
                    zone_set = set;
                    update_shape(&zones);
                    apply_barriers(&portal, &session, &zones, zone_set, sides).await;
                    let _ = events.send(ServerScreenEvent::Screen(crate::ScreenEvent::ShapeChanged));
                }
            },
            ev = stream.next() => {
                let Some(ev) = ev else {
                    let _ = events.send(ServerScreenEvent::Screen(crate::ScreenEvent::Failed("libei closed".into())));
                    break;
                };
                let ev = match ev {
                    Ok(e) => e,
                    Err(e) => {
                        let _ = events.send(ServerScreenEvent::Screen(crate::ScreenEvent::Failed(format!("libei: {e}"))));
                        break;
                    }
                };
                let forward = lock().left;
                match ev {
                    EiEvent::SeatAdded(seat) => {
                        seat.seat.bind_capabilities(
                            DeviceCapability::Pointer
                                | DeviceCapability::PointerAbsolute
                                | DeviceCapability::Keyboard
                                | DeviceCapability::Button
                                | DeviceCapability::Scroll,
                        );
                        let _ = conn.flush();
                    }
                    EiEvent::DeviceAdded(added) => {
                        if let Some(keymap) = added.device.keymap() {
                            match read_keymap_text(keymap) {
                                Ok(text) => {
                                    if let Some(name) = crate::about::xkb_layout_name(
                                        &String::from_utf8_lossy(&text),
                                    ) {
                                        log::info!("keyboard layout: {name}");
                                        lock().layout = name;
                                    }
                                    match translator.set_keymap(&text) {
                                        Ok(()) => log::info!("capture keymap loaded"),
                                        Err(e) => {
                                            log::warn!("cannot parse the capture keymap: {e}");
                                        }
                                    }
                                }
                                Err(e) => log::warn!("cannot read the capture keymap: {e}"),
                            }
                        }
                    }
                    EiEvent::KeyboardModifiers(m) => {
                        translator.set_modifiers(m.depressed, m.latched, m.locked, m.group);
                        let locks = mask_from_xkb(m.locked) & (MOD_CAPS_LOCK | MOD_NUM_LOCK);
                        lock().toggle = locks;
                    }
                    EiEvent::PointerMotion(m) if forward => translator.motion(m.dx, m.dy),
                    EiEvent::Button(b) if forward => {
                        if let Some(button) = button_from_evdev(b.button) {
                            let down = b.state == ei::button::ButtonState::Press;
                            let _ = events.send(if down {
                                ServerScreenEvent::ButtonDown(button)
                            } else {
                                ServerScreenEvent::ButtonUp(button)
                            });
                        }
                    }
                    EiEvent::ScrollDiscrete(s) if forward => translator.scroll_discrete(s.discrete_dx, s.discrete_dy),
                    EiEvent::ScrollDelta(s) if forward => translator.scroll_smooth(s.dx, s.dy),
                    EiEvent::KeyboardKey(k) if forward => {
                        let down = k.state == ei::keyboard::KeyState::Press;
                        if let Some(ev) = translator.key(k.key, down) {
                            let _ = events.send(ev);
                        }
                    }
                    EiEvent::Frame(_) if forward => {
                        for ev in translator.frame() {
                            let _ = events.send(ev);
                        }
                    }
                    EiEvent::Disconnected(d) => {
                        let _ = events.send(ServerScreenEvent::Screen(crate::ScreenEvent::Failed(
                            format!("the compositor ended the capture session: {:?}", d.reason),
                        )));
                        break;
                    }
                    _ => {}
                }
            }
        }
    }
    let _ = portal.disable(&session).await;
    let _ = session.close().await;
}

fn read_keymap_text(keymap: &reis::event::Keymap) -> Result<Vec<u8>, String> {
    if keymap.type_ != ei::keyboard::KeymapType::Xkb {
        return Err("not an XKB keymap".into());
    }
    let file = std::fs::File::from(keymap.fd.try_clone().map_err(|e| e.to_string())?);
    let mut buf = vec![0u8; keymap.size as usize];
    file.read_exact_at(&mut buf, 0).map_err(|e| e.to_string())?;
    while buf.last() == Some(&0) {
        buf.pop();
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrust_protocol::keys::KEY_SHIFT_L;

    /// The US layout from the system's XKB data; `None` when it is not
    /// installed (minimal containers), and the test is skipped.
    fn us() -> Option<Translator> {
        if !std::path::Path::new("/usr/share/X11/xkb/symbols/us").exists() {
            return None;
        }
        let mut t = Translator::default();
        t.set_keymap(crate::xkb::compile_layout_text("us").as_bytes())
            .unwrap();
        Some(t)
    }

    #[test]
    fn keys_follow_modifiers() {
        let Some(mut t) = us() else {
            return;
        };
        // evdev 30 = KEY_A, 42 = KEY_LEFTSHIFT, 3 = KEY_2
        assert_eq!(
            t.key(30, true),
            Some(ServerScreenEvent::KeyDown {
                key: u32::from('a'),
                mask: 0,
                button: 38,
                language: String::new()
            })
        );
        assert!(matches!(
            t.key(30, true),
            Some(ServerScreenEvent::KeyRepeat { .. })
        ));
        assert!(matches!(
            t.key(30, false),
            Some(ServerScreenEvent::KeyUp { key: 0x61, .. })
        ));
        assert!(matches!(
            t.key(42, true),
            Some(ServerScreenEvent::KeyDown {
                key: KEY_SHIFT_L,
                ..
            })
        ));
        t.set_modifiers(0x1, 0, 0, 0);
        assert!(matches!(
            t.key(3, true),
            Some(ServerScreenEvent::KeyDown {
                key: 0x40,
                mask: MOD_SHIFT,
                button: 11,
                ..
            })
        ));
        let released = t.release_all();
        assert_eq!(released.len(), 2, "{released:?}");
    }

    #[test]
    fn motion_and_scroll_keep_fractions() {
        let mut t = Translator::default();
        t.motion(0.6, -0.4);
        assert_eq!(t.frame(), []);
        t.motion(0.6, -0.8);
        assert_eq!(
            t.frame(),
            [ServerScreenEvent::MotionSecondary { dx: 1, dy: -1 }]
        );
        // A wheel notch down is a negative protocol delta.
        t.scroll_discrete(0, 120);
        t.scroll_smooth(0.0, 15.0); // ignored: the frame has a discrete value
        assert_eq!(
            t.frame(),
            [ServerScreenEvent::Wheel {
                x_delta: 0,
                y_delta: -120
            }]
        );
        t.scroll_smooth(0.0, 7.5);
        assert_eq!(
            t.frame(),
            [ServerScreenEvent::Wheel {
                x_delta: 0,
                y_delta: -60
            }]
        );
    }

    #[test]
    fn zones_become_monitors() {
        let m = super::monitors_of(&[(1920, 0, 2560, 1440), (0, 0, 1920, 1080), (0, 0, 0, 5)]);
        assert_eq!(m.len(), 2);
        assert!(!m[0].main);
        assert!(m[1].main);
        assert_eq!((m[0].x, m[0].width), (1920, 2560));
        assert!(super::monitors_of(&[]).is_empty());
    }

    #[test]
    fn buttons_and_masks() {
        assert_eq!(button_from_evdev(0x110), Some(1));
        assert_eq!(button_from_evdev(0x111), Some(3));
        assert_eq!(button_from_evdev(0x112), Some(2));
        assert_eq!(button_from_evdev(0x116), Some(4));
        assert_eq!(button_from_evdev(0x200), None);
        assert_eq!(
            mask_from_xkb(0x1 | 0x4 | 0x80),
            MOD_SHIFT | MOD_CONTROL | MOD_ALT_GR
        );
    }

    #[test]
    fn barriers_on_outer_edges_only() {
        // Two monitors side by side; barriers on the right of the right one.
        let zones = [(0, 0, 1920, 1080), (1920, 0, 2560, 1440)];
        let b = barriers(&zones, sides::RIGHT);
        assert_eq!(b.len(), 1);
        let all = barriers(
            &zones,
            sides::LEFT | sides::RIGHT | sides::TOP | sides::BOTTOM,
        );
        // left: 1, right: 1, top: 2, bottom: 1 (only the taller one reaches 1440)
        assert_eq!(all.len(), 5);
    }
}
