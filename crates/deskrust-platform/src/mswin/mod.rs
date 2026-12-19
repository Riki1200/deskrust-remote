//! Windows backend, client and server, on the user's desktop.
//!
//! - Client: input arrives as `SendInput` calls; keys are typed through the
//!   active layout of the window in front ([`crate::win_keys`]), with a
//!   Unicode fallback for characters the layout lacks.
//! - Server: low-level keyboard and mouse hooks watch the jump zones and,
//!   while another screen has the cursor, swallow input and forward it. A
//!   1×1 window with a blank cursor sits under the parked cursor.
//!
//! - Secure desktop: input to UAC prompts, the logon and lock screens goes
//!   to another desktop. Every thread that injects, hooks or owns the
//!   window follows the desktop that receives input; this only succeeds
//!   when the core runs as SYSTEM, started by the service
//!   (`deskrust-remote-daemon`). Ctrl+Alt+Del is asked of the service too,
//!   which calls `SendSAS`.
//!
//! Every system call is in [`sys`]. Not done yet: keyboard layout
//! switching on the client, and hotkeys while the cursor is here.

pub(crate) mod sys;

use crate::keyboard::Keyboard;
use crate::win_keys::{
    self as wk, CtrlAltDel, EXTENDED, HookKeys, Typed, WinKeymap, absolute_input, build_keymap,
    button_from_hook, button_input, ctrl_alt_del, decode, event_mask, html_from_windows,
    html_to_windows, is_bogus_motion, key_id_from_event, text_from_windows, text_to_windows,
    wheel_from_hook, wheel_input,
};
use crate::{
    ClientScreen, Rect, ScreenEvent, ScreenEvents, ServerScreen, ServerScreenEvent,
    ServerScreenEvents,
};
use deskrust_protocol::clipboard::{ClipboardData, Format};
use deskrust_protocol::keys::{
    ButtonId, KEY_DELETE, KEY_NONE, KeyButton, KeyId, MOD_ALT, MOD_CAPS_LOCK, MOD_CONTROL,
    MOD_NUM_LOCK, MOD_SCROLL_LOCK, ModifierMask,
};
use deskrust_protocol::message::ClipboardId;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use sys::{HookEvent, LoopEnd, SystemLayout, Window, WindowEvent};

const KEYEVENTF_EXTENDEDKEY: u32 = 0x0001;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const KEYEVENTF_UNICODE: u32 = 0x0004;

/// Where the window thread reports.
#[derive(Clone)]
enum Sink {
    Client(ScreenEvents),
    Server(ServerScreenEvents),
}

impl Sink {
    fn screen(&self, e: ScreenEvent) {
        match self {
            Self::Client(t) => {
                let _ = t.send(e);
            }
            Self::Server(t) => {
                let _ = t.send(ServerScreenEvent::Screen(e));
            }
        }
    }

