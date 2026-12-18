//! Windows keyboard, mouse and clipboard logic that makes no system call,
//! so it builds and is tested on every platform. The Windows backend
//! (`mswin`) feeds it what the system reports.
//!
//! Ported from the C++ `MSWindowsKeyState` (virtual key table, key map),
//! `MSWindowsHook` (key translation), `MSWindowsDesks` (input injection)
//! and the clipboard converters.
//!
//! A *button* is a scan code with bit 8 set for extended keys (`E0`
//! prefix), as in C++. Keycodes in the [`KeyIndex`] built here pack the
//! virtual key and the button: `vk << 16 | button`.

use crate::Rect;
use crate::keyboard::{KeyEntry, KeyIndex, NEED_ALT_GR, NEED_SHIFT};
use deskflow_protocol::keys::{
    self as k, ButtonId, KeyButton, KeyId, MOD_ALT, MOD_CAPS_LOCK, MOD_CONTROL, MOD_NUM_LOCK,
    MOD_SCROLL_LOCK, MOD_SHIFT, MOD_SUPER, ModifierMask,
};

// Virtual keys (winuser.h).
pub const VK_LBUTTON: u32 = 0x01;
pub const VK_RBUTTON: u32 = 0x02;
pub const VK_CANCEL: u32 = 0x03;
pub const VK_MBUTTON: u32 = 0x04;
pub const VK_XBUTTON1: u32 = 0x05;
pub const VK_XBUTTON2: u32 = 0x06;
pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_CLEAR: u32 = 0x0C;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: u32 = 0x10;
pub const VK_CONTROL: u32 = 0x11;
pub const VK_MENU: u32 = 0x12;
pub const VK_PAUSE: u32 = 0x13;
pub const VK_CAPITAL: u32 = 0x14;
/// Also `VK_HANGUL`.
pub const VK_KANA: u32 = 0x15;
/// Also `VK_HANJA`.
pub const VK_KANJI: u32 = 0x19;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_CONVERT: u32 = 0x1C;
pub const VK_SPACE: u32 = 0x20;
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_SELECT: u32 = 0x29;
pub const VK_EXECUTE: u32 = 0x2B;
pub const VK_SNAPSHOT: u32 = 0x2C;
pub const VK_INSERT: u32 = 0x2D;
pub const VK_DELETE: u32 = 0x2E;
pub const VK_HELP: u32 = 0x2F;
pub const VK_LWIN: u32 = 0x5B;
pub const VK_RWIN: u32 = 0x5C;
pub const VK_APPS: u32 = 0x5D;
pub const VK_SLEEP: u32 = 0x5F;
pub const VK_NUMPAD0: u32 = 0x60;
pub const VK_NUMPAD9: u32 = 0x69;
pub const VK_MULTIPLY: u32 = 0x6A;
pub const VK_ADD: u32 = 0x6B;
pub const VK_SEPARATOR: u32 = 0x6C;
pub const VK_SUBTRACT: u32 = 0x6D;
pub const VK_DECIMAL: u32 = 0x6E;
pub const VK_DIVIDE: u32 = 0x6F;
pub const VK_F1: u32 = 0x70;
pub const VK_F13: u32 = 0x7C;
pub const VK_F24: u32 = 0x87;
pub const VK_NUMLOCK: u32 = 0x90;
pub const VK_SCROLL: u32 = 0x91;
pub const VK_LSHIFT: u32 = 0xA0;
pub const VK_RSHIFT: u32 = 0xA1;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;
pub const VK_LMENU: u32 = 0xA4;
pub const VK_RMENU: u32 = 0xA5;
pub const VK_BROWSER_BACK: u32 = 0xA6;
pub const VK_LAUNCH_APP2: u32 = 0xB7;
pub const VK_OEM_COPY: u32 = 0xF2;
pub const VK_OEM_AUTO: u32 = 0xF3;
pub const VK_OEM_ENLW: u32 = 0xF4;

/// Bit 8 of a button: the key sends an `E0` prefix.
pub const EXTENDED: KeyButton = 0x100;

const F_KEYS: [KeyId; 24] = [
    k::KEY_F1,
    k::KEY_F2,
    k::KEY_F3,
    k::KEY_F4,
    k::KEY_F5,
    k::KEY_F6,
    k::KEY_F7,
    k::KEY_F8,
    k::KEY_F9,
    k::KEY_F10,
    k::KEY_F11,
    k::KEY_F12,
    k::KEY_F13,
    k::KEY_F14,
    k::KEY_F15,
    k::KEY_F16,
    k::KEY_F17,
    k::KEY_F18,
    k::KEY_F19,
    k::KEY_F20,
    k::KEY_F21,
    k::KEY_F22,
    k::KEY_F23,
    k::KEY_F24,
];

/// `VK_BROWSER_BACK` ..= `VK_LAUNCH_APP2`, extended only.
const MEDIA_KEYS: [KeyId; 18] = [
    k::KEY_WWWBACK,
    k::KEY_WWWFORWARD,
    k::KEY_WWWREFRESH,
    k::KEY_WWWSTOP,
    k::KEY_WWWSEARCH,
    k::KEY_WWWFAVORITES,
    k::KEY_WWWHOME,
    k::KEY_AUDIO_MUTE,
    k::KEY_AUDIO_DOWN,
    k::KEY_AUDIO_UP,
    k::KEY_AUDIO_NEXT,
    k::KEY_AUDIO_PREV,
    k::KEY_AUDIO_STOP,
    k::KEY_AUDIO_PLAY,
    k::KEY_APP_MAIL,
    k::KEY_APP_MEDIA,
    k::KEY_APP_USER1,
    k::KEY_APP_USER2,
];

const KP_DIGITS: [KeyId; 10] = [
    k::KEY_KP_0,
    k::KEY_KP_1,
    k::KEY_KP_2,
    k::KEY_KP_3,
    k::KEY_KP_4,
    k::KEY_KP_5,
    k::KEY_KP_6,
    k::KEY_KP_7,
    k::KEY_KP_8,
    k::KEY_KP_9,
];

fn at(table: &[KeyId], first: u32, vk: u32) -> KeyId {
    vk.checked_sub(first)
        .and_then(|i| table.get(usize::try_from(i).ok()?))
        .copied()
        .unwrap_or(k::KEY_NONE)
}

