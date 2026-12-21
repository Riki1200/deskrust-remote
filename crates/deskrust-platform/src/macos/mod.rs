//! macOS backend.
//!
//! - Client: posts CoreGraphics events. Keys that type a character are sent
//!   as Unicode text, so the client's own layout does not change what the
//!   server typed; with Command or Control held they are sent as the US
//!   key instead, so shortcuts (Command+C) reach the app as shortcuts.
//! - Server: a CoreGraphics event tap watches the keyboard and mouse. While
//!   another screen has the cursor, events are swallowed and relayed; the
//!   cursor is frozen and hidden.
//! - Clipboard: the general pasteboard (text, HTML and PNG images), watched
//!   by polling its change count.
//!
//! Both need the Accessibility permission (System Settings > Privacy &
//! Security), and the server also Input Monitoring.
//!
//! The client follows the server's screensaver; the server does not yet
//! report its own. Not done yet either: TIFF-only images on the clipboard,
//! dead keys typed on the server's own keyboard (the text the
//! system reports for them is empty; the US key is sent instead).

pub(crate) mod sys;

use crate::mac_keys::{
    button_for_keycode, flag_of_modifier_key, flags, flags_from_mask, flags_of_held,
    is_modifier_key, key_flags, key_id_for_keycode, keycode_for_key_id, mask_from_flags,
    us_char_for_keycode, us_keycode_for_char, wheel_lines,
};
use crate::{
    ClientScreen, Rect, ScreenEvent, ScreenEvents, ServerScreen, ServerScreenEvent,
    ServerScreenEvents,
};
use deskrust_protocol::clipboard::{ClipboardData, Format};
use deskrust_protocol::keys::{
    ButtonId, KeyButton, KeyId, MOD_CAPS_LOCK, MOD_CONTROL, MOD_META, MOD_SUPER, ModifierMask,
};
use deskrust_protocol::message::ClipboardId;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Protocol button (1 left, 2 middle, 3 right, 4+ extra) to CoreGraphics
/// (0 left, 1 right, 2 middle, 3+ extra).
fn mac_button(b: ButtonId) -> u32 {
    match b {
        1 => 0,
        3 => 1,
        2 => 2,
        n => u32::from(n).saturating_sub(1),
    }
}

fn protocol_button(b: u32) -> ButtonId {
    match b {
        0 => 1,
        1 => 3,
        2 => 2,
        n => ButtonId::try_from(n + 1).unwrap_or(ButtonId::MAX),
    }
}

/// A character key id (Unicode), as opposed to Deskflow's special keys.
fn key_char(key: KeyId) -> Option<char> {
    if (0xE000..=0xF8FF).contains(&key) {
        return None;
    }
    char::from_u32(key).filter(|c| !c.is_control())
}

fn read_clipboard(id: ClipboardId) -> Option<ClipboardData> {
    if id != 0 {
        return None; // macOS has no primary selection
    }
    let pb = sys::pasteboard_read();
    let mut data = ClipboardData::default();
    if let Some(t) = pb.text {
        data.formats
            .insert(Format::Text, t.replace("\r\n", "\n").into_bytes());
    }
    if let Some(h) = pb.html {
        data.formats.insert(Format::Html, h.into_bytes());
    }
    if let Some(dib) = pb
        .png
        .as_deref()
        .and_then(crate::clipboard_image::dib_from_png)
    {
        data.formats.insert(Format::Bitmap, dib);
    }
    Some(data)
}

fn write_clipboard(id: ClipboardId, data: &ClipboardData, ours: &AtomicIsize) {
    if id != 0 {
        return;
    }
    let text = |f: Format| {
        data.formats
            .get(&f)
            .map(|t| String::from_utf8_lossy(t).into_owned())
    };
    let contents = sys::Pasteboard {
        text: text(Format::Text),
        html: text(Format::Html),
        png: data
            .formats
            .get(&Format::Bitmap)
            .and_then(|b| crate::clipboard_image::png_from_dib(b)),
    };
    let count = sys::pasteboard_write(&contents);
    ours.store(count, Ordering::SeqCst);
}

