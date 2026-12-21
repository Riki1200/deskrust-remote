//! macOS key codes and modifier flags, and their protocol equivalents.
//!
//! Compiled on every platform so it is tested everywhere; only the
//! `macos` backend uses it.
//!
//! macOS virtual key codes name physical keys (`kVK_*` in
//! `HIToolbox/Events.h`). Characters are sent and read as Unicode text, so
//! the tables only need the keys that do not type a character, plus the US
//! letters and digits for shortcuts (Command+C must reach the app as the
//! key that types "c").

use deskrust_protocol::keys::{
    self as k, KeyId, MOD_ALT, MOD_ALT_GR, MOD_CAPS_LOCK, MOD_CONTROL, MOD_META, MOD_SHIFT,
    MOD_SUPER, ModifierMask,
};

/// `kVK_*` codes used by name.
pub mod vk {
    pub const RETURN: u16 = 0x24;
    pub const TAB: u16 = 0x30;
    pub const SPACE: u16 = 0x31;
    pub const DELETE: u16 = 0x33;
    pub const ESCAPE: u16 = 0x35;
    pub const RIGHT_COMMAND: u16 = 0x36;
    pub const COMMAND: u16 = 0x37;
    pub const SHIFT: u16 = 0x38;
    pub const CAPS_LOCK: u16 = 0x39;
    pub const OPTION: u16 = 0x3A;
    pub const CONTROL: u16 = 0x3B;
    pub const RIGHT_SHIFT: u16 = 0x3C;
    pub const RIGHT_OPTION: u16 = 0x3D;
    pub const RIGHT_CONTROL: u16 = 0x3E;
    pub const FUNCTION: u16 = 0x3F;
}

/// Keys that do not type a character.
const SPECIAL: &[(u16, KeyId)] = &[
    (vk::RETURN, k::KEY_RETURN),
    (vk::TAB, k::KEY_TAB),
    (vk::DELETE, k::KEY_BACK_SPACE),
    (vk::ESCAPE, k::KEY_ESCAPE),
    (vk::COMMAND, k::KEY_SUPER_L),
    (vk::RIGHT_COMMAND, k::KEY_SUPER_R),
    (vk::SHIFT, k::KEY_SHIFT_L),
    (vk::RIGHT_SHIFT, k::KEY_SHIFT_R),
    (vk::CAPS_LOCK, k::KEY_CAPS_LOCK),
    (vk::OPTION, k::KEY_ALT_L),
    (vk::RIGHT_OPTION, k::KEY_ALT_R),
    (vk::CONTROL, k::KEY_CONTROL_L),
    (vk::RIGHT_CONTROL, k::KEY_CONTROL_R),
    (0x48, k::KEY_AUDIO_UP),
    (0x49, k::KEY_AUDIO_DOWN),
    (0x4A, k::KEY_AUDIO_MUTE),
    (0x7A, k::KEY_F1),
    (0x78, k::KEY_F2),
    (0x63, k::KEY_F3),
    (0x76, k::KEY_F4),
    (0x60, k::KEY_F5),
    (0x61, k::KEY_F6),
    (0x62, k::KEY_F7),
    (0x64, k::KEY_F8),
    (0x65, k::KEY_F9),
    (0x6D, k::KEY_F10),
    (0x67, k::KEY_F11),
    (0x6F, k::KEY_F12),
    (0x69, k::KEY_F13),
    (0x6B, k::KEY_F14),
    (0x71, k::KEY_F15),
    (0x6A, k::KEY_F16),
    (0x40, k::KEY_F17),
    (0x4F, k::KEY_F18),
    (0x50, k::KEY_F19),
    (0x5A, k::KEY_F20),
    (0x72, k::KEY_INSERT), // "Help" sits where Insert is on PC keyboards
    (0x73, k::KEY_HOME),
    (0x74, k::KEY_PAGE_UP),
    (0x75, k::KEY_DELETE),
    (0x77, k::KEY_END),
    (0x79, k::KEY_PAGE_DOWN),
    (0x7B, k::KEY_LEFT),
    (0x7C, k::KEY_RIGHT),
    (0x7D, k::KEY_DOWN),
    (0x7E, k::KEY_UP),
    (0x47, k::KEY_NUM_LOCK), // keypad Clear
    (0x4C, k::KEY_KP_ENTER),
    (0x41, k::KEY_KP_DECIMAL),
    (0x43, k::KEY_KP_MULTIPLY),
    (0x45, k::KEY_KP_ADD),
    (0x4B, k::KEY_KP_DIVIDE),
    (0x4E, k::KEY_KP_SUBTRACT),
    (0x51, k::KEY_KP_EQUAL),
    (0x52, k::KEY_KP_0),
    (0x53, k::KEY_KP_1),
    (0x54, k::KEY_KP_2),
    (0x55, k::KEY_KP_3),
    (0x56, k::KEY_KP_4),
    (0x57, k::KEY_KP_5),
    (0x58, k::KEY_KP_6),
    (0x59, k::KEY_KP_7),
    (0x5B, k::KEY_KP_8),
    (0x5C, k::KEY_KP_9),
];

