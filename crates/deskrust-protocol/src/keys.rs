//! Key identifiers, modifier masks and the textual key syntax used in the
//! server configuration (`keystroke(control+alt+Delete)`).
//!
//! Ported from `KeyTypes.h`, `KeyTypes.cpp` and `KeyMap::{parseKey,
//! parseModifiers, formatKey}`. Name lookups are ASCII case-insensitive, as in
//! the C++ `CaselessCmp` maps.

#[path = "keys_table.rs"]
mod table;

pub use table::*;

/// Platform-independent key identifier (X11 keysym-like). Only the low 16 bits
/// travel on the wire.
pub type KeyId = u32;
/// Physical key code / scancode.
pub type KeyButton = u16;
/// Bit mask of `MOD_*` values.
pub type ModifierMask = u32;
/// Mouse button identifier (1 = left, 2 = right, 3 = middle, ...).
pub type ButtonId = u8;

pub const MOD_SHIFT: ModifierMask = 0x0001;
pub const MOD_CONTROL: ModifierMask = 0x0002;
pub const MOD_ALT: ModifierMask = 0x0004;
pub const MOD_META: ModifierMask = 0x0008;
pub const MOD_SUPER: ModifierMask = 0x0010;
pub const MOD_ALT_GR: ModifierMask = 0x0020;
pub const MOD_LEVEL5_LOCK: ModifierMask = 0x0040;
pub const MOD_CAPS_LOCK: ModifierMask = 0x1000;
pub const MOD_NUM_LOCK: ModifierMask = 0x2000;
pub const MOD_SCROLL_LOCK: ModifierMask = 0x4000;

/// Modifier names accepted in the configuration, in C++ table order.
pub const MODIFIER_NAMES: &[(&str, ModifierMask)] = &[
    ("Alt", MOD_ALT),
    ("AltGr", MOD_ALT_GR),
    ("Control", MOD_CONTROL),
    ("Meta", MOD_META),
    ("Shift", MOD_SHIFT),
    ("Super", MOD_SUPER),
];

/// Modifier identifiers used by the `MMF*` options (C++ `KeyModifierID`).
pub mod modifier_id {
    pub const NONE: i32 = 0;
    pub const SHIFT: i32 = 1;
    pub const CONTROL: i32 = 2;
    pub const ALT: i32 = 3;
    pub const META: i32 = 4;
    pub const SUPER: i32 = 5;
    pub const ALT_GR: i32 = 6;

    /// Settings value (`shift`, `ctrl`, `alt`, `meta`, `super`, `altgr`, `none`)
    /// to identifier. Case-insensitive; unknown values give `None`.
    pub fn from_setting(s: &str) -> Option<i32> {
        Some(match s.to_ascii_lowercase().as_str() {
            "shift" => SHIFT,
            "ctrl" => CONTROL,
            "alt" => ALT,
            "meta" => META,
            "super" => SUPER,
            "altgr" => ALT_GR,
            "none" => NONE,
            _ => return None,
        })
    }
}

fn key_by_name(name: &str) -> Option<KeyId> {
    KEY_NAMES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|&(_, id)| id)
}

/// Name for `key`. When several names share an id, the C++ map keeps the
/// last one in table order, so we do too.
fn name_by_key(key: KeyId) -> Option<&'static str> {
    KEY_NAMES
        .iter()
        .rev()
        .find(|&&(_, id)| id == key)
        .map(|&(n, _)| n)
}

fn modifier_by_name(name: &str) -> Option<ModifierMask> {
    MODIFIER_NAMES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|&(_, m)| m)
}

/// Parse a key name, a single printable ASCII character or `\uXXXX`.
/// An empty string is "no key" (`KEY_NONE`).
pub fn parse_key(s: &str) -> Option<KeyId> {
    if let Some(id) = key_by_name(s) {
        return Some(id);
    }
    let bytes = s.as_bytes();
    match bytes.len() {
        0 => Some(KEY_NONE),
        1 if bytes[0].is_ascii_graphic() => Some(KeyId::from(bytes[0])),
        6 if s.starts_with("\\u") => {
            let hex = &s[2..];
            // `strtol` would accept a sign or spaces; a key code never has them.
            hex.bytes()
                .all(|b| b.is_ascii_hexdigit())
                .then(|| KeyId::from_str_radix(hex, 16).ok())
                .flatten()
        }
        _ => None,
    }
}