/// The key id of a key that types no character (C++ `s_virtualKey`):
/// `KEY_NONE` for character keys, which go through the layout.
#[must_use]
pub fn key_id_for_vk(vk: u32, extended: bool) -> KeyId {
    if extended {
        return match vk {
            VK_CANCEL => k::KEY_BREAK,
            VK_CLEAR => k::KEY_CLEAR,
            VK_RETURN => k::KEY_KP_ENTER,
            VK_SHIFT => k::KEY_SHIFT_R,
            VK_CONTROL => k::KEY_CONTROL_R,
            VK_MENU => k::KEY_ALT_R,
            VK_KANA => k::KEY_HANGUL,
            VK_KANJI => k::KEY_HANJA,
            VK_PRIOR => k::KEY_PAGE_UP,
            VK_NEXT => k::KEY_PAGE_DOWN,
            VK_END => k::KEY_END,
            VK_HOME => k::KEY_HOME,
            VK_LEFT => k::KEY_LEFT,
            VK_UP => k::KEY_UP,
            VK_RIGHT => k::KEY_RIGHT,
            VK_DOWN => k::KEY_DOWN,
            VK_SELECT => k::KEY_SELECT,
            VK_EXECUTE => k::KEY_EXECUTE,
            VK_SNAPSHOT => k::KEY_PRINT,
            VK_INSERT => k::KEY_INSERT,
            VK_DELETE => k::KEY_DELETE,
            VK_HELP => k::KEY_HELP,
            VK_LWIN => k::KEY_SUPER_L,
            VK_RWIN => k::KEY_SUPER_R,
            VK_APPS => k::KEY_MENU,
            VK_SEPARATOR => k::KEY_KP_SEPARATOR,
            VK_DIVIDE => k::KEY_KP_DIVIDE,
            VK_F13..=VK_F24 => at(&F_KEYS, VK_F1, vk),
            VK_NUMLOCK => k::KEY_NUM_LOCK,
            VK_LSHIFT => k::KEY_SHIFT_L,
            VK_RSHIFT => k::KEY_SHIFT_R,
            VK_LCONTROL => k::KEY_CONTROL_L,
            VK_RCONTROL => k::KEY_CONTROL_R,
            VK_LMENU => k::KEY_ALT_L,
            VK_RMENU => k::KEY_ALT_GR,
            VK_BROWSER_BACK..=VK_LAUNCH_APP2 => at(&MEDIA_KEYS, VK_BROWSER_BACK, vk),
            _ => k::KEY_NONE,
        };
    }
    match vk {
        VK_BACK => k::KEY_BACK_SPACE,
        VK_TAB => k::KEY_TAB,
        VK_CLEAR => k::KEY_CLEAR,
        VK_RETURN => k::KEY_RETURN,
        VK_SHIFT => k::KEY_SHIFT_L,
        VK_CONTROL => k::KEY_CONTROL_L,
        VK_MENU => k::KEY_ALT_L,
        VK_PAUSE => k::KEY_PAUSE,
        VK_CAPITAL => k::KEY_CAPS_LOCK,
        VK_KANA => k::KEY_KANA,
        VK_KANJI => k::KEY_KANZI,
        VK_ESCAPE => k::KEY_ESCAPE,
        VK_CONVERT => k::KEY_HENKAN,
        VK_PRIOR => k::KEY_KP_PAGE_UP,
        VK_NEXT => k::KEY_KP_PAGE_DOWN,
        VK_END => k::KEY_KP_END,
        VK_HOME => k::KEY_KP_HOME,
        VK_LEFT => k::KEY_KP_LEFT,
        VK_UP => k::KEY_KP_UP,
        VK_RIGHT => k::KEY_KP_RIGHT,
        VK_DOWN => k::KEY_KP_DOWN,
        VK_SELECT => k::KEY_SELECT,
        VK_EXECUTE => k::KEY_EXECUTE,
        VK_SNAPSHOT => k::KEY_PRINT,
        VK_INSERT => k::KEY_KP_INSERT,
        VK_DELETE => k::KEY_KP_DELETE,
        VK_HELP => k::KEY_HELP,
        VK_LWIN => k::KEY_SUPER_L,
        VK_RWIN => k::KEY_SUPER_R,
        VK_APPS => k::KEY_MENU,
        VK_SLEEP => k::KEY_SLEEP,
        VK_NUMPAD0..=VK_NUMPAD9 => at(&KP_DIGITS, VK_NUMPAD0, vk),
        VK_MULTIPLY => k::KEY_KP_MULTIPLY,
        VK_ADD => k::KEY_KP_ADD,
        VK_SEPARATOR => k::KEY_KP_SEPARATOR,
        VK_SUBTRACT => k::KEY_KP_SUBTRACT,
        VK_DECIMAL => k::KEY_KP_DECIMAL,
        VK_F1..=VK_F24 => at(&F_KEYS, VK_F1, vk),
        VK_NUMLOCK => k::KEY_NUM_LOCK,
        VK_SCROLL => k::KEY_SCROLL_LOCK,
        VK_LSHIFT => k::KEY_SHIFT_L,
        VK_RSHIFT => k::KEY_SHIFT_R,
        VK_LCONTROL => k::KEY_CONTROL_L,
        VK_RCONTROL => k::KEY_CONTROL_R,
        VK_LMENU => k::KEY_ALT_L,
        VK_RMENU => k::KEY_ALT_GR,
        VK_OEM_COPY => k::KEY_HIRAGANA_KATAKANA,
        VK_OEM_AUTO | VK_OEM_ENLW => k::KEY_ZENKAKU,
        _ => k::KEY_NONE,
    }
}

/// The dead key id for the spacing character a dead key reports
/// (C++ `KeyMap::getDeadKey`).
#[must_use]
pub fn dead_key(ch: u32) -> KeyId {
    if (0x0300..=0x036f).contains(&ch) {
        return ch; // already a dead key id
    }
    match ch {
        0x60 => k::KEY_DEAD_GRAVE,
        0x27 | 0xb4 => k::KEY_DEAD_ACUTE,
        0x5e | 0x2c6 => k::KEY_DEAD_CIRCUMFLEX,
        0x7e | 0x2dc => k::KEY_DEAD_TILDE,
        0xaf => k::KEY_DEAD_MACRON,
        0x2d8 => k::KEY_DEAD_BREVE,
        0x2d9 => k::KEY_DEAD_ABOVEDOT,
        0xa8 => k::KEY_DEAD_DIAERESIS,
        0xb0 | 0x2da => k::KEY_DEAD_ABOVERING,
        0x22 | 0x2dd => k::KEY_DEAD_DOUBLEACUTE,
        0x2c7 => k::KEY_DEAD_CARON,
        0xb8 => k::KEY_DEAD_CEDILLA,
        0x2db => k::KEY_DEAD_OGONEK,
        _ => k::KEY_NONE,
    }
}

