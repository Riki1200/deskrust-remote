//! Server layout: which computer is next to which, plus hotkey rules.
//!
//! Ported from the C++ `server/Config.cpp`. Computers, aliases and most
//! options now live in `Deskflow.conf` ([`Settings`]); the server
//! configuration text only holds:
//!
//! ```text
//! section: links
//!     alpha:
//!         right(0,50) = beta
//!         right(50,100) = gamma(0,100)
//! end
//! section: options
//!     keystroke(control+super+right) = switchInDirection(right)
//!     mousebutton(shift+3) = switchToScreen(beta)
//! end
//! ```
//!
//! `#` starts a comment anywhere on a line. Names are ASCII case-insensitive.
//!
//! Deliberate differences from the C++ parser (each one a C++ bug):
//! - computer names are checked with the GUI's rule, `[A-Za-z0-9_.-]{1,255}`
//!   (the C++ check loop never ran, so every name passed);
//! - `mousebutton(...)` and `connect(...)` rules are read (the C++ looked for
//!   `mousepress` and skipped both);
//! - global options from the settings are applied even without an options section;
//! - `switchToNextScreen` is written without `()` so the output parses back;
//! - `name junk = value` is an error instead of silently dropping a character;
//! - the line reader rejects ASCII control characters but not UTF-8 text
//!   (names are validated on their own);
//! - NaN and infinite link intervals, and mouse buttons above 255, are rejected.

use crate::settings::Settings;
use deskflow_protocol::keys::{self, ButtonId, KeyId, ModifierMask};
use deskflow_protocol::options::{OptionId, OptionValue};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

/// Side of a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Up, Self::Down];

    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Up => "up",
            Self::Down => "down",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|d| d.name() == s)
    }
}

/// Fraction `[start, end)` of an edge, both in `0.0..=1.0`, `start < end`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Interval {
    pub start: f32,
    pub end: f32,
}

impl Interval {
    pub const FULL: Self = Self {
        start: 0.0,
        end: 1.0,
    };

    fn overlaps(self, o: Self) -> bool {
        (self.start >= o.start && self.start < o.end)
            || (self.end > o.start && self.end <= o.end)
            || (o.start >= self.start && o.start < self.end)
            || (o.end > self.start && o.end <= self.end)
    }

    fn contains(self, x: f32) -> bool {
        x >= self.start && x < self.end
    }

    /// Position on the edge to position within the interval.
    fn transform(self, x: f32) -> f32 {
        (x - self.start) / (self.end - self.start)
    }

    fn inverse_transform(self, x: f32) -> f32 {
        x * (self.end - self.start) + self.start
    }

    fn format(self) -> String {
        if self == Self::FULL {
            String::new()
        } else {
            // same rounding as the C++ `(int)(x * 100 + 0.5)`
            let pct = |v: f32| (v * 100.0 + 0.5) as i32;
            format!("({},{})", pct(self.start), pct(self.end))
        }
    }
}

/// One edge of a screen leading to another screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub side: Direction,
    pub from: Interval,
    /// Destination as written: a canonical name or an alias.
    pub to: String,
    pub to_interval: Interval,
}

/// When a rule fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Condition {
    Keystroke {
        key: KeyId,
        mask: ModifierMask,
    },
    MouseButton {
        button: ButtonId,
        mask: ModifierMask,
    },
    /// A client connected; empty name means any client.
    Connect {
        computer: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    On,
    Toggle,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Toggle => "toggle",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [Self::Off, Self::On, Self::Toggle]
            .into_iter()
            .find(|m| m.name() == s)
    }
}

/// Target screens of a synthesized keystroke.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Targets {
    /// The screen that has the cursor.
    Active,
    /// Every screen (`*`).
    All,
    /// These canonical names.
    Screens(BTreeSet<String>),
}

/// What a rule does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Key {
        key: KeyId,
        mask: ModifierMask,
        targets: Targets,
        press: bool,
    },
    MouseButton {
        button: ButtonId,
        mask: ModifierMask,
        press: bool,
    },
    SwitchToScreen(String),
    SwitchInDirection(Direction),
    SwitchToNextScreen,
    LockCursorToScreen(Mode),
    RestartServer,
    /// `screens` empty means every screen (the C++ server treats an empty
    /// list and `*` alike).
    KeyboardBroadcast {
        mode: Mode,
        screens: BTreeSet<String>,
    },
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key {
                key,
                mask,
                targets,
                press,
            } => {
                let ty = if *press { "keyDown" } else { "keyUp" };
                let k = keys::format_key(*key, *mask);
                match targets {
                    Targets::Active => write!(f, "{ty}({k})"),
                    Targets::All => write!(f, "{ty}({k},*)"),
                    Targets::Screens(s) => write!(f, "{ty}({k},{})", join(s)),
                }
            }
            Self::MouseButton {
                button,
                mask,
                press,
            } => {
                let ty = if *press { "mouseDown" } else { "mouseUp" };
                write!(f, "{ty}({})", format_button(*button, *mask))
            }
            Self::SwitchToScreen(s) => write!(f, "switchToScreen({s})"),
            Self::SwitchInDirection(d) => write!(f, "switchInDirection({})", d.name()),
            Self::SwitchToNextScreen => f.write_str("switchToNextScreen"),
            Self::LockCursorToScreen(m) => write!(f, "lockCursorToScreen({})", m.name()),
            Self::RestartServer => f.write_str("restartServer(restart)"),
            Self::KeyboardBroadcast { mode, screens } => {
                if screens.is_empty() {
                    write!(f, "keyboardBroadcast({})", mode.name())
                } else {
                    write!(f, "keyboardBroadcast({},{})", mode.name(), join(screens))
                }
            }
        }
    }
}

