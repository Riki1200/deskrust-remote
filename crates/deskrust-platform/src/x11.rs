//! X11 client screen: input through XTEST, clipboard through selections.
//! Pure Rust (`x11rb` speaks the X protocol on the socket; no Xlib).
//!
//! Port of the client half of the C++ `XWindowsScreen`/`XWindowsKeyState`/
//! `XWindowsClipboard`, with these differences:
//! - wheel deltas below one notch accumulate instead of each becoming a
//!   full click, and a diagonal scroll keeps both axes (the C++ dropped x);
//! - the keyboard map comes from the core protocol mapping, which every X
//!   server derives from its XKB map, so no XKB extension is needed;
//! - selections larger than one X request are refused instead of sent with
//!   INCR (reading INCR from other apps is supported).

use crate::keyboard::{KeyEntry, KeyIndex, KeySink, Keyboard, NEED_ALT_GR, NEED_SHIFT};
use crate::keysym::keysym_to_key_id;
use crate::{
    ClientScreen, Rect, ScreenEvent, ScreenEvents, ServerScreen, ServerScreenEvent,
    ServerScreenEvents,
};
use deskrust_protocol::clipboard::{ClipboardData, Format};
use deskrust_protocol::keys::{
    ButtonId, KEY_NONE, KeyButton, KeyId, MOD_ALT, MOD_ALT_GR, MOD_CAPS_LOCK, MOD_CONTROL,
    MOD_META, MOD_NUM_LOCK, MOD_SCROLL_LOCK, MOD_SHIFT, MOD_SUPER, ModifierMask,
};
use deskrust_protocol::message::ClipboardId;
use kbvm::Keysym;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode, Property,
    SelectionNotifyEvent, Window, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        CLIPBOARD,
        TARGETS,
        UTF8_STRING,
        TEXT,
        INCR,
        TEXT_PLAIN_UTF8: b"text/plain;charset=utf-8",
        TEXT_HTML: b"text/html",
        IMAGE_PNG: b"image/png",
        IMAGE_BMP: b"image/bmp",
        XKB_RULES_NAMES: b"_XKB_RULES_NAMES",
        DESKFLOW_CLIP0,
        DESKFLOW_CLIP1,
    }
}

/// Wheel units per click (C++ `s_scrollDelta`).
const NOTCH: i32 = 120;
/// Largest selection read from a local app.
const MAX_READ: usize = 32 << 20;
/// An app that does not answer a selection request within this is skipped.
const READ_TIMEOUT: Duration = Duration::from_secs(3);
const NO_SYMBOL: u32 = 0;

/// Why the X11 screen could not start.
#[derive(Debug)]
pub struct X11Error(String);

impl std::fmt::Display for X11Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for X11Error {}

fn err(context: &str) -> impl FnOnce(String) -> X11Error + '_ {
    move |e| X11Error(format!("{context}: {e}"))
}

/// Build the key index from the core keyboard mapping: per keycode,
/// `[group1 level1, group1 level2, group2 level1, group2 level2,
/// group1 level3, group1 level4, ...]`, as X servers lay out the XKB map.
#[must_use]
pub fn index_from_mapping(min_keycode: u8, per_keycode: u8, keysyms: &[u32]) -> KeyIndex {
    let mut index = KeyIndex::default();
    let per = usize::from(per_keycode.max(1));
    for (i, syms) in keysyms.chunks(per).enumerate() {
        let Some(code) = u32::try_from(i).ok().map(|i| i + u32::from(min_keycode)) else {
            break;
        };
        let at = |n: usize| syms.get(n).copied().unwrap_or(NO_SYMBOL);
        let (mut l1, mut l2) = (at(0), at(1));
        // A lone letter means both cases (XConvertCase).
        if l2 == NO_SYMBOL && l1 != NO_SYMBOL {
            let upper = Keysym(l1).to_uppercase().0;
            let lower = Keysym(l1).to_lowercase().0;
            if upper != lower {
                (l1, l2) = (lower, upper);
            } else {
                l2 = l1;
            }
        }
        let caps_sensitive = {
            let (lo, up) = (Keysym(l1), Keysym(l2));
            lo != up && lo.to_uppercase() == up
        };
        let levels = [
            (l1, 0, caps_sensitive),
            (l2, NEED_SHIFT, caps_sensitive),
            (at(4), NEED_ALT_GR, false),
            (at(5), NEED_ALT_GR | NEED_SHIFT, false),
        ];
        for (sym, need, caps) in levels {
            if sym == NO_SYMBOL {
                continue;
            }
            let id = keysym_to_key_id(sym, Keysym(sym).char());
            if id == KEY_NONE {
                continue;
            }
            index.add(
                id,
                KeyEntry {
                    code,
                    need,
                    group: 0,
                    caps_sensitive: caps,
                },
            );
        }
    }
    index
}

/// The X modifier bit (`1 << n`) that a keysym's key is mapped to.
fn modifier_bit_of(
    keymap: &KeyMapping,
    mods: &xproto::GetModifierMappingReply,
    keysym: u32,
) -> u16 {
    let per = usize::from(mods.keycodes_per_modifier()).max(1);
    for (bit, codes) in mods.keycodes.chunks(per).enumerate() {
        if codes
            .iter()
            .any(|c| keymap.first_keysym(*c) == Some(keysym))
        {
            return 1 << bit;
        }
    }
    0
}

#[derive(Debug, Clone, Default)]
struct KeyMapping {
    min: u8,
    per: u8,
    keysyms: Vec<u32>,
}

impl KeyMapping {
    fn first_keysym(&self, code: u8) -> Option<u32> {
        let i = usize::from(code.checked_sub(self.min)?) * usize::from(self.per);
        self.keysyms.get(i).copied()
    }
}

/// X modifier bits (`1 << n`) of the keys that are not fixed by the core
/// protocol (Shift, Lock and Control are).
#[derive(Debug, Clone, Copy, Default)]
struct ModBits {
    alt: u16,
    meta: u16,
    super_: u16,
    alt_gr: u16,
    num: u16,
    scroll: u16,
}