/// Polls the pasteboard and the display layout; reports changes that are
/// not ours.
#[derive(Debug)]
struct Watcher {
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watcher {
    fn start(ours: Arc<AtomicIsize>, report: impl Fn(ScreenEvent) + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("deskrust-mac-watch".into())
            .spawn(move || {
                let mut last = sys::pasteboard_change_count();
                ours.store(last, Ordering::SeqCst);
                let mut shape = sys::desktop_bounds();
                let mut ticks = 0u32;
                while !flag.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(250));
                    let now = sys::pasteboard_change_count();
                    if now != last {
                        last = now;
                        if now != ours.load(Ordering::SeqCst) {
                            report(ScreenEvent::ClipboardGrabbed(0));
                        }
                    }
                    ticks += 1;
                    if ticks.is_multiple_of(8) {
                        let s = sys::desktop_bounds();
                        if s != shape {
                            shape = s;
                            report(ScreenEvent::ShapeChanged);
                        }
                    }
                }
            })
            .ok();
        Self { stop, thread }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

// ---- client ----

/// What was posted for a key, so its release matches.
#[derive(Debug, Clone)]
struct Sent {
    code: u16,
    text: Option<Vec<u16>>,
}

/// The client screen: replays the server's input on this Mac.
#[derive(Debug)]
pub struct MacScreen {
    events: ScreenEvents,
    pressed: HashMap<KeyButton, Sent>,
    buttons: [bool; 8],
    last_click: Option<(u32, Instant, i64, (i32, i32))>,
    click_count: i64,
    wheel_rest: (i32, i32),
    ours: Arc<AtomicIsize>,
    watcher: Option<Watcher>,
    moves: crate::move_check::MoveCheck,
    /// Press the server's physical keys and let this Mac's layout type.
    physical: Option<crate::phys_keys::KeyOrigin>,
}

impl MacScreen {
    /// # Errors
    /// Never today; kept for symmetry with the other backends.
    pub fn open(events: ScreenEvents) -> Result<Self, String> {
        if sys::can_post_events() {
            log::info!("macOS lets this app move the mouse and type (Accessibility)");
        } else if sys::request_post_events() {
            log::info!(
                "macOS gave this app the Accessibility permission just now; if the mouse does \
                 not move, quit the app and open it again"
            );
        } else {
            log::warn!(
                "macOS has not given DeskRust Remote the Accessibility permission, so the \
                 server's mouse and keyboard cannot move anything on this Mac. Turn it on in \
                 System Settings > Privacy & Security > Accessibility, then press Start again. \
                 After installing a new version, remove DeskRust Remote from that list with \
                 the minus button and add it again."
            );
        }
        Ok(Self {
            events,
            pressed: HashMap::new(),
            buttons: [false; 8],
            last_click: None,
            click_count: 1,
            wheel_rest: (0, 0),
            ours: Arc::new(AtomicIsize::new(-1)),
            watcher: None,
            moves: crate::move_check::MoveCheck::default(),
            physical: None,
        })
    }

    /// The Mac key for a server key when typing with this Mac's layout.
    /// Modifiers go by their key id, which the client may have remapped
    /// (Ctrl works as Command); every other key by its physical position.
    fn physical_code(&self, key: KeyId, button: KeyButton) -> Option<u16> {
        let origin = self.physical?;
        let by_id = is_modifier_key(key)
            .then(|| keycode_for_key_id(key))
            .flatten();
        by_id.or_else(|| crate::phys_keys::mac_keycode(origin, button))
    }

