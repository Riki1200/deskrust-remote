//! Modifier remapping sent by the server (`MMFS`, `MMFC`... options), as in
//! C++ `ServerProxy::translateKey` / `translateModifierMask`.

use deskrust_protocol::keys::{
    KEY_ALT_GR, KEY_ALT_L, KEY_ALT_R, KEY_CONTROL_L, KEY_CONTROL_R, KEY_META_L, KEY_META_R,
    KEY_NONE, KEY_SHIFT_L, KEY_SHIFT_R, KEY_SUPER_L, KEY_SUPER_R, KeyId, MOD_ALT, MOD_ALT_GR,
    MOD_CONTROL, MOD_META, MOD_SHIFT, MOD_SUPER, ModifierMask, modifier_id,
};
use deskrust_protocol::options::{
    self, MODIFIER_MAP_FOR_ALT, MODIFIER_MAP_FOR_ALT_GR, MODIFIER_MAP_FOR_CONTROL,
    MODIFIER_MAP_FOR_META, MODIFIER_MAP_FOR_SHIFT, MODIFIER_MAP_FOR_SUPER, OptionValue,
};

const COUNT: usize = 7; // NONE..=ALT_GR

/// Left and right key of each modifier id.
const KEYS: [[KeyId; 2]; COUNT] = [
    [KEY_NONE, KEY_NONE],
    [KEY_SHIFT_L, KEY_SHIFT_R],
    [KEY_CONTROL_L, KEY_CONTROL_R],
    [KEY_ALT_L, KEY_ALT_R],
    [KEY_META_L, KEY_META_R],
    [KEY_SUPER_L, KEY_SUPER_R],
    [KEY_ALT_GR, KEY_ALT_GR],
];

/// Mask bit of each modifier id.
const MASKS: [ModifierMask; COUNT] = [
    0,
    MOD_SHIFT,
    MOD_CONTROL,
    MOD_ALT,
    MOD_META,
    MOD_SUPER,
    MOD_ALT_GR,
];

/// Which local modifier each server modifier becomes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModifierMap([usize; COUNT]);

impl Default for ModifierMap {
    fn default() -> Self {
        Self([0, 1, 2, 3, 4, 5, 6])
    }
}

impl ModifierMap {
    /// Control and Super swapped: on a Mac, a PC keyboard's Ctrl works as
    /// Command (Ctrl+C copies) and its Windows key as Control.
    #[must_use]
    pub fn ctrl_as_command() -> Self {
        let mut m = Self::default();
        m.0[modifier_id::CONTROL as usize] = modifier_id::SUPER as usize;
        m.0[modifier_id::SUPER as usize] = modifier_id::CONTROL as usize;
        m
    }

    /// From `(server modifier, local modifier)` pairs of `modifier_id`s;
    /// the others stay themselves. Out-of-range ids are skipped.
    #[must_use]
    pub fn from_pairs(pairs: &[(i32, i32)]) -> Self {
        let mut m = Self::default();
        for &(from, to) in pairs {
            if let (Ok(f), Ok(t)) = (usize::try_from(from), usize::try_from(to)) {
                if f < COUNT && t < COUNT {
                    m.0[f] = t;
                }
            }
        }
        m
    }

    /// On a Mac, a PC keyboard by position: the key next to the space bar
    /// (Alt) is Command and the Windows key is Option, as on a Mac's own
    /// keyboard; Ctrl stays Control.
    #[must_use]
    pub fn by_position() -> Self {
        Self::from_pairs(&[
            (modifier_id::ALT, modifier_id::SUPER),
            (modifier_id::SUPER, modifier_id::ALT),
        ])
    }

    /// Apply one `DSOP` pair; `false` if it is not a modifier option.
    pub fn apply_option(&mut self, id: options::OptionId, value: OptionValue) -> bool {
        let from = match id {
            MODIFIER_MAP_FOR_SHIFT => modifier_id::SHIFT,
            MODIFIER_MAP_FOR_CONTROL => modifier_id::CONTROL,
            MODIFIER_MAP_FOR_ALT => modifier_id::ALT,
            MODIFIER_MAP_FOR_ALT_GR => modifier_id::ALT_GR,
            MODIFIER_MAP_FOR_META => modifier_id::META,
            MODIFIER_MAP_FOR_SUPER => modifier_id::SUPER,
            _ => return false,
        };
        // C++ clamps to [0, last]; 0 means "no modifier".
        let to = usize::try_from(value.clamp(0, (COUNT - 1) as i32)).unwrap_or(0);
        self.0[from as usize] = to;
        true
    }