/// What `ToUnicodeEx` reported for a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    /// No character (function keys, unmapped levels).
    Nothing,
    /// One character (a surrogate pair is already combined).
    Char(u32),
    /// A dead key: the spacing form of its accent.
    Dead(u32),
    /// A pending dead key that could not combine, then the character.
    Pair(u32, u32),
}

impl Typed {
    /// Interpret `ToUnicodeEx`'s return value `n` and buffer.
    #[must_use]
    pub fn from_to_unicode(n: i32, buf: &[u16]) -> Self {
        let unit = |i: usize| buf.get(i).copied().map_or(0, u32::from);
        match n {
            n if n < 0 => Self::Dead(unit(0)),
            1 => Self::Char(unit(0)),
            2 => match char::decode_utf16([unit(0), unit(1)].map(|u| u as u16)).next() {
                Some(Ok(c)) if u32::from(c) > 0xffff => Self::Char(u32::from(c)),
                _ => Self::Pair(unit(0), unit(1)),
            },
            _ => Self::Nothing,
        }
    }
}

/// The parts of a keyboard layout the key map needs: `MapVirtualKeyEx`
/// and a `ToUnicodeEx` that leaves the dead key state alone.
pub trait Layout {
    /// Virtual key of a scan code (`MAPVK_VSC_TO_VK`), 0 if none.
    fn scan_to_vk(&self, scan: u32) -> u32;
    /// Scan code of a virtual key (`MAPVK_VK_TO_VSC`), 0 if none.
    fn vk_to_scan(&self, vk: u32) -> u32;
    /// What `vk` types with the key state `keys` (256 entries, bit 7 =
    /// down, bit 0 = toggled).
    fn typed(&self, vk: u32, scan: u32, keys: &[u8; 256]) -> Typed;
}

/// Pack a virtual key and a button into a [`KeyEntry`] code.
#[must_use]
pub fn encode(vk: u32, button: KeyButton) -> u32 {
    (vk & 0xff) << 16 | u32::from(button & 0x1ff)
}

/// The virtual key and button of a [`KeyEntry`] code.
#[must_use]
pub fn decode(code: u32) -> (u32, KeyButton) {
    ((code >> 16) & 0xff, (code & 0x1ff) as KeyButton)
}

/// The client key map for one layout.
#[derive(Debug, Clone)]
pub struct WinKeymap {
    pub index: KeyIndex,
    vk_to_button: Vec<KeyButton>,
}

impl WinKeymap {
    /// The button (scan code) of a virtual key in this layout, 0 if none.
    #[must_use]
    pub fn button_for_vk(&self, vk: u32) -> KeyButton {
        self.vk_to_button
            .get(usize::try_from(vk).unwrap_or(usize::MAX))
            .copied()
            .unwrap_or(0)
    }
}

/// Every key the layout can type (C++ `MSWindowsKeyState::getKeyMap`,
/// for the active layout).
#[must_use]
pub fn build_keymap(layout: &impl Layout) -> WinKeymap {
    let mut to_vk = [0u32; 512];
    let mut to_numpad = [0u32; 512];
    let rshift_scan = layout.vk_to_scan(VK_RSHIFT);
    let is_numpad = |vk: u32| matches!(vk, VK_NUMPAD0..=VK_NUMPAD9 | VK_DECIMAL);

    // Scan codes to virtual keys.
    for scan in 1..256u32 {
        let mut vk = layout.scan_to_vk(scan);
        if vk == 0 {
            continue;
        }
        let i = scan as usize;
        match vk {
            // Keep left and right apart: they are different keys to the
            // client (C++ bug #2799 came from merging them).
            VK_SHIFT => {
                vk = if rshift_scan == scan {
                    VK_RSHIFT
                } else {
                    VK_LSHIFT
                }
            }
            VK_CONTROL => vk = VK_LCONTROL,
            VK_MENU => vk = VK_LMENU,
            // Scan code 0x45 is Pause; Num Lock is its extended form.
            VK_NUMLOCK => vk = VK_PAUSE,
            v if is_numpad(v) => {
                to_numpad[i] = v;
                continue;
            }
            VK_RETURN | VK_PRIOR | VK_NEXT | VK_END | VK_HOME | VK_LEFT | VK_UP | VK_RIGHT
            | VK_DOWN | VK_INSERT | VK_DELETE => to_vk[i | 0x100] = vk,
            _ => {}
        }
        if to_vk[i] == 0 {
            to_vk[i] = vk;
        }
    }

    // Virtual keys to scan codes: what the first pass missed is either a
    // keypad key or an extended key.
    for vk in 1..255u32 {
        if matches!(
            vk,
            VK_LBUTTON
                | VK_RBUTTON
                | VK_MBUTTON
                | VK_XBUTTON1
                | VK_XBUTTON2
                | VK_SHIFT
                | VK_CONTROL
                | VK_MENU
        ) {
            continue;
        }
        let scan = layout.vk_to_scan(vk);
        if scan == 0 || scan > 0xff {
            continue;
        }
        let i = scan as usize;
        if is_numpad(vk) {
            to_numpad[i] = vk;
        } else if to_vk[i] != vk {
            to_vk[i | 0x100] = vk;
        }
    }
    // Print Screen with Alt sends scan code 0x54.
    if to_vk[0x54] == 0 {
        to_vk[0x54] = VK_SNAPSHOT;
    }

    let mut vk_to_button = vec![0 as KeyButton; 256];
    for table in [&to_vk, &to_numpad] {
        for (button, &vk) in table.iter().enumerate() {
            if let Some(slot) = vk_to_button.get_mut(vk as usize) {
                if vk != 0 && *slot == 0 {
                    *slot = button as KeyButton;
                }
            }
        }
    }

    let mut index = KeyIndex::default();
    let entry = |vk: u32, button: usize, need: u8, caps: bool| KeyEntry {
        code: encode(vk, button as KeyButton),
        need,
        group: 0,
        caps_sensitive: caps,
    };
    for (button, &vk) in to_numpad.iter().enumerate() {
        if vk != 0 {
            let id = key_id_for_vk(vk, button & 0x100 != 0);
            if id != k::KEY_NONE {
                index.add(id, entry(vk, button, 0, false));
            }
        }
    }
    for (button, &vk) in to_vk.iter().enumerate() {
        if vk == 0 {
            continue;
        }
        let id = key_id_for_vk(vk, button & 0x100 != 0);
        if id != k::KEY_NONE {
            if vk == VK_TAB {
                index.add(k::KEY_LEFT_TAB, entry(vk, button, NEED_SHIFT, false));
            }
            index.add(id, entry(vk, button, 0, false));
            continue;
        }
        // A character key: what it types with Shift, Caps Lock and AltGr
        // (bits 0, 1 and 2 of `combo`).
        let scan = (button & 0xff) as u32;
        let ids: [KeyId; 8] = std::array::from_fn(|combo| {
            let mut keys = [0u8; 256];
            if combo & 1 != 0 {
                keys[VK_SHIFT as usize] = 0x80;
            }
            if combo & 2 != 0 {
                keys[VK_CAPITAL as usize] = 0x01;
            }
            if combo & 4 != 0 {
                keys[VK_CONTROL as usize] = 0x80;
                keys[VK_MENU as usize] = 0x80;
            }
            match layout.typed(vk, scan, &keys) {
                Typed::Char(c) => c,
                Typed::Dead(c) => dead_key(c),
                Typed::Nothing | Typed::Pair(..) => k::KEY_NONE,
            }
        });
        let caps_sensitive = (0..8).any(|c| ids[c] != ids[c ^ 2]);
        for combo in [0usize, 1, 4, 5] {
            if ids[combo] == k::KEY_NONE {
                continue;
            }
            let mut need = 0;
            if combo & 1 != 0 {
                need |= NEED_SHIFT;
            }
            if combo & 4 != 0 {
                need |= NEED_ALT_GR;
            }
            index.add(ids[combo], entry(vk, button, need, caps_sensitive));
        }
    }
    WinKeymap {
        index,
        vk_to_button,
    }
}