    /// Flags for a key event in physical mode: the modifier keys held on
    /// this Mac now, plus Caps Lock as the server has it. Taken from the
    /// held keys, not the server's mask, so a released Command or Shift
    /// never stays on (the server's mask lags behind its key events).
    fn physical_flags_now(&self, mask: ModifierMask) -> u64 {
        let caps = if mask & MOD_CAPS_LOCK != 0 {
            flags::CAPS_LOCK
        } else {
            0
        };
        flags_of_held(self.pressed.values().map(|s| s.code)) | caps
    }

    fn held_button(&self) -> Option<u32> {
        self.buttons.iter().position(|&b| b).map(|i| i as u32)
    }

    fn release_all(&mut self) {
        for (_, sent) in self.pressed.drain() {
            sys::post_key(sent.code, false, 0, sent.text.as_deref());
        }
        let (x, y) = sys::cursor_pos();
        for b in 0..self.buttons.len() {
            if std::mem::take(&mut self.buttons[b]) {
                sys::post_mouse(
                    sys::MouseKind::Up,
                    f64::from(x),
                    f64::from(y),
                    b as u32,
                    1,
                    None,
                );
            }
        }
    }
}

impl ClientScreen for MacScreen {
    fn shape(&self) -> Rect {
        sys::desktop_bounds()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        sys::cursor_pos()
    }

    fn enable(&mut self) {
        let events = self.events.clone();
        self.watcher = Some(Watcher::start(Arc::clone(&self.ours), move |e| {
            let _ = events.send(e);
        }));
    }

    fn disable(&mut self) {
        self.watcher = None;
        self.release_all();
    }

    fn enter(&mut self, _mask: ModifierMask) {}

    fn leave(&mut self) {
        self.moves.reset();
        self.release_all();
    }

    fn key_down(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton, _language: &str) {
        if let Some(code) = self.physical_code(key, button) {
            // This Mac's layout decides what the key types, Caps Lock
            // included, as with a keyboard plugged in here.
            self.pressed.insert(button, Sent { code, text: None });
            let f = self.physical_flags_now(mask) | key_flags(code);
            sys::post_key(code, true, f, None);
            return;
        }
        let f = flags_from_mask(mask & !MOD_CAPS_LOCK);
        let sent = if let Some(code) = keycode_for_key_id(key) {
            let f = f | flag_of_modifier_key(code).unwrap_or(0) | key_flags(code);
            sys::post_key(code, true, f, None);
            Sent { code, text: None }
        } else if let Some(ch) = key_char(key) {
            let shortcut = mask & (MOD_CONTROL | MOD_SUPER | MOD_META) != 0;
            match us_keycode_for_char(ch).filter(|_| shortcut) {
                Some(code) => {
                    sys::post_key(code, true, f, None);
                    Sent { code, text: None }
                }
                None => {
                    let mut units = [0u16; 2];
                    let units = ch.encode_utf16(&mut units).to_vec();
                    sys::post_key(0, true, f & !flags::SHIFT, Some(&units));
                    Sent {
                        code: 0,
                        text: Some(units),
                    }
                }
            }
        } else {
            log::debug!("no macOS key for {key:#x}");
            return;
        };
        self.pressed.insert(button, sent);
    }

    fn physical_keys(&mut self, origin: Option<crate::phys_keys::KeyOrigin>) {
        if origin != self.physical {
            match origin {
                Some(o) => log::info!("typing with this Mac's keyboard layout ({o:?} keys)"),
                None => log::info!("typing the characters the server sends"),
            }
        }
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
        for _ in 0..count.max(1) {
            self.key_down(key, mask, button, language);
        }
    }

    fn key_up(&mut self, _key: KeyId, mask: ModifierMask, button: KeyButton) {
        if let Some(sent) = self.pressed.remove(&button) {
            let f = if self.physical.is_some() {
                self.physical_flags_now(mask)
            } else {
                // The released modifier is up, whatever the server's mask
                // still says.
                flags_from_mask(mask & !MOD_CAPS_LOCK)
                    & !flag_of_modifier_key(sent.code).unwrap_or(0)
            } | if sent.text.is_none() {
                key_flags(sent.code)
            } else {
                0
            };
            sys::post_key(sent.code, false, f, sent.text.as_deref());
        }
    }