impl fmt::Display for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Keystroke { key, mask } => {
                write!(f, "keystroke({})", keys::format_key(*key, *mask))
            }
            Self::MouseButton { button, mask } => {
                write!(f, "mousebutton({})", format_button(*button, *mask))
            }
            Self::Connect { computer } => write!(f, "connect({computer})"),
        }
    }
}

fn format_button(button: ButtonId, mask: ModifierMask) -> String {
    let mods = keys::format_key(keys::KEY_NONE, mask);
    if mods.is_empty() {
        button.to_string()
    } else {
        format!("{mods}+{button}")
    }
}

fn join(names: &BTreeSet<String>) -> String {
    names
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(":")
}

/// A hotkey or event rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub condition: Condition,
    pub activate: Vec<Action>,
    pub deactivate: Vec<Action>,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} = ", self.condition)?;
        let list = |v: &[Action]| {
            v.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        f.write_str(&list(&self.activate))?;
        if !self.deactivate.is_empty() {
            write!(f, "; {}", list(&self.deactivate))?;
        }
        Ok(())
    }
}

/// A screen and what surrounds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub name: String,
    /// Sorted by side, then interval start.
    pub links: Vec<Link>,
    /// Per-screen options; the first value set for an id wins (C++ `map::insert`).
    pub options: BTreeMap<OptionId, OptionValue>,
}

/// A parse error, with the 1-based line it was found on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ConfigError {}

/// ASCII case-insensitive key, like the C++ `CaselessCmp` maps.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Caseless(String);

impl Caseless {
    fn new(s: &str) -> Self {
        Self(s.to_ascii_lowercase())
    }
}

/// The complete server layout.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServerConfig {
    screens: BTreeMap<Caseless, Screen>,
    /// Every name and alias to its canonical name.
    names: BTreeMap<Caseless, String>,
    pub global_options: BTreeMap<OptionId, OptionValue>,
    pub rules: Vec<Rule>,
    /// Sections the C++ no longer reads (`screens`, `aliases`) were present.
    pub warnings: Vec<String>,
}

/// Same rule as the GUI's `ComputerNameValidator` (`^[\w._-]{0,255}$`, where
/// Qt's `\w` is ASCII), minus the empty name. Anything the GUI could save is
/// accepted, and nothing that would break the config syntax (spaces, `:`,
/// `#`, parentheses) gets through.
pub fn is_valid_screen_name(name: &str) -> bool {
    (1..=255).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'-'))
}

impl ServerConfig {
    /// Empty layout with the screens and options from `settings`.
    ///
    /// # Errors
    /// A screen name is invalid or used twice (aliases included).
    pub fn from_settings(settings: &Settings) -> Result<Self, ConfigError> {
        let mut cfg = Self::default();
        for c in settings.computers() {
            let err = |message: String| ConfigError { line: 0, message };
            if !is_valid_screen_name(&c.name) {
                return Err(err(format!("invalid computer name \"{}\"", c.name)));
            }
            if !cfg.add_screen(&c.name) {
                return Err(err(format!("duplicate computer name \"{}\"", c.name)));
            }
            for alias in &c.aliases {
                // the C++ silently ignores an alias that is already taken
                cfg.names
                    .entry(Caseless::new(alias))
                    .or_insert_with(|| c.name.clone());
            }
            for (id, v) in c.options() {
                cfg.add_option(Some(&c.name), id, v);
            }
        }
        for (id, v) in settings.server().global_options() {
            cfg.add_option(None, id, v);
        }
        Ok(cfg)
    }

    /// Parse the server configuration text on top of `settings`.
    ///
    /// # Errors
    /// The first syntax or consistency error, with its line number.
    pub fn parse(text: &str, settings: &Settings) -> Result<Self, ConfigError> {
        let mut cfg = Self::from_settings(settings)?;
        let mut lines = Lines::new(text);
        while let Some(line) = lines.next()? {
            let Some(rest) = line.strip_prefix("section:") else {
                return Err(lines.error("found data outside section"));
            };
            let name = rest.trim_start_matches([' ', '\t']);
            if name.is_empty() {
                return Err(lines.error("section name is missing"));
            }
            if name.contains([' ', '\t']) {
                return Err(lines.error("unexpected data after section name"));
            }
            match name {
                "links" => cfg.read_links(&mut lines)?,
                "options" => cfg.read_options(&mut lines)?,
                "screens" | "aliases" => {
                    cfg.warnings.push(format!(
                        "section \"{name}\" is ignored: it moved to the general settings"
                    ));
                    lines.skip_section(name)?;
                }
                other => return Err(lines.error(format!("unknown section name \"{other}\""))),
            }
        }
        Ok(cfg)
    }