/// Key state the server keeps for the keys its hook swallows: the system
/// never sees them, so `GetKeyState` cannot be trusted while capturing.
#[derive(Debug, Clone)]
pub struct HookKeys {
    keys: [u8; 256],
}

impl Default for HookKeys {
    fn default() -> Self {
        Self { keys: [0; 256] }
    }
}

/// Lock keys reported by the system (they are never swallowed).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Toggles {
    pub caps: bool,
    pub num: bool,
    pub scroll: bool,
}

impl HookKeys {
    pub fn set(&mut self, vk: u32, down: bool) {
        let Some(slot) = self.keys.get_mut(vk as usize) else {
            return;
        };
        *slot = if down { 0x80 } else { 0 };
        let pair = |s: &[u8; 256], a: u32, b: u32| s[a as usize] | s[b as usize];
        self.keys[VK_SHIFT as usize] = pair(&self.keys, VK_LSHIFT, VK_RSHIFT);
        self.keys[VK_CONTROL as usize] = pair(&self.keys, VK_LCONTROL, VK_RCONTROL);
        self.keys[VK_MENU as usize] = pair(&self.keys, VK_LMENU, VK_RMENU);
    }

    #[must_use]
    pub fn is_down(&self, vk: u32) -> bool {
        self.keys.get(vk as usize).is_some_and(|s| s & 0x80 != 0)
    }

    pub fn clear(&mut self) {
        self.keys = [0; 256];
    }

    /// Protocol modifier mask (C++ `pollActiveModifiers`).
    #[must_use]
    pub fn mask(&self, toggles: Toggles) -> ModifierMask {
        let mut m = 0;
        for (vks, bit) in [
            (&[VK_LSHIFT, VK_RSHIFT][..], MOD_SHIFT),
            (&[VK_LCONTROL, VK_RCONTROL][..], MOD_CONTROL),
            (&[VK_LMENU, VK_RMENU][..], MOD_ALT),
            (&[VK_LWIN, VK_RWIN][..], MOD_SUPER),
        ] {
            if vks.iter().any(|v| self.is_down(*v)) {
                m |= bit;
            }
        }
        for (on, bit) in [
            (toggles.caps, MOD_CAPS_LOCK),
            (toggles.num, MOD_NUM_LOCK),
            (toggles.scroll, MOD_SCROLL_LOCK),
        ] {
            if on {
                m |= bit;
            }
        }
        m
    }

    /// The key state to translate a key with, as the C++ hook builds it:
    /// Control only counts together with Alt (that is AltGr), and then
    /// both sides are down. Caps Lock comes from the system.
    #[must_use]
    pub fn for_translation(&self, toggles: Toggles) -> [u8; 256] {
        let mut keys = self.keys;
        let control = self.is_down(VK_CONTROL);
        let menu = self.is_down(VK_MENU);
        let set = |keys: &mut [u8; 256], vks: &[u32], v: u8| {
            for vk in vks {
                keys[*vk as usize] = v;
            }
        };
        if control && menu {
            set(
                &mut keys,
                &[
                    VK_CONTROL,
                    VK_LCONTROL,
                    VK_RCONTROL,
                    VK_MENU,
                    VK_LMENU,
                    VK_RMENU,
                ],
                0x80,
            );
        } else {
            set(&mut keys, &[VK_CONTROL, VK_LCONTROL, VK_RCONTROL], 0);
        }
        keys[VK_CAPITAL as usize] = (keys[VK_CAPITAL as usize] & 0x80) | u8::from(toggles.caps);
        keys
    }

    /// The same without Control and Alt: what the key types when the
    /// Control+Alt held is a shortcut, not AltGr.
    #[must_use]
    pub fn without_control_alt(mut keys: [u8; 256]) -> [u8; 256] {
        for vk in [
            VK_CONTROL,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_MENU,
            VK_LMENU,
            VK_RMENU,
        ] {
            keys[vk as usize] = 0;
        }
        keys
    }
}

/// The key id a hooked key press produces (C++ `mapKeyFromEvent`):
/// non-character keys from the table, others from what the layout typed.
#[must_use]
pub fn key_id_from_event(vk: u32, button: KeyButton, typed: Typed) -> KeyId {
    let id = key_id_for_vk(vk, button & EXTENDED != 0);
    if id != k::KEY_NONE {
        return id;
    }
    match typed {
        Typed::Char(c) | Typed::Pair(_, c) => c,
        Typed::Dead(_) | Typed::Nothing => k::KEY_NONE,
    }
}

/// The mask sent with a key (C++ `mapKeyFromEvent`): when the character
/// came from AltGr, the client must not see Control+Alt.
#[must_use]
pub fn event_mask(mut mask: ModifierMask, id: KeyId, no_alt_gr: bool) -> ModifierMask {
    let control_alt = MOD_CONTROL | MOD_ALT;
    if !no_alt_gr && mask & control_alt == control_alt {
        mask &= !control_alt;
    }
    if id == k::KEY_HANGUL {
        mask &= !MOD_SHIFT;
    }
    mask
}