    fn mouse_down(&mut self, button: ButtonId) {
        let b = mac_button(button);
        let pos = sys::cursor_pos();
        let now = Instant::now();
        self.click_count = match self.last_click {
            Some((lb, t, n, p))
                if lb == b
                    && now.duration_since(t) < Duration::from_millis(400)
                    && (p.0 - pos.0).abs() <= 4
                    && (p.1 - pos.1).abs() <= 4 =>
            {
                (n % 3) + 1
            }
            _ => 1,
        };
        self.last_click = Some((b, now, self.click_count, pos));
        if let Some(slot) = self.buttons.get_mut(b as usize) {
            *slot = true;
        }
        sys::post_mouse(
            sys::MouseKind::Down,
            f64::from(pos.0),
            f64::from(pos.1),
            b,
            self.click_count,
            None,
        );
    }

    fn mouse_up(&mut self, button: ButtonId) {
        let b = mac_button(button);
        if let Some(slot) = self.buttons.get_mut(b as usize) {
            *slot = false;
        }
        let (x, y) = sys::cursor_pos();
        sys::post_mouse(
            sys::MouseKind::Up,
            f64::from(x),
            f64::from(y),
            b,
            self.click_count,
            None,
        );
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        use crate::move_check::Verdict;
        match self
            .moves
            .moving(sys::cursor_pos(), (x, y), sys::desktop_bounds())
        {
            Verdict::Ignored => log::warn!(
                "macOS is ignoring the mouse moves from the server: the cursor stays where it \
                 was. The Accessibility permission is missing or belongs to an older version. \
                 Quit DeskRust Remote, run `tccutil reset Accessibility \
                 io.github.riki1200.deskrust-remote` in Terminal, open the app again, allow it \
                 in System Settings > Privacy & Security > Accessibility, then quit and open \
                 it once more."
            ),
            Verdict::Working => log::info!("macOS moves the mouse again"),
            Verdict::Quiet => {}
        }
        let (kind, b) = match self.held_button() {
            Some(b) => (sys::MouseKind::Dragged, b),
            None => (sys::MouseKind::Moved, 0),
        };
        sys::post_mouse(kind, f64::from(x), f64::from(y), b, 0, None);
    }

    fn mouse_relative_move(&mut self, dx: i32, dy: i32) {
        let (x, y) = sys::cursor_pos();
        let s = sys::desktop_bounds();
        let nx = (x + dx).clamp(s.x, s.x + s.width - 1);
        let ny = (y + dy).clamp(s.y, s.y + s.height - 1);
        let (kind, b) = match self.held_button() {
            Some(b) => (sys::MouseKind::Dragged, b),
            None => (sys::MouseKind::Moved, 0),
        };
        sys::post_mouse(
            kind,
            f64::from(nx),
            f64::from(ny),
            b,
            0,
            Some((i64::from(dx), i64::from(dy))),
        );
    }

    fn screensaver(&mut self, active: bool) {
        if active {
            // The system's own way to start it, as the Hot Corners do.
            let started = std::process::Command::new("/usr/bin/open")
                .args(["-a", "ScreenSaverEngine"])
                .spawn();
            if let Err(e) = started {
                log::warn!("cannot start the screensaver: {e}");
            }
        } else {
            let (x, y) = sys::cursor_pos();
            sys::post_mouse(
                sys::MouseKind::Moved,
                f64::from(x + 1),
                f64::from(y),
                0,
                0,
                None,
            );
            sys::post_mouse(
                sys::MouseKind::Moved,
                f64::from(x),
                f64::from(y),
                0,
                0,
                None,
            );
        }
    }

    fn mouse_wheel(&mut self, x_delta: i32, y_delta: i32) {
        let ly = wheel_lines(y_delta, &mut self.wheel_rest.1);
        let lx = wheel_lines(x_delta, &mut self.wheel_rest.0);
        if ly != 0 || lx != 0 {
            sys::post_scroll(ly, lx);
        }
    }

    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        write_clipboard(id, data, &self.ours);
    }

    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        read_clipboard(id)
    }
}