impl ModBits {
    fn from_mapping(mapping: &KeyMapping, mods: &xproto::GetModifierMappingReply) -> Self {
        let bit = |syms: &[u32]| {
            syms.iter()
                .fold(0, |acc, s| acc | modifier_bit_of(mapping, mods, *s))
        };
        Self {
            alt: bit(&[0xffe9, 0xffea]),
            meta: bit(&[0xffe7, 0xffe8]),
            super_: bit(&[0xffeb, 0xffec]),
            alt_gr: bit(&[0xfe03, 0xff7e]),
            num: bit(&[0xff7f]),
            scroll: bit(&[0xff14]),
        }
    }

    /// Protocol modifier mask of an X event state.
    fn mask(self, state: u16) -> ModifierMask {
        let mut m = 0;
        let on = |b: u16| b != 0 && state & b != 0;
        for (cond, bit) in [
            (state & 1 != 0, MOD_SHIFT),
            (state & 2 != 0, MOD_CAPS_LOCK),
            (state & 4 != 0, MOD_CONTROL),
            (on(self.alt), MOD_ALT),
            (on(self.meta), MOD_META),
            (on(self.super_), MOD_SUPER),
            (on(self.alt_gr), MOD_ALT_GR),
            (on(self.num), MOD_NUM_LOCK),
            (on(self.scroll), MOD_SCROLL_LOCK),
        ] {
            if cond {
                m |= bit;
            }
        }
        m
    }
}

/// The key id a key press produces with the event's modifier state
/// (Shift, Caps Lock, AltGr, Num Lock on the keypad).
fn key_id_for(mapping: &KeyMapping, mods: ModBits, code: u8, state: u16) -> KeyId {
    let per = usize::from(mapping.per.max(1));
    let Some(base) = code.checked_sub(mapping.min).map(|i| usize::from(i) * per) else {
        return KEY_NONE;
    };
    let at = |n: usize| {
        if n < per {
            mapping.keysyms.get(base + n).copied().unwrap_or(NO_SYMBOL)
        } else {
            NO_SYMBOL
        }
    };
    let (mut l1, mut l2) = (at(0), at(1));
    if l2 == NO_SYMBOL && l1 != NO_SYMBOL {
        let (upper, lower) = (Keysym(l1).to_uppercase().0, Keysym(l1).to_lowercase().0);
        if upper == lower {
            l2 = l1;
        } else {
            (l1, l2) = (lower, upper);
        }
    }
    let shift = state & 1 != 0;
    let caps = state & 2 != 0;
    let letter = l1 != l2 && Keysym(l1).to_uppercase() == Keysym(l2);
    let keypad = (0xff80..=0xffbd).contains(&l2);
    let upper = if keypad {
        // Num Lock picks the digit, Shift flips it back.
        (mods.num != 0 && state & mods.num != 0) != shift
    } else {
        shift != (caps && letter)
    };
    let alt_gr = mods.alt_gr != 0 && state & mods.alt_gr != 0;
    let sym = if alt_gr && at(4) != NO_SYMBOL {
        if upper && at(5) != NO_SYMBOL {
            at(5)
        } else {
            at(4)
        }
    } else if upper {
        l2
    } else {
        l1
    };
    keysym_to_key_id(sym, Keysym(sym).char())
}

/// A selection being read from a local app.
#[derive(Debug, Default)]
struct Reader {
    /// Targets still to ask for.
    queue: Vec<Atom>,
    /// The one asked for now, and since when.
    current: Option<(Atom, Instant)>,
    incr: Option<Vec<u8>>,
    got: ClipboardData,
    time: u32,
}

#[derive(Debug, Default)]
struct State {
    keyboard: Keyboard,
    /// Press the server's physical keys and let this layout type.
    physical: Option<crate::phys_keys::KeyOrigin>,
    num_lock_bit: u16,
    /// Keysyms and modifier keycodes the index was built from.
    raw_keymap: Option<(Vec<u32>, Vec<u8>)>,
    shape: Rect,
    /// What we offer to local apps (from the server).
    owned: [Option<ClipboardData>; 2],
    /// What local apps last offered.
    local: [Option<ClipboardData>; 2],
    readers: [Reader; 2],
    wheel: (i32, i32),
    // Server side.
    mapping: KeyMapping,
    mods: ModBits,
    /// Input is grabbed for another screen.
    captured: bool,
    center: (i32, i32),
    /// Where the pointer was at the last motion event, while captured.
    last: (i32, i32),
    /// A recentring warp was sent and its motion event is still to come.
    warping: bool,
    pressed: HashSet<u8>,
}

struct Inner {
    conn: RustConnection,
    root: Window,
    window: Window,
    atoms: Atoms,
    state: Mutex<State>,
    stop: AtomicBool,
    /// Invisible cursor shown while input is captured.
    blank_cursor: u32,
}

impl Inner {
    /// Keyboard layouts as ISO 639 codes, from the XKB layouts the X
    /// server reports and the rules file that names their languages.
    fn languages(&self) -> Vec<String> {
        let raw = self
            .conn
            .get_property(
                false,
                self.root,
                self.atoms.XKB_RULES_NAMES,
                AtomEnum::STRING,
                0,
                1024,
            )
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.value)
            .unwrap_or_default();
        let (rules, layouts) = crate::layouts::xkb_rules_names(&raw);
        let rules = if rules.is_empty() {
            "evdev".to_owned()
        } else {
            rules
        };
        let xml = ["/usr/share/X11/xkb/rules", "/usr/local/share/X11/xkb/rules"]
            .iter()
            .find_map(|dir| std::fs::read_to_string(format!("{dir}/{rules}.xml")).ok());
        crate::layouts::languages_from_xkb(&layouts, xml.as_deref())
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn selection(&self, id: usize) -> Atom {
        if id == 0 {
            self.atoms.CLIPBOARD
        } else {
            AtomEnum::PRIMARY.into()
        }
    }

    fn selection_id(&self, atom: Atom) -> Option<usize> {
        if atom == self.atoms.CLIPBOARD {
            Some(0)
        } else if atom == u32::from(AtomEnum::PRIMARY) {
            Some(1)
        } else {
            None
        }
    }

    fn property(&self, id: usize) -> Atom {
        if id == 0 {
            self.atoms.DESKFLOW_CLIP0
        } else {
            self.atoms.DESKFLOW_CLIP1
        }
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) {
        let root = if kind == xproto::MOTION_NOTIFY_EVENT && detail == 0 {
            self.root
        } else {
            x11rb::NONE
        };
        if let Err(e) = self.conn.xtest_fake_input(kind, detail, 0, root, x, y, 0) {
            log::warn!("xtest: {e}");
        }
    }

