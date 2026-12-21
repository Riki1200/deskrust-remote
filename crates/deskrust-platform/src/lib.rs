//! The screen interface the client and server cores drive, and backends.
//!
//! A backend owns the OS side: injecting input on a client, capturing it on
//! a server, the clipboard, and the screen geometry. Events the OS raises on
//! its own (clipboard taken by a local app, monitor layout changed) go back to
//! the core through a [`ScreenEvents`] sender given at construction.

pub mod about;
pub mod capture;
pub mod clipboard_image;
#[cfg(all(unix, not(target_os = "macos"), feature = "wayland"))]
pub mod ei;
#[cfg(all(unix, not(target_os = "macos"), feature = "wayland"))]
pub mod ei_capture;
#[cfg(all(unix, not(target_os = "macos"), feature = "wayland"))]
mod ei_portal;
pub mod keyboard;
pub mod keysym;
pub mod layouts;
pub mod mac_keys;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod move_check;
#[cfg(windows)]
pub mod mswin;
pub mod phys_keys;
mod recording;
pub mod win_keys;
#[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
pub mod x11;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod xkb;

pub use recording::{Recorded, RecordingScreen};

use deskrust_protocol::clipboard::ClipboardData;
use deskrust_protocol::keys::{ButtonId, KeyButton, KeyId, ModifierMask};
use deskrust_protocol::message::ClipboardId;
use deskrust_protocol::options::{OptionId, OptionValue};

/// The area of the desktop, in the coordinates the protocol uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    #[must_use]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    #[must_use]
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.width / 2, self.y + self.height / 2)
    }
}

/// Something the OS did that the core must know about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenEvent {
    /// The desktop size or layout changed: the client re-sends its info.
    ShapeChanged,
    /// A local application took the clipboard: the client now owns it and
    /// sends its contents when the cursor leaves.
    ClipboardGrabbed(ClipboardId),
    /// The backend stopped working (session closed, permission revoked).
    Failed(String),
}

/// Where a backend reports [`ScreenEvent`]s. Sending never blocks and works
/// from any thread, async or not.
pub type ScreenEvents = tokio::sync::mpsc::UnboundedSender<ScreenEvent>;

/// The client side: a screen that receives input from the server.
///
/// Calls arrive in protocol order from one task. They must not block for
/// long: a backend that talks to a slow service should queue the work.
pub trait ClientScreen: Send {
    /// The desktop area.
    fn shape(&self) -> Rect;
    /// Where the cursor is now.
    fn cursor_pos(&self) -> (i32, i32);

    /// The connection is ready; start watching the clipboard and the layout.
    fn enable(&mut self) {}
    /// The connection ended; release every key and button still held.
    fn disable(&mut self) {}

    /// The cursor came to this screen. `mask` is the server's modifier state,
    /// which the screen should reproduce (Caps Lock, Num Lock...).
    fn enter(&mut self, mask: ModifierMask);
    /// The cursor left this screen.
    fn leave(&mut self);

    fn key_down(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton, language: &str);
    fn key_repeat(
        &mut self,
        key: KeyId,
        mask: ModifierMask,
        count: u16,
        button: KeyButton,
        language: &str,
    );
    fn key_up(&mut self, key: KeyId, mask: ModifierMask, button: KeyButton);

    fn mouse_down(&mut self, button: ButtonId);
    fn mouse_up(&mut self, button: ButtonId);
    fn mouse_move(&mut self, x: i32, y: i32);
    fn mouse_relative_move(&mut self, dx: i32, dy: i32);
    /// Wheel deltas in the protocol's units: 120 per notch.
    fn mouse_wheel(&mut self, x_delta: i32, y_delta: i32);

    fn screensaver(&mut self, _active: bool) {}

    /// The server's clipboard became ours.
    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData);
    /// Another computer took the clipboard: drop local ownership.
    fn grab_clipboard(&mut self, _id: ClipboardId) {}
    /// Contents of a local clipboard, if it can be read.
    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData>;

    fn reset_options(&mut self) {}
    fn set_options(&mut self, _options: &[(OptionId, OptionValue)]) {}

    /// Keyboard layouts this computer has, as the server's `LSYN` names
    /// them; empty if unknown.
    fn languages(&self) -> Vec<String> {
        Vec::new()
    }

    /// Type the server's physical keys with this computer's own layout,
    /// reading `KeyButton`s numbered as `origin` says; `None` goes back to
    /// typing the characters the server sends. Backends that cannot do it
    /// ignore this.
    fn physical_keys(&mut self, _origin: Option<phys_keys::KeyOrigin>) {}

    /// Where each monitor is, in the coordinates of [`shape`](Self::shape),
    /// when the backend knows better than the system query (dry runs).
    fn monitors(&self) -> Vec<deskrust_protocol::about::Monitor> {
        Vec::new()
    }
}

/// Edges of the primary screen that lead to another screen (C++
/// `DirectionMask`): where a capture backend must let the cursor out.
pub mod sides {
    pub const LEFT: u32 = 1 << 0;
    pub const RIGHT: u32 = 1 << 1;
    pub const TOP: u32 = 1 << 2;
    pub const BOTTOM: u32 = 1 << 3;
}

