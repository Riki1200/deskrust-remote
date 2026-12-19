//! Option identifiers sent in `DSOP` (C++ `OptionTypes.h`).
//!
//! Each identifier is four ASCII characters packed big-endian into a `u32`.

/// Option identifier.
pub type OptionId = u32;
/// Option value. Travels as a `u32`, interpreted as signed.
pub type OptionValue = i32;

const fn code(s: &[u8; 4]) -> OptionId {
    u32::from_be_bytes(*s)
}

pub const HALF_DUPLEX_CAPS_LOCK: OptionId = code(b"HDCL");
pub const HALF_DUPLEX_NUM_LOCK: OptionId = code(b"HDNL");
pub const HALF_DUPLEX_SCROLL_LOCK: OptionId = code(b"HDSL");
pub const MODIFIER_MAP_FOR_SHIFT: OptionId = code(b"MMFS");
pub const MODIFIER_MAP_FOR_CONTROL: OptionId = code(b"MMFC");
pub const MODIFIER_MAP_FOR_ALT: OptionId = code(b"MMFA");
pub const MODIFIER_MAP_FOR_ALT_GR: OptionId = code(b"MMFG");
pub const MODIFIER_MAP_FOR_META: OptionId = code(b"MMFM");
pub const MODIFIER_MAP_FOR_SUPER: OptionId = code(b"MMFR");
pub const HEARTBEAT: OptionId = code(b"HART");
pub const SWITCH_CORNERS: OptionId = code(b"SSCM");
pub const SWITCH_CORNER_SIZE: OptionId = code(b"SSCS");
pub const SWITCH_DELAY: OptionId = code(b"SSWT");
pub const SWITCH_TWO_TAP: OptionId = code(b"SSTT");
pub const XTEST_XINERAMA_UNAWARE: OptionId = code(b"XTXU");
pub const X11_WEAK_FOCUS: OptionId = code(b"SFOC");
pub const RELATIVE_MOUSE_MOVES: OptionId = code(b"MDLT");
pub const WIN32_KEEP_FOREGROUND: OptionId = code(b"_KFW");
pub const DEFAULT_LOCK_TO_SCREEN_STATE: OptionId = code(b"LTSS");
pub const DISABLE_LOCK_TO_SCREEN: OptionId = code(b"DLTS");
pub const CLIPBOARD_SHARING: OptionId = code(b"CLPS");
pub const CLIPBOARD_SHARING_SIZE: OptionId = code(b"CLSZ");
/// DeskRust Remote only: the server is DeskRust Remote and reads the
/// [`ABOUT`](crate::about::ABOUT) message. Deskflow clients skip options
/// they do not know, so it is safe to send to anyone.
pub const DESKRUST_ABOUT: OptionId = code(b"XDRS");

/// Bits of [`SWITCH_CORNERS`].
pub mod corner {
    pub const NONE: i32 = 0;
    pub const TOP_LEFT: i32 = 1 << 0;
    pub const TOP_RIGHT: i32 = 1 << 1;
    pub const BOTTOM_LEFT: i32 = 1 << 2;
    pub const BOTTOM_RIGHT: i32 = 1 << 3;
}

/// Printable form of an identifier, e.g. `"HART"`. Non-printable bytes become `?`.
pub fn name(id: OptionId) -> String {
    id.to_be_bytes()
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() {
                char::from(b)
            } else {
                '?'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_pack_big_endian() {
        assert_eq!(HEARTBEAT, 0x4841_5254);
        assert_eq!(name(WIN32_KEEP_FOREGROUND), "_KFW");
    }
}