/// What the server does with a key when Control+Alt are down: Delete is
/// the system's (never forwarded), and Pause or Break stand for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtrlAltDel {
    No,
    Discard,
    Emulate,
}

#[must_use]
pub fn ctrl_alt_del(vk: u32, mask: ModifierMask) -> CtrlAltDel {
    let control_alt = MOD_CONTROL | MOD_ALT;
    if mask & control_alt != control_alt {
        return CtrlAltDel::No;
    }
    match vk {
        VK_DELETE => CtrlAltDel::Discard,
        VK_PAUSE | VK_CANCEL => CtrlAltDel::Emulate,
        _ => CtrlAltDel::No,
    }
}

// Mouse.

pub const MOUSEEVENTF_MOVE: u32 = 0x0001;
pub const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
pub const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
pub const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
pub const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
pub const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
pub const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
pub const MOUSEEVENTF_XDOWN: u32 = 0x0080;
pub const MOUSEEVENTF_XUP: u32 = 0x0100;
pub const MOUSEEVENTF_WHEEL: u32 = 0x0800;
pub const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
pub const MOUSEEVENTF_VIRTUALDESK: u32 = 0x4000;
pub const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
pub const XBUTTON1: u32 = 1;
pub const XBUTTON2: u32 = 2;

pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONDOWN: u32 = 0x020B;
pub const WM_XBUTTONUP: u32 = 0x020C;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;

const BUTTON_LEFT: ButtonId = 1;
const BUTTON_MIDDLE: ButtonId = 2;
const BUTTON_RIGHT: ButtonId = 3;
const BUTTON_EXTRA0: ButtonId = 4;
const BUTTON_EXTRA1: ButtonId = 5;

/// `SendInput` flags and data for a button. `swapped`: the user set a
/// left-handed mouse, which Windows would apply on top of the server's own
/// choice, so the buttons are swapped back first (as in C++).
#[must_use]
pub fn button_input(button: ButtonId, press: bool, swapped: bool) -> Option<(u32, u32)> {
    let button = match (button, swapped) {
        (BUTTON_LEFT, true) => BUTTON_RIGHT,
        (BUTTON_RIGHT, true) => BUTTON_LEFT,
        (b, _) => b,
    };
    let pick = |down, up| if press { down } else { up };
    Some(match button {
        BUTTON_LEFT => (pick(MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP), 0),
        BUTTON_MIDDLE => (pick(MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP), 0),
        BUTTON_RIGHT => (pick(MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP), 0),
        BUTTON_EXTRA0 => (pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP), XBUTTON1),
        BUTTON_EXTRA1 => (pick(MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP), XBUTTON2),
        _ => return None,
    })
}

/// The button and press state of a low-level mouse hook message.
/// `xbutton` is the high word of `mouseData`.
#[must_use]
pub fn button_from_hook(msg: u32, xbutton: u32) -> Option<(ButtonId, bool)> {
    Some(match msg {
        WM_LBUTTONDOWN => (BUTTON_LEFT, true),
        WM_LBUTTONUP => (BUTTON_LEFT, false),
        WM_MBUTTONDOWN => (BUTTON_MIDDLE, true),
        WM_MBUTTONUP => (BUTTON_MIDDLE, false),
        WM_RBUTTONDOWN => (BUTTON_RIGHT, true),
        WM_RBUTTONUP => (BUTTON_RIGHT, false),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let b = match xbutton {
                XBUTTON1 => BUTTON_EXTRA0,
                XBUTTON2 => BUTTON_EXTRA1,
                _ => return None,
            };
            (b, msg == WM_XBUTTONDOWN)
        }
        _ => return None,
    })
}

/// Protocol wheel deltas of a hooked wheel message. The protocol's
/// horizontal axis is positive to the left (X11, macOS); Windows' is
/// positive to the right.
#[must_use]
pub fn wheel_from_hook(msg: u32, delta: i16) -> Option<(i32, i32)> {
    match msg {
        WM_MOUSEWHEEL => Some((0, i32::from(delta))),
        WM_MOUSEHWHEEL => Some((-i32::from(delta), 0)),
        _ => None,
    }
}

/// `SendInput` (flags, data) for protocol wheel deltas.
#[must_use]
pub fn wheel_input(x_delta: i32, y_delta: i32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    if y_delta != 0 {
        out.push((MOUSEEVENTF_WHEEL, y_delta as u32));
    }
    if x_delta != 0 {
        out.push((MOUSEEVENTF_HWHEEL, x_delta.wrapping_neg() as u32));
    }
    out
}

/// `SendInput` coordinates for an absolute move: 0..=65535 across the
/// whole virtual desktop (`MOUSEEVENTF_VIRTUALDESK`), rounded to the
/// nearest pixel. The C++ code normalises against the primary monitor
/// only, which misplaces the cursor on other monitors.
#[must_use]
pub fn absolute_input(x: i32, y: i32, desktop: Rect) -> (i32, i32) {
    let axis = |v: i32, origin: i32, size: i32| {
        let span = i64::from((size - 1).max(1));
        let off = i64::from(v - origin).clamp(0, span);
        ((off * 65535 + span / 2) / span) as i32
    };
    (
        axis(x, desktop.x, desktop.width),
        axis(y, desktop.y, desktop.height),
    )
}

/// A captured motion as large as the distance from the centre to an edge
/// is the system moving the cursor back, not the user (C++
/// `onMouseMove`, 10 px margin).
#[must_use]
pub fn is_bogus_motion(dx: i32, dy: i32, center: (i32, i32), shape: Rect) -> bool {
    const ZONE: i32 = 10;
    let (cx, cy) = center;
    -dx + ZONE > cx - shape.x
        || dx + ZONE > shape.x + shape.width - cx
        || -dy + ZONE > cy - shape.y
        || dy + ZONE > shape.y + shape.height - cy
}

// Clipboard.

/// Protocol text (UTF-8, `\n`) to `CF_UNICODETEXT` (UTF-16, `\r\n`,
/// NUL-terminated).
#[must_use]
pub fn text_to_windows(text: &[u8]) -> Vec<u16> {
    let s = String::from_utf8_lossy(text);
    let mut out = Vec::with_capacity(s.len() + 1);
    let mut prev = '\0';
    for c in s.chars() {
        if c == '\n' && prev != '\r' {
            out.push(u16::from(b'\r'));
        }
        let mut buf = [0u16; 2];
        out.extend_from_slice(c.encode_utf16(&mut buf));
        prev = c;
    }
    out.push(0);
    out
}

/// `CF_UNICODETEXT` to protocol text: up to the first NUL, `\r\n` → `\n`.
#[must_use]
pub fn text_from_windows(units: &[u16]) -> Vec<u8> {
    let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
        .replace("\r\n", "\n")
        .into_bytes()
}

