//! Physical keys across systems: the key the server's user pressed, as a
//! key of this computer's keyboard.
//!
//! Every key event carries, besides the character the server worked out
//! with its own layout, the server's code for the physical key (the
//! protocol's `KeyButton`). Its meaning depends on the server's system:
//!
//! - Linux and the BSDs: the X keycode, evdev code + 8, both with X11 and
//!   with Wayland (libei);
//! - Windows: the set 1 scan code, with [`EXTENDED`] for the `E0` keys;
//! - macOS: the virtual key code + 1.
//!
//! A client that knows the server's system (DeskRust servers say it) can
//! press the same physical key and let its own layout decide what it
//! types, as if the keyboard were plugged into it. Compiled on every
//! platform so it is tested everywhere.

use crate::win_keys::EXTENDED;
use deskrust_protocol::about::System;
use deskrust_protocol::keys::KeyButton;

/// Where a `KeyButton` comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOrigin {
    /// X keycodes (evdev + 8).
    Linux,
    /// Set 1 scan codes.
    Windows,
    /// macOS virtual key codes + 1.
    Mac,
}

impl KeyOrigin {
    /// The numbering a server on `system` uses; `None` when unknown.
    #[must_use]
    pub fn of(system: System) -> Option<Self> {
        match system {
            System::Linux | System::Bsd => Some(Self::Linux),
            System::Windows => Some(Self::Windows),
            System::MacOs => Some(Self::Mac),
            System::Unknown => None,
        }
    }
}

/// The macOS virtual key code (`kVK_*`) of a server's physical key.
#[must_use]
pub fn mac_keycode(origin: KeyOrigin, button: KeyButton) -> Option<u16> {
    match origin {
        KeyOrigin::Mac => button.checked_sub(1).filter(|&c| c <= 0x7f),
        KeyOrigin::Linux => mac_from_evdev(button.checked_sub(8)?),
        KeyOrigin::Windows => mac_from_evdev(evdev_from_scan(button)?),
    }
}

/// The evdev code (Linux `KEY_*`) of a server's physical key.
#[must_use]
pub fn evdev_code(origin: KeyOrigin, button: KeyButton) -> Option<u16> {
    match origin {
        KeyOrigin::Linux => button.checked_sub(8).filter(|&e| e > 0 && e < 256),
        KeyOrigin::Windows => evdev_from_scan(button),
        KeyOrigin::Mac => evdev_from_mac(button.checked_sub(1)?),
    }
}

/// The set 1 scan code (with [`EXTENDED`] for `E0` keys) of a server's
/// physical key, as a Windows client presses it.
#[must_use]
pub fn windows_scan(origin: KeyOrigin, button: KeyButton) -> Option<u16> {
    match origin {
        KeyOrigin::Windows => Some(button).filter(|&b| b & 0xff != 0),
        _ => scan_from_evdev(evdev_code(origin, button)?),
    }
}

/// macOS virtual key code to evdev code: the table read backwards.
fn evdev_from_mac(code: u16) -> Option<u16> {
    (1..256).find(|&e| mac_from_evdev(e) == Some(code))
}

/// Evdev code to set 1 scan code: the table read backwards.
fn scan_from_evdev(evdev: u16) -> Option<u16> {
    (1..0x80)
        .flat_map(|c| [c, c | EXTENDED])
        .find(|&b| evdev_from_scan(b) == Some(evdev))
}

/// Set 1 scan code to evdev code. The plain codes up to 0x58 are the same
/// numbers; the `E0` ones are listed.
fn evdev_from_scan(button: KeyButton) -> Option<u16> {
    let code = button & 0xff;
    if button & EXTENDED == 0 {
        return (1..=0x58).contains(&code).then_some(code);
    }
    Some(match code {
        0x1C => 96,  // keypad Enter
        0x1D => 97,  // right Ctrl
        0x20 => 113, // mute
        0x2E => 114, // volume down
        0x30 => 115, // volume up
        0x35 => 98,  // keypad /
        0x37 => 99,  // Print Screen
        0x38 => 100, // right Alt (AltGr)
        0x47 => 102, // Home
        0x48 => 103, // Up
        0x49 => 104, // Page Up
        0x4B => 105, // Left
        0x4D => 106, // Right
        0x4F => 107, // End
        0x50 => 108, // Down
        0x51 => 109, // Page Down
        0x52 => 110, // Insert
        0x53 => 111, // Delete
        0x5B => 125, // left Windows
        0x5C => 126, // right Windows
        0x5D => 127, // Menu
        _ => return None,
    })
}