/// Extra names a server may use for the same physical key.
const ALIASES: &[(KeyId, u16)] = &[
    (k::KEY_META_L, vk::COMMAND),
    (k::KEY_META_R, vk::RIGHT_COMMAND),
    (k::KEY_ALT_GR, vk::RIGHT_OPTION),
    (k::KEY_KP_HOME, 0x59),
    (k::KEY_KP_UP, 0x5B),
    (k::KEY_KP_PAGE_UP, 0x5C),
    (k::KEY_KP_LEFT, 0x56),
    (k::KEY_KP_BEGIN, 0x57),
    (k::KEY_KP_RIGHT, 0x58),
    (k::KEY_KP_END, 0x53),
    (k::KEY_KP_DOWN, 0x54),
    (k::KEY_KP_PAGE_DOWN, 0x55),
    (k::KEY_KP_INSERT, 0x52),
    (k::KEY_KP_DELETE, 0x41),
    (k::KEY_HELP, 0x72),
];

/// The US (ANSI) layout: key code, unshifted and shifted character.
const US: &[(u16, char, char)] = &[
    (0x00, 'a', 'A'),
    (0x01, 's', 'S'),
    (0x02, 'd', 'D'),
    (0x03, 'f', 'F'),
    (0x04, 'h', 'H'),
    (0x05, 'g', 'G'),
    (0x06, 'z', 'Z'),
    (0x07, 'x', 'X'),
    (0x08, 'c', 'C'),
    (0x09, 'v', 'V'),
    (0x0B, 'b', 'B'),
    (0x0C, 'q', 'Q'),
    (0x0D, 'w', 'W'),
    (0x0E, 'e', 'E'),
    (0x0F, 'r', 'R'),
    (0x10, 'y', 'Y'),
    (0x11, 't', 'T'),
    (0x12, '1', '!'),
    (0x13, '2', '@'),
    (0x14, '3', '#'),
    (0x15, '4', '$'),
    (0x16, '6', '^'),
    (0x17, '5', '%'),
    (0x18, '=', '+'),
    (0x19, '9', '('),
    (0x1A, '7', '&'),
    (0x1B, '-', '_'),
    (0x1C, '8', '*'),
    (0x1D, '0', ')'),
    (0x1E, ']', '}'),
    (0x1F, 'o', 'O'),
    (0x20, 'u', 'U'),
    (0x21, '[', '{'),
    (0x22, 'i', 'I'),
    (0x23, 'p', 'P'),
    (0x25, 'l', 'L'),
    (0x26, 'j', 'J'),
    (0x27, '\'', '"'),
    (0x28, 'k', 'K'),
    (0x29, ';', ':'),
    (0x2A, '\\', '|'),
    (0x2B, ',', '<'),
    (0x2C, '/', '?'),
    (0x2D, 'n', 'N'),
    (0x2E, 'm', 'M'),
    (0x2F, '.', '>'),
    (0x32, '`', '~'),
    (vk::SPACE, ' ', ' '),
];