/// An HTML fragment as Windows' `HTML Format` (CF_HTML): a header with
/// byte offsets, then the fragment wrapped in a document.
#[must_use]
pub fn html_to_windows(fragment: &[u8]) -> Vec<u8> {
    const PREFIX: &str = "Version:0.9\r\nStartHTML:0000000105\r\nEndHTML:ZZZZZZZZZZ\r\n\
         StartFragment:XXXXXXXXXX\r\nEndFragment:YYYYYYYYYY\r\n\
         <!DOCTYPE><HTML><BODY><!--StartFragment-->";
    const SUFFIX: &str = "<!--EndFragment--></BODY></HTML>\r\n";
    let start = PREFIX.len();
    let end = start + fragment.len();
    let end_html = end + SUFFIX.len();
    let prefix = PREFIX
        .replace("XXXXXXXXXX", &format!("{start:010}"))
        .replace("YYYYYYYYYY", &format!("{end:010}"))
        .replace("ZZZZZZZZZZ", &format!("{end_html:010}"));
    let mut out = prefix.into_bytes();
    out.extend_from_slice(fragment);
    out.extend_from_slice(SUFFIX.as_bytes());
    out
}

fn cf_html_arg(data: &[u8], name: &str) -> Option<usize> {
    let pos = data
        .windows(name.len())
        .position(|w| w == name.as_bytes())?;
    let rest = &data[pos + name.len()..];
    let rest = rest.strip_prefix(b":")?;
    let digits: Vec<u8> = rest
        .iter()
        .copied()
        .skip_while(|b| *b == b' ')
        .take_while(u8::is_ascii_digit)
        .collect();
    std::str::from_utf8(&digits).ok()?.parse().ok()
}