/// evdev code (`linux/input-event-codes.h`) to macOS virtual key code.
/// A PC keyboard on a Mac: Windows key is Command, Alt is Option, Insert
/// is Help, Print Screen / Scroll Lock / Pause are F13 / F14 / F15.
fn mac_from_evdev(evdev: u16) -> Option<u16> {
    Some(match evdev {
        1 => 0x35, // Escape
        2 => 0x12, // 1
        3 => 0x13,
        4 => 0x14,
        5 => 0x15,
        6 => 0x17,       // 5
        7 => 0x16,       // 6
        8 => 0x1A,       // 7
        9 => 0x1C,       // 8
        10 => 0x19,      // 9
        11 => 0x1D,      // 0
        12 => 0x1B,      // -
        13 => 0x18,      // =
        14 => 0x33,      // Backspace
        15 => 0x30,      // Tab
        16 => 0x0C,      // Q
        17 => 0x0D,      // W
        18 => 0x0E,      // E
        19 => 0x0F,      // R
        20 => 0x11,      // T
        21 => 0x10,      // Y
        22 => 0x20,      // U
        23 => 0x22,      // I
        24 => 0x1F,      // O
        25 => 0x23,      // P
        26 => 0x21,      // [
        27 => 0x1E,      // ]
        28 => 0x24,      // Enter
        29 => 0x3B,      // left Ctrl
        30 => 0x00,      // A
        31 => 0x01,      // S
        32 => 0x02,      // D
        33 => 0x03,      // F
        34 => 0x05,      // G
        35 => 0x04,      // H
        36 => 0x26,      // J
        37 => 0x28,      // K
        38 => 0x25,      // L
        39 => 0x29,      // ;
        40 => 0x27,      // '
        41 => 0x32,      // `
        42 => 0x38,      // left Shift
        43 => 0x2A,      // backslash
        44 => 0x06,      // Z
        45 => 0x07,      // X
        46 => 0x08,      // C
        47 => 0x09,      // V
        48 => 0x0B,      // B
        49 => 0x2D,      // N
        50 => 0x2E,      // M
        51 => 0x2B,      // ,
        52 => 0x2F,      // .
        53 => 0x2C,      // /
        54 => 0x3C,      // right Shift
        55 => 0x43,      // keypad *
        56 => 0x3A,      // left Alt: Option
        57 => 0x31,      // Space
        58 => 0x39,      // Caps Lock
        59 => 0x7A,      // F1
        60 => 0x78,      // F2
        61 => 0x63,      // F3
        62 => 0x76,      // F4
        63 => 0x60,      // F5
        64 => 0x61,      // F6
        65 => 0x62,      // F7
        66 => 0x64,      // F8
        67 => 0x65,      // F9
        68 => 0x6D,      // F10
        69 => 0x47,      // Num Lock: keypad Clear
        70 => 0x6B,      // Scroll Lock: F14
        71 => 0x59,      // keypad 7
        72 => 0x5B,      // keypad 8
        73 => 0x5C,      // keypad 9
        74 => 0x4E,      // keypad -
        75 => 0x56,      // keypad 4
        76 => 0x57,      // keypad 5
        77 => 0x58,      // keypad 6
        78 => 0x45,      // keypad +
        79 => 0x53,      // keypad 1
        80 => 0x54,      // keypad 2
        81 => 0x55,      // keypad 3
        82 => 0x52,      // keypad 0
        83 => 0x41,      // keypad .
        86 => 0x0A,      // the ISO key next to left Shift (< > on Spanish)
        87 => 0x67,      // F11
        88 => 0x6F,      // F12
        89 => 0x5E,      // JIS _ (Ro)
        90..=92 => 0x68, // Japanese Kana keys
        94 => 0x66,      // Muhenkan: Eisu
        95 => 0x5F,      // keypad , (JIS)
        96 => 0x4C,      // keypad Enter
        97 => 0x3E,      // right Ctrl
        98 => 0x4B,      // keypad /
        99 => 0x69,      // Print Screen: F13
        100 => 0x3D,     // right Alt (AltGr): right Option
        102 => 0x73,     // Home
        103 => 0x7E,     // Up
        104 => 0x74,     // Page Up
        105 => 0x7B,     // Left
        106 => 0x7C,     // Right
        107 => 0x77,     // End
        108 => 0x7D,     // Down
        109 => 0x79,     // Page Down
        110 => 0x72,     // Insert: Help
        111 => 0x75,     // Delete (forward)
        113 => 0x4A,     // mute
        114 => 0x49,     // volume down
        115 => 0x48,     // volume up
        117 => 0x51,     // keypad =
        119 => 0x71,     // Pause: F15
        121 => 0x5F,     // keypad ,
        122 => 0x68,     // Hangeul: Kana
        123 => 0x66,     // Hanja: Eisu
        124 => 0x5D,     // JIS Yen
        125 => 0x37,     // left Windows / Super: Command
        126 => 0x36,     // right Windows / Super: right Command
        127 => 0x6E,     // Menu: contextual menu
        183 => 0x69,     // F13
        184 => 0x6B,     // F14
        185 => 0x71,     // F15
        186 => 0x6A,     // F16
        187 => 0x40,     // F17
        188 => 0x4F,     // F18
        189 => 0x50,     // F19
        190 => 0x5A,     // F20
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// X keycode of an evdev code.
    fn x(evdev: u16) -> KeyButton {
        evdev + 8
    }

    #[test]
    fn every_origin_gives_evdev_and_windows_codes() {
        let (l, w, m) = (KeyOrigin::Linux, KeyOrigin::Windows, KeyOrigin::Mac);
        // Q: evdev 16, scan 0x10, Mac 0x0C.
        assert_eq!(evdev_code(l, x(16)), Some(16));
        assert_eq!(evdev_code(w, 0x10), Some(16));
        assert_eq!(evdev_code(m, 0x0C + 1), Some(16));
        assert_eq!(windows_scan(l, x(16)), Some(0x10));
        assert_eq!(windows_scan(m, 0x0C + 1), Some(0x10));
        assert_eq!(windows_scan(w, 0x10), Some(0x10));
        // Right Alt (AltGr): evdev 100, scan E0 38.
        assert_eq!(windows_scan(l, x(100)), Some(0x38 | EXTENDED));
        // The ISO key next to left Shift: evdev 86, scan 0x56.
        assert_eq!(windows_scan(l, x(86)), Some(0x56));
        assert_eq!(evdev_code(l, 3), None);
        assert_eq!(windows_scan(w, 0), None);
    }

    #[test]
    fn linux_keys_become_the_same_mac_keys() {
        let l = KeyOrigin::Linux;
        assert_eq!(mac_keycode(l, x(30)), Some(0x00)); // A
        assert_eq!(mac_keycode(l, x(46)), Some(0x08)); // C
        assert_eq!(mac_keycode(l, x(39)), Some(0x29)); // the key right of L (ñ on Spanish)
        assert_eq!(mac_keycode(l, x(86)), Some(0x0A)); // < > on ISO keyboards
        assert_eq!(mac_keycode(l, x(100)), Some(0x3D)); // AltGr: right Option
        assert_eq!(mac_keycode(l, x(125)), Some(0x37)); // Super: Command
        assert_eq!(mac_keycode(l, x(29)), Some(0x3B)); // Ctrl: Control
        assert_eq!(mac_keycode(l, x(103)), Some(0x7E)); // Up
        assert_eq!(mac_keycode(l, 0), None);
        assert_eq!(mac_keycode(l, x(240)), None);
    }

    #[test]
    fn windows_scan_codes_match_linux() {
        let w = KeyOrigin::Windows;
        let l = KeyOrigin::Linux;
        // Plain scan codes are evdev numbers.
        for evdev in [1, 16, 30, 39, 44, 56, 57, 86, 87, 88] {
            assert_eq!(mac_keycode(w, evdev), mac_keycode(l, x(evdev)), "{evdev}");
        }
        assert_eq!(mac_keycode(w, EXTENDED | 0x38), Some(0x3D)); // AltGr
        assert_eq!(mac_keycode(w, EXTENDED | 0x5B), Some(0x37)); // Windows key
        assert_eq!(mac_keycode(w, EXTENDED | 0x48), Some(0x7E)); // Up
        assert_eq!(mac_keycode(w, 0x48), Some(0x5B)); // keypad 8, not Up
        assert_eq!(mac_keycode(w, EXTENDED | 0x1C), Some(0x4C)); // keypad Enter
        assert_eq!(mac_keycode(w, 0x1C), Some(0x24)); // Enter
    }

    #[test]
    fn mac_keys_pass_through() {
        assert_eq!(mac_keycode(KeyOrigin::Mac, 0x08 + 1), Some(0x08));
        assert_eq!(mac_keycode(KeyOrigin::Mac, 0), None);
    }

    #[test]
    fn every_mac_letter_and_digit_has_a_linux_key() {
        let l = KeyOrigin::Linux;
        let mut seen: Vec<u16> = (1..=88).filter_map(|e| mac_keycode(l, x(e))).collect();
        seen.sort_unstable();
        // kVK_ANSI_A .. kVK_ANSI_Period, minus the unused 0x34.
        for code in (0x00..=0x2F).filter(|&c| c != 0x0A) {
            assert!(seen.binary_search(&code).is_ok(), "{code:#x}");
        }
        // No two keys of the main block land on the same Mac key.
        let mut main: Vec<u16> = (1..=58).filter_map(|e| mac_keycode(l, x(e))).collect();
        let n = main.len();
        main.sort_unstable();
        main.dedup();
        assert_eq!(main.len(), n);
    }

    #[test]
    fn the_server_system_picks_the_numbering() {
        assert_eq!(KeyOrigin::of(System::Linux), Some(KeyOrigin::Linux));
        assert_eq!(KeyOrigin::of(System::Bsd), Some(KeyOrigin::Linux));
        assert_eq!(KeyOrigin::of(System::Windows), Some(KeyOrigin::Windows));
        assert_eq!(KeyOrigin::of(System::MacOs), Some(KeyOrigin::Mac));
        assert_eq!(KeyOrigin::of(System::Unknown), None);
    }
}
