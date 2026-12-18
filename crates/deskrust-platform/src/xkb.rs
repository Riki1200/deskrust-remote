//! Build a [`KeyIndex`] from an XKB keymap: the text a Wayland compositor
//! sends over libei, or one compiled from layout names.

use crate::keyboard::{KeyEntry, KeyIndex, NEED_ALT_GR, NEED_SHIFT};
use crate::keysym::keysym_to_key_id;
use deskrust_protocol::keys::KEY_NONE;
use kbvm::ModifierMask;
use kbvm::xkb::{Context, Keymap};

/// Parse a full keymap (`xkb_keymap { ... }`) without touching the file
/// system: compositors send complete keymaps.
///
/// # Errors
/// The text is not a keymap kbvm can read.
pub fn keymap_from_text(text: &[u8]) -> Result<Keymap, String> {
    let mut builder = Context::builder();
    builder.enable_default_includes(false);
    builder.enable_environment(false);
    let mut diagnostics = Vec::new();
    builder
        .build()
        .keymap_from_bytes(&mut diagnostics, None, text)
        .map_err(|d| d.to_string())
}

/// What one level needs, if it is reachable with Shift and AltGr only.
fn need_for(mask: ModifierMask) -> Option<u8> {
    let alt_gr = ModifierMask::MOD5;
    let supported = ModifierMask::SHIFT | alt_gr;
    if mask.0 & !supported.0 != 0 {
        return None; // Ctrl, Alt, Lock...: not for typing characters
    }
    let mut need = 0;
    if mask.0 & ModifierMask::SHIFT.0 != 0 {
        need |= NEED_SHIFT;
    }
    if mask.0 & alt_gr.0 != 0 {
        need |= NEED_ALT_GR;
    }
    Some(need)
}

/// Every (key id → keycode, modifiers) the keymap offers. `code_offset`
/// is subtracted from XKB keycodes: 8 for evdev codes (libei), 0 for X11.
#[must_use]
pub fn key_index(keymap: &Keymap, code_offset: u32) -> KeyIndex {
    let mut index = KeyIndex::default();
    for key in keymap.keys() {
        let Some(code) = key.keycode().raw().checked_sub(code_offset) else {
            continue;
        };
        for (group_no, group) in key.groups().enumerate() {
            let Some(group) = group else { continue };
            let ty = group.ty();
            let levels: Vec<_> = group.levels().collect();
            // Letters: level 2 is the upper case of level 1.
            let chars: Vec<Option<char>> = levels
                .iter()
                .map(|l| l.symbols().first().and_then(|s| s.char()))
                .collect();
            let caps_sensitive = match (
                chars.first().copied().flatten(),
                chars.get(1).copied().flatten(),
            ) {
                (Some(lo), Some(up)) => {
                    lo.is_lowercase() && lo.to_uppercase().eq(std::iter::once(up))
                }
                _ => false,
            };
            for (level_no, level) in levels.iter().enumerate() {
                let need = if level_no == 0 {
                    Some(0)
                } else {
                    ty.mappings()
                        .filter(|m| m.level() == level_no)
                        .filter_map(|m| need_for(m.mask()))
                        .min_by_key(|n| n.count_ones())
                };
                let Some(need) = need else { continue };
                for sym in level.symbols() {
                    let id = keysym_to_key_id(sym.0, sym.char());
                    if id == KEY_NONE {
                        continue;
                    }
                    let caps = caps_sensitive && level_no < 2;
                    index.add(
                        id,
                        KeyEntry {
                            code,
                            need,
                            group: u32::try_from(group_no).unwrap_or(u32::MAX),
                            caps_sensitive: caps,
                        },
                    );
                }
            }
        }
    }
    index
}

/// Compile a layout by name from the system XKB data, as keymap text.
/// For tests and tools; compositors send their own keymap.
#[must_use]
pub fn compile_layout_text(layout: &str) -> String {
    let groups = [kbvm::xkb::rmlvo::Group {
        layout,
        variant: "",
    }];
    let mut diagnostics = Vec::new();
    Context::default()
        .keymap_from_names(&mut diagnostics, None, None, Some(&groups), None)
        .format()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskrust_protocol::keys::{KEY_ALT_GR, KEY_RETURN, KEY_SHIFT_L};
    use kbvm::xkb::rmlvo::Group;

    /// Compile a layout from the system's XKB data and round-trip it through
    /// text, as a compositor does. `None` when the data is not installed.
    fn layout(name: &str) -> Option<KeyIndex> {
        if !std::path::Path::new("/usr/share/X11/xkb/symbols")
            .join(name)
            .exists()
        {
            return None;
        }
        let groups = [Group {
            layout: name,
            variant: "",
        }];
        let mut diags = Vec::new();
        let compiled =
            Context::default().keymap_from_names(&mut diags, None, None, Some(&groups), None);
        let text = compiled.format().to_string();
        let keymap = keymap_from_text(text.as_bytes()).expect("re-parse");
        Some(key_index(&keymap, 8))
    }

    fn entry(index: &KeyIndex, ch: char) -> KeyEntry {
        *index
            .entries(u32::from(ch))
            .iter()
            .find(|e| e.group == 0)
            .unwrap_or_else(|| panic!("no {ch}"))
    }

    #[test]
    fn us_layout() {
        let Some(us) = layout("us") else { return };
        // evdev KEY_A = 30, KEY_2 = 3.
        assert_eq!(
            entry(&us, 'a'),
            KeyEntry {
                code: 30,
                need: 0,
                group: 0,
                caps_sensitive: true
            }
        );
        assert_eq!(
            entry(&us, 'A'),
            KeyEntry {
                code: 30,
                need: NEED_SHIFT,
                group: 0,
                caps_sensitive: true
            }
        );
        assert_eq!(
            entry(&us, '@'),
            KeyEntry {
                code: 3,
                need: NEED_SHIFT,
                group: 0,
                caps_sensitive: false
            }
        );
        assert_eq!(us.plain(KEY_SHIFT_L), Some(42));
        assert_eq!(us.plain(KEY_RETURN), Some(28));
    }

    #[test]
    fn spanish_layout_alt_gr() {
        let Some(es) = layout("es") else { return };
        // '@' is on AltGr+2 (and AltGr+Q): every way needs AltGr.
        let at = es.entries(u32::from('@'));
        assert!(
            at.iter().any(|e| e.code == 3 && e.need == NEED_ALT_GR),
            "{at:?}"
        );
        assert!(at.iter().all(|e| e.need & NEED_ALT_GR != 0));
        assert_eq!(entry(&es, '€').need, NEED_ALT_GR); // AltGr+e
        assert_eq!(entry(&es, 'ñ').code, 39); // KEY_SEMICOLON position
        assert!(es.plain(KEY_ALT_GR).is_some());
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(keymap_from_text(b"not a keymap").is_err());
    }
}