    fn add_screen(&mut self, name: &str) -> bool {
        let key = Caseless::new(name);
        if self.names.contains_key(&key) {
            return false;
        }
        self.names.insert(key.clone(), name.to_owned());
        self.screens.insert(
            key,
            Screen {
                name: name.to_owned(),
                links: Vec::new(),
                options: BTreeMap::new(),
            },
        );
        true
    }

    fn add_option(&mut self, screen: Option<&str>, id: OptionId, value: OptionValue) {
        let map = match screen {
            None => &mut self.global_options,
            Some(name) => match self.screens.get_mut(&Caseless::new(name)) {
                Some(s) => &mut s.options,
                None => return,
            },
        };
        map.entry(id).or_insert(value);
    }

    /// Canonical name for a name or alias.
    pub fn canonical_name(&self, name: &str) -> Option<&str> {
        self.names.get(&Caseless::new(name)).map(String::as_str)
    }

    pub fn is_screen(&self, name: &str) -> bool {
        self.canonical_name(name).is_some()
    }

    fn is_canonical(&self, name: &str) -> bool {
        self.canonical_name(name)
            .is_some_and(|c| c.eq_ignore_ascii_case(name))
    }

    /// Screens in case-insensitive name order.
    pub fn screens(&self) -> impl Iterator<Item = &Screen> {
        self.screens.values()
    }

    pub fn screen(&self, name: &str) -> Option<&Screen> {
        self.screens.get(&Caseless::new(self.canonical_name(name)?))
    }

    /// Options for a screen, with globals for ids the screen does not set.
    pub fn effective_options(&self, name: &str) -> BTreeMap<OptionId, OptionValue> {
        let mut out = self.global_options.clone();
        if let Some(s) = self.screen(name) {
            out.extend(s.options.iter().map(|(k, v)| (*k, *v)));
        }
        out
    }

    /// Add a link. Fails if the source is unknown or the interval overlaps
    /// another link on that side (an identical interval is replaced).
    pub fn connect(
        &mut self,
        from: &str,
        side: Direction,
        from_iv: Interval,
        to: &str,
        to_iv: Interval,
    ) -> bool {
        let Some(canonical) = self.canonical_name(from).map(Caseless::new) else {
            return false;
        };
        let Some(screen) = self.screens.get_mut(&canonical) else {
            return false;
        };
        let same = |l: &Link| l.side == side && l.from == from_iv;
        if !screen.links.iter().any(same)
            && screen
                .links
                .iter()
                .any(|l| l.side == side && l.from.overlaps(from_iv))
        {
            return false;
        }
        screen.links.retain(|l| !same(l));
        screen.links.push(Link {
            side,
            from: from_iv,
            to: to.to_owned(),
            to_interval: to_iv,
        });
        screen.links.sort_by(|a, b| {
            a.side
                .cmp(&b.side)
                .then(a.from.start.total_cmp(&b.from.start))
        });
        true
    }

    /// Screen reached by leaving `from` through `side` at `position`
    /// (0.0 to 1.0 along the edge), and the position on the destination edge.
    pub fn neighbor(&self, from: &str, side: Direction, position: f32) -> Option<(&str, f32)> {
        let link = self
            .screen(from)?
            .links
            .iter()
            .find(|l| l.side == side && l.from.contains(position))?;
        let out = link
            .to_interval
            .inverse_transform(link.from.transform(position));
        Some((self.canonical_name(&link.to)?, out))
    }

    /// Whether any link on `side` overlaps `[start, end)`.
    pub fn has_neighbor(&self, from: &str, side: Direction, start: f32, end: f32) -> bool {
        let probe = Interval { start, end };
        self.screen(from).is_some_and(|s| {
            s.links
                .iter()
                .any(|l| l.side == side && l.from.overlaps(probe))
        })
    }

    /// True if a rule can turn screen locking on (C++ `hasLockToComputerAction`).
    pub fn has_lock_to_screen_action(&self) -> bool {
        self.rules.iter().any(|r| {
            r.activate
                .iter()
                .chain(&r.deactivate)
                .any(|a| matches!(a, Action::LockCursorToScreen(m) if *m != Mode::Off))
        })
    }

    fn read_links(&mut self, lines: &mut Lines<'_>) -> Result<(), ConfigError> {
        let mut current: Option<String> = None;
        while let Some(line) = lines.next()? {
            if line == "end" {
                return Ok(());
            }
            if let Some(name) = line.strip_suffix(':') {
                if !self.is_screen(name) {
                    return Err(lines.error(format!("unknown computer name \"{name}\"")));
                }
                if !self.is_canonical(name) {
                    return Err(lines.error("cannot use computer name alias here"));
                }
                current = Some(name.to_owned());
                continue;
            }
            let Some(src) = current.clone() else {
                return Err(lines.error("argument before first computer"));
            };
            let mut i = 0;
            let (side, src_args) = lines.name_with_args("link", line, "=", &mut i)?;
            i += 1;
            let (dst, dst_args) = lines.name_with_args("computer", line, "", &mut i)?;
            let src_iv = lines.interval(&src_args)?;
            let dst_iv = lines.interval(&dst_args)?;
            let Some(dir) = Direction::parse(&side) else {
                return Err(lines.error(format!("unknown side \"{side}\" in link")));
            };
            if !self.is_screen(&dst) {
                return Err(lines.error(format!("unknown computer name \"{dst}\"")));
            }
            if !self.connect(&src, dir, src_iv, &dst, dst_iv) {
                return Err(lines.error("overlapping range"));
            }
        }
        Err(lines.error("unexpected end of links section"))
    }