    fn flush(&self) {
        let _ = self.conn.flush();
    }

    /// The index, modifier bits and mapping, or `None` if the map is the
    /// one loaded.
    fn load_keymap(&self) -> Result<Option<(KeyIndex, ModBits, KeyMapping)>, String> {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let reply = self
            .conn
            .get_keyboard_mapping(min, max - min + 1)
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        let mapping = KeyMapping {
            min,
            per: reply.keysyms_per_keycode,
            keysyms: reply.keysyms,
        };
        let mods = self
            .conn
            .get_modifier_mapping()
            .map_err(|e| e.to_string())?
            .reply()
            .map_err(|e| e.to_string())?;
        // XTEST and device switches send MappingNotify for unchanged maps.
        let raw = (mapping.keysyms.clone(), mods.keycodes.clone());
        {
            let mut s = self.lock();
            if s.raw_keymap.as_ref() == Some(&raw) {
                return Ok(None);
            }
            s.raw_keymap = Some(raw);
        }
        let bits = ModBits::from_mapping(&mapping, &mods);
        Ok(Some((
            index_from_mapping(min, mapping.per, &mapping.keysyms),
            bits,
            mapping,
        )))
    }

    fn reload_keymap(&self) {
        match self.load_keymap() {
            Ok(None) => {}
            Ok(Some((index, bits, mapping))) => {
                let mut s = self.lock();
                log::debug!("x11 keymap: {} key ids", index.len());
                s.keyboard.set_index(index);
                s.num_lock_bit = bits.num;
                s.mods = bits;
                s.mapping = mapping;
            }
            Err(e) => log::warn!("cannot read the X keyboard map: {e}"),
        }
    }

    fn warp(&self, x: i32, y: i32) {
        let c = |v: i32| i16::try_from(v).unwrap_or(0);
        let _ = self
            .conn
            .warp_pointer(x11rb::NONE, self.root, 0, 0, 0, 0, c(x), c(y));
        self.flush();
    }

    fn pointer(&self) -> Option<xproto::QueryPointerReply> {
        self.conn.query_pointer(self.root).ok()?.reply().ok()
    }
}

struct XKeys<'a>(&'a Inner);

impl KeySink for XKeys<'_> {
    fn key(&mut self, code: u32, down: bool) {
        let Ok(code) = u8::try_from(code) else { return };
        let kind = if down {
            xproto::KEY_PRESS_EVENT
        } else {
            xproto::KEY_RELEASE_EVENT
        };
        self.0.fake(kind, code, 0, 0);
    }
}

/// Where the event thread reports.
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

    fn input(&self, e: ServerScreenEvent) {
        if let Self::Server(t) = self {
            let _ = t.send(e);
        }
    }

    fn is_server(&self) -> bool {
        matches!(self, Self::Server(_))
    }
}

/// The X11 screen: a client that injects input, or a server that captures it.
pub struct X11Screen {
    inner: Arc<Inner>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl std::fmt::Debug for X11Screen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("X11Screen")
            .field("root", &self.inner.root)
            .finish_non_exhaustive()
    }
}

impl X11Screen {
    /// Connect to `$DISPLAY` as a client screen.
    ///
    /// # Errors
    /// No display, or the server lacks XTEST.
    pub fn open(events: ScreenEvents) -> Result<Self, X11Error> {
        Self::open_with(Sink::Client(events))
    }

    /// Connect to `$DISPLAY` as the server screen: watch the pointer, and
    /// capture input while the cursor is on another computer.
    ///
    /// # Errors
    /// No display, or the server lacks XTEST or XInput 2.
    pub fn open_server(events: ServerScreenEvents) -> Result<Self, X11Error> {
        Self::open_with(Sink::Server(events))
    }

