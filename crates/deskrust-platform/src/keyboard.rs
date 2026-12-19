//! Turning the server's key events into physical key presses on a client,
//! for backends that inject keycodes (libei, X11 XTEST).
//!
//! The server sends the character a key produced (`KeyId`) and the
//! modifiers held. The client finds a key that produces the same character
//! in its own layout, adds the Shift or AltGr that level needs for that one
//! press, and remembers which physical key it pressed so the release
//! matches, whatever the modifiers do in between. This is the part of the
//! C++ `KeyState`/`KeyMap` that clients use.

use deskrust_protocol::keys::{
    KEY_ALT_GR, KEY_CAPS_LOCK, KEY_NUM_LOCK, KEY_SHIFT_L, KEY_SHIFT_R, KeyButton, KeyId,
    MOD_CAPS_LOCK, MOD_NUM_LOCK, ModifierMask,
};
use std::collections::HashMap;

/// Shift is needed for the level.
pub const NEED_SHIFT: u8 = 1;
/// AltGr (ISO_Level3_Shift) is needed for the level.
pub const NEED_ALT_GR: u8 = 2;

/// One way to type a key id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyEntry {
    /// Platform keycode (evdev for libei, X keycode for X11).
    pub code: u32,
    /// `NEED_*` bits for the level holding the symbol.
    pub need: u8,
    /// Layout group; only group 0 is used for now.
    pub group: u32,
    /// Caps Lock flips Shift for this key (letters).
    pub caps_sensitive: bool,
}

/// Every key id the layout can produce, and its modifier keys.
#[derive(Debug, Clone, Default)]
pub struct KeyIndex {
    by_id: HashMap<KeyId, Vec<KeyEntry>>,
}

impl KeyIndex {
    pub fn add(&mut self, id: KeyId, entry: KeyEntry) {
        let list = self.by_id.entry(id).or_default();
        if !list.contains(&entry) {
            list.push(entry);
        }
    }

    #[must_use]
    pub fn entries(&self, id: KeyId) -> &[KeyEntry] {
        self.by_id.get(&id).map_or(&[], Vec::as_slice)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// The plain (level 1, group 0) keycode of a key id: modifier keys,
    /// Caps Lock and the like.
    #[must_use]
    pub fn plain(&self, id: KeyId) -> Option<u32> {
        self.entries(id)
            .iter()
            .filter(|e| e.group == 0)
            .min_by_key(|e| e.need)
            .map(|e| e.code)
    }
}

/// Where key presses go.
pub trait KeySink {
    fn key(&mut self, code: u32, down: bool);
}

impl<F: FnMut(u32, bool)> KeySink for F {
    fn key(&mut self, code: u32, down: bool) {
        self(code, down);
    }
}

/// Client keyboard state.
#[derive(Debug, Default)]
pub struct Keyboard {
    index: KeyIndex,
    /// Server button -> keycode we pressed for it.
    pressed: HashMap<KeyButton, u32>,
    /// Keycodes down, with how many server buttons hold each.
    down: HashMap<u32, u32>,
    caps_locked: bool,
    num_locked: bool,
}

impl Keyboard {
    #[must_use]
    pub fn new(index: KeyIndex) -> Self {
        Self {
            index,
            ..Self::default()
        }
    }

    /// A new layout (keymap change). Keys still held keep their keycodes.
    pub fn set_index(&mut self, index: KeyIndex) {
        self.index = index;
    }

    #[must_use]
    pub fn index(&self) -> &KeyIndex {
        &self.index
    }

    /// Lock state reported by the system.
    pub fn set_locks(&mut self, caps: bool, num: bool) {
        self.caps_locked = caps;
        self.num_locked = num;
    }

    fn held(&self, code: u32) -> bool {
        self.down.get(&code).is_some_and(|n| *n > 0)
    }

    fn held_codes_of(&self, id: KeyId) -> Vec<u32> {
        self.index
            .entries(id)
            .iter()
            .map(|e| e.code)
            .filter(|c| self.held(*c))
            .collect()
    }

    fn shift_held(&self) -> bool {
        !self.held_codes_of(KEY_SHIFT_L).is_empty() || !self.held_codes_of(KEY_SHIFT_R).is_empty()
    }

    fn alt_gr_held(&self) -> bool {
        !self.held_codes_of(KEY_ALT_GR).is_empty()
    }

    /// Pick the entry that needs the fewest changes to the current state.
    fn choose(&self, id: KeyId) -> Option<KeyEntry> {
        let shift = self.shift_held();
        let alt_gr = self.alt_gr_held();
        let cost = |e: &KeyEntry| {
            let want_shift = (e.need & NEED_SHIFT != 0) ^ (e.caps_sensitive && self.caps_locked);
            let want_alt_gr = e.need & NEED_ALT_GR != 0;
            u32::from(e.group != 0) * 4
                + u32::from(want_shift != shift)
                + u32::from(want_alt_gr != alt_gr) * 2
        };
        self.index.entries(id).iter().copied().min_by_key(cost)
    }