    /// The key to press for a server key.
    #[must_use]
    pub fn key(&self, key: KeyId) -> KeyId {
        let (id, side) = match key {
            KEY_SHIFT_L => (modifier_id::SHIFT, 0),
            KEY_SHIFT_R => (modifier_id::SHIFT, 1),
            KEY_CONTROL_L => (modifier_id::CONTROL, 0),
            KEY_CONTROL_R => (modifier_id::CONTROL, 1),
            KEY_ALT_L => (modifier_id::ALT, 0),
            KEY_ALT_R => (modifier_id::ALT, 1),
            KEY_ALT_GR => (modifier_id::ALT_GR, 1),
            KEY_META_L => (modifier_id::META, 0),
            KEY_META_R => (modifier_id::META, 1),
            KEY_SUPER_L => (modifier_id::SUPER, 0),
            KEY_SUPER_R => (modifier_id::SUPER, 1),
            _ => return key,
        };
        KEYS[self.0[id as usize]][side]
    }

    /// The local modifier mask for a server mask. Non-modifier bits (locks)
    /// pass through.
    #[must_use]
    pub fn mask(&self, mask: ModifierMask) -> ModifierMask {
        let all = MOD_SHIFT | MOD_CONTROL | MOD_ALT | MOD_META | MOD_SUPER | MOD_ALT_GR;
        let mut out = mask & !all;
        for id in 1..COUNT {
            if mask & MASKS[id] != 0 {
                out |= MASKS[self.0[id]];
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrust_protocol::keys::MOD_CAPS_LOCK;

    #[test]
    fn ctrl_as_command_swaps_control_and_super() {
        let m = ModifierMap::ctrl_as_command();
        assert_eq!(m.key(KEY_CONTROL_L), KEY_SUPER_L);
        assert_eq!(m.key(KEY_CONTROL_R), KEY_SUPER_R);
        assert_eq!(m.key(KEY_SUPER_L), KEY_CONTROL_L);
        assert_eq!(m.key(KEY_ALT_L), KEY_ALT_L);
        assert_eq!(m.mask(MOD_CONTROL | MOD_SHIFT), MOD_SUPER | MOD_SHIFT);
        assert_eq!(m.mask(MOD_SUPER), MOD_CONTROL);
    }

    #[test]
    fn by_position_and_from_pairs() {
        let m = ModifierMap::by_position();
        assert_eq!(m.key(KEY_ALT_L), KEY_SUPER_L);
        assert_eq!(m.key(KEY_SUPER_R), KEY_ALT_R);
        assert_eq!(m.key(KEY_CONTROL_L), KEY_CONTROL_L);
        assert_eq!(m.mask(MOD_ALT), MOD_SUPER);
        let none = ModifierMap::from_pairs(&[(modifier_id::CONTROL, modifier_id::NONE), (9, 1)]);
        assert_eq!(none.key(KEY_CONTROL_L), KEY_NONE);
        assert_eq!(none.key(KEY_SHIFT_L), KEY_SHIFT_L);
    }

    #[test]
    fn identity_by_default() {
        let m = ModifierMap::default();
        assert_eq!(m.key(KEY_CONTROL_R), KEY_CONTROL_R);
        assert_eq!(m.key(u32::from(b'a')), u32::from(b'a'));
        assert_eq!(m.mask(MOD_SHIFT | MOD_CAPS_LOCK), MOD_SHIFT | MOD_CAPS_LOCK);
    }

    #[test]
    fn swap_control_and_super_like_a_mac() {
        let mut m = ModifierMap::default();
        assert!(m.apply_option(MODIFIER_MAP_FOR_CONTROL, modifier_id::SUPER));
        assert!(m.apply_option(MODIFIER_MAP_FOR_SUPER, modifier_id::CONTROL));
        assert_eq!(m.key(KEY_CONTROL_L), KEY_SUPER_L);
        assert_eq!(m.key(KEY_SUPER_R), KEY_CONTROL_R);
        assert_eq!(m.mask(MOD_CONTROL), MOD_SUPER);
        assert_eq!(m.mask(MOD_SUPER | MOD_SHIFT), MOD_CONTROL | MOD_SHIFT);
    }

    #[test]
    fn none_and_out_of_range() {
        let mut m = ModifierMap::default();
        m.apply_option(MODIFIER_MAP_FOR_ALT, 0);
        assert_eq!(m.key(KEY_ALT_L), KEY_NONE);
        assert_eq!(m.mask(MOD_ALT), 0);
        m.apply_option(MODIFIER_MAP_FOR_SHIFT, 99); // clamped to AltGr
        assert_eq!(m.key(KEY_SHIFT_L), KEY_ALT_GR);
        assert!(!m.apply_option(options::HEARTBEAT, 1));
    }
}