/// Input captured on the server's own screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerScreenEvent {
    /// The pointer moved on the server's screen (the cursor is shown).
    MotionPrimary {
        x: i32,
        y: i32,
    },
    /// The pointer moved while input is captured for another screen.
    MotionSecondary {
        dx: i32,
        dy: i32,
    },
    KeyDown {
        key: KeyId,
        mask: ModifierMask,
        button: KeyButton,
        language: String,
    },
    KeyRepeat {
        key: KeyId,
        mask: ModifierMask,
        count: u16,
        button: KeyButton,
        language: String,
    },
    KeyUp {
        key: KeyId,
        mask: ModifierMask,
        button: KeyButton,
    },
    ButtonDown(ButtonId),
    ButtonUp(ButtonId),
    /// 120 per notch; positive is up and left.
    Wheel {
        x_delta: i32,
        y_delta: i32,
    },
    Screensaver(bool),
    /// The desktop took input back while it was captured (Wayland): the
    /// cursor is on this screen again, at (`x`, `y`).
    CaptureEnded {
        x: i32,
        y: i32,
    },
    /// Layout changed, a local app took the clipboard, or the backend failed.
    Screen(ScreenEvent),
}

/// Where a capture backend reports what it sees.
pub type ServerScreenEvents = tokio::sync::mpsc::UnboundedSender<ServerScreenEvent>;

/// The server side: the screen whose keyboard and mouse are shared.
pub trait ServerScreen: Send {
    fn shape(&self) -> Rect;
    fn cursor_pos(&self) -> (i32, i32);
    /// How close to an edge the cursor must get to switch (C++ default 1).
    fn jump_zone_size(&self) -> i32 {
        1
    }
    fn enable(&mut self) {}
    fn disable(&mut self) {}
    /// The cursor comes back here at (`x`, `y`): stop capturing, show it.
    fn enter(&mut self, x: i32, y: i32);
    /// The cursor goes to another screen: capture input and hide the
    /// cursor. `false` if that is not possible now.
    fn leave(&mut self) -> bool;
    fn warp(&mut self, x: i32, y: i32);
    /// Edges (`sides::*`) that now lead somewhere.
    fn reconfigure(&mut self, _sides: u32) {}
    /// Caps, Num and Scroll Lock state, as protocol modifier bits.
    fn toggle_mask(&self) -> ModifierMask {
        0
    }
    /// Something local keeps the cursor here (a button held, a drag).
    fn is_locked(&self) -> bool {
        false
    }
    /// Another screen's clipboard became this one's.
    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData);
    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData>;
    /// Keyboard layouts of this computer as two-letter ISO 639 codes, sent
    /// to clients so they can warn about missing ones; empty if unknown.
    fn languages(&self) -> Vec<String> {
        Vec::new()
    }
    /// Where each monitor is, in the coordinates of [`shape`](Self::shape);
    /// empty when only the whole desktop is known.
    fn monitors(&self) -> Vec<deskrust_protocol::about::Monitor> {
        Vec::new()
    }
    /// The keyboard layout's name, when the screen knows it better than
    /// the system query (Wayland: from the compositor's keymap).
    fn keyboard_layout(&self) -> String {
        String::new()
    }
}

/// This Mac's own modifier settings as `(key, acts as)` modifier-id pairs
/// (see [`mac_keys::modifier_settings`]); empty elsewhere or when unset.
#[must_use]
pub fn mac_modifier_settings() -> Vec<(i32, i32)> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/defaults")
            .args(["-currentHost", "read", "-g"])
            .output();
        match out {
            Ok(o) if o.status.success() => {
                mac_keys::modifier_settings(&String::from_utf8_lossy(&o.stdout))
            }
            _ => Vec::new(),
        }
    }
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// Log a change of how keys are typed, for the backends' `physical_keys`.
#[allow(dead_code)]
pub(crate) fn log_physical(origin: Option<phys_keys::KeyOrigin>) {
    match origin {
        Some(o) => log::info!("typing with this computer's keyboard layout ({o:?} keys)"),
        None => log::info!("typing the characters the server sends"),
    }
}

impl<T: ServerScreen + ?Sized> ServerScreen for Box<T> {
    fn shape(&self) -> Rect {
        (**self).shape()
    }
    fn cursor_pos(&self) -> (i32, i32) {
        (**self).cursor_pos()
    }
    fn jump_zone_size(&self) -> i32 {
        (**self).jump_zone_size()
    }
    fn enable(&mut self) {
        (**self).enable();
    }
    fn disable(&mut self) {
        (**self).disable();
    }
    fn enter(&mut self, x: i32, y: i32) {
        (**self).enter(x, y);
    }
    fn leave(&mut self) -> bool {
        (**self).leave()
    }
    fn warp(&mut self, x: i32, y: i32) {
        (**self).warp(x, y);
    }
    fn reconfigure(&mut self, sides: u32) {
        (**self).reconfigure(sides);
    }
    fn toggle_mask(&self) -> ModifierMask {
        (**self).toggle_mask()
    }
    fn is_locked(&self) -> bool {
        (**self).is_locked()
    }
    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        (**self).set_clipboard(id, data);
    }
    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        (**self).clipboard(id)
    }
    fn languages(&self) -> Vec<String> {
        (**self).languages()
    }
    fn monitors(&self) -> Vec<deskrust_protocol::about::Monitor> {
        (**self).monitors()
    }
    fn keyboard_layout(&self) -> String {
        (**self).keyboard_layout()
    }
}
