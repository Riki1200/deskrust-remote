//! X11/XKB keysym to Deskflow [`KeyId`] (C++ `XDGKeyUtil::mapKeySymToKeyID`).
//!
//! Deskflow key ids are Unicode code points for characters and `0xEFxx`
//! for the X11 "miscellany" keys (`0xFFxx` keysyms), so the conversion is
//! mostly arithmetic. The character of a keysym is computed by the caller
//! (from the XKB library in use) and passed in.

use deskflow_protocol::keys::{
    KEY_ALT_GR, KEY_APP_MAIL, KEY_APP_MEDIA, KEY_APP_USER1, KEY_APP_USER2, KEY_AUDIO_DOWN,
    KEY_AUDIO_MUTE, KEY_AUDIO_NEXT, KEY_AUDIO_PLAY, KEY_AUDIO_PREV, KEY_AUDIO_STOP, KEY_AUDIO_UP,
    KEY_BRIGHTNESS_DOWN, KEY_BRIGHTNESS_UP, KEY_DEAD_ABOVEDOT, KEY_DEAD_ABOVERING, KEY_DEAD_ACUTE,
    KEY_DEAD_BREVE, KEY_DEAD_CARON, KEY_DEAD_CEDILLA, KEY_DEAD_CIRCUMFLEX, KEY_DEAD_DIAERESIS,
    KEY_DEAD_DOUBLEACUTE, KEY_DEAD_GRAVE, KEY_DEAD_MACRON, KEY_DEAD_OGONEK, KEY_DEAD_TILDE,
    KEY_EJECT, KEY_LAUNCHPAD, KEY_LEFT_TAB, KEY_MISSION_CONTROL, KEY_NEXT_GROUP, KEY_NONE,
    KEY_PREV_GROUP, KEY_WWWBACK, KEY_WWWFAVORITES, KEY_WWWFORWARD, KEY_WWWHOME, KEY_WWWREFRESH,
    KEY_WWWSEARCH, KEY_WWWSTOP, KeyId,
};

/// `XKB_KEY_ISO_Level5_Shift`; C++ passes it through as its own id.
pub const XK_ISO_LEVEL5_SHIFT: u32 = 0xfe11;

/// The key id for `keysym`. `ch` is the keysym's character if it has one
/// (legacy keysyms like `EuroSign` and `0x01xxxxxx` Unicode keysyms).
#[must_use]
pub fn keysym_to_key_id(keysym: u32, ch: Option<char>) -> KeyId {
    match keysym & 0xffff_ff00 {
        // Latin-1: the keysym is the code point.
        0x0000 => keysym,
        0xfe00 => match keysym {
            0xfe20 => KEY_LEFT_TAB,
            0xfe03 => KEY_ALT_GR, // ISO_Level3_Shift
            XK_ISO_LEVEL5_SHIFT => XK_ISO_LEVEL5_SHIFT,
            0xfe08 => KEY_NEXT_GROUP,
            0xfe0a => KEY_PREV_GROUP,
            0xfe50 => KEY_DEAD_GRAVE,
            0xfe51 => KEY_DEAD_ACUTE,
            0xfe52 => KEY_DEAD_CIRCUMFLEX,
            0xfe53 => KEY_DEAD_TILDE,
            0xfe54 => KEY_DEAD_MACRON,
            0xfe55 => KEY_DEAD_BREVE,
            0xfe56 => KEY_DEAD_ABOVEDOT,
            0xfe57 => KEY_DEAD_DIAERESIS,
            0xfe58 => KEY_DEAD_ABOVERING,
            0xfe59 => KEY_DEAD_DOUBLEACUTE,
            0xfe5a => KEY_DEAD_CARON,
            0xfe5b => KEY_DEAD_CEDILLA,
            0xfe5c => KEY_DEAD_OGONEK,
            _ => KEY_NONE,
        },
        // Miscellany: 0xFFxx -> 0xEFxx.
        0xff00 => keysym - 0xff00 + 0xef00,
        // XF86 "Internet" keys.
        0x1008_ff00 => xf86_key(keysym & 0xff),
        _ => ch.map_or(KEY_NONE, u32::from),
    }
}

fn xf86_key(low: u32) -> KeyId {
    match low {
        0x02 => KEY_BRIGHTNESS_UP,
        0x03 => KEY_BRIGHTNESS_DOWN,
        0x11 => KEY_AUDIO_DOWN,
        0x12 => KEY_AUDIO_MUTE,
        0x13 => KEY_AUDIO_UP,
        0x14 => KEY_AUDIO_PLAY,
        0x15 => KEY_AUDIO_STOP,
        0x16 => KEY_AUDIO_PREV,
        0x17 => KEY_AUDIO_NEXT,
        0x18 => KEY_WWWHOME,
        0x19 => KEY_APP_MAIL,
        0x1b => KEY_WWWSEARCH,
        0x26 => KEY_WWWBACK,
        0x27 => KEY_WWWFORWARD,
        0x28 => KEY_WWWSTOP,
        0x29 => KEY_WWWREFRESH,
        0x2c => KEY_EJECT,
        0x30 => KEY_WWWFAVORITES,
        0x32 => KEY_APP_MEDIA,
        0x40 => KEY_APP_USER1,
        0x41 => KEY_APP_USER2,
        0x4a => KEY_MISSION_CONTROL,
        0x4b => KEY_LAUNCHPAD,
        _ => KEY_NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskflow_protocol::keys::{KEY_BACK_SPACE, KEY_SHIFT_L};

    #[test]
    fn conversions_like_cpp() {
        assert_eq!(keysym_to_key_id(0x61, Some('a')), 0x61); // a
        assert_eq!(keysym_to_key_id(0xe9, Some('é')), 0xe9); // eacute
        assert_eq!(keysym_to_key_id(0xff08, None), KEY_BACK_SPACE);
        assert_eq!(keysym_to_key_id(0xffe1, None), KEY_SHIFT_L);
        assert_eq!(keysym_to_key_id(0xfe03, None), KEY_ALT_GR);
        assert_eq!(keysym_to_key_id(0xfe20, None), KEY_LEFT_TAB);
        assert_eq!(keysym_to_key_id(0x1008_ff13, None), KEY_AUDIO_UP);
        assert_eq!(keysym_to_key_id(0x20ac, Some('€')), 0x20ac); // EuroSign
        assert_eq!(keysym_to_key_id(0x0100_0416, Some('Ж')), 0x0416); // Unicode keysym
        assert_eq!(keysym_to_key_id(0x6f6, Some('Ж')), 0x0416); // legacy Cyrillic
        assert_eq!(keysym_to_key_id(0xfe99, None), KEY_NONE);
    }
}