impl Drop for MacScreen {
    fn drop(&mut self) {
        self.watcher = None;
        self.release_all();
    }
}

// ---- server ----

#[derive(Debug)]
struct Capture {
    events: ServerScreenEvents,
    relay: bool,
    buttons_held: u32,
    flags: u64,
}

impl Capture {
    fn send(&self, e: ServerScreenEvent) {
        let _ = self.events.send(e);
    }

    /// Returns true to swallow the event.
    fn on_event(&mut self, e: sys::TapEvent) -> bool {
        match e {
            sys::TapEvent::Mouse {
                x,
                y,
                dx,
                dy,
                down: None,
                ..
            } => {
                if self.relay {
                    self.send(ServerScreenEvent::MotionSecondary {
                        dx: i32::try_from(dx).unwrap_or(0),
                        dy: i32::try_from(dy).unwrap_or(0),
                    });
                } else {
                    self.send(ServerScreenEvent::MotionPrimary {
                        x: x.round() as i32,
                        y: y.round() as i32,
                    });
                }
                self.relay
            }
            sys::TapEvent::Mouse {
                button,
                down: Some(down),
                ..
            } => {
                self.buttons_held = if down {
                    self.buttons_held | (1 << button.min(31))
                } else {
                    self.buttons_held & !(1 << button.min(31))
                };
                if self.relay {
                    let b = protocol_button(button);
                    self.send(if down {
                        ServerScreenEvent::ButtonDown(b)
                    } else {
                        ServerScreenEvent::ButtonUp(b)
                    });
                }
                self.relay
            }
            sys::TapEvent::Key {
                code,
                down,
                repeat,
                flags: f,
                text,
            } => {
                self.flags = f;
                if !self.relay {
                    return false;
                }
                let shortcut = f & (flags::COMMAND | flags::CONTROL) != 0;
                let typed = text.chars().next().filter(|c| !c.is_control());
                let key = key_id_for_keycode(code)
                    .or_else(|| {
                        if shortcut {
                            us_char_for_keycode(code).map(u32::from)
                        } else {
                            None
                        }
                    })
                    .or_else(|| typed.map(u32::from))
                    .or_else(|| us_char_for_keycode(code).map(u32::from));
                let Some(key) = key else {
                    return true;
                };
                let mask = mask_from_flags(f);
                let button = button_for_keycode(code);
                self.send(match (down, repeat) {
                    (true, true) => ServerScreenEvent::KeyRepeat {
                        key,
                        mask,
                        count: 1,
                        button,
                        language: String::new(),
                    },
                    (true, false) => ServerScreenEvent::KeyDown {
                        key,
                        mask,
                        button,
                        language: String::new(),
                    },
                    (false, _) => ServerScreenEvent::KeyUp { key, mask, button },
                });
                true
            }
            sys::TapEvent::Flags { code, flags: f } => {
                let before = self.flags;
                self.flags = f;
                if !self.relay {
                    return false;
                }
                if let (Some(bit), Some(key)) =
                    (flag_of_modifier_key(code), key_id_for_keycode(code))
                {
                    let mask = mask_from_flags(f);
                    let button = button_for_keycode(code);
                    let down = f & bit != 0;
                    if code == crate::mac_keys::vk::CAPS_LOCK {
                        // A lock key: each change is a full press.
                        if before & bit != f & bit {
                            self.send(ServerScreenEvent::KeyDown {
                                key,
                                mask,
                                button,
                                language: String::new(),
                            });
                            self.send(ServerScreenEvent::KeyUp { key, mask, button });
                        }
                    } else if down {
                        self.send(ServerScreenEvent::KeyDown {
                            key,
                            mask,
                            button,
                            language: String::new(),
                        });
                    } else {
                        self.send(ServerScreenEvent::KeyUp { key, mask, button });
                    }
                }
                true
            }
            sys::TapEvent::Scroll { dy, dx } => {
                if self.relay {
                    let scale = |v: i64| i32::try_from(v.saturating_mul(120)).unwrap_or(0);
                    self.send(ServerScreenEvent::Wheel {
                        x_delta: scale(dx),
                        y_delta: scale(dy),
                    });
                }
                self.relay
            }
        }
    }
}