/// Split `modifier+modifier+key` into the modifier mask and the remaining key
/// text. Accepts `+` as the key after modifiers (`Control+Shift++`).
/// Fails on unknown components in modifier position, a repeated modifier or a
/// missing `+`.
pub fn parse_modifiers(s: &str) -> Option<(ModifierMask, &str)> {
    const WS: &[char] = &[' ', '\t'];
    let mut mask = 0;
    let mut rest = s.trim_start_matches(WS);
    while !rest.is_empty() {
        let end = rest.find([' ', '\t', '+', ')']).unwrap_or(rest.len());
        let component = &rest[..end];
        if component.is_empty() {
            // allow '+' as the key itself
            if rest.starts_with('+') {
                return Some((mask, rest));
            }
            return None;
        }
        match modifier_by_name(component) {
            Some(m) => {
                if mask & m != 0 {
                    return None;
                }
                mask |= m;
            }
            // not a modifier: it is the key
            None => return Some((mask, rest.trim_matches(WS))),
        }
        rest = rest[end..].trim_start_matches(WS);
        if !rest.is_empty() {
            rest = rest.strip_prefix('+')?.trim_start_matches(WS);
        }
    }
    Some((mask, ""))
}

/// Format a key and modifiers the way the configuration writes them
/// (`Control+Alt+Delete`, `Shift+a`, `\u00e9`).
pub fn format_key(key: KeyId, mask: ModifierMask) -> String {
    let mut out = String::new();
    for bit in 0..16 {
        let m = 1 << bit;
        if mask & m != 0 {
            if let Some(&(name, _)) = MODIFIER_NAMES.iter().find(|&&(_, v)| v == m) {
                out.push_str(name);
                out.push('+');
            }
        }
    }
    if key != KEY_NONE {
        if let Some(name) = name_by_key(key) {
            out.push_str(name);
        } else if (33..127).contains(&key) {
            out.push(char::from(key as u8));
        } else {
            out.push_str(&format!("\\u{key:04x}"));
        }
    } else if out.ends_with('+') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_expected_entries() {
        assert_eq!(KEY_BACK_SPACE, 0xEF08);
        assert_eq!(KEY_F1, 0xEFBE);
        assert_eq!(parse_key("space"), Some(0x20));
        assert_eq!(parse_key("DELETE"), Some(KEY_DELETE));
    }

    #[test]
    fn parse_simple_keys() {
        assert_eq!(parse_key("a"), Some(u32::from(b'a')));
        assert_eq!(parse_key("\\u00e9"), Some(0xe9));
        assert_eq!(parse_key("\\u+0e9"), None);
        assert_eq!(parse_key(""), Some(KEY_NONE));
        assert_eq!(parse_key(" "), None);
        assert_eq!(parse_key("NotAKey"), None);
    }

    #[test]
    fn parse_modifier_chains() {
        assert_eq!(
            parse_modifiers("control+super+right"),
            Some((MOD_CONTROL | MOD_SUPER, "right"))
        );
        assert_eq!(parse_modifiers("Shift + a"), Some((MOD_SHIFT, "a")));
        assert_eq!(
            parse_modifiers("alt+shift"),
            Some((MOD_ALT | MOD_SHIFT, ""))
        );
        assert_eq!(
            parse_modifiers("Control+Shift++"),
            Some((MOD_CONTROL | MOD_SHIFT, "+"))
        );
        assert_eq!(parse_modifiers("shift+shift+a"), None);
        assert_eq!(parse_modifiers("shift a"), None);
        assert_eq!(parse_modifiers("F1"), Some((0, "F1")));
    }

    #[test]
    fn format_round_trips() {
        // bit order, as in C++: Shift, Control, Alt, Meta, Super, AltGr
        assert_eq!(
            format_key(KEY_DELETE, MOD_CONTROL | MOD_ALT),
            "Control+Alt+Delete"
        );
        assert_eq!(format_key(KEY_NONE, MOD_SHIFT | MOD_SUPER), "Shift+Super");
        assert_eq!(format_key(u32::from(b'a'), 0), "a");
        assert_eq!(format_key(0xe9, 0), "\\u00e9");
        assert_eq!(format_key(0x20, 0), "Space");
        // Kanzi and Zenkaku share 0xEF2A; only Zenkaku has a name.
        assert_eq!(format_key(KEY_KANZI, 0), "Zenkaku");
    }

    #[test]
    fn modifier_ids_from_settings() {
        assert_eq!(
            modifier_id::from_setting("AltGr"),
            Some(modifier_id::ALT_GR)
        );
        assert_eq!(modifier_id::from_setting("none"), Some(modifier_id::NONE));
        assert_eq!(modifier_id::from_setting("hyper"), None);
    }
}
