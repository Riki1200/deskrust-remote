//! The server layout the GUI edits: a grid of computer names, as the C++
//! GUI's `ServerConfig` stores it (`[internalConfig]` `screens` array plus
//! `server/gridWidth` and `server/gridHeight`), and the server
//! configuration text generated from it.

use crate::editor::{SettingsEditor, Value};
use crate::settings::{ComputerSettings, Settings};
use deskflow_protocol::keys::modifier_id;
use deskflow_protocol::options::corner;

/// C++ `kServerGridWidth` and `kServerGridHeight`.
pub const DEFAULT_COLUMNS: usize = 5;
pub const DEFAULT_ROWS: usize = 3;
/// C++ `serverDefaultIndex`: the middle of the default grid.
const SERVER_DEFAULT_INDEX: usize = 7;
/// Upper bound on the grid, so a corrupt file cannot make us allocate a lot.
const MAX_SIDE: usize = 32;

/// A grid of computer names; an empty name is an empty cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    columns: usize,
    rows: usize,
    cells: Vec<String>,
}

impl Default for Layout {
    fn default() -> Self {
        Self::new(DEFAULT_COLUMNS, DEFAULT_ROWS)
    }
}

/// C++ `neighbourDirs`, in the order the links are written.
const NEIGHBOURS: [(isize, isize, &str); 4] = [
    (1, 0, "right"),
    (-1, 0, "left"),
    (0, -1, "up"),
    (0, 1, "down"),
];

impl Layout {
    #[must_use]
    pub fn new(columns: usize, rows: usize) -> Self {
        let columns = columns.clamp(1, MAX_SIDE);
        let rows = rows.clamp(1, MAX_SIDE);
        Self {
            columns,
            rows,
            cells: vec![String::new(); columns * rows],
        }
    }

    /// The layout stored in `settings`, with this computer (`server_name`)
    /// placed in the middle when it is missing and that cell is free, as
    /// C++ `ServerConfig::addClient` / `fixNoServer` do.
    #[must_use]
    pub fn load(settings: &Settings, server_name: &str) -> Self {
        let int = |key: &str, default: usize| {
            settings
                .value(key)
                .map(|v| v.as_int())
                .and_then(|v| usize::try_from(v).ok())
                .filter(|&v| v > 0)
                .unwrap_or(default)
        };
        let mut layout = Self::new(
            int("server/gridWidth", DEFAULT_COLUMNS),
            int("server/gridHeight", DEFAULT_ROWS),
        );
        let count = int("internalConfig/screens/size", 0).min(layout.cells.len());
        for (i, cell) in layout.cells.iter_mut().take(count).enumerate() {
            // QSettings arrays are 1-based on disk.
            if let Some(v) = settings.value(&format!("internalConfig/screens/{}/name", i + 1)) {
                *cell = v.as_string();
            }
        }
        layout.ensure_server(server_name);
        layout
    }

    fn ensure_server(&mut self, name: &str) {
        if name.is_empty() || self.position(name).is_some() {
            return;
        }
        let mid = if self.cells.len() > SERVER_DEFAULT_INDEX {
            SERVER_DEFAULT_INDEX
        } else {
            self.cells.len() / 2
        };
        if self.cells[mid].is_empty() {
            self.cells[mid] = name.to_owned();
        } else if let Some(free) = self.cells.iter().position(String::is_empty) {
            self.cells[free] = name.to_owned();
        }
    }