    /// Press the key for `id`. Returns `false` if the layout cannot type it.
    pub fn key_down(&mut self, sink: &mut impl KeySink, id: KeyId, button: KeyButton) -> bool {
        if let Some(&code) = self.pressed.get(&button) {
            // Same physical key again without a release: treat as repeat.
            sink.key(code, true);
            return true;
        }
        let Some(entry) = self.choose(id) else {
            return false;
        };
        let want_shift =
            (entry.need & NEED_SHIFT != 0) ^ (entry.caps_sensitive && self.caps_locked);
        let want_alt_gr = entry.need & NEED_ALT_GR != 0;
        let is_modifier = matches!(id, KEY_SHIFT_L | KEY_SHIFT_R | KEY_ALT_GR);

        // Modifier changes for this press only, undone right after.
        let mut undo: Vec<(u32, bool)> = Vec::new();
        if !is_modifier {
            self.adjust(sink, want_shift, &[KEY_SHIFT_L, KEY_SHIFT_R], &mut undo);
            self.adjust(sink, want_alt_gr, &[KEY_ALT_GR], &mut undo);
        }
        sink.key(entry.code, true);
        for (code, down) in undo.into_iter().rev() {
            sink.key(code, down);
        }
        self.pressed.insert(button, entry.code);
        *self.down.entry(entry.code).or_insert(0) += 1;
        true
    }

    fn adjust(
        &self,
        sink: &mut impl KeySink,
        want: bool,
        ids: &[KeyId],
        undo: &mut Vec<(u32, bool)>,
    ) {
        let held: Vec<u32> = ids.iter().flat_map(|id| self.held_codes_of(*id)).collect();
        if want && held.is_empty() {
            if let Some(code) = ids.iter().find_map(|id| self.index.plain(*id)) {
                sink.key(code, true);
                undo.push((code, false));
            }
        } else if !want {
            for code in held {
                sink.key(code, false);
                undo.push((code, true));
            }
        }
    }

    /// Press `code` for `button` as it is: the server's physical key, left
    /// to this computer's layout. Released like any other key.
    pub fn press_code(&mut self, sink: &mut impl KeySink, button: KeyButton, code: u32) {
        if let Some(&held) = self.pressed.get(&button) {
            sink.key(held, true);
            return;
        }
        sink.key(code, true);
        self.pressed.insert(button, code);
        *self.down.entry(code).or_insert(0) += 1;
    }