/// The server screen: shares this Mac's keyboard and mouse.
#[derive(Debug)]
pub struct MacServerScreen {
    capture: Arc<Mutex<Capture>>,
    tap: sys::Tap,
    ours: Arc<AtomicIsize>,
    watcher: Option<Watcher>,
}

impl MacServerScreen {
    /// # Errors
    /// The event tap cannot be created (no Accessibility permission).
    pub fn open(events: ServerScreenEvents) -> Result<Self, String> {
        let capture = Arc::new(Mutex::new(Capture {
            events,
            relay: false,
            buttons_held: 0,
            flags: sys::current_flags(),
        }));
        let c = Arc::clone(&capture);
        let tap = sys::spawn_tap(Box::new(move |e| match c.lock() {
            Ok(mut cap) => cap.on_event(e),
            Err(_) => false,
        }))?;
        Ok(Self {
            capture,
            tap,
            ours: Arc::new(AtomicIsize::new(-1)),
            watcher: None,
        })
    }

    fn set_relay(&self, relay: bool) {
        if let Ok(mut c) = self.capture.lock() {
            c.relay = relay;
        }
    }
}

impl ServerScreen for MacServerScreen {
    fn shape(&self) -> Rect {
        sys::desktop_bounds()
    }

    fn cursor_pos(&self) -> (i32, i32) {
        sys::cursor_pos()
    }

    fn enable(&mut self) {
        let capture = Arc::clone(&self.capture);
        self.watcher = Some(Watcher::start(Arc::clone(&self.ours), move |e| {
            if let Ok(c) = capture.lock() {
                c.send(ServerScreenEvent::Screen(e));
            }
        }));
    }

    fn disable(&mut self) {
        self.watcher = None;
        self.enter_local();
    }

    fn enter(&mut self, x: i32, y: i32) {
        self.set_relay(false);
        sys::warp(x, y);
        sys::associate_mouse(true);
        sys::show_cursor(true);
    }

    fn leave(&mut self) -> bool {
        let (cx, cy) = sys::main_display_bounds().center();
        sys::warp(cx, cy);
        sys::associate_mouse(false);
        sys::show_cursor(false);
        self.set_relay(true);
        true
    }

    fn warp(&mut self, x: i32, y: i32) {
        sys::warp(x, y);
    }

    fn toggle_mask(&self) -> ModifierMask {
        if sys::current_flags() & flags::CAPS_LOCK != 0 {
            MOD_CAPS_LOCK
        } else {
            0
        }
    }

    fn is_locked(&self) -> bool {
        self.capture.lock().is_ok_and(|c| c.buttons_held != 0)
    }

    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        write_clipboard(id, data, &self.ours);
    }

    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        read_clipboard(id)
    }
}

impl MacServerScreen {
    fn enter_local(&self) {
        self.set_relay(false);
        sys::associate_mouse(true);
        sys::show_cursor(true);
    }
}

impl Drop for MacServerScreen {
    fn drop(&mut self) {
        self.watcher = None;
        self.enter_local();
        self.tap.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_round_trip() {
        for b in 1..=5u8 {
            assert_eq!(protocol_button(mac_button(b)), b);
        }
    }

    #[test]
    fn characters_and_special_keys() {
        assert_eq!(key_char(u32::from('ñ')), Some('ñ'));
        assert_eq!(key_char(0xEF08), None, "BackSpace is a special key");
        assert_eq!(key_char(0x0D), None);
    }
}