    fn server(&self, e: ServerScreenEvent) {
        if let Self::Server(t) = self {
            let _ = t.send(e);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The cursor is here: watch, change nothing.
    Watch,
    /// Another screen has the cursor: swallow and forward.
    Relay,
}

/// Server state shared by the core's calls and the hook, which runs on
/// the window thread. Never call into the window thread (show, hide)
/// while holding it: the hook may be waiting for it.
#[derive(Debug)]
struct Capture {
    mode: Mode,
    shape: Rect,
    center: (i32, i32),
    keys: HookKeys,
    /// Mouse buttons down, by protocol id.
    buttons: HashSet<ButtonId>,
    /// Keys forwarded down, by button, with the id sent.
    sent: HashMap<KeyButton, KeyId>,
    /// Keys already down when the cursor left: their release goes to the
    /// local system, which saw them pressed.
    local: HashSet<u32>,
    /// Layout of the window that had focus when the cursor left.
    layout: SystemLayout,
    flush_dead: bool,
}

impl Capture {
    fn new() -> Self {
        let shape = sys::virtual_screen();
        Self {
            mode: Mode::Watch,
            shape,
            center: shape.center(),
            keys: HookKeys::default(),
            buttons: HashSet::new(),
            sent: HashMap::new(),
            local: HashSet::new(),
            layout: SystemLayout::of_foreground(),
            flush_dead: false,
        }
    }

    /// A hooked event; `true` swallows it.
    fn on_hook(&mut self, event: HookEvent, sink: &Sink) -> bool {
        match event {
            HookEvent::Mouse {
                msg, x, y, data, ..
            } => self.on_mouse(msg, x, y, data, sink),
            HookEvent::Key {
                vk,
                scan,
                extended,
                up,
                ..
            } => self.on_key(vk, scan, extended, up, sink),
        }
    }

    fn on_mouse(&mut self, msg: u32, x: i32, y: i32, data: u32, sink: &Sink) -> bool {
        let relay = self.mode == Mode::Relay;
        if msg == wk::WM_MOUSEMOVE {
            if relay {
                let (dx, dy) = (x - self.center.0, y - self.center.1);
                if (dx, dy) != (0, 0) && !is_bogus_motion(dx, dy, self.center, self.shape) {
                    sink.server(ServerScreenEvent::MotionSecondary { dx, dy });
                }
            } else {
                let s = self.shape;
                let x = x.clamp(s.x, s.x + s.width - 1);
                let y = y.clamp(s.y, s.y + s.height - 1);
                sink.server(ServerScreenEvent::MotionPrimary { x, y });
            }
            return relay;
        }
        if let Some((button, press)) = button_from_hook(msg, data >> 16) {
            if press {
                self.buttons.insert(button);
            } else {
                self.buttons.remove(&button);
            }
            if relay {
                sink.server(if press {
                    ServerScreenEvent::ButtonDown(button)
                } else {
                    ServerScreenEvent::ButtonUp(button)
                });
            }
            return relay;
        }
        if let Some((x_delta, y_delta)) = wheel_from_hook(msg, (data >> 16) as u16 as i16) {
            if relay {
                sink.server(ServerScreenEvent::Wheel { x_delta, y_delta });
            }
            return relay;
        }
        false
    }

    fn on_key(&mut self, vk: u32, scan: u32, extended: bool, up: bool, sink: &Sink) -> bool {
        let mut button = (scan & 0xff) as KeyButton | if extended { EXTENDED } else { 0 };
        // Right Shift reports the extended flag; C++ clears it.
        if vk == wk::VK_RSHIFT {
            button &= !EXTENDED;
        }
        if button == 0 {
            // Badly synthesised events (some mouse software) carry no scan
            // code: take the layout's.
            button = wk::Layout::vk_to_scan(&self.layout, vk) as KeyButton;
            if button == 0 {
                return false;
            }
        }
        self.keys.set(vk, !up);
        if self.mode == Mode::Watch {
            return false;
        }
        // Lock keys also toggle here, so the state stays in step.
        let pass = matches!(vk, wk::VK_CAPITAL | wk::VK_NUMLOCK | wk::VK_SCROLL);
        let toggles = sys::toggles();
        let mask = self.keys.mask(toggles);
        if up {
            if self.local.remove(&vk) {
                return false;
            }
            if let Some(key) = self.sent.remove(&button) {
                sink.server(ServerScreenEvent::KeyUp { key, mask, button });
            }
            return !pass;
        }

        let (id, mask, button) = match ctrl_alt_del(vk, mask) {
            CtrlAltDel::Discard => return true,
            CtrlAltDel::Emulate => {
                let del = wk::Layout::vk_to_scan(&self.layout, wk::VK_DELETE) as KeyButton;
                (KEY_DELETE, mask, del | EXTENDED)
            }
            CtrlAltDel::No => {
                if self.flush_dead {
                    self.layout.flush_dead_keys();
                    self.flush_dead = false;
                }
                let keys = self.keys.for_translation(toggles);
                let menu = keys[wk::VK_MENU as usize] & 0x80 != 0;
                let mut typed = self.layout.translate(vk, scan, &keys, menu);
                let mut no_alt_gr = false;
                if typed == Typed::Nothing
                    && self.keys.is_down(wk::VK_CONTROL)
                    && self.keys.is_down(wk::VK_MENU)
                {
                    // Control+Alt is a shortcut here, not AltGr: send the
                    // plain character with Control and Alt in the mask.
                    no_alt_gr = true;
                    let plain = HookKeys::without_control_alt(keys);
                    typed = self.layout.translate(vk, scan, &plain, false);
                }
                if let Typed::Pair(accent, _) = typed {
                    // A dead key that could not combine: the accent first.
                    sink.server(ServerScreenEvent::KeyDown {
                        key: accent,
                        mask: event_mask(mask, accent, no_alt_gr),
                        button,
                        language: String::new(),
                    });
                    sink.server(ServerScreenEvent::KeyUp {
                        key: accent,
                        mask,
                        button,
                    });
                }
                let id = key_id_from_event(vk, button, typed);
                (id, event_mask(mask, id, no_alt_gr), button)
            }
        };
        if id == KEY_NONE {
            // A dead key waiting for the next one, or nothing to send.
            return !pass;
        }
        if let Some(&key) = self.sent.get(&button) {
            sink.server(ServerScreenEvent::KeyRepeat {
                key,
                mask,
                count: 1,
                button,
                language: String::new(),
            });
        } else {
            self.sent.insert(button, id);
            sink.server(ServerScreenEvent::KeyDown {
                key: id,
                mask,
                button,
                language: String::new(),
            });
        }
        !pass
    }
}

/// A Windows screen: a client or a server, per constructor.
pub struct WindowsScreen {
    /// The backend window; replaced when the backend moves to another
    /// desktop.
    window: SharedWindow,
    /// Keys whose press was sent as Ctrl+Alt+Del through the service:
    /// their release is not injected.
    sas_keys: HashSet<KeyButton>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    capture: Arc<Mutex<Capture>>,
    // Client side.
    layout: SystemLayout,
    keymap: WinKeymap,
    keyboard: Keyboard,
    /// Keys typed as Unicode (not in the layout), by button.
    unicode: HashMap<KeyButton, Vec<u16>>,
    /// Press the server's physical keys and let this layout type.
    physical: Option<crate::phys_keys::KeyOrigin>,
    // Server side.
    saver: Option<SaverWatch>,
}

/// Polls whether the screensaver runs (Windows sends no event for it).
#[derive(Debug)]
struct SaverWatch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl SaverWatch {
    fn start(events: ServerScreenEvents) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("deskrust-saver".into())
            .spawn(move || {
                let mut was = sys::screensaver_running();
                while !flag.load(Ordering::SeqCst) {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    let now = sys::screensaver_running();
                    if now != was {
                        was = now;
                        let _ = events.send(ServerScreenEvent::Screensaver(now));
                    }
                }
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for SaverWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl std::fmt::Debug for WindowsScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsScreen")
            .field("thread_id", &self.thread_id)
            .finish_non_exhaustive()
    }
}

fn lock(m: &Mutex<Capture>) -> MutexGuard<'_, Capture> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl WindowsScreen {
    /// A client screen: input from the server is injected here.
    ///
    /// # Errors
    /// The backend window could not be created.
    pub fn open(events: ScreenEvents) -> Result<Self, String> {
        Self::start(Sink::Client(events))
    }

    /// The server screen: this computer's keyboard and mouse are shared.
    ///
    /// # Errors
    /// The window or the input hooks could not be set up.
    pub fn open_server(events: ServerScreenEvents) -> Result<Self, String> {
        let watch = events.clone();
        let mut screen = Self::start(Sink::Server(events))?;
        screen.saver = Some(SaverWatch::start(watch));
        Ok(screen)
    }

    fn start(sink: Sink) -> Result<Self, String> {
        sys::set_dpi_aware();
        let capture = Arc::new(Mutex::new(Capture::new()));
        let window = SharedWindow::default();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
        let thread = {
            let capture = Arc::clone(&capture);
            let window = window.clone();
            std::thread::Builder::new()
                .name("deskrust-windows".into())
                .spawn(move || window_thread(&sink, &capture, &window, &ready_tx))
                .map_err(|e| e.to_string())?
        };
        let thread_id = ready_rx
            .recv()
            .map_err(|_| "the backend thread stopped".to_owned())??;
        let layout = SystemLayout::of_foreground();
        let keymap = build_keymap(&layout);
        log::debug!("windows keymap: {} key ids", keymap.index.len());
        Ok(Self {
            window,
            thread_id,
            thread: Some(thread),
            capture,
            layout,
            keyboard: Keyboard::new(keymap.index.clone()),
            keymap,
            unicode: HashMap::new(),
            physical: None,
            saver: None,
            sas_keys: HashSet::new(),
        })
    }

    /// Rebuild the key map if the window in front uses another layout.
    fn refresh_layout(&mut self) {
        let layout = SystemLayout::of_foreground();
        if layout != self.layout {
            self.layout = layout;
            self.keymap = build_keymap(&layout);
            self.keyboard.set_index(self.keymap.index.clone());
            log::debug!("windows keymap: {} key ids", self.keymap.index.len());
        }
    }

    fn release_all(&mut self) {
        self.keyboard.release_all(&mut send_keycode);
        for (_, units) in self.unicode.drain() {
            send_unicode(&units, false);
        }
    }

    fn read_clipboard(&self, id: ClipboardId) -> Option<ClipboardData> {
        if id != 0 {
            return None; // Windows has one clipboard, no selection
        }
        let sys::ClipboardContents { text, html, dib } = sys::read_clipboard(self.window.get())?;
        let mut data = ClipboardData::default();
        if let Some(text) = text {
            data.formats.insert(Format::Text, text_from_windows(&text));
        }
        if let Some(fragment) = html.as_deref().and_then(html_from_windows) {
            data.formats.insert(Format::Html, fragment);
        }
        // Only DIBs the other side can show (24 or 32 bits, uncompressed).
        if let Some(dib) = dib.filter(|d| crate::clipboard_image::rgba_from_dib(d).is_some()) {
            data.formats.insert(Format::Bitmap, dib);
        }
        Some(data)
    }

    fn write_clipboard(&self, id: ClipboardId, data: &ClipboardData) {
        if id != 0 {
            return;
        }
        let text = data.formats.get(&Format::Text).map(|t| text_to_windows(t));
        let html = data.formats.get(&Format::Html).map(|h| html_to_windows(h));
        let dib = data.formats.get(&Format::Bitmap).map(Vec::as_slice);
        if !sys::write_clipboard(self.window.get(), text.as_deref(), html.as_deref(), dib) {
            log::warn!("cannot write the clipboard");
        }
    }
}

/// Installed keyboard layouts as ISO 639 codes, without duplicates.
fn installed_languages() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in sys::keyboard_layout_langids() {
        if let Some(lang) = crate::layouts::language_from_langid(id) {
            if !out.iter().any(|l| l == lang) {
                out.push(lang.to_owned());
            }
        }
    }
    out
}

impl Drop for WindowsScreen {
    fn drop(&mut self) {
        sys::quit_thread(self.thread_id);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The current backend window, readable from any thread.
#[derive(Debug, Clone, Default)]
struct SharedWindow(Arc<AtomicUsize>);

impl SharedWindow {
    fn get(&self) -> Window {
        Window::from_raw(self.0.load(Ordering::Acquire))
    }

    fn set(&self, window: Window) {
        self.0.store(window.to_raw(), Ordering::Release);
    }
}

/// The window thread's id, or why it could not start.
type Ready = std::sync::mpsc::SyncSender<Result<u32, String>>;

/// The window thread: owns the backend window (and, for a server, the
/// hooks). When input moves to another desktop it drops them, moves there
/// and builds them again.
fn window_thread(sink: &Sink, capture: &Arc<Mutex<Capture>>, shared: &SharedWindow, ready: &Ready) {
    let mut first = true;
    loop {
        sys::follow_input_desktop();
        let window = create_window(sink, capture);
        match &window {
            Ok(w) => {
                shared.set(*w);
                if first {
                    let _ = ready.send(Ok(sys::current_thread_id()));
                }
            }
            Err(e) if first => {
                let _ = ready.send(Err(e.clone()));
                return;
            }
            // Keep running without a window until the next desktop change.
            Err(e) => log::warn!("windows backend: {e}"),
        }
        first = false;
        let end = sys::run_message_loop();
        if let Ok(w) = window {
            w.destroy();
        }
        if end == LoopEnd::Quit {
            return;
        }
    }
}

/// The backend window and, for a server, the input hooks, on the calling
/// thread's desktop.
fn create_window(sink: &Sink, capture: &Arc<Mutex<Capture>>) -> Result<Window, String> {
    let window = {
        let sink = sink.clone();
        let capture = Arc::clone(capture);
        Window::create(move |event| match event {
            WindowEvent::DisplayChange => {
                let shape = sys::virtual_screen();
                {
                    let mut c = lock(&capture);
                    c.shape = shape;
                    c.center = shape.center();
                }
                sink.screen(ScreenEvent::ShapeChanged);
            }
            WindowEvent::ClipboardUpdate { ours } => {
                if !ours {
                    sink.screen(ScreenEvent::ClipboardGrabbed(0));
                }
            }
        })
    };
    let window = window?;
    if let Sink::Server(_) = sink {
        let sink = sink.clone();
        let capture = Arc::clone(capture);
        if let Err(e) = sys::install_hooks(move |event| lock(&capture).on_hook(event, &sink)) {
            window.destroy();
            return Err(e);
        }
    }
    Ok(window)
}

/// Press or release a key-map keycode.
fn send_keycode(code: u32, down: bool) {
    let (vk, button) = decode(code);
    let mut flags = if down { 0 } else { KEYEVENTF_KEYUP };
    if button & EXTENDED != 0 {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    sys::send_key(vk as u16, button & 0xff, flags);
}

/// Type UTF-16 units directly (characters the layout cannot produce).
fn send_unicode(units: &[u16], down: bool) {
    let flags = KEYEVENTF_UNICODE | if down { 0 } else { KEYEVENTF_KEYUP };
    for &u in units {
        sys::send_key(0, u, flags);
    }
}

/// The UTF-16 form of a key id that is a printable character.
fn unicode_units(id: KeyId) -> Option<Vec<u16>> {
    let printable = id >= 0x20
        && !(0x7f..0xa0).contains(&id)
        && !(0x0300..=0x036f).contains(&id) // dead keys
        && !(0xe000..=0xf8ff).contains(&id); // Deskflow's special keys
    let c = char::from_u32(id).filter(|_| printable)?;
    let mut buf = [0u16; 2];
    Some(c.encode_utf16(&mut buf).to_vec())
}

fn locks_mask(t: wk::Toggles) -> ModifierMask {
    let mut m = 0;
    for (on, bit) in [
        (t.caps, MOD_CAPS_LOCK),
        (t.num, MOD_NUM_LOCK),
        (t.scroll, MOD_SCROLL_LOCK),
    ] {
        if on {
            m |= bit;
        }
    }
    m
}

impl ClientScreen for WindowsScreen {
    fn shape(&self) -> Rect {
        sys::virtual_screen()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        sys::cursor_pos().unwrap_or_default()
    }

    fn disable(&mut self) {
        self.release_all();
    }

    fn enter(&mut self, mask: ModifierMask) {
        self.refresh_layout();
        let t = sys::toggles();
        self.keyboard.set_locks(t.caps, t.num);
        self.keyboard.sync_locks(&mut send_keycode, mask);
    }

    fn leave(&mut self) {
        self.release_all();
    }

    fn key_down(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton, _language: &str) {
        if key == KEY_DELETE && mask & (MOD_CONTROL | MOD_ALT) == MOD_CONTROL | MOD_ALT {
            if sys::request_secure_attention() {
                log::info!("Ctrl+Alt+Del sent through the service");
                self.sas_keys.insert(button);
                return;
            }
            log::info!(
                "Ctrl+Alt+Del needs the DeskRust Remote service \
                 (deskrust-remote-daemon install); sending the keys instead"
            );
        }
        self.refresh_layout();
        // This computer's layout types the server's physical key. Keys
        // with an E0 prefix (arrows, right Ctrl/Alt...) mean the same on
        // every layout and keep the usual path.
        if let Some(scan) = self
            .physical
            .and_then(|o| crate::phys_keys::windows_scan(o, button))
            .filter(|s| s & EXTENDED == 0)
        {
            let vk = wk::Layout::scan_to_vk(&self.layout, u32::from(scan));
            if vk != 0 {
                self.keyboard
                    .press_code(&mut send_keycode, button, wk::encode(vk, scan));
                return;
            }
        }
        if self.keyboard.key_down(&mut send_keycode, key, button) {
            return;
        }
        if let Some(units) = unicode_units(key) {
            send_unicode(&units, true);
            self.unicode.insert(button, units);
        } else {
            log::debug!("no key for id {key:#06x} in this layout");
        }
    }

    fn physical_keys(&mut self, origin: Option<crate::phys_keys::KeyOrigin>) {
        crate::log_physical(origin);
        self.physical = origin;
    }

    fn key_repeat(
        &mut self,
        key: KeyId,
        mask: ModifierMask,
        count: u16,
        button: KeyButton,
        language: &str,
    ) {
        if self.sas_keys.contains(&button) {
            return;
        }
        // Windows does not repeat injected keys: send the downs.
        for _ in 0..count.min(64) {
            if let Some(units) = self.unicode.get(&button) {
                send_unicode(units, true);
            } else {
                self.key_down(key, mask, button, language);
            }
        }
    }

    fn key_up(&mut self, key: KeyId, _mask: ModifierMask, button: KeyButton) {
        if self.sas_keys.remove(&button) {
            return;
        }
        if let Some(units) = self.unicode.remove(&button) {
            send_unicode(&units, false);
        } else {
            self.keyboard.key_up(&mut send_keycode, key, button);
        }
    }

    fn mouse_down(&mut self, button: ButtonId) {
        if let Some((flags, data)) = button_input(button, true, sys::buttons_swapped()) {
            sys::send_mouse(flags, 0, 0, data);
        }
    }

    fn mouse_up(&mut self, button: ButtonId) {
        if let Some((flags, data)) = button_input(button, false, sys::buttons_swapped()) {
            sys::send_mouse(flags, 0, 0, data);
        }
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        let (nx, ny) = absolute_input(x, y, sys::virtual_screen());
        sys::send_mouse(
            wk::MOUSEEVENTF_MOVE | wk::MOUSEEVENTF_ABSOLUTE | wk::MOUSEEVENTF_VIRTUALDESK,
            nx,
            ny,
            0,
        );
    }

    fn mouse_relative_move(&mut self, dx: i32, dy: i32) {
        sys::without_acceleration(|| sys::send_mouse(wk::MOUSEEVENTF_MOVE, dx, dy, 0));
    }

    fn screensaver(&mut self, active: bool) {
        if active {
            self.window.get().start_screensaver();
        } else {
            // Any input ends a screensaver; a one-pixel nudge is enough.
            sys::send_mouse(wk::MOUSEEVENTF_MOVE, 1, 0, 0);
            sys::send_mouse(wk::MOUSEEVENTF_MOVE, -1, 0, 0);
        }
    }

    fn mouse_wheel(&mut self, x_delta: i32, y_delta: i32) {
        for (flags, data) in wheel_input(x_delta, y_delta) {
            sys::send_mouse(flags, 0, 0, data);
        }
    }

    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        self.write_clipboard(id, data);
    }

    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        self.read_clipboard(id)
    }

    fn languages(&self) -> Vec<String> {
        installed_languages()
    }
}

impl ServerScreen for WindowsScreen {
    fn shape(&self) -> Rect {
        lock(&self.capture).shape
    }