    /// Release what was pressed for `button` (or, failing that, for `id`).
    pub fn key_up(&mut self, sink: &mut impl KeySink, id: KeyId, button: KeyButton) {
        let code = match self.pressed.remove(&button) {
            Some(code) => code,
            None => match self.held_codes_of(id).first() {
                Some(&code) => code,
                None => return,
            },
        };
        if let Some(n) = self.down.get_mut(&code) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                self.down.remove(&code);
                sink.key(code, false);
            }
        }
    }

    /// Release everything still down (leave, disconnect).
    pub fn release_all(&mut self, sink: &mut impl KeySink) {
        self.pressed.clear();
        for (code, _) in self.down.drain() {
            sink.key(code, false);
        }
    }

    /// Make Caps Lock and Num Lock match the server's `mask` on enter.
    pub fn sync_locks(&mut self, sink: &mut impl KeySink, mask: ModifierMask) {
        let toggles = [
            (mask & MOD_CAPS_LOCK != 0, self.caps_locked, KEY_CAPS_LOCK),
            (mask & MOD_NUM_LOCK != 0, self.num_locked, KEY_NUM_LOCK),
        ];
        for (want, have, id) in toggles {
            if want != have {
                if let Some(code) = self.index.plain(id) {
                    sink.key(code, true);
                    sink.key(code, false);
                }
            }
        }
        self.caps_locked = mask & MOD_CAPS_LOCK != 0;
        self.num_locked = mask & MOD_NUM_LOCK != 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHIFT: u32 = 50;
    const ALTGR: u32 = 108;
    const KEY_A: u32 = 38;
    const KEY_E: u32 = 26;
    const KEY_2: u32 = 11;
    const CAPS: u32 = 66;

    /// A tiny US-international-like layout.
    fn index() -> KeyIndex {
        let mut i = KeyIndex::default();
        let e = |code, need, caps| KeyEntry {
            code,
            need,
            group: 0,
            caps_sensitive: caps,
        };
        i.add(KEY_SHIFT_L, e(SHIFT, 0, false));
        i.add(KEY_ALT_GR, e(ALTGR, 0, false));
        i.add(KEY_CAPS_LOCK, e(CAPS, 0, false));
        i.add(u32::from('a'), e(KEY_A, 0, true));
        i.add(u32::from('A'), e(KEY_A, NEED_SHIFT, true));
        i.add(u32::from('e'), e(KEY_E, 0, true));
        i.add(0x20ac, e(KEY_E, NEED_ALT_GR, false)); // € on AltGr+e
        i.add(u32::from('2'), e(KEY_2, 0, false));
        i.add(u32::from('@'), e(KEY_2, NEED_SHIFT, false));
        i
    }

    fn run(
        kb: &mut Keyboard,
        f: impl FnOnce(&mut Keyboard, &mut Vec<(u32, bool)>),
    ) -> Vec<(u32, bool)> {
        let mut out = Vec::new();
        f(kb, &mut out);
        out
    }

    impl KeySink for Vec<(u32, bool)> {
        fn key(&mut self, code: u32, down: bool) {
            self.push((code, down));
        }
    }

    #[test]
    fn plain_letter() {
        let mut kb = Keyboard::new(index());
        let out = run(&mut kb, |kb, s| {
            assert!(kb.key_down(s, u32::from('a'), 38));
            kb.key_up(s, u32::from('a'), 38);
        });
        assert_eq!(out, vec![(KEY_A, true), (KEY_A, false)]);
    }

    #[test]
    fn shifted_symbol_gets_a_temporary_shift() {
        let mut kb = Keyboard::new(index());
        let out = run(&mut kb, |kb, s| {
            kb.key_down(s, u32::from('@'), 11);
            kb.key_up(s, u32::from('@'), 11);
        });
        assert_eq!(
            out,
            vec![(SHIFT, true), (KEY_2, true), (SHIFT, false), (KEY_2, false)]
        );
    }

    #[test]
    fn held_shift_is_reused_and_release_matches_press() {
        let mut kb = Keyboard::new(index());
        let out = run(&mut kb, |kb, s| {
            kb.key_down(s, KEY_SHIFT_L, 50);
            kb.key_down(s, u32::from('A'), 38);
            kb.key_up(s, KEY_SHIFT_L, 50);
            // The server now reports 'a' for the release; it must still
            // release the key that was pressed.
            kb.key_up(s, u32::from('a'), 38);
        });
        assert_eq!(
            out,
            vec![(SHIFT, true), (KEY_A, true), (SHIFT, false), (KEY_A, false)]
        );
    }

    #[test]
    fn held_shift_is_lifted_for_an_unshifted_symbol() {
        let mut kb = Keyboard::new(index());
        let out = run(&mut kb, |kb, s| {
            kb.key_down(s, KEY_SHIFT_L, 50);
            kb.key_down(s, u32::from('2'), 11);
        });
        assert_eq!(
            out,
            vec![(SHIFT, true), (SHIFT, false), (KEY_2, true), (SHIFT, true)]
        );
    }

    #[test]
    fn alt_gr_symbol() {
        let mut kb = Keyboard::new(index());
        let out = run(&mut kb, |kb, s| {
            kb.key_down(s, 0x20ac, 26);
        });
        assert_eq!(out, vec![(ALTGR, true), (KEY_E, true), (ALTGR, false)]);
    }

    #[test]
    fn caps_lock_flips_shift_for_letters_only() {
        let mut kb = Keyboard::new(index());
        kb.set_locks(true, false);
        let out = run(&mut kb, |kb, s| {
            kb.key_down(s, u32::from('A'), 38); // caps gives 'A' without shift
            kb.key_up(s, u32::from('A'), 38);
            kb.key_down(s, u32::from('@'), 11); // symbols still need shift
        });
        assert_eq!(
            out,
            vec![
                (KEY_A, true),
                (KEY_A, false),
                (SHIFT, true),
                (KEY_2, true),
                (SHIFT, false)
            ]
        );
    }

    #[test]
    fn unknown_symbol_is_reported() {
        let mut kb = Keyboard::new(index());
        let out = run(&mut kb, |kb, s| assert!(!kb.key_down(s, 0x416, 1)));
        assert!(out.is_empty());
    }

    #[test]
    fn locks_sync_on_enter_and_release_all() {
        let mut kb = Keyboard::new(index());
        let out = run(&mut kb, |kb, s| {
            kb.sync_locks(s, MOD_CAPS_LOCK);
            kb.sync_locks(s, MOD_CAPS_LOCK); // already in sync
            kb.key_down(s, u32::from('2'), 11);
            kb.release_all(s);
        });
        assert_eq!(
            out,
            vec![(CAPS, true), (CAPS, false), (KEY_2, true), (KEY_2, false)]
        );
    }
}