    #[must_use]
    pub fn columns(&self) -> usize {
        self.columns
    }

    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows
    }

    #[must_use]
    pub fn get(&self, column: usize, row: usize) -> &str {
        self.index(column, row)
            .map_or("", |i| self.cells[i].as_str())
    }

    fn index(&self, column: usize, row: usize) -> Option<usize> {
        (column < self.columns && row < self.rows).then(|| row * self.columns + column)
    }

    /// Put `name` in a cell (empty to clear it). A name already elsewhere
    /// in the grid moves.
    pub fn set(&mut self, column: usize, row: usize, name: &str) {
        let Some(i) = self.index(column, row) else {
            return;
        };
        if !name.is_empty() {
            for c in &mut self.cells {
                if c.eq_ignore_ascii_case(name) {
                    c.clear();
                }
            }
        }
        self.cells[i] = name.to_owned();
    }

    /// Swap two cells (drag and drop in the editor).
    pub fn swap(&mut self, a: (usize, usize), b: (usize, usize)) {
        if let (Some(i), Some(j)) = (self.index(a.0, a.1), self.index(b.0, b.1)) {
            self.cells.swap(i, j);
        }
    }

    /// Cell of `name`, ignoring case as the server does.
    #[must_use]
    pub fn position(&self, name: &str) -> Option<(usize, usize)> {
        self.cells
            .iter()
            .position(|c| !c.is_empty() && c.eq_ignore_ascii_case(name))
            .map(|i| (i % self.columns, i / self.columns))
    }

    /// Put `name` in the first free cell next to an occupied one, else any
    /// free cell (C++ `ComputerList::addComputerByPriority`, simplified).
    /// Returns false when the grid is full or the name is already there.
    pub fn add(&mut self, name: &str) -> bool {
        if name.is_empty() || self.position(name).is_some() {
            return false;
        }
        let next_to_someone = (0..self.cells.len()).find(|&i| {
            self.cells[i].is_empty()
                && NEIGHBOURS
                    .iter()
                    .filter_map(|&(dx, dy, _)| self.adjacent(i, dx, dy))
                    .any(|j| !self.cells[j].is_empty())
        });
        match next_to_someone.or_else(|| self.cells.iter().position(String::is_empty)) {
            Some(i) => {
                self.cells[i] = name.to_owned();
                true
            }
            None => false,
        }
    }

    /// The computers in the grid, in cell order.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.cells
            .iter()
            .filter(|c| !c.is_empty())
            .map(String::as_str)
    }

    /// C++ `ServerConfig::adjacentComputerIndex`.
    fn adjacent(&self, i: usize, dx: isize, dy: isize) -> Option<usize> {
        if (dx > 0 && (i + 1).is_multiple_of(self.columns))
            || (dx < 0 && i.is_multiple_of(self.columns))
        {
            return None;
        }
        let pos = isize::try_from(i).ok()? + dx + dy * isize::try_from(self.columns).ok()?;
        usize::try_from(pos).ok().filter(|&p| p < self.cells.len())
    }

    /// Resize, keeping each computer at its column and row when it still
    /// fits; computers that fall outside move to free cells.
    pub fn resize(&mut self, columns: usize, rows: usize) {
        let mut next = Self::new(columns, rows);
        let mut homeless = Vec::new();
        for (i, name) in self.cells.iter().enumerate() {
            if name.is_empty() {
                continue;
            }
            match next.index(i % self.columns, i / self.columns) {
                Some(j) => next.cells[j] = name.clone(),
                None => homeless.push(name.clone()),
            }
        }
        for name in homeless {
            next.add(&name);
        }
        *self = next;
    }

    /// Store the grid: `server/gridWidth`, `server/gridHeight` and the
    /// `internalConfig/screens` array. Hotkeys stored next to it are kept.
    pub fn save(&self, editor: &mut SettingsEditor) {
        editor.set("server/gridWidth", Value::Int(self.columns as i64));
        editor.set("server/gridHeight", Value::Int(self.rows as i64));
        editor.remove_group("internalConfig/screens");
        for (i, name) in self.cells.iter().enumerate() {
            editor.set(
                &format!("internalConfig/screens/{}/name", i + 1),
                name.as_str(),
            );
        }
        editor.set(
            "internalConfig/screens/size",
            Value::Int(self.cells.len() as i64),
        );
    }

    /// The server configuration file, as C++ `operator<<(QTextStream&,
    /// ServerConfig)` writes it: the links, then `options` holding the
    /// given lines (hotkeys and rules) verbatim.
    #[must_use]
    pub fn server_config_text(&self, options: &str) -> String {
        let mut out = String::from("section: links\n");
        for (i, name) in self.cells.iter().enumerate() {
            if name.is_empty() {
                continue;
            }
            out.push_str(&format!("\t{name}:\n"));
            for &(dx, dy, dir) in &NEIGHBOURS {
                if let Some(j) = self.adjacent(i, dx, dy) {
                    if !self.cells[j].is_empty() {
                        out.push_str(&format!("\t\t{dir} = {}\n", self.cells[j]));
                    }
                }
            }
        }
        out.push_str("end\n\nsection: options\n");
        for line in options.lines().filter(|l| !l.trim().is_empty()) {
            out.push('\t');
            out.push_str(line.trim());
            out.push('\n');
        }
        out.push_str("end\n\n");
        out
    }
}