    fn cursor_pos(&self) -> (i32, i32) {
        sys::cursor_pos().unwrap_or_else(|| lock(&self.capture).center)
    }

    fn disable(&mut self) {
        lock(&self.capture).mode = Mode::Watch;
        self.window.get().hide();
    }

    fn enter(&mut self, x: i32, y: i32) {
        {
            let mut c = lock(&self.capture);
            c.mode = Mode::Watch;
            c.sent.clear();
            c.local.clear();
        }
        self.window.get().hide();
        sys::set_cursor_pos(x, y);
    }

    fn leave(&mut self) -> bool {
        // Without the cursor position the screen could not be re-entered
        // (C++ `canLeave`).
        if sys::cursor_pos().is_none() {
            return false;
        }
        let shape = sys::virtual_screen();
        let center = shape.center();
        {
            let mut c = lock(&self.capture);
            c.shape = shape;
            c.center = center;
            c.layout = SystemLayout::of_foreground();
            c.flush_dead = true;
            c.sent.clear();
            c.local = (1..255u32)
                .filter(|vk| c.keys.is_down(*vk))
                .filter(|vk| !matches!(*vk, wk::VK_SHIFT | wk::VK_CONTROL | wk::VK_MENU))
                .collect();
            c.mode = Mode::Relay;
        }
        // Window first, so the parked cursor sits over it and is hidden.
        self.window.get().show_at(center.0, center.1);
        sys::set_cursor_pos(center.0, center.1);
        true
    }

    fn warp(&mut self, x: i32, y: i32) {
        sys::set_cursor_pos(x, y);
    }

    fn toggle_mask(&self) -> ModifierMask {
        locks_mask(sys::toggles())
    }

    fn is_locked(&self) -> bool {
        !lock(&self.capture).buttons.is_empty()
    }

    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        self.write_clipboard(id, data);
    }

    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        self.read_clipboard(id)
    }

    fn languages(&self) -> Vec<String> {
        installed_languages()
    }
}

#[cfg(test)]
mod tests {
    use super::unicode_units;

    #[test]
    fn unicode_fallback_is_for_printable_characters() {
        assert_eq!(unicode_units(u32::from('é')), Some(vec![0xe9]));
        assert_eq!(unicode_units(0x1F600), Some(vec![0xD83D, 0xDE00]));
        assert_eq!(unicode_units(0x0301), None); // dead acute
        assert_eq!(unicode_units(0xEF08), None); // BackSpace
        assert_eq!(unicode_units(0x0d), None);
    }
}