/// The key a code names, for keys that do not type a character.
#[must_use]
pub fn key_id_for_keycode(code: u16) -> Option<KeyId> {
    SPECIAL.iter().find(|(c, _)| *c == code).map(|&(_, id)| id)
}

/// Flags for a key pressed by its physical position: as
/// [`flags_from_mask`], Caps Lock included, and AltGr held is the right
/// Option key held (a PC keyboard on a Mac), so the Mac's layout types its
/// Option character.
#[must_use]
pub fn physical_flags(m: ModifierMask) -> u64 {
    let alt_gr = if m & MOD_ALT_GR != 0 {
        flags::OPTION
    } else {
        0
    };
    flags_from_mask(m) | alt_gr
}

/// Shift, Control, Alt, AltGr, Meta or Super, left or right.
#[must_use]
pub fn is_modifier_key(id: KeyId) -> bool {
    matches!(
        id,
        k::KEY_SHIFT_L
            | k::KEY_SHIFT_R
            | k::KEY_CONTROL_L
            | k::KEY_CONTROL_R
            | k::KEY_ALT_L
            | k::KEY_ALT_R
            | k::KEY_ALT_GR
            | k::KEY_META_L
            | k::KEY_META_R
            | k::KEY_SUPER_L
            | k::KEY_SUPER_R
    )
}

/// The code for a non-character key the server sent.
#[must_use]
pub fn keycode_for_key_id(id: KeyId) -> Option<u16> {
    SPECIAL
        .iter()
        .find(|(_, k)| *k == id)
        .map(|&(c, _)| c)
        .or_else(|| ALIASES.iter().find(|(k, _)| *k == id).map(|&(_, c)| c))
}

/// The character a key types on a US keyboard without modifiers.
#[must_use]
pub fn us_char_for_keycode(code: u16) -> Option<char> {
    US.iter().find(|(c, _, _)| *c == code).map(|&(_, ch, _)| ch)
}

/// The key that types `ch` on a US keyboard, ignoring case (shortcuts).
#[must_use]
pub fn us_keycode_for_char(ch: char) -> Option<u16> {
    US.iter()
        .find(|(_, a, b)| *a == ch || *b == ch || a.eq_ignore_ascii_case(&ch))
        .map(|&(c, _, _)| c)
}

/// `CGEventFlags` bits.
pub mod flags {
    pub const CAPS_LOCK: u64 = 0x0001_0000;
    pub const SHIFT: u64 = 0x0002_0000;
    pub const CONTROL: u64 = 0x0004_0000;
    pub const OPTION: u64 = 0x0008_0000;
    pub const COMMAND: u64 = 0x0010_0000;
    pub const NUMERIC_PAD: u64 = 0x0020_0000;
    pub const FUNCTION: u64 = 0x0080_0000;
}

/// Protocol modifiers for `CGEventFlags`: Command is Super, Option is Alt,
/// as in Deskflow's macOS key state.
#[must_use]
pub fn mask_from_flags(f: u64) -> ModifierMask {
    let mut m = 0;
    for (bit, modifier) in [
        (flags::SHIFT, MOD_SHIFT),
        (flags::CONTROL, MOD_CONTROL),
        (flags::OPTION, MOD_ALT),
        (flags::COMMAND, MOD_SUPER),
        (flags::CAPS_LOCK, MOD_CAPS_LOCK),
    ] {
        if f & bit != 0 {
            m |= modifier;
        }
    }
    m
}

/// `CGEventFlags` for protocol modifiers. Meta also becomes Command: macOS
/// has no separate key for it.
#[must_use]
pub fn flags_from_mask(m: ModifierMask) -> u64 {
    let mut f = 0;
    for (modifier, bit) in [
        (MOD_SHIFT, flags::SHIFT),
        (MOD_CONTROL, flags::CONTROL),
        (MOD_ALT, flags::OPTION),
        (MOD_SUPER, flags::COMMAND),
        (MOD_META, flags::COMMAND),
        (MOD_CAPS_LOCK, flags::CAPS_LOCK),
    ] {
        if m & modifier != 0 {
            f |= bit;
        }
    }
    f
}