    fn open_with(sink: Sink) -> Result<Self, X11Error> {
        let (conn, screen_no) = RustConnection::connect(None)
            .map_err(|e| X11Error(format!("cannot open the X display: {e}")))?;
        let screen = &conn.setup().roots[screen_no];
        let root = screen.root;
        let shape = Rect {
            x: 0,
            y: 0,
            width: i32::from(screen.width_in_pixels),
            height: i32::from(screen.height_in_pixels),
        };
        if conn
            .extension_information(x11rb::protocol::xtest::X11_EXTENSION_NAME)
            .map_err(|e| err("xtest")(e.to_string()))?
            .is_none()
        {
            return Err(X11Error("the X server has no XTEST extension".into()));
        }
        let has_xfixes = conn
            .extension_information(xfixes::X11_EXTENSION_NAME)
            .ok()
            .flatten()
            .is_some();
        let atoms = Atoms::new(&conn)
            .map_err(|e| err("atoms")(e.to_string()))?
            .reply()
            .map_err(|e| err("atoms")(e.to_string()))?;

        // A hidden window to own selections and receive their data.
        let window = conn
            .generate_id()
            .map_err(|e| err("window id")(e.to_string()))?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            -1,
            -1,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new()
                .override_redirect(1)
                .event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(|e| err("window")(e.to_string()))?;
        conn.change_window_attributes(
            root,
            &xproto::ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .map_err(|e| err("root events")(e.to_string()))?;

        if sink.is_server() {
            // Screensaver start and stop (MIT-SCREEN-SAVER); without the
            // extension the server just does not follow the screensaver.
            use x11rb::protocol::screensaver::{self as ss, ConnectionExt as _};
            let present = conn
                .extension_information(ss::X11_EXTENSION_NAME)
                .ok()
                .flatten()
                .is_some();
            if present {
                let _ = conn.screensaver_select_input(root, ss::Event::NOTIFY_MASK);
            }
        }
        let blank_cursor = if sink.is_server() {
            setup_capture(&conn, root).map_err(err("capture"))?
        } else {
            x11rb::NONE
        };
        let inner = Arc::new(Inner {
            conn,
            root,
            window,
            atoms,
            state: Mutex::new(State {
                shape,
                ..State::default()
            }),
            stop: AtomicBool::new(false),
            blank_cursor,
        });
        if has_xfixes {
            let watch = || -> Result<(), String> {
                inner
                    .conn
                    .xfixes_query_version(5, 0)
                    .map_err(|e| e.to_string())?
                    .reply()
                    .map_err(|e| e.to_string())?;
                let mask = xfixes::SelectionEventMask::SET_SELECTION_OWNER
                    | xfixes::SelectionEventMask::SELECTION_WINDOW_DESTROY
                    | xfixes::SelectionEventMask::SELECTION_CLIENT_CLOSE;
                for id in 0..2 {
                    inner
                        .conn
                        .xfixes_select_selection_input(window, inner.selection(id), mask)
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            };
            if let Err(e) = watch() {
                log::warn!("cannot watch the clipboard: {e}");
            }
        } else {
            log::warn!("the X server has no XFIXES: local copies are not sent to the server");
        }
        inner.reload_keymap();
        inner.flush();
        log::info!("x11 screen {}x{}", shape.width, shape.height);

        let thread = {
            let inner = Arc::clone(&inner);
            std::thread::Builder::new()
                .name("x11-events".into())
                .spawn(move || event_loop(&inner, &sink))
                .map_err(|e| X11Error(format!("cannot start the event thread: {e}")))?
        };
        Ok(Self {
            inner,
            thread: Some(thread),
        })
    }

    fn with_keyboard<R>(&self, f: impl FnOnce(&mut Keyboard, &mut XKeys<'_>) -> R) -> R {
        let mut s = self.inner.lock();
        let r = f(&mut s.keyboard, &mut XKeys(&self.inner));
        drop(s);
        self.inner.flush();
        r
    }
}

impl Drop for X11Screen {
    fn drop(&mut self) {
        self.with_keyboard(|k, sink| k.release_all(sink));
        self.inner.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = self.inner.conn.destroy_window(self.inner.window);
        self.inner.flush();
    }
}

/// X buttons for the protocol's (C++ `mapButtonToX`).
fn x_button(button: ButtonId) -> Option<u8> {
    match button {
        1..=3 => Some(button),
        4 => Some(8),
        5 => Some(9),
        _ => None,
    }
}

impl ClientScreen for X11Screen {
    fn shape(&self) -> Rect {
        self.inner.lock().shape
    }

    fn cursor_pos(&self) -> (i32, i32) {
        self.inner
            .pointer()
            .map_or((0, 0), |p| (i32::from(p.root_x), i32::from(p.root_y)))
    }

    fn disable(&mut self) {
        self.with_keyboard(|k, sink| k.release_all(sink));
    }

    fn enter(&mut self, mask: ModifierMask) {
        let state = self.inner.pointer().map_or(0, |p| u16::from(p.mask));
        let num_bit = self.inner.lock().num_lock_bit;
        self.with_keyboard(|k, sink| {
            k.set_locks(
                state & u16::from(xproto::KeyButMask::LOCK) != 0,
                num_bit != 0 && state & num_bit != 0,
            );
            k.sync_locks(sink, mask);
        });
    }

    fn leave(&mut self) {
        self.with_keyboard(|k, sink| k.release_all(sink));
    }

    fn key_down(&mut self, key: KeyId, _mask: ModifierMask, button: KeyButton, _language: &str) {
        let physical = self.inner.lock().physical;
        if let Some(e) = physical.and_then(|o| crate::phys_keys::evdev_code(o, button)) {
            // X keycodes are evdev codes + 8.
            self.with_keyboard(|k, sink| k.press_code(sink, button, u32::from(e) + 8));
            return;
        }
        if !self.with_keyboard(|k, sink| k.key_down(sink, key, button)) {
            log::debug!("no key for id {key:#06x} in this layout");
        }
    }

    fn physical_keys(&mut self, origin: Option<crate::phys_keys::KeyOrigin>) {
        crate::log_physical(origin);
        self.inner.lock().physical = origin;
    }

    fn key_repeat(&mut self, _: KeyId, _: ModifierMask, _: u16, _: KeyButton, _: &str) {
        // The key is held: the X server repeats it.
    }

    fn key_up(&mut self, key: KeyId, _mask: ModifierMask, button: KeyButton) {
        self.with_keyboard(|k, sink| k.key_up(sink, key, button));
    }

    fn mouse_down(&mut self, button: ButtonId) {
        if let Some(b) = x_button(button) {
            self.inner.fake(xproto::BUTTON_PRESS_EVENT, b, 0, 0);
            self.inner.flush();
        }
    }

    fn mouse_up(&mut self, button: ButtonId) {
        if let Some(b) = x_button(button) {
            self.inner.fake(xproto::BUTTON_RELEASE_EVENT, b, 0, 0);
            self.inner.flush();
        }
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        let clamp = |v: i32| i16::try_from(v).unwrap_or(if v < 0 { i16::MIN } else { i16::MAX });
        self.inner
            .fake(xproto::MOTION_NOTIFY_EVENT, 0, clamp(x), clamp(y));
        self.inner.flush();
    }

    fn mouse_relative_move(&mut self, dx: i32, dy: i32) {
        let clamp = |v: i32| i16::try_from(v).unwrap_or(if v < 0 { i16::MIN } else { i16::MAX });
        self.inner
            .fake(xproto::MOTION_NOTIFY_EVENT, 1, clamp(dx), clamp(dy));
        self.inner.flush();
    }

    fn screensaver(&mut self, active: bool) {
        let mode = if active {
            xproto::ScreenSaver::ACTIVE
        } else {
            xproto::ScreenSaver::RESET
        };
        let _ = self.inner.conn.force_screen_saver(mode);
        self.inner.flush();
    }

    fn mouse_wheel(&mut self, x_delta: i32, y_delta: i32) {
        let (x_clicks, y_clicks) = {
            let mut s = self.inner.lock();
            s.wheel.0 += x_delta;
            s.wheel.1 += y_delta;
            let clicks = (s.wheel.0 / NOTCH, s.wheel.1 / NOTCH);
            s.wheel.0 -= clicks.0 * NOTCH;
            s.wheel.1 -= clicks.1 * NOTCH;
            clicks
        };
        // Up 4, down 5, left 6, right 7; positive is up and left.
        for (clicks, positive, negative) in [(y_clicks, 4, 5), (x_clicks, 6, 7)] {
            let button = if clicks > 0 { positive } else { negative };
            for _ in 0..clicks.unsigned_abs().min(100) {
                self.inner.fake(xproto::BUTTON_PRESS_EVENT, button, 0, 0);
                self.inner.fake(xproto::BUTTON_RELEASE_EVENT, button, 0, 0);
            }
        }
        self.inner.flush();
    }

    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        let id = usize::from(id);
        if id > 1 {
            return;
        }
        self.inner.lock().owned[id] = Some(data.clone());
        let selection = self.inner.selection(id);
        if let Err(e) =
            self.inner
                .conn
                .set_selection_owner(self.inner.window, selection, x11rb::CURRENT_TIME)
        {
            log::warn!("cannot take the selection: {e}");
        }
        self.inner.flush();
    }

    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        let s = self.inner.lock();
        let id = usize::from(id);
        s.local
            .get(id)
            .cloned()
            .flatten()
            .or_else(|| s.owned.get(id).cloned().flatten())
    }

    fn languages(&self) -> Vec<String> {
        self.inner.languages()
    }
}

impl ServerScreen for X11Screen {
    fn shape(&self) -> Rect {
        self.inner.lock().shape
    }