    fn read_options(&mut self, lines: &mut Lines<'_>) -> Result<(), ConfigError> {
        while let Some(line) = lines.next()? {
            if line == "end" {
                return Ok(());
            }
            // Other option lines (heartbeat = ..., etc.) now come from the settings.
            let is_rule = ["keystroke", "mousebutton", "connect"]
                .iter()
                .any(|p| line.starts_with(p));
            if is_rule {
                let rule = self.parse_rule(lines, line)?;
                self.rules.push(rule);
            }
        }
        Err(lines.error("unexpected end of options section"))
    }

    /// `condition(args) = action, action; action, action`
    fn parse_rule(&self, lines: &Lines<'_>, line: &str) -> Result<Rule, ConfigError> {
        let at = |i: usize| line.as_bytes().get(i).copied();
        let mut i = 0;
        let (name, name_args) = lines.name_with_args("name", line, "=", &mut i)?;
        i += 1;
        let mut rule = Rule {
            condition: self.parse_condition(lines, &name, &name_args)?,
            activate: Vec::new(),
            deactivate: Vec::new(),
        };

        let (value, args) = lines.name_with_args("value", line, ",;\n", &mut i)?;
        if !value.is_empty() || at(i) != Some(b';') {
            self.parse_action(lines, &value, &args, &mut rule, true)?;
        }
        while i < line.len() && at(i) != Some(b';') {
            i += 1;
            let (value, args) = lines.name_with_args("value", line, ",;\n", &mut i)?;
            self.parse_action(lines, &value, &args, &mut rule, true)?;
        }
        if at(i) == Some(b';') {
            // allow a trailing ';'
            match find_not_of(line, i + 1, " \t") {
                None => i = line.len(),
                Some(j) => i = j - 1,
            }
            while i < line.len() {
                i += 1;
                let (value, args) = lines.name_with_args("value", line, ",\n", &mut i)?;
                self.parse_action(lines, &value, &args, &mut rule, false)?;
            }
        }
        Ok(rule)
    }

    fn parse_condition(
        &self,
        lines: &Lines<'_>,
        name: &str,
        args: &[String],
    ) -> Result<Condition, ConfigError> {
        match name {
            "keystroke" => {
                let [arg] = args else {
                    return Err(lines.error("syntax for condition: keystroke(modifiers+key)"));
                };
                let (key, mask) = lines.keystroke(arg)?;
                Ok(Condition::Keystroke { key, mask })
            }
            "mousebutton" => {
                let [arg] = args else {
                    return Err(lines.error("syntax for condition: mousebutton(modifiers+button)"));
                };
                let (button, mask) = lines.mouse(arg)?;
                Ok(Condition::MouseButton { button, mask })
            }
            "connect" => {
                let [arg] = args else {
                    return Err(lines.error("syntax for condition: connect([computer])"));
                };
                let computer = self.optional_screen(lines, arg, "connect")?;
                Ok(Condition::Connect { computer })
            }
            other => Err(lines.error(format!("unknown argument \"{other}\""))),
        }
    }

    /// Canonical name for `arg`, or empty if `arg` is empty.
    fn optional_screen(
        &self,
        lines: &Lines<'_>,
        arg: &str,
        what: &str,
    ) -> Result<String, ConfigError> {
        if arg.is_empty() {
            return Ok(String::new());
        }
        self.canonical_name(arg)
            .map(str::to_owned)
            .ok_or_else(|| lines.error(format!("unknown computer name \"{arg}\" in {what}")))
    }

    /// `name1:name2`, `*` for all.
    fn parse_screens(&self, lines: &Lines<'_>, s: &str) -> Result<BTreeSet<String>, ConfigError> {
        let mut out = BTreeSet::new();
        for raw in s.split(':').map(|n| n.trim_matches([' ', '\t'])) {
            if raw == "*" {
                out.insert("*".to_owned());
            } else if !raw.is_empty() {
                let name = self
                    .canonical_name(raw)
                    .ok_or_else(|| lines.error(format!("unknown computer name \"{raw}\"")))?;
                out.insert(name.to_owned());
            }
        }
        Ok(out)
    }