/// The flag a modifier key sets, for `kCGEventFlagsChanged` events, which
/// say which key changed but not whether it went down or up.
#[must_use]
pub fn flag_of_modifier_key(code: u16) -> Option<u64> {
    Some(match code {
        vk::SHIFT | vk::RIGHT_SHIFT => flags::SHIFT,
        vk::CONTROL | vk::RIGHT_CONTROL => flags::CONTROL,
        vk::OPTION | vk::RIGHT_OPTION => flags::OPTION,
        vk::COMMAND | vk::RIGHT_COMMAND => flags::COMMAND,
        vk::CAPS_LOCK => flags::CAPS_LOCK,
        vk::FUNCTION => flags::FUNCTION,
        _ => return None,
    })
}

/// The flags a real Mac keyboard puts on a key's own events besides the
/// modifiers: arrows carry "numeric pad" and "function", the F keys and
/// Home, End, Page Up/Down, Forward Delete and Help carry "function", the
/// keypad carries "numeric pad". Without them macOS ignores some shortcuts
/// (Control+arrows switch desktops only with them).
#[must_use]
pub fn key_flags(code: u16) -> u64 {
    match code {
        0x7B..=0x7E => flags::NUMERIC_PAD | flags::FUNCTION,
        // F1-F20.
        0x7A | 0x78 | 0x63 | 0x76 | 0x60 | 0x61 | 0x62 | 0x64 | 0x65 | 0x6D | 0x67 | 0x6F
        | 0x69 | 0x6B | 0x71 | 0x6A | 0x40 | 0x4F | 0x50 | 0x5A => flags::FUNCTION,
        // Help, Home, Page Up, Forward Delete, End, Page Down.
        0x72..=0x75 | 0x77 | 0x79 => flags::FUNCTION,
        // The keypad.
        0x41 | 0x43 | 0x45 | 0x47 | 0x4B | 0x4C | 0x4E | 0x51..=0x5C => flags::NUMERIC_PAD,
        _ => 0,
    }
}

/// The modifier ids (`modifier_id::*`) a key of a HID usage stands for:
/// Control, Shift, Option (Alt) and Command (Super), left or right.
fn modifier_of_usage(value: u64) -> Option<i32> {
    use deskrust_protocol::keys::modifier_id as m;
    if value == 0 {
        return Some(m::NONE); // "No Action"
    }
    if value >> 32 != 7 {
        return None; // not the keyboard page (fn is Apple's own page)
    }
    Some(match value & 0xffff {
        0xE0 | 0xE4 => m::CONTROL,
        0xE1 | 0xE5 => m::SHIFT,
        0xE2 | 0xE6 => m::ALT,
        0xE3 | 0xE7 => m::SUPER,
        _ => return None,
    })
}