    fn cursor_pos(&self) -> (i32, i32) {
        ClientScreen::cursor_pos(self)
    }

    fn enter(&mut self, x: i32, y: i32) {
        let inner = &self.inner;
        let _ = inner.conn.ungrab_keyboard(x11rb::CURRENT_TIME);
        let _ = inner.conn.ungrab_pointer(x11rb::CURRENT_TIME);
        {
            let mut s = inner.lock();
            s.captured = false;
            s.warping = false;
            s.pressed.clear();
        }
        inner.warp(x, y);
    }

    fn leave(&mut self) -> bool {
        use xproto::{GrabMode, GrabStatus};
        let inner = &self.inner;
        let pointer = inner
            .conn
            .grab_pointer(
                false,
                inner.root,
                EventMask::POINTER_MOTION | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                x11rb::NONE,
                inner.blank_cursor,
                x11rb::CURRENT_TIME,
            )
            .ok()
            .and_then(|c| c.reply().ok());
        if pointer.is_none_or(|r| r.status != GrabStatus::SUCCESS) {
            log::warn!("cannot grab the pointer (another app has it)");
            return false;
        }
        let keyboard = inner
            .conn
            .grab_keyboard(
                false,
                inner.root,
                x11rb::CURRENT_TIME,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
            )
            .ok()
            .and_then(|c| c.reply().ok());
        if keyboard.is_none_or(|r| r.status != GrabStatus::SUCCESS) {
            log::warn!("cannot grab the keyboard (another app has it)");
            let _ = inner.conn.ungrab_pointer(x11rb::CURRENT_TIME);
            inner.flush();
            return false;
        }
        let center = {
            let mut s = inner.lock();
            let center = s.shape.center();
            s.captured = true;
            s.center = center;
            s.last = center;
            s.warping = true;
            s.pressed.clear();
            center
        };
        inner.warp(center.0, center.1);
        true
    }

    fn warp(&mut self, x: i32, y: i32) {
        self.inner.warp(x, y);
    }

    fn toggle_mask(&self) -> ModifierMask {
        let state = self.inner.pointer().map_or(0, |p| u16::from(p.mask));
        let mods = self.inner.lock().mods;
        mods.mask(state) & (MOD_CAPS_LOCK | MOD_NUM_LOCK | MOD_SCROLL_LOCK)
    }

    fn is_locked(&self) -> bool {
        // A button held: a drag (C++ `isAnyMouseButtonDown`).
        let state = self.inner.pointer().map_or(0, |p| u16::from(p.mask));
        state & 0x1f00 != 0
    }

    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        ClientScreen::set_clipboard(self, id, data);
    }

    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        ClientScreen::clipboard(self, id)
    }

    fn languages(&self) -> Vec<String> {
        self.inner.languages()
    }
}

fn event_loop(inner: &Inner, sink: &Sink) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let wait = Timespec {
        tv_sec: 0,
        tv_nsec: 100_000_000,
    };
    while !inner.stop.load(Ordering::Relaxed) {
        loop {
            match inner.conn.poll_for_event() {
                Ok(Some(event)) => handle_event(inner, sink, event),
                Ok(None) => break,
                Err(e) => {
                    sink.screen(ScreenEvent::Failed(format!("X connection lost: {e}")));
                    return;
                }
            }
        }
        check_timeouts(inner, sink);
        inner.flush();
        let mut fds = [PollFd::new(inner.conn.stream(), PollFlags::IN)];
        let _ = poll(&mut fds, Some(&wait));
    }
}