    fn parse_action(
        &self,
        lines: &Lines<'_>,
        name: &str,
        args: &[String],
        rule: &mut Rule,
        activate: bool,
    ) -> Result<(), ConfigError> {
        let push = |rule: &mut Rule, a: Action, activate: bool| {
            if activate {
                rule.activate.push(a);
            } else {
                rule.deactivate.push(a);
            }
        };
        let action = match name {
            "keystroke" | "keyDown" | "keyUp" => {
                let (key_arg, targets) = match args {
                    [k] => (k, Targets::Active),
                    [k, screens] => {
                        let set = self.parse_screens(lines, screens)?;
                        let t = if set.contains("*") {
                            Targets::All
                        } else if set.is_empty() {
                            Targets::Active
                        } else {
                            Targets::Screens(set)
                        };
                        (k, t)
                    }
                    _ => {
                        return Err(
                            lines.error("syntax for action: keystroke(modifiers+key[,computers])")
                        );
                    }
                };
                let (key, mask) = lines.keystroke(key_arg)?;
                if name == "keystroke" {
                    // press on activation, release on deactivation, wherever it was written
                    let press = Action::Key {
                        key,
                        mask,
                        targets: targets.clone(),
                        press: true,
                    };
                    push(rule, press, true);
                    push(
                        rule,
                        Action::Key {
                            key,
                            mask,
                            targets,
                            press: false,
                        },
                        false,
                    );
                    return Ok(());
                }
                Action::Key {
                    key,
                    mask,
                    targets,
                    press: name == "keyDown",
                }
            }
            "mousebutton" | "mouseDown" | "mouseUp" => {
                let [arg] = args else {
                    return Err(lines.error("syntax for action: mousebutton(modifiers+button)"));
                };
                let (button, mask) = lines.mouse(arg)?;
                if name == "mousebutton" {
                    push(
                        rule,
                        Action::MouseButton {
                            button,
                            mask,
                            press: true,
                        },
                        true,
                    );
                    push(
                        rule,
                        Action::MouseButton {
                            button,
                            mask,
                            press: false,
                        },
                        false,
                    );
                    return Ok(());
                }
                Action::MouseButton {
                    button,
                    mask,
                    press: name == "mouseDown",
                }
            }
            "switchToScreen" => {
                let [arg] = args else {
                    return Err(lines.error("syntax for action: switchToScreen(name)"));
                };
                Action::SwitchToScreen(self.optional_screen(lines, arg, "switchToScreen")?)
            }
            "switchInDirection" => {
                let [arg] = args else {
                    return Err(
                        lines.error("syntax for action: switchInDirection(<left|right|up|down>)")
                    );
                };
                let dir = Direction::parse(arg).ok_or_else(|| {
                    lines.error(format!("unknown direction \"{arg}\" in switchInDirection"))
                })?;
                Action::SwitchInDirection(dir)
            }
            "switchToNextScreen" => {
                // `()` is accepted too: older versions wrote it that way
                if !(args.is_empty() || matches!(args, [a] if a.is_empty())) {
                    return Err(lines.error("syntax for action: switchToNextScreen"));
                }
                Action::SwitchToNextScreen
            }
            "lockCursorToScreen" => {
                let mode = match args {
                    [] => Mode::Toggle,
                    [m] => Mode::parse(m).ok_or_else(|| {
                        lines.error("syntax for action: lockCursorToScreen([{off|on|toggle}])")
                    })?,
                    _ => {
                        return Err(
                            lines.error("syntax for action: lockCursorToScreen([{off|on|toggle}])")
                        );
                    }
                };
                Action::LockCursorToScreen(mode)
            }
            "restartServer" => {
                if !(args.is_empty() || matches!(args, [a] if a == "restart")) {
                    return Err(lines.error("syntax for action: restartServer([{restart}])"));
                }
                Action::RestartServer
            }
            "keyboardBroadcast" => {
                let syntax = "syntax for action: keyboardBroadcast([{off|on|toggle}[,computers]])";
                let mode = match args.first() {
                    None => Mode::Toggle,
                    Some(m) => Mode::parse(m).ok_or_else(|| lines.error(syntax))?,
                };
                if args.len() > 2 {
                    return Err(lines.error(syntax));
                }
                let mut screens = match args.get(1) {
                    Some(s) => self.parse_screens(lines, s)?,
                    None => BTreeSet::new(),
                };
                if screens.contains("*") {
                    screens.clear();
                }
                Action::KeyboardBroadcast { mode, screens }
            }
            other => return Err(lines.error(format!("unknown action argument \"{other}\""))),
        };
        push(rule, action, activate);
        Ok(())
    }
}

impl fmt::Display for ServerConfig {
    /// Same layout as the C++ `operator<<`, without the `address` line
    /// (the address comes from the settings).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut out = String::from("section: links\n");
        for s in self.screens.values() {
            let _ = writeln!(out, "\t{}:", s.name);
            for l in &s.links {
                let _ = writeln!(
                    out,
                    "\t\t{}{} = {}{}",
                    l.side.name(),
                    l.from.format(),
                    l.to,
                    l.to_interval.format()
                );
            }
        }
        out.push_str("end\nsection: options\n");
        for r in &self.rules {
            let _ = writeln!(out, "\t{r}");
        }
        out.push_str("end\n");
        f.write_str(&out)
    }
}

fn find_not_of(s: &str, from: usize, set: &str) -> Option<usize> {
    s.get(from..)?
        .bytes()
        .position(|b| !set.as_bytes().contains(&b))
        .map(|p| p + from)
}

fn find_of(s: &str, from: usize, set: &str) -> Option<usize> {
    s.get(from..)?
        .bytes()
        .position(|b| set.as_bytes().contains(&b))
        .map(|p| p + from)
}

/// Line reader with the C++ `ConfigReadContext` cleanup rules.
#[derive(Debug)]
struct Lines<'a> {
    iter: std::iter::Enumerate<std::str::Lines<'a>>,
    line_no: usize,
}