/// This Mac's own modifier settings (System Settings → Keyboard → Keyboard
/// Shortcuts → Modifier Keys) from `defaults -currentHost read -g`, as
/// `(key, acts as)` modifier-id pairs. A keyboard that is not Apple's (a
/// PC keyboard plugged in once) wins over Apple's own, since the keys
/// arriving from the server come from a PC keyboard too. Empty when
/// nothing was changed.
#[must_use]
pub fn modifier_settings(defaults: &str) -> Vec<(i32, i32)> {
    const APPLE: u32 = 1452;
    let mut keyboards: Vec<(u32, Vec<(i32, i32)>)> = Vec::new();
    let (mut src, mut dst) = (None, None);
    for line in defaults.lines() {
        let line = line.trim();
        if let Some(rest) = line.split("com.apple.keyboard.modifiermapping.").nth(1) {
            let vendor = rest
                .split(['-', '"'])
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            keyboards.push((vendor, Vec::new()));
            continue;
        }
        let Some((_, list)) = keyboards.last_mut() else {
            continue;
        };
        let number = |key: &str| {
            line.strip_prefix(key)?
                .trim()
                .strip_prefix('=')?
                .trim()
                .trim_end_matches(';')
                .trim()
                .parse::<u64>()
                .ok()
        };
        if let Some(v) = number("HIDKeyboardModifierMappingSrc") {
            src = Some(v);
        } else if let Some(v) = number("HIDKeyboardModifierMappingDst") {
            dst = Some(v);
        }
        if let (Some(s), Some(d)) = (src, dst) {
            if let (Some(from), Some(to)) = (modifier_of_usage(s), modifier_of_usage(d)) {
                if from != deskrust_protocol::keys::modifier_id::NONE
                    && !list.iter().any(|(f, _)| *f == from)
                {
                    list.push((from, to));
                }
            }
            (src, dst) = (None, None);
        }
    }
    keyboards.retain(|(_, list)| !list.is_empty());
    let pick = keyboards
        .iter()
        .position(|(v, _)| *v != APPLE && *v != 0)
        .unwrap_or(0);
    keyboards
        .into_iter()
        .nth(pick)
        .map(|(_, l)| l)
        .unwrap_or_default()
}

/// The modifier flags of the keys held down on this Mac, as a keyboard
/// plugged in here would set them. Caps Lock is a toggle, not a held key,
/// so it is left to the caller.
#[must_use]
pub fn flags_of_held(codes: impl IntoIterator<Item = u16>) -> u64 {
    codes
        .into_iter()
        .filter(|&c| c != vk::CAPS_LOCK)
        .filter_map(flag_of_modifier_key)
        .fold(0, |f, bit| f | bit)
}

/// Protocol wheel units (120 per notch) to whole lines, keeping the rest
/// for the next event so slow trackpad scrolls are not lost.
pub fn wheel_lines(delta: i32, rest: &mut i32) -> i32 {
    let total = delta + *rest;
    let lines = total / 120;
    *rest = total - lines * 120;
    lines
}

/// A key button (the protocol's physical key id) for a key code. Code 0 is
/// a real key ("A"), so add one, as Deskflow does.
#[must_use]
pub fn button_for_keycode(code: u16) -> u16 {
    code + 1
}

#[cfg(test)]
mod tests {
    #[test]
    fn arrows_and_function_keys_carry_the_hardware_flags() {
        use super::{flags, key_flags};
        assert_eq!(key_flags(0x7B), flags::NUMERIC_PAD | flags::FUNCTION); // left
        assert_eq!(key_flags(0x7E), flags::NUMERIC_PAD | flags::FUNCTION); // up
        assert_eq!(key_flags(0x7A), flags::FUNCTION); // F1
        assert_eq!(key_flags(0x50), flags::FUNCTION); // F19, not keypad 0x50
        assert_eq!(key_flags(0x73), flags::FUNCTION); // Home
        assert_eq!(key_flags(0x75), flags::FUNCTION); // Forward Delete
        assert_eq!(key_flags(0x52), flags::NUMERIC_PAD); // keypad 0
        assert_eq!(key_flags(0x00), 0); // A
        assert_eq!(key_flags(0x24), 0); // Return
    }