/// The lines inside `section: options` of a server configuration file, so
/// a regenerated file keeps the hotkeys and rules the user had.
#[must_use]
pub fn options_section(text: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        let t = line.trim();
        if !inside {
            inside = t
                .strip_prefix("section:")
                .is_some_and(|n| n.trim() == "options");
            continue;
        }
        if t == "end" {
            break;
        }
        if !t.is_empty() {
            out.push_str(t);
            out.push('\n');
        }
    }
    out
}

/// Modifier setting value (`shift`, `ctrl`, ...) for a `modifier_id`.
#[must_use]
pub fn modifier_setting(id: i32) -> &'static str {
    match id {
        modifier_id::SHIFT => "shift",
        modifier_id::CONTROL => "ctrl",
        modifier_id::ALT => "alt",
        modifier_id::META => "meta",
        modifier_id::SUPER => "super",
        modifier_id::ALT_GR => "altgr",
        modifier_id::NONE => "none",
        _ => "",
    }
}

impl ComputerSettings {
    /// Defaults for a computer that has no `[computer_<name>]` group yet.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            aliases: Vec::new(),
            half_duplex_caps_lock: false,
            half_duplex_num_lock: false,
            half_duplex_scroll_lock: false,
            xtest_xinerama_unaware: false,
            switch_corner_size: 0,
            weak_x11_focus: false,
            switch_corners: corner::NONE,
            modifier_alt: modifier_id::ALT,
            modifier_alt_gr: modifier_id::ALT_GR,
            modifier_ctrl: modifier_id::CONTROL,
            modifier_meta: modifier_id::META,
            modifier_shift: modifier_id::SHIFT,
            modifier_super: modifier_id::SUPER,
        }
    }

    /// Store as `[computer_<name>]`, the keys C++ `Computer::saveSettings`
    /// writes. A modifier mapped to itself is written empty (the default).
    pub fn save(&self, editor: &mut SettingsEditor) {
        let g = format!("computer_{}", self.name);
        let key = |k: &str| format!("{g}/{k}");
        editor.set(&key("name"), self.name.as_str());
        editor.set(&key("aliases"), Value::List(self.aliases.clone()));
        editor.set(&key("halfDuplexCapsLock"), self.half_duplex_caps_lock);
        editor.set(&key("halfDuplexNumLock"), self.half_duplex_num_lock);
        editor.set(&key("halfDuplexScrollLock"), self.half_duplex_scroll_lock);
        editor.set(&key("xtestIsXineramaUnaware"), self.xtest_xinerama_unaware);
        editor.set(&key("weakX11Focus"), self.weak_x11_focus);
        editor.set(&key("switchCornerSize"), self.switch_corner_size);
        for (k, bit) in [
            ("switchCornerTopLeft", corner::TOP_LEFT),
            ("switchCornerTopRight", corner::TOP_RIGHT),
            ("switchCornerBottomLeft", corner::BOTTOM_LEFT),
            ("switchCornerBottomRight", corner::BOTTOM_RIGHT),
        ] {
            editor.set(&key(k), self.switch_corners & bit != 0);
        }
        for (k, own, v) in [
            ("modifierAlt", modifier_id::ALT, self.modifier_alt),
            ("modifierAltGr", modifier_id::ALT_GR, self.modifier_alt_gr),
            ("modifierCtrl", modifier_id::CONTROL, self.modifier_ctrl),
            ("modifierMeta", modifier_id::META, self.modifier_meta),
            ("modifierShift", modifier_id::SHIFT, self.modifier_shift),
            ("modifierSuper", modifier_id::SUPER, self.modifier_super),
        ] {
            editor.set(&key(k), if v == own { "" } else { modifier_setting(v) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ServerConfig;

    #[test]
    fn default_puts_the_server_in_the_middle() {
        let s = Settings::parse("");
        let l = Layout::load(&s, "desk");
        assert_eq!((l.columns(), l.rows()), (5, 3));
        assert_eq!(l.position("desk"), Some((2, 1)));
    }

    #[test]
    fn loads_what_the_qt_gui_stored() {
        let text = "[server]\ngridWidth=3\ngridHeight=2\n[internalConfig]\n\
                    screens\\1\\name=\nscreens\\2\\name=laptop\nscreens\\3\\name=\n\
                    screens\\4\\name=\nscreens\\5\\name=desk\nscreens\\6\\name=\nscreens\\size=6\n";
        let l = Layout::load(&Settings::parse(text), "desk");
        assert_eq!(l.get(1, 0), "laptop");
        assert_eq!(l.get(1, 1), "desk");
        assert_eq!(l.names().collect::<Vec<_>>(), ["laptop", "desk"]);
    }

    #[test]
    fn config_text_matches_the_cpp_gui_and_parses() {
        let mut l = Layout::default();
        l.set(2, 1, "desk");
        l.set(3, 1, "laptop");
        l.set(2, 0, "tv");
        let text = l.server_config_text("keystroke(alt+left) = switchInDirection(left)\n");
        assert_eq!(
            text,
            "section: links\n\
             \ttv:\n\t\tdown = desk\n\
             \tdesk:\n\t\tright = laptop\n\t\tup = tv\n\
             \tlaptop:\n\t\tleft = desk\n\
             end\n\n\
             section: options\n\
             \tkeystroke(alt+left) = switchInDirection(left)\n\
             end\n\n"
        );
        let mut ed = SettingsEditor::parse("");
        l.save(&mut ed);
        for n in ["desk", "laptop", "tv"] {
            ComputerSettings::new(n).save(&mut ed);
        }
        let settings = Settings::parse(&ed.to_text());
        let cfg = ServerConfig::parse(&text, &settings).unwrap();
        assert_eq!(
            cfg.neighbor("desk", crate::Direction::Right, 0.5)
                .map(|n| n.0),
            Some("laptop")
        );
        assert_eq!(Layout::load(&settings, "desk"), l);
    }

    #[test]
    fn no_wrap_at_row_ends() {
        let mut l = Layout::new(2, 2);
        l.set(1, 0, "a");
        l.set(0, 1, "b");
        assert!(!l.server_config_text("").contains("right = b"));
        assert!(!l.server_config_text("").contains("left = a"));
    }

    #[test]
    fn set_moves_add_and_resize() {
        let mut l = Layout::new(3, 1);
        l.set(0, 0, "a");
        l.set(2, 0, "A");
        assert_eq!(l.names().collect::<Vec<_>>(), ["A"]);
        assert!(l.add("b"));
        assert_eq!(l.position("b"), Some((1, 0)));
        assert!(!l.add("b"));
        assert!(l.add("c"));
        assert!(!l.add("d"));
        l.resize(2, 2);
        assert_eq!(l.get(1, 0), "b");
        assert_eq!(l.names().count(), 3);
        l.swap((0, 0), (1, 0));
        assert_eq!(l.get(0, 0), "b");
    }

    #[test]
    fn options_are_carried_over() {
        let text = "section: links\nend\nsection: options\n\tkeystroke(f1) = lockCursorToScreen(toggle)\n\n\tswitchDelay = 10\nend\n";
        assert_eq!(
            options_section(text),
            "keystroke(f1) = lockCursorToScreen(toggle)\nswitchDelay = 10\n"
        );
    }

    #[test]
    fn computer_settings_roundtrip() {
        let mut c = ComputerSettings::new("mac");
        c.aliases = vec!["mac.local".into()];
        c.modifier_alt = modifier_id::SUPER;
        c.switch_corners = corner::TOP_LEFT | corner::BOTTOM_RIGHT;
        c.switch_corner_size = 10;
        c.half_duplex_caps_lock = true;
        let mut ed = SettingsEditor::parse("");
        c.save(&mut ed);
        let s = Settings::parse(&ed.to_text());
        assert_eq!(s.computers(), vec![c]);
    }
}