/// The fragment of an `HTML Format` clipboard entry, if its header is
/// valid.
#[must_use]
pub fn html_from_windows(data: &[u8]) -> Option<Vec<u8>> {
    let start = cf_html_arg(data, "StartFragment")?;
    let end = cf_html_arg(data, "EndFragment")?;
    if start == 0 || start >= end || end > data.len() {
        return None;
    }
    Some(data[start..end].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::Keyboard;
    use std::collections::HashMap;

    /// A small layout: US, or German with AltGr+Q = @ and a dead ^.
    struct FakeLayout {
        german: bool,
        scan_vk: HashMap<u32, u32>,
        vk_scan: HashMap<u32, u32>,
    }

    const VK_A: u32 = 0x41;
    const VK_Q: u32 = 0x51;
    const VK_2: u32 = 0x32;
    const VK_OEM_5: u32 = 0xDC;
    const VK_NUMPAD4: u32 = 0x64;

    impl FakeLayout {
        fn new(german: bool) -> Self {
            let scan_vk: HashMap<u32, u32> = [
                (0x1E, VK_A),
                (0x10, VK_Q),
                (0x03, VK_2),
                (0x29, VK_OEM_5),
                (0x2A, VK_SHIFT),
                (0x36, VK_SHIFT),
                (0x1D, VK_CONTROL),
                (0x38, VK_MENU),
                (0x3A, VK_CAPITAL),
                (0x0F, VK_TAB),
                (0x1C, VK_RETURN),
                (0x39, VK_SPACE),
                (0x4B, VK_LEFT),
                (0x52, VK_INSERT),
                (0x45, VK_NUMLOCK),
            ]
            .into();
            let vk_scan: HashMap<u32, u32> = [
                (VK_A, 0x1E),
                (VK_Q, 0x10),
                (VK_2, 0x03),
                (VK_OEM_5, 0x29),
                (VK_LSHIFT, 0x2A),
                (VK_RSHIFT, 0x36),
                (VK_LCONTROL, 0x1D),
                (VK_RCONTROL, 0x1D),
                (VK_LMENU, 0x38),
                (VK_RMENU, 0x38),
                (VK_CAPITAL, 0x3A),
                (VK_TAB, 0x0F),
                (VK_RETURN, 0x1C),
                (VK_SPACE, 0x39),
                (VK_LEFT, 0x4B),
                (VK_NUMPAD4, 0x4B),
                (VK_INSERT, 0x52),
                (VK_NUMPAD0, 0x52),
                (VK_NUMLOCK, 0x45),
                (VK_PAUSE, 0x45),
                (VK_LWIN, 0x5B),
            ]
            .into();
            Self {
                german,
                scan_vk,
                vk_scan,
            }
        }
    }

    impl Layout for FakeLayout {
        fn scan_to_vk(&self, scan: u32) -> u32 {
            self.scan_vk.get(&scan).copied().unwrap_or(0)
        }
        fn vk_to_scan(&self, vk: u32) -> u32 {
            self.vk_scan.get(&vk).copied().unwrap_or(0)
        }
        fn typed(&self, vk: u32, _scan: u32, keys: &[u8; 256]) -> Typed {
            let shift = keys[VK_SHIFT as usize] & 0x80 != 0;
            let caps = keys[VK_CAPITAL as usize] & 1 != 0;
            let alt_gr =
                keys[VK_CONTROL as usize] & 0x80 != 0 && keys[VK_MENU as usize] & 0x80 != 0;
            let ch = |c: char| Typed::Char(u32::from(c));
            match (vk, alt_gr) {
                (VK_A, false) => ch(if shift ^ caps { 'A' } else { 'a' }),
                (VK_Q, false) => ch(if shift ^ caps { 'Q' } else { 'q' }),
                (VK_Q, true) if self.german && !shift => ch('@'),
                (VK_2, false) if self.german => ch(if shift { '"' } else { '2' }),
                (VK_2, false) => ch(if shift { '@' } else { '2' }),
                (VK_OEM_5, false) if self.german => {
                    if shift {
                        ch('°')
                    } else {
                        Typed::Dead(u32::from('^'))
                    }
                }
                (VK_OEM_5, false) => ch(if shift { '|' } else { '\\' }),
                (VK_SPACE, false) => ch(' '),
                _ => Typed::Nothing,
            }
        }
    }

    fn only(map: &WinKeymap, id: KeyId) -> Vec<(u32, KeyButton, u8, bool)> {
        map.index
            .entries(id)
            .iter()
            .map(|e| {
                let (vk, b) = decode(e.code);
                (vk, b, e.need, e.caps_sensitive)
            })
            .collect()
    }

    #[test]
    fn table_matches_cpp() {
        assert_eq!(key_id_for_vk(VK_PRIOR, false), k::KEY_KP_PAGE_UP);
        assert_eq!(key_id_for_vk(VK_PRIOR, true), k::KEY_PAGE_UP);
        assert_eq!(key_id_for_vk(VK_RETURN, true), k::KEY_KP_ENTER);
        assert_eq!(key_id_for_vk(VK_RMENU, false), k::KEY_ALT_GR);
        assert_eq!(key_id_for_vk(VK_F1, false), k::KEY_F1);
        assert_eq!(key_id_for_vk(VK_F24, false), k::KEY_F24);
        assert_eq!(key_id_for_vk(VK_F1, true), k::KEY_NONE);
        assert_eq!(key_id_for_vk(VK_F13, true), k::KEY_F13);
        assert_eq!(key_id_for_vk(VK_NUMPAD0 + 7, false), k::KEY_KP_7);
        assert_eq!(key_id_for_vk(VK_DIVIDE, false), k::KEY_NONE);
        assert_eq!(key_id_for_vk(VK_DIVIDE, true), k::KEY_KP_DIVIDE);
        assert_eq!(key_id_for_vk(0xAD, true), k::KEY_AUDIO_MUTE);
        assert_eq!(key_id_for_vk(VK_LAUNCH_APP2, true), k::KEY_APP_USER2);
        assert_eq!(key_id_for_vk(0xAD, false), k::KEY_NONE);
        assert_eq!(key_id_for_vk(VK_A, false), k::KEY_NONE);
    }

    #[test]
    fn dead_keys() {
        assert_eq!(dead_key(u32::from('^')), k::KEY_DEAD_CIRCUMFLEX);
        assert_eq!(dead_key(0xb4), k::KEY_DEAD_ACUTE);
        assert_eq!(dead_key(k::KEY_DEAD_GRAVE), k::KEY_DEAD_GRAVE);
        assert_eq!(dead_key(u32::from('x')), k::KEY_NONE);
    }

    #[test]
    fn typed_from_to_unicode() {
        assert_eq!(Typed::from_to_unicode(0, &[0, 0]), Typed::Nothing);
        assert_eq!(Typed::from_to_unicode(1, &[0x61, 0]), Typed::Char(0x61));
        assert_eq!(Typed::from_to_unicode(-1, &[0x5e, 0]), Typed::Dead(0x5e));
        assert_eq!(
            Typed::from_to_unicode(2, &[0x5e, 0x78]),
            Typed::Pair(0x5e, 0x78)
        );
        // U+1F600 as a surrogate pair is one character.
        assert_eq!(
            Typed::from_to_unicode(2, &[0xD83D, 0xDE00]),
            Typed::Char(0x1F600)
        );
    }

    #[test]
    fn us_keymap() {
        let map = build_keymap(&FakeLayout::new(false));
        assert_eq!(only(&map, u32::from('a')), [(VK_A, 0x1E, 0, true)]);
        assert_eq!(only(&map, u32::from('A')), [(VK_A, 0x1E, NEED_SHIFT, true)]);
        assert_eq!(
            only(&map, u32::from('@')),
            [(VK_2, 0x03, NEED_SHIFT, false)]
        );
        assert_eq!(only(&map, k::KEY_LEFT), [(VK_LEFT, 0x14B, 0, false)]);
        assert_eq!(only(&map, k::KEY_KP_LEFT), [(VK_LEFT, 0x4B, 0, false)]);
        assert_eq!(only(&map, k::KEY_KP_4), [(VK_NUMPAD4, 0x4B, 0, false)]);
        assert_eq!(only(&map, k::KEY_INSERT), [(VK_INSERT, 0x152, 0, false)]);
        assert_eq!(only(&map, k::KEY_SHIFT_L), [(VK_LSHIFT, 0x2A, 0, false)]);
        assert_eq!(only(&map, k::KEY_SHIFT_R), [(VK_RSHIFT, 0x36, 0, false)]);
        assert_eq!(
            only(&map, k::KEY_CONTROL_L),
            [(VK_LCONTROL, 0x1D, 0, false)]
        );
        assert_eq!(
            only(&map, k::KEY_CONTROL_R),
            [(VK_RCONTROL, 0x11D, 0, false)]
        );
        assert_eq!(only(&map, k::KEY_ALT_GR), [(VK_RMENU, 0x138, 0, false)]);
        assert_eq!(only(&map, k::KEY_PAUSE), [(VK_PAUSE, 0x45, 0, false)]);
        assert_eq!(only(&map, k::KEY_NUM_LOCK), [(VK_NUMLOCK, 0x145, 0, false)]);
        assert_eq!(only(&map, k::KEY_SUPER_L), [(VK_LWIN, 0x15B, 0, false)]);
        assert_eq!(only(&map, k::KEY_RETURN), [(VK_RETURN, 0x1C, 0, false)]);
        assert_eq!(only(&map, k::KEY_KP_ENTER), [(VK_RETURN, 0x11C, 0, false)]);
        assert_eq!(
            only(&map, k::KEY_LEFT_TAB),
            [(VK_TAB, 0x0F, NEED_SHIFT, false)]
        );
        assert_eq!(only(&map, k::KEY_PRINT), [(VK_SNAPSHOT, 0x54, 0, false)]);
        // Space types the same with Shift: both ways are listed.
        assert_eq!(only(&map, 0x20).len(), 2);
        assert_eq!(map.button_for_vk(VK_RCONTROL), 0x11D);
        assert_eq!(map.button_for_vk(VK_NUMPAD4), 0x4B);
    }

    #[test]
    fn german_keymap_alt_gr_and_dead_keys() {
        let map = build_keymap(&FakeLayout::new(true));
        assert_eq!(
            only(&map, u32::from('@')),
            [(VK_Q, 0x10, NEED_ALT_GR, true)]
        );
        assert_eq!(
            only(&map, k::KEY_DEAD_CIRCUMFLEX),
            [(VK_OEM_5, 0x29, 0, false)]
        );
        assert_eq!(
            only(&map, u32::from('°')),
            [(VK_OEM_5, 0x29, NEED_SHIFT, false)]
        );
    }

    #[test]
    fn keymap_drives_the_shared_keyboard() {
        let map = build_keymap(&FakeLayout::new(true));
        let mut kb = Keyboard::new(map.index.clone());
        let mut out = Vec::new();
        assert!(kb.key_down(&mut |c, d| out.push((decode(c), d)), u32::from('@'), 16));
        kb.key_up(&mut |c, d| out.push((decode(c), d)), u32::from('@'), 16);
        // AltGr (right Alt) around Q.
        assert_eq!(
            out,
            [
                ((VK_RMENU, 0x138), true),
                ((VK_Q, 0x10), true),
                ((VK_RMENU, 0x138), false),
                ((VK_Q, 0x10), false),
            ]
        );
    }

    #[test]
    fn hook_key_state_and_masks() {
        let mut keys = HookKeys::default();
        keys.set(VK_LSHIFT, true);
        keys.set(VK_RMENU, true);
        let toggles = Toggles {
            caps: true,
            ..Toggles::default()
        };
        assert_eq!(keys.mask(toggles), MOD_SHIFT | MOD_ALT | MOD_CAPS_LOCK);
        let t = keys.for_translation(toggles);
        assert_eq!(t[VK_SHIFT as usize], 0x80);
        assert_eq!(t[VK_CONTROL as usize], 0, "Alt alone is not AltGr");
        assert_eq!(t[VK_CAPITAL as usize], 1);
        keys.set(VK_LCONTROL, true);
        let t = keys.for_translation(toggles);
        for vk in [
            VK_CONTROL,
            VK_LCONTROL,
            VK_RCONTROL,
            VK_MENU,
            VK_LMENU,
            VK_RMENU,
        ] {
            assert_eq!(t[vk as usize], 0x80);
        }
        let t = HookKeys::without_control_alt(t);
        assert_eq!(t[VK_RMENU as usize], 0);
        keys.set(VK_LSHIFT, false);
        assert!(!keys.is_down(VK_SHIFT));
    }

    #[test]
    fn event_ids_and_masks() {
        assert_eq!(
            key_id_from_event(VK_LEFT, 0x14B, Typed::Nothing),
            k::KEY_LEFT
        );
        assert_eq!(key_id_from_event(VK_A, 0x1E, Typed::Char(0x61)), 0x61);
        assert_eq!(key_id_from_event(VK_A, 0x1E, Typed::Pair(0x5e, 0x61)), 0x61);
        assert_eq!(
            key_id_from_event(VK_OEM_5, 0x29, Typed::Dead(0x5e)),
            k::KEY_NONE
        );
        let ca = MOD_CONTROL | MOD_ALT;
        assert_eq!(event_mask(ca | MOD_SHIFT, 0x40, false), MOD_SHIFT);
        assert_eq!(event_mask(ca, 0x63, true), ca);
        assert_eq!(event_mask(MOD_SHIFT, k::KEY_HANGUL, true), 0);
        assert_eq!(ctrl_alt_del(VK_DELETE, ca), CtrlAltDel::Discard);
        assert_eq!(ctrl_alt_del(VK_PAUSE, ca), CtrlAltDel::Emulate);
        assert_eq!(ctrl_alt_del(VK_PAUSE, MOD_CONTROL), CtrlAltDel::No);
    }

    #[test]
    fn mouse_buttons_and_wheel() {
        assert_eq!(
            button_input(BUTTON_LEFT, true, false),
            Some((MOUSEEVENTF_LEFTDOWN, 0))
        );
        assert_eq!(
            button_input(BUTTON_LEFT, true, true),
            Some((MOUSEEVENTF_RIGHTDOWN, 0))
        );
        assert_eq!(
            button_input(BUTTON_EXTRA1, false, false),
            Some((MOUSEEVENTF_XUP, XBUTTON2))
        );
        assert_eq!(button_input(9, true, false), None);
        assert_eq!(
            button_from_hook(WM_RBUTTONUP, 0),
            Some((BUTTON_RIGHT, false))
        );
        assert_eq!(
            button_from_hook(WM_XBUTTONDOWN, XBUTTON1),
            Some((BUTTON_EXTRA0, true))
        );
        assert_eq!(button_from_hook(WM_MOUSEMOVE, 0), None);
        // Wheel up and right on Windows: protocol up and (negative) right.
        assert_eq!(wheel_from_hook(WM_MOUSEWHEEL, 120), Some((0, 120)));
        assert_eq!(wheel_from_hook(WM_MOUSEHWHEEL, 120), Some((-120, 0)));
        assert_eq!(
            wheel_input(-120, 240),
            [(MOUSEEVENTF_WHEEL, 240), (MOUSEEVENTF_HWHEEL, 120)]
        );
    }

    #[test]
    fn absolute_coordinates_span_the_virtual_desktop() {
        // A monitor left of the primary one: the desktop starts at -1920.
        let desk = Rect {
            x: -1920,
            y: 0,
            width: 3840,
            height: 1080,
        };
        assert_eq!(absolute_input(-1920, 0, desk), (0, 0));
        assert_eq!(absolute_input(1919, 1079, desk), (65535, 65535));
        let (x, _) = absolute_input(0, 0, desk);
        assert!((32760..=32790).contains(&x), "{x}");
        // Off-desktop values are clamped instead of wrapping.
        assert_eq!(absolute_input(-5000, -5, desk), (0, 0));
    }

    #[test]
    fn bogus_motion() {
        let shape = Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let c = shape.center();
        assert!(!is_bogus_motion(5, -3, c, shape));
        assert!(is_bogus_motion(955, 0, c, shape));
        assert!(is_bogus_motion(0, -535, c, shape));
    }

    #[test]
    fn clipboard_text() {
        let w = text_to_windows("a\nb\r\nñ".as_bytes());
        assert_eq!(String::from_utf16_lossy(&w), "a\r\nb\r\nñ\0");
        assert_eq!(text_from_windows(&w), "a\nb\nñ".as_bytes());
        let garbage_after_nul: Vec<u16> = "x\0yz".encode_utf16().collect();
        assert_eq!(text_from_windows(&garbage_after_nul), b"x");
    }

    #[test]
    fn clipboard_html_round_trip() {
        let frag = "<b>hé</b>".as_bytes();
        let cf = html_to_windows(frag);
        let text = String::from_utf8(cf.clone()).unwrap();
        assert!(text.starts_with("Version:0.9\r\nStartHTML:0000000105\r\n"));
        let start = text.find("<b>").unwrap();
        assert!(text.contains(&format!("StartFragment:{start:010}")));
        assert_eq!(html_from_windows(&cf).as_deref(), Some(frag));
        // Header written by another app, with a trailing NUL.
        let other = b"Version:1.0\r\nStartFragment:50\r\nEndFragment:55\r\n\0\0\0hello\0";
        assert_eq!(html_from_windows(other).as_deref(), Some(&b"hello"[..]));
        assert_eq!(
            html_from_windows(b"Version:1.0\r\nStartFragment:9\r\n"),
            None
        );
        assert_eq!(
            html_from_windows(b"StartFragment:5\r\nEndFragment:999\r\n"),
            None
        );
    }
}