    #[test]
    fn the_macs_own_modifier_settings_are_read() {
        use deskrust_protocol::keys::modifier_id as m;
        let text = r#"{
    AppleLanguages = (en);
    "com.apple.keyboard.modifiermapping.1452-834-0" =     (
                {
            HIDKeyboardModifierMappingDst = 30064771300;
            HIDKeyboardModifierMappingSrc = 30064771129;
        }
    );
    "com.apple.keyboard.modifiermapping.1133-49948-0" =     (
                {
            HIDKeyboardModifierMappingDst = 30064771299;
            HIDKeyboardModifierMappingSrc = 30064771298;
        },
                {
            HIDKeyboardModifierMappingSrc = 30064771299;
            HIDKeyboardModifierMappingDst = 30064771298;
        },
                {
            HIDKeyboardModifierMappingDst = 0;
            HIDKeyboardModifierMappingSrc = 30064771296;
        }
    );
}"#;
        // The PC keyboard (Logitech, 1133) wins: Option and Command swapped,
        // Control does nothing.
        assert_eq!(
            super::modifier_settings(text),
            vec![
                (m::ALT, m::SUPER),
                (m::SUPER, m::ALT),
                (m::CONTROL, m::NONE)
            ]
        );
        // Only Apple's keyboard, Caps Lock to Control: nothing we map.
        let apple = &text[..text.find("1133-49948").unwrap()];
        assert!(super::modifier_settings(apple).is_empty());
        assert!(super::modifier_settings("").is_empty());
    }

    #[test]
    fn held_keys_give_the_flags_and_releasing_clears_them() {
        assert_eq!(super::flags_of_held([]), 0);
        assert_eq!(
            super::flags_of_held([vk::COMMAND, 8, vk::RIGHT_SHIFT]),
            flags::COMMAND | flags::SHIFT
        );
        // Command let go, "c" still down: no Command left behind.
        assert_eq!(super::flags_of_held([8]), 0);
        assert_eq!(super::flags_of_held([vk::CAPS_LOCK]), 0);
    }

    use super::*;

    #[test]
    fn physical_keys_keep_altgr_and_caps_lock() {
        assert_eq!(physical_flags(MOD_ALT_GR), flags::OPTION);
        assert_eq!(
            physical_flags(MOD_CAPS_LOCK | MOD_SHIFT),
            flags::CAPS_LOCK | flags::SHIFT
        );
        assert_eq!(physical_flags(MOD_SUPER), flags::COMMAND);
        assert!(is_modifier_key(k::KEY_ALT_GR));
        assert!(is_modifier_key(k::KEY_SUPER_L));
        assert!(!is_modifier_key(u32::from(b'a')));
    }

    #[test]
    fn special_keys_round_trip() {
        for &(code, id) in SPECIAL {
            assert_eq!(key_id_for_keycode(code), Some(id));
            assert_eq!(keycode_for_key_id(id), Some(code), "{id:#x}");
        }
        assert_eq!(keycode_for_key_id(k::KEY_META_L), Some(vk::COMMAND));
        assert_eq!(key_id_for_keycode(0x00), None, "A types a character");
    }

    #[test]
    fn us_layout() {
        assert_eq!(us_char_for_keycode(0x08), Some('c'));
        assert_eq!(us_keycode_for_char('c'), Some(0x08));
        assert_eq!(us_keycode_for_char('C'), Some(0x08));
        assert_eq!(us_keycode_for_char('@'), Some(0x13));
        assert_eq!(us_keycode_for_char('ñ'), None);
        let mut codes: Vec<u16> = US.iter().map(|e| e.0).collect();
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), US.len(), "no key twice");
    }

    #[test]
    fn modifiers() {
        let f = flags::SHIFT | flags::COMMAND | flags::CAPS_LOCK;
        assert_eq!(mask_from_flags(f), MOD_SHIFT | MOD_SUPER | MOD_CAPS_LOCK);
        assert_eq!(flags_from_mask(MOD_SHIFT | MOD_SUPER | MOD_CAPS_LOCK), f);
        assert_eq!(flags_from_mask(MOD_META), flags::COMMAND);
        assert_eq!(flag_of_modifier_key(vk::RIGHT_OPTION), Some(flags::OPTION));
        assert_eq!(flag_of_modifier_key(0x00), None);
    }

    #[test]
    fn wheel_keeps_the_rest() {
        let mut rest = 0;
        assert_eq!(wheel_lines(60, &mut rest), 0);
        assert_eq!(wheel_lines(60, &mut rest), 1);
        assert_eq!(rest, 0);
        assert_eq!(wheel_lines(-240, &mut rest), -2);
        assert_eq!(wheel_lines(-50, &mut rest), 0);
        assert_eq!(wheel_lines(-70, &mut rest), -1);
    }
}