fn handle_event(inner: &Inner, sink: &Sink, event: Event) {
    match event {
        Event::ScreensaverNotify(e) => {
            use x11rb::protocol::screensaver::State;
            if e.state == State::ON || e.state == State::OFF {
                sink.input(ServerScreenEvent::Screensaver(e.state == State::ON));
            }
        }
        Event::ConfigureNotify(e) if e.window == inner.root => {
            let shape = Rect {
                x: 0,
                y: 0,
                width: i32::from(e.width),
                height: i32::from(e.height),
            };
            let changed = {
                let mut s = inner.lock();
                std::mem::replace(&mut s.shape, shape) != shape
            };
            if changed {
                log::info!("screen size is now {}x{}", shape.width, shape.height);
                sink.screen(ScreenEvent::ShapeChanged);
            }
        }
        Event::MappingNotify(e) if e.request != xproto::Mapping::POINTER => inner.reload_keymap(),
        Event::SelectionRequest(e) => serve_selection(inner, &e),
        Event::SelectionClear(e) => {
            if let Some(id) = inner.selection_id(e.selection) {
                log::debug!("a local app took selection {id}");
                inner.lock().owned[id] = None;
            }
        }
        Event::XfixesSelectionNotify(e) => {
            let Some(id) = inner.selection_id(e.selection) else {
                return;
            };
            if e.owner == inner.window {
                return;
            }
            if e.owner == x11rb::NONE {
                inner.lock().local[id] = None;
                return;
            }
            start_read(inner, id, e.selection_timestamp);
        }
        Event::SelectionNotify(e) if e.requestor == inner.window => {
            if let Some(id) = inner.selection_id(e.selection) {
                selection_arrived(inner, sink, id, e.property);
            }
        }
        Event::PropertyNotify(e) if e.window == inner.window && e.state == Property::NEW_VALUE => {
            for id in 0..2 {
                if e.atom == inner.property(id) {
                    incr_chunk(inner, sink, id);
                }
            }
        }
        Event::XinputRawMotion(_) if sink.is_server() => {
            if !inner.lock().captured {
                if let Some(p) = inner.pointer() {
                    sink.input(ServerScreenEvent::MotionPrimary {
                        x: i32::from(p.root_x),
                        y: i32::from(p.root_y),
                    });
                }
            }
        }
        Event::MotionNotify(e) if sink.is_server() => captured_motion(inner, sink, &e),
        Event::KeyPress(e) if sink.is_server() => {
            captured_key(inner, sink, e.detail, u16::from(e.state), true)
        }
        Event::KeyRelease(e) if sink.is_server() => {
            captured_key(inner, sink, e.detail, u16::from(e.state), false);
        }
        Event::ButtonPress(e) if sink.is_server() && inner.lock().captured => {
            let ev = match e.detail {
                b @ 1..=3 => Some(ServerScreenEvent::ButtonDown(b)),
                4 => Some(ServerScreenEvent::Wheel {
                    x_delta: 0,
                    y_delta: NOTCH,
                }),
                5 => Some(ServerScreenEvent::Wheel {
                    x_delta: 0,
                    y_delta: -NOTCH,
                }),
                6 => Some(ServerScreenEvent::Wheel {
                    x_delta: NOTCH,
                    y_delta: 0,
                }),
                7 => Some(ServerScreenEvent::Wheel {
                    x_delta: -NOTCH,
                    y_delta: 0,
                }),
                8 => Some(ServerScreenEvent::ButtonDown(4)),
                9 => Some(ServerScreenEvent::ButtonDown(5)),
                _ => None,
            };
            if let Some(ev) = ev {
                sink.input(ev);
            }
        }
        Event::ButtonRelease(e) if sink.is_server() && inner.lock().captured => {
            let b = match e.detail {
                b @ 1..=3 => Some(b),
                8 => Some(4),
                9 => Some(5),
                _ => None,
            };
            if let Some(b) = b {
                sink.input(ServerScreenEvent::ButtonUp(b));
            }
        }
        Event::Error(e) => log::debug!("x11 error: {e:?}"),
        _ => {}
    }
}

/// Pointer motion while captured: the distance from the last position,
/// recentring the hidden pointer now and then (C++ `XWindowsScreen`
/// measures from the centre too). Events queued before a recentring warp
/// are still measured from where the pointer really was.
fn captured_motion(inner: &Inner, sink: &Sink, e: &xproto::MotionNotifyEvent) {
    let pos = (i32::from(e.root_x), i32::from(e.root_y));
    let (delta, recentre, center) = {
        let mut s = inner.lock();
        if !s.captured {
            return;
        }
        if s.warping && pos == s.center {
            s.warping = false;
            s.last = pos;
            return;
        }
        let delta = (pos.0 - s.last.0, pos.1 - s.last.1);
        s.last = pos;
        let far = (pos.0 - s.center.0).abs() > s.shape.width / 4
            || (pos.1 - s.center.1).abs() > s.shape.height / 4;
        if far && !s.warping {
            s.warping = true;
        }
        (delta, far, s.center)
    };
    if delta != (0, 0) {
        sink.input(ServerScreenEvent::MotionSecondary {
            dx: delta.0,
            dy: delta.1,
        });
    }
    if recentre {
        inner.warp(center.0, center.1);
    }
}

fn captured_key(inner: &Inner, sink: &Sink, code: u8, state: u16, down: bool) {
    let mut s = inner.lock();
    if !s.captured {
        return;
    }
    let key = key_id_for(&s.mapping, s.mods, code, state);
    let mask = s.mods.mask(state);
    let button = KeyButton::from(code);
    let ev = if down {
        if s.pressed.insert(code) {
            ServerScreenEvent::KeyDown {
                key,
                mask,
                button,
                language: String::new(),
            }
        } else {
            ServerScreenEvent::KeyRepeat {
                key,
                mask,
                count: 1,
                button,
                language: String::new(),
            }
        }
    } else {
        s.pressed.remove(&code);
        ServerScreenEvent::KeyUp { key, mask, button }
    };
    drop(s);
    if key != KEY_NONE || !down {
        sink.input(ev);
    }
}

/// XInput 2 raw motion on the root (the pointer moves even when another
/// app has it, and at the screen edge), detectable key repeat, and an
/// invisible cursor for when input is captured.
fn setup_capture(conn: &RustConnection, root: Window) -> Result<u32, String> {
    let e = |e: &dyn std::fmt::Display| e.to_string();
    if conn
        .extension_information(xinput::X11_EXTENSION_NAME)
        .map_err(|x| e(&x))?
        .is_none()
    {
        return Err("the X server has no XInput extension".into());
    }
    let v = conn
        .xinput_xi_query_version(2, 0)
        .map_err(|x| e(&x))?
        .reply()
        .map_err(|x| e(&x))?;
    if v.major_version < 2 {
        return Err("the X server has no XInput 2".into());
    }
    conn.xinput_xi_select_events(
        root,
        &[xinput::EventMask {
            deviceid: 1, // XIAllMasterDevices
            mask: vec![xinput::XIEventMask::RAW_MOTION],
        }],
    )
    .map_err(|x| e(&x))?;
    // Held keys repeat as presses without releases in between.
    if conn
        .extension_information(xkb::X11_EXTENSION_NAME)
        .ok()
        .flatten()
        .is_some()
    {
        let flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
        let ok = conn
            .xkb_use_extension(1, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.supported);
        if ok {
            let none = xkb::BoolCtrl::from(0u32);
            let _ = conn
                .xkb_per_client_flags(xkb::ID::USE_CORE_KBD.into(), flag, flag, none, none, none)
                .map(|c| c.reply());
        }
    }
    let pixmap = conn.generate_id().map_err(|x| e(&x))?;
    conn.create_pixmap(1, pixmap, root, 1, 1)
        .map_err(|x| e(&x))?;
    let gc = conn.generate_id().map_err(|x| e(&x))?;
    conn.create_gc(gc, pixmap, &xproto::CreateGCAux::new().foreground(0))
        .map_err(|x| e(&x))?;
    conn.poly_fill_rectangle(
        pixmap,
        gc,
        &[xproto::Rectangle {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        }],
    )
    .map_err(|x| e(&x))?;
    let cursor = conn.generate_id().map_err(|x| e(&x))?;
    conn.create_cursor(cursor, pixmap, pixmap, 0, 0, 0, 0, 0, 0, 0, 0)
        .map_err(|x| e(&x))?;
    let _ = conn.free_gc(gc);
    let _ = conn.free_pixmap(pixmap);
    Ok(cursor)
}