impl<'a> Lines<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            iter: text.lines().enumerate(),
            line_no: 0,
        }
    }

    fn error(&self, message: impl Into<String>) -> ConfigError {
        ConfigError {
            line: self.line_no,
            message: message.into(),
        }
    }

    /// Next non-empty line: leading blanks removed, `#` comments removed,
    /// trailing blanks and `\r` removed.
    fn next(&mut self) -> Result<Option<&'a str>, ConfigError> {
        for (n, raw) in self.iter.by_ref() {
            self.line_no = n + 1;
            let mut line = raw.trim_start_matches([' ', '\t']);
            if let Some(hash) = line.find('#') {
                line = &line[..hash];
            }
            let line = line.trim_end_matches([' ', '\t', '\r']);
            if line.is_empty() {
                continue;
            }
            if let Some(bad) = line.bytes().find(|&b| b.is_ascii_control() && b != b'\t') {
                return Err(self.error(format!("invalid character {bad:#04x}")));
            }
            return Ok(Some(line));
        }
        Ok(None)
    }

    fn skip_section(&mut self, name: &str) -> Result<(), ConfigError> {
        while let Some(line) = self.next()? {
            if line == "end" {
                return Ok(());
            }
        }
        Err(self.error(format!("unexpected end of {name} section")))
    }

    /// C++ `parseNameWithArgs`: `name[(arg, ...)]` starting at `*index`,
    /// leaving `*index` on the following delimiter (or the end of the line).
    /// A `delim` containing `\n` means the delimiter is optional.
    fn name_with_args(
        &self,
        what: &str,
        line: &str,
        delim: &str,
        index: &mut usize,
    ) -> Result<(String, Vec<String>), ConfigError> {
        let need_delim = !delim.is_empty() && !delim.contains('\n');
        let first_delim = delim.chars().next().unwrap_or(' ');
        let at = |i: usize| line.as_bytes()[i];

        let Some(i) = find_not_of(line, *index, " \t") else {
            return Err(self.error(format!("missing {what}")));
        };
        let j = find_of(line, i, &format!(" \t({delim}")).unwrap_or(line.len());
        let name = line[i..j].to_owned();

        let Some(i) = find_not_of(line, j, " \t") else {
            if need_delim {
                return Err(self.error(format!("missing {first_delim}")));
            }
            *index = line.len();
            return Ok((name, Vec::new()));
        };
        if at(i) != b'(' {
            if need_delim && !delim.as_bytes().contains(&at(i)) {
                return Err(self.error(format!("expected {first_delim}")));
            }
            *index = i;
            return Ok((name, Vec::new()));
        }

        let mut args = Vec::new();
        let mut i = i + 1;
        loop {
            let Some(j) = find_of(line, i, ",)") else {
                return Err(self.error("missing )"));
            };
            args.push(line[i..j].trim_matches([' ', '\t']).to_owned());
            i = j;
            if at(i) == b')' {
                break;
            }
            i += 1;
        }
        i += 1; // eat ')'

        match find_not_of(line, i, " \t") {
            None if need_delim => Err(self.error(format!("missing {first_delim}"))),
            None => {
                *index = line.len();
                Ok((name, args))
            }
            Some(j) => {
                if need_delim && !delim.as_bytes().contains(&at(j)) {
                    return Err(self.error(format!("expected {first_delim}")));
                }
                *index = j;
                Ok((name, args))
            }
        }
    }

    /// `(start,end)` in percent, or the full edge when there are no args.
    fn interval(&self, args: &[String]) -> Result<Interval, ConfigError> {
        if args.is_empty() {
            return Ok(Interval::FULL);
        }
        let bad = || self.error(format!("invalid interval \"({})\"", args.join(",")));
        let [a, b] = args else { return Err(bad()) };
        let parse = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
        let (Some(start), Some(end)) = (parse(a), parse(b)) else {
            return Err(bad());
        };
        if !(0.0..=100.0).contains(&start) || !(0.0..=100.0).contains(&end) || start >= end {
            return Err(bad());
        }
        Ok(Interval {
            start: (start / 100.0) as f32,
            end: (end / 100.0) as f32,
        })
    }

    fn keystroke(&self, s: &str) -> Result<(KeyId, ModifierMask), ConfigError> {
        let (mask, rest) =
            keys::parse_modifiers(s).ok_or_else(|| self.error("unable to parse key modifiers"))?;
        let key = keys::parse_key(rest).ok_or_else(|| self.error("unable to parse key"))?;
        if key == keys::KEY_NONE && mask == 0 {
            return Err(self.error("missing key and/or modifiers in keystroke"));
        }
        Ok((key, mask))
    }

    fn mouse(&self, s: &str) -> Result<(ButtonId, ModifierMask), ConfigError> {
        let (mask, rest) = keys::parse_modifiers(s)
            .ok_or_else(|| self.error("unable to parse button modifiers"))?;
        if rest.is_empty() {
            return Err(self.error("invalid button"));
        }
        let button: ButtonId = rest
            .parse()
            .map_err(|_| self.error("unable to parse button"))?;
        if button == 0 {
            return Err(self.error("invalid button"));
        }
        Ok((button, mask))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskflow_protocol::keys::{KEY_DELETE, KEY_F1, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_SUPER};
    use deskflow_protocol::options;

    fn settings() -> Settings {
        Settings::parse(
            "[computer_alpha]\nname=alpha\naliases=alpha.lan\n\
             [computer_beta]\nname=Beta\n\
             [computer_gamma]\nname=gamma\nhalfDuplexCapsLock=true\n\
             [server]\nenableHeartbeat=true\nheartbeat=1500\n",
        )
    }

    fn parse(text: &str) -> Result<ServerConfig, ConfigError> {
        ServerConfig::parse(text, &settings())
    }

    const LAYOUT: &str = "\
section: links
    alpha:
        right(0,50) = beta   # comment
        right(50,100) = gamma(0,100)
    beta:
        left = alpha.lan
    gamma:
        left=alpha(25,75)
end
section: options
    heartbeat = 1000
    keystroke(control+super+right) = switchInDirection(right)
    keystroke(shift+F1) = switchToScreen(gamma), lockCursorToScreen(on); lockCursorToScreen(off)
    mousebutton(alt+3) = switchToNextScreen
    connect(BETA) = keystroke(control+alt+Delete,alpha:gamma)
    keystroke(super+b) = keyboardBroadcast(toggle,*)
end
";

    #[test]
    fn parses_links_and_neighbors() {
        let cfg = parse(LAYOUT).unwrap();
        assert_eq!(
            cfg.neighbor("alpha", Direction::Right, 0.25),
            Some(("Beta", 0.5))
        );
        assert_eq!(
            cfg.neighbor("ALPHA", Direction::Right, 0.75),
            Some(("gamma", 0.5))
        );
        assert_eq!(cfg.neighbor("alpha", Direction::Left, 0.5), None);
        assert_eq!(
            cfg.neighbor("beta", Direction::Left, 0.1).map(|n| n.0),
            Some("alpha")
        );
        let (to, pos) = cfg.neighbor("gamma", Direction::Left, 0.5).unwrap();
        assert_eq!(to, "alpha");
        assert!((pos - 0.5).abs() < 1e-6);
        assert!(cfg.has_neighbor("alpha", Direction::Right, 0.4, 0.6));
        assert!(!cfg.has_neighbor("alpha", Direction::Up, 0.0, 1.0));
    }

    #[test]
    fn parses_rules() {
        let cfg = parse(LAYOUT).unwrap();
        assert_eq!(cfg.rules.len(), 5);
        assert_eq!(
            cfg.rules[0].condition,
            Condition::Keystroke {
                key: keys::KEY_RIGHT,
                mask: MOD_CONTROL | MOD_SUPER
            }
        );
        assert_eq!(
            cfg.rules[0].activate,
            vec![Action::SwitchInDirection(Direction::Right)]
        );

        let r = &cfg.rules[1];
        assert_eq!(
            r.condition,
            Condition::Keystroke {
                key: KEY_F1,
                mask: MOD_SHIFT
            }
        );
        assert_eq!(
            r.activate,
            vec![
                Action::SwitchToScreen("gamma".into()),
                Action::LockCursorToScreen(Mode::On)
            ]
        );
        assert_eq!(r.deactivate, vec![Action::LockCursorToScreen(Mode::Off)]);
        assert!(cfg.has_lock_to_screen_action());

        assert_eq!(
            cfg.rules[2].condition,
            Condition::MouseButton {
                button: 3,
                mask: MOD_ALT
            }
        );
        assert_eq!(cfg.rules[2].activate, vec![Action::SwitchToNextScreen]);

        let r = &cfg.rules[3];
        assert_eq!(
            r.condition,
            Condition::Connect {
                computer: "Beta".into()
            }
        );
        let screens: BTreeSet<String> = ["alpha".to_owned(), "gamma".to_owned()].into();
        let key = |press| Action::Key {
            key: KEY_DELETE,
            mask: MOD_CONTROL | MOD_ALT,
            targets: Targets::Screens(screens.clone()),
            press,
        };
        assert_eq!(r.activate, vec![key(true)]);
        assert_eq!(r.deactivate, vec![key(false)]);

        assert_eq!(
            cfg.rules[4].activate,
            vec![Action::KeyboardBroadcast {
                mode: Mode::Toggle,
                screens: BTreeSet::new()
            }]
        );
    }

    #[test]
    fn options_come_from_settings() {
        let cfg = parse("").unwrap();
        assert_eq!(cfg.global_options.get(&options::HEARTBEAT), Some(&1500));
        assert_eq!(
            cfg.screen("gamma")
                .unwrap()
                .options
                .get(&options::HALF_DUPLEX_CAPS_LOCK),
            Some(&1)
        );
        assert_eq!(
            cfg.effective_options("gamma").get(&options::HEARTBEAT),
            Some(&1500)
        );
        assert_eq!(cfg.canonical_name("ALPHA.LAN"), Some("alpha"));
    }

    #[test]
    fn display_round_trips() {
        let cfg = parse(LAYOUT).unwrap();
        let text = cfg.to_string();
        assert!(
            text.contains("\t\tright(0,50) = Beta\n") || text.contains("\t\tright(0,50) = beta\n")
        );
        assert!(text.contains("keystroke(Control+Super+Right) = switchInDirection(right)"));
        assert!(text.contains(
            "keyDown(Control+Alt+Delete,alpha:gamma); keyUp(Control+Alt+Delete,alpha:gamma)"
        ));
        let again = parse(&text).unwrap();
        assert_eq!(again, cfg, "\n{text}");
    }

    #[test]
    fn errors_carry_line_numbers() {
        let cases: &[(&str, usize, &str)] = &[
            ("stray", 1, "found data outside section"),
            (
                "section: links\nend\nsection: nope\nend",
                3,
                "unknown section name",
            ),
            (
                "section: links\n\n  right = beta\nend",
                3,
                "argument before first computer",
            ),
            ("section: links\nalpha.lan:\nend", 2, "alias"),
            ("section: links\nzeta:\nend", 2, "unknown computer"),
            (
                "section: links\nalpha:\nright = zeta\nend",
                3,
                "unknown computer",
            ),
            (
                "section: links\nalpha:\nsideways = beta\nend",
                3,
                "unknown side",
            ),
            (
                "section: links\nalpha:\nright(0,60) = beta\nright(50,100) = gamma\nend",
                4,
                "overlapping",
            ),
            (
                "section: links\nalpha:\nright(60,50) = beta\nend",
                3,
                "invalid interval",
            ),
            (
                "section: links\nalpha:\nright(0,nan) = beta\nend",
                3,
                "invalid interval",
            ),
            ("section: links\nalpha:\nright beta\nend", 3, "expected ="),
            (
                "section: links\nalpha:\nright(0,50 = beta\nend",
                3,
                "missing )",
            ),
            (
                "section: links\nalpha:\nright = beta",
                3,
                "unexpected end of links",
            ),
            (
                "section: options\nkeystroke(hyper+x) = switchToNextScreen\nend",
                2,
                "unable to parse",
            ),
            (
                "section: options\nkeystroke(a) = fly(away)\nend",
                2,
                "unknown action",
            ),
            (
                "section: options\nmousebutton(0) = switchToNextScreen\nend",
                2,
                "invalid button",
            ),
            (
                "section: options\nmousebutton(256) = switchToNextScreen\nend",
                2,
                "unable to parse button",
            ),
            (
                "section: options\nconnect(zeta) = switchToNextScreen\nend",
                2,
                "unknown computer",
            ),
            ("section: links\nalpha:\n\x01\nend", 3, "invalid character"),
        ];
        for (text, line, needle) in cases {
            let err = parse(text).expect_err(text);
            assert_eq!(err.line, *line, "{text:?}: {err}");
            assert!(err.message.contains(needle), "{text:?}: {err}");
        }
    }

    #[test]
    fn same_interval_replaces_link() {
        let cfg = parse("section: links\nalpha:\nright = beta\nright = gamma\nend").unwrap();
        assert_eq!(
            cfg.neighbor("alpha", Direction::Right, 0.5).unwrap().0,
            "gamma"
        );
        assert_eq!(cfg.screen("alpha").unwrap().links.len(), 1);
    }

    #[test]
    fn legacy_sections_are_ignored_with_warning() {
        let cfg = parse("section: screens\n alpha:\nend\nsection: aliases\nend").unwrap();
        assert_eq!(cfg.warnings.len(), 2);
    }

    #[test]
    fn accepts_old_switch_to_next_screen_output() {
        let cfg = parse("section: options\nkeystroke(a) = switchToNextScreen()\nend").unwrap();
        assert_eq!(cfg.rules[0].activate, vec![Action::SwitchToNextScreen]);
    }

    #[test]
    fn trailing_semicolon_and_empty_activation() {
        let cfg = parse("section: options\nkeystroke(a) = ; lockCursorToScreen(off)\nkeystroke(b) = switchToNextScreen;\nend").unwrap();
        assert!(cfg.rules[0].activate.is_empty());
        assert_eq!(
            cfg.rules[0].deactivate,
            vec![Action::LockCursorToScreen(Mode::Off)]
        );
        assert_eq!(cfg.rules[1].activate, vec![Action::SwitchToNextScreen]);
        assert!(cfg.rules[1].deactivate.is_empty());
    }

    #[test]
    fn screen_names() {
        for ok in [
            "a",
            "pc-1",
            "my_pc",
            "host.example.com",
            "mac.",
            "_x_",
            "-a",
        ] {
            assert!(is_valid_screen_name(ok), "{ok}");
        }
        let too_long = "a".repeat(256);
        for bad in [
            "",
            "has space",
            "José",
            "a:b",
            "a#b",
            "x(1)",
            too_long.as_str(),
        ] {
            assert!(!is_valid_screen_name(bad), "{bad}");
        }
    }

    #[test]
    fn invalid_settings_names_rejected() {
        let s = Settings::parse("[computer_x]\nname=bad name\n");
        assert!(ServerConfig::from_settings(&s).is_err());
        let dup = Settings::parse("[computer_a]\nname=same\n[computer_b]\nname=SAME\n");
        assert!(
            ServerConfig::from_settings(&dup)
                .unwrap_err()
                .message
                .contains("duplicate")
        );
    }
}