fn start_read(inner: &Inner, id: usize, time: u32) {
    {
        let mut s = inner.lock();
        s.readers[id] = Reader {
            // Popped from the end: text, HTML, then the image as PNG or,
            // failing that, BMP.
            queue: vec![
                inner.atoms.IMAGE_BMP,
                inner.atoms.IMAGE_PNG,
                inner.atoms.TEXT_HTML,
                inner.atoms.UTF8_STRING,
            ],
            time,
            ..Reader::default()
        };
    }
    next_target(inner, id);
}

/// Ask for the next target, or finish.
fn next_target(inner: &Inner, id: usize) -> bool {
    let mut s = inner.lock();
    let reader = &mut s.readers[id];
    reader.incr = None;
    let Some(target) = reader.queue.pop() else {
        reader.current = None;
        return false;
    };
    reader.current = Some((target, Instant::now()));
    let time = reader.time;
    drop(s);
    let _ = inner.conn.convert_selection(
        inner.window,
        inner.selection(id),
        target,
        inner.property(id),
        time,
    );
    true
}

fn finish_target(inner: &Inner, sink: &Sink, id: usize, target: Atom, data: Option<Vec<u8>>) {
    {
        let mut s = inner.lock();
        let reader = &mut s.readers[id];
        match data {
            Some(bytes) if target == inner.atoms.IMAGE_PNG => {
                if let Some(dib) = crate::clipboard_image::dib_from_png(&bytes) {
                    reader.got.formats.insert(Format::Bitmap, dib);
                    // got the image: no need for the BMP
                    reader.queue.retain(|t| *t != inner.atoms.IMAGE_BMP);
                }
            }
            Some(bytes) if target == inner.atoms.IMAGE_BMP => {
                if let Some(dib) = crate::clipboard_image::dib_from_bmp_file(&bytes) {
                    reader.got.formats.insert(Format::Bitmap, dib);
                }
            }
            Some(bytes) if target == inner.atoms.TEXT_HTML => {
                reader
                    .got
                    .formats
                    .insert(Format::Html, decode_html(&bytes).into_bytes());
            }
            Some(bytes) if target == u32::from(AtomEnum::STRING) => {
                // Latin-1.
                let text: String = bytes.iter().map(|b| char::from(*b)).collect();
                reader.got.formats.insert(Format::Text, text.into_bytes());
            }
            Some(bytes) => {
                reader.got.formats.insert(
                    Format::Text,
                    String::from_utf8_lossy(&bytes).into_owned().into_bytes(),
                );
            }
            None if target == inner.atoms.UTF8_STRING => {
                // Old apps only offer STRING.
                reader.queue.push(AtomEnum::STRING.into());
            }
            None => {}
        }
    }
    if !next_target(inner, id) {
        let got = std::mem::take(&mut inner.lock().readers[id].got);
        if got.formats.is_empty() {
            return;
        }
        log::debug!("read local selection {id}: {} formats", got.formats.len());
        inner.lock().local[id] = Some(got);
        if let Ok(cid) = ClipboardId::try_from(id) {
            sink.screen(ScreenEvent::ClipboardGrabbed(cid));
        }
    }
}

fn read_property(inner: &Inner, id: usize) -> Option<xproto::GetPropertyReply> {
    inner
        .conn
        .get_property(
            true,
            inner.window,
            inner.property(id),
            AtomEnum::ANY,
            0,
            u32::MAX / 4,
        )
        .ok()?
        .reply()
        .ok()
}

fn selection_arrived(inner: &Inner, sink: &Sink, id: usize, property: Atom) {
    let Some((target, _)) = inner.lock().readers[id].current else {
        return;
    };
    if property == x11rb::NONE {
        finish_target(inner, sink, id, target, None);
        return;
    }
    let Some(reply) = read_property(inner, id) else {
        finish_target(inner, sink, id, target, None);
        return;
    };
    if reply.type_ == inner.atoms.INCR {
        // Deleting the property told the owner to start sending chunks.
        let mut s = inner.lock();
        s.readers[id].incr = Some(Vec::new());
        s.readers[id].current = Some((target, Instant::now()));
        return;
    }
    finish_target(inner, sink, id, target, Some(reply.value));
}

fn incr_chunk(inner: &Inner, sink: &Sink, id: usize) {
    let target = {
        let s = inner.lock();
        match (&s.readers[id].incr, s.readers[id].current) {
            (Some(_), Some((target, _))) => target,
            _ => return,
        }
    };
    let Some(reply) = read_property(inner, id) else {
        finish_target(inner, sink, id, target, None);
        return;
    };
    if reply.value.is_empty() {
        let data = inner.lock().readers[id].incr.take();
        finish_target(inner, sink, id, target, data);
        return;
    }
    let too_big = {
        let mut s = inner.lock();
        let reader = &mut s.readers[id];
        reader.current = Some((target, Instant::now()));
        let buf = reader.incr.get_or_insert_with(Vec::new);
        buf.extend_from_slice(&reply.value);
        buf.len() > MAX_READ
    };
    if too_big {
        log::warn!("local selection {id} is over {MAX_READ} bytes: skipped");
        finish_target(inner, sink, id, target, None);
    }
}

fn check_timeouts(inner: &Inner, sink: &Sink) {
    for id in 0..2 {
        let stale = match inner.lock().readers[id].current {
            Some((target, since)) if since.elapsed() > READ_TIMEOUT => Some(target),
            _ => None,
        };
        if let Some(target) = stale {
            log::debug!("selection {id}: the owner did not answer");
            finish_target(inner, sink, id, target, None);
        }
    }
}

/// Firefox and Chromium write `text/html` as UTF-16 with a byte order mark.
fn decode_html(bytes: &[u8]) -> String {
    let utf16 = |le: bool| {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => utf16(true),
        [0xfe, 0xff, ..] => utf16(false),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn serve_selection(inner: &Inner, req: &xproto::SelectionRequestEvent) {
    let a = &inner.atoms;
    let property = if req.property == x11rb::NONE {
        req.target // obsolete clients
    } else {
        req.property
    };
    let data = inner
        .selection_id(req.selection)
        .and_then(|id| inner.lock().owned[id].clone());
    let text = data.as_ref().and_then(|d| d.formats.get(&Format::Text));
    let html = data.as_ref().and_then(|d| d.formats.get(&Format::Html));
    let bitmap = data.as_ref().and_then(|d| d.formats.get(&Format::Bitmap));
    let limit = inner.conn.maximum_request_bytes().saturating_sub(1024);
    let string = u32::from(AtomEnum::STRING);
    let ok = if data.is_none() {
        false
    } else if req.target == a.TARGETS {
        let mut targets = vec![a.TARGETS];
        if text.is_some() {
            targets.extend([a.UTF8_STRING, a.TEXT_PLAIN_UTF8, a.TEXT, string]);
        }
        if html.is_some() {
            targets.push(a.TEXT_HTML);
        }
        if bitmap.is_some() {
            targets.extend([a.IMAGE_PNG, a.IMAGE_BMP]);
        }
        inner
            .conn
            .change_property32(
                PropMode::REPLACE,
                req.requestor,
                property,
                AtomEnum::ATOM,
                &targets,
            )
            .is_ok()
    } else {
        let (kind, bytes): (Atom, Option<Vec<u8>>) =
            if [a.UTF8_STRING, a.TEXT_PLAIN_UTF8, a.TEXT].contains(&req.target) {
                let kind = if req.target == a.TEXT {
                    a.UTF8_STRING
                } else {
                    req.target
                };
                (kind, text.cloned())
            } else if req.target == string {
                let latin1 = text.map(|t| {
                    String::from_utf8_lossy(t)
                        .chars()
                        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
                        .collect()
                });
                (string, latin1)
            } else if req.target == a.TEXT_HTML {
                (a.TEXT_HTML, html.cloned())
            } else if req.target == a.IMAGE_PNG {
                (
                    a.IMAGE_PNG,
                    bitmap.and_then(|b| crate::clipboard_image::png_from_dib(b)),
                )
            } else if req.target == a.IMAGE_BMP {
                (
                    a.IMAGE_BMP,
                    bitmap.and_then(|b| crate::clipboard_image::bmp_file_from_dib(b)),
                )
            } else {
                (x11rb::NONE, None)
            };
        match bytes {
            Some(b) if b.len() <= limit => inner
                .conn
                .change_property8(PropMode::REPLACE, req.requestor, property, kind, &b)
                .is_ok(),
            Some(b) => {
                log::warn!(
                    "clipboard of {} bytes is too large to paste on X11",
                    b.len()
                );
                false
            }
            None => false,
        }
    };
    let reply = SelectionNotifyEvent {
        response_type: xproto::SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: req.time,
        requestor: req.requestor,
        selection: req.selection,
        target: req.target,
        property: if ok { property } else { x11rb::NONE },
    };
    let _ = inner
        .conn
        .send_event(false, req.requestor, EventMask::NO_EVENT, reply);
    inner.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrust_protocol::keys::{KEY_ALT_GR, KEY_SHIFT_L};

    // keycode 8 'a', 9 '2' '@' (US), 10 'q' 'Q' with '@' on AltGr (es),
    // 11 Shift_L, 12 ISO_Level3_Shift; 6 keysyms per keycode.
    const MAP: [u32; 30] = [
        0x61, 0, 0x61, 0, 0, 0, //
        0x32, 0x40, 0x32, 0x40, 0, 0, //
        0x71, 0x51, 0x71, 0x51, 0x40, 0x7c, //
        0xffe1, 0, 0xffe1, 0, 0, 0, //
        0xfe03, 0, 0xfe03, 0, 0, 0,
    ];

    #[test]
    fn mapping_levels_and_case() {
        let index = index_from_mapping(8, 6, &MAP);
        let a = index.entries(u32::from('a'));
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].code, a[0].need, a[0].caps_sensitive), (8, 0, true));
        // The lone 'a' also gives 'A' with Shift.
        let upper = index.entries(u32::from('A'));
        assert_eq!((upper[0].code, upper[0].need), (8, NEED_SHIFT));
        let at: Vec<_> = index
            .entries(u32::from('@'))
            .iter()
            .map(|e| (e.code, e.need))
            .collect();
        assert!(at.contains(&(9, NEED_SHIFT)));
        assert!(at.contains(&(10, NEED_ALT_GR)));
        let bar = index.entries(u32::from('|'));
        assert_eq!((bar[0].code, bar[0].need), (10, NEED_ALT_GR | NEED_SHIFT));
        assert!(!bar[0].caps_sensitive);
        assert!(!index.entries(u32::from('2'))[0].caps_sensitive);
        assert_eq!(index.plain(KEY_SHIFT_L), Some(11));
        assert_eq!(index.plain(KEY_ALT_GR), Some(12));
    }

    #[test]
    fn typing_alt_gr_symbol_presses_level3_shift() {
        let mut keyboard = Keyboard::new(index_from_mapping(8, 6, &MAP));
        let mut keys = Vec::new();
        assert!(keyboard.key_down(&mut |c, d| keys.push((c, d)), u32::from('|'), 1));
        keyboard.key_up(&mut |c, d| keys.push((c, d)), u32::from('|'), 1);
        assert!(
            keys.contains(&(12, true)) && keys.contains(&(11, true)) && keys.contains(&(10, true))
        );
        assert_eq!(
            keys.iter().filter(|(_, d)| *d).count(),
            keys.iter().filter(|(_, d)| !*d).count()
        );
    }

    #[test]
    fn html_utf16_is_decoded() {
        let mut bytes = vec![0xff, 0xfe];
        bytes.extend("<b>hí</b>".encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_html(&bytes), "<b>hí</b>");
        assert_eq!(decode_html(b"<i>x</i>"), "<i>x</i>");
    }

    #[test]
    fn buttons_like_cpp() {
        assert_eq!(x_button(1), Some(1));
        assert_eq!(x_button(3), Some(3));
        assert_eq!(x_button(4), Some(8));
        assert_eq!(x_button(5), Some(9));
        assert_eq!(x_button(9), None);
    }
}
