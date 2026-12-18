//! Writer for `Deskflow.conf` in the dialect `QSettings::IniFormat` uses.
//!
//! [`SettingsEditor`] keeps every line it does not change, so comments and
//! keys this version does not know survive a save. Values and keys are
//! escaped as Qt does (`qsettings.cpp`: `iniEscapedKey`,
//! `iniEscapedString`, `iniEscapedStringList`), so the C++ GUI can still
//! read what the Rust GUI writes.
//!
//! As in Qt, the section of a key is its first path component:
//! `internalConfig/screens/1/name` goes to `[internalConfig]` as
//! `screens\1\name`, and a key without `/` goes to `[General]`.

use crate::qsettings::unescape_key;
use crate::settings::FileLock;
use std::io;
use std::path::Path;

/// A value to store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Bool(bool),
    Int(i64),
    /// A string list; empty is written as `@Invalid()`, as Qt does.
    List(Vec<String>),
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Self::Str(s.to_owned())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Self {
        Self::Str(s)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}

impl From<i32> for Value {
    fn from(v: i32) -> Self {
        Self::Int(v.into())
    }
}

impl From<u16> for Value {
    fn from(v: u16) -> Self {
        Self::Int(v.into())
    }
}

/// `iniEscapedKey`: `/` becomes `\`, anything but `[A-Za-z0-9_.-]` becomes
/// `%XX` or `%UXXXX`.
#[must_use]
pub fn escape_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for c in key.chars() {
        match c {
            '/' => out.push('\\'),
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | '-' | '.' => out.push(c),
            c if u32::from(c) <= 0xFF => out.push_str(&format!("%{:02X}", u32::from(c))),
            c => {
                // Qt escapes UTF-16 code units; split astral characters.
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    out.push_str(&format!("%U{u:04X}"));
                }
            }
        }
    }
    out
}

/// `iniEscapedString` for one string, after `variantToString` (a leading
/// `@` is doubled).
fn escape_string(s: &str, out: &mut String) {
    let s = if s.starts_with('@') {
        format!("@{s}")
    } else {
        s.to_owned()
    };
    let start = out.len();
    let mut needs_quotes = false;
    let mut escape_next_if_hex = false;
    for c in s.chars() {
        if matches!(c, ';' | ',' | '=') {
            needs_quotes = true;
        }
        if escape_next_if_hex && c.is_ascii_hexdigit() {
            out.push_str(&format!("\\x{:x}", u32::from(c)));
            continue;
        }
        escape_next_if_hex = false;
        match c {
            '\0' => {
                out.push_str("\\0");
                escape_next_if_hex = true;
            }
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0b' => out.push_str("\\v"),
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            c if u32::from(c) <= 0x1F => {
                out.push_str(&format!("\\x{:x}", u32::from(c)));
                escape_next_if_hex = true;
            }
            // Qt 6 writes everything else as UTF-8.
            c => out.push(c),
        }
    }
    let written = &out[start..];
    if needs_quotes || written.starts_with(' ') || written.ends_with(' ') {
        out.insert(start, '"');
        out.push('"');
    }
}

/// The text after `=` for a value.
#[must_use]
pub fn escape_value(value: &Value) -> String {
    let mut out = String::new();
    match value {
        Value::Str(s) => escape_string(s, &mut out),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(v) => out.push_str(&v.to_string()),
        Value::List(items) if items.is_empty() => out.push_str("@Invalid()"),
        Value::List(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                escape_string(item, &mut out);
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
enum Line {
    /// A `key=value` line; `key` is unescaped and relative to the section.
    Entry { key: String, raw: String },
    /// Blank, comment, or anything else kept as is.
    Other(String),
}

#[derive(Debug, Clone)]
struct Section {
    /// Unescaped name; empty for `[General]` and the lines before any header.
    name: String,
    header: Option<String>,
    lines: Vec<Line>,
}

impl Section {
    fn has_entries(&self) -> bool {
        self.lines.iter().any(|l| matches!(l, Line::Entry { .. }))
    }
}

/// An in-memory settings file that keeps the lines it does not touch.
#[derive(Debug, Clone)]
pub struct SettingsEditor {
    sections: Vec<Section>,
}

fn split_key(full: &str) -> (&str, &str) {
    match full.split_once('/') {
        Some((section, key)) => (section, key),
        None => ("", full),
    }
}

impl SettingsEditor {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut sections = vec![Section {
            name: String::new(),
            header: None,
            lines: Vec::new(),
        }];
        for raw in text.lines() {
            let raw = raw.strip_suffix('\r').unwrap_or(raw);
            let trimmed = raw.trim_start();
            if let Some(rest) = trimmed.strip_prefix('[') {
                let name = rest.trim_end();
                let name = name.strip_suffix(']').unwrap_or(name);
                let name = match unescape_key(name).as_str() {
                    "General" => String::new(),
                    "%General" => "General".to_owned(),
                    other => other.to_owned(),
                };
                sections.push(Section {
                    name,
                    header: Some(raw.to_owned()),
                    lines: Vec::new(),
                });
                continue;
            }
            let line = match trimmed.split_once('=') {
                Some((key, _)) if !trimmed.starts_with([';', '#']) => Line::Entry {
                    key: unescape_key(key.trim()),
                    raw: raw.to_owned(),
                },
                _ => Line::Other(raw.to_owned()),
            };
            if let Some(last) = sections.last_mut() {
                last.lines.push(line);
            }
        }
        Self { sections }
    }

    /// Set `key` (`section/name`, or a bare name for `[General]`).
    pub fn set(&mut self, key: &str, value: impl Into<Value>) {
        let (section, name) = split_key(key);
        let line = format!("{}={}", escape_key(name), escape_value(&value.into()));
        // Replace the first occurrence, drop later duplicates.
        let mut placed = false;
        for s in self.sections.iter_mut().filter(|s| s.name == section) {
            s.lines.retain_mut(|l| match l {
                Line::Entry { key: k, raw } if k == name => {
                    if placed {
                        false
                    } else {
                        *raw = line.clone();
                        placed = true;
                        true
                    }
                }
                _ => true,
            });
        }
        if placed {
            return;
        }
        let entry = Line::Entry {
            key: name.to_owned(),
            raw: line,
        };
        if let Some(s) = self.sections.iter_mut().rfind(|s| s.name == section) {
            // After the last entry (or comment), before trailing blank lines.
            let at = s
                .lines
                .iter()
                .rposition(|l| match l {
                    Line::Entry { .. } => true,
                    Line::Other(raw) => !raw.trim().is_empty(),
                })
                .map_or(0, |i| i + 1);
            s.lines.insert(at, entry);
            return;
        }
        if section.is_empty() {
            self.sections[0].lines.push(entry);
            return;
        }
        let header = match section {
            "General" => "[%General]".to_owned(),
            other => format!("[{}]", escape_key(other)),
        };
        self.sections.push(Section {
            name: section.to_owned(),
            header: Some(header),
            lines: vec![entry],
        });
    }

    /// Remove `key`.
    pub fn remove(&mut self, key: &str) {
        let (section, name) = split_key(key);
        for s in self.sections.iter_mut().filter(|s| s.name == section) {
            s.lines
                .retain(|l| !matches!(l, Line::Entry { key: k, .. } if k == name));
        }
    }

    /// Remove `prefix` and every key under `prefix/`, as
    /// `QSettings::remove` with a group name.
    pub fn remove_group(&mut self, prefix: &str) {
        let (section, rest) = split_key(prefix);
        if !prefix.contains('/') {
            self.sections.retain(|s| s.name != prefix);
            for s in self.sections.iter_mut().filter(|s| s.name.is_empty()) {
                s.lines.retain(|l| {
                    !matches!(l, Line::Entry { key, .. }
                        if key == prefix || key.starts_with(&format!("{prefix}/")))
                });
            }
            return;
        }
        let under = format!("{rest}/");
        for s in self.sections.iter_mut().filter(|s| s.name == section) {
            s.lines.retain(
                |l| !matches!(l, Line::Entry { key, .. } if key == rest || key.starts_with(&under)),
            );
        }
    }

    /// The file text. Sections left without entries are dropped, as Qt does.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for s in &self.sections {
            if s.header.is_some() && !s.has_entries() {
                continue;
            }
            if let Some(h) = &s.header {
                if !out.is_empty() && !out.ends_with("\n\n") {
                    out.push('\n');
                }
                out.push_str(h);
                out.push('\n');
            }
            let mut lines: Vec<&str> = s
                .lines
                .iter()
                .map(|l| match l {
                    Line::Entry { raw, .. } | Line::Other(raw) => raw.as_str(),
                })
                .collect();
            while lines.last().is_some_and(|l| l.trim().is_empty()) {
                lines.pop();
            }
            for l in lines {
                out.push_str(l);
                out.push('\n');
            }
        }
        out
    }
}

/// Load `path`, apply `edit` and save atomically, holding the same lock
/// file as the core and the Qt GUI (`<file>.lock`).
///
/// # Errors
/// Lock held for over 2 s, or I/O.
pub fn edit_settings_file(path: &Path, edit: impl FnOnce(&mut SettingsEditor)) -> io::Result<()> {
    let _lock = FileLock::for_settings(path)?;
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut editor = SettingsEditor::parse(&text);
    edit(&mut editor);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("rs-tmp");
    std::fs::write(&tmp, editor.to_text())?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::qsettings::{IniFile, IniValue};

    fn roundtrip(v: &str) -> IniValue {
        let mut e = SettingsEditor::parse("");
        e.set("s/k", v);
        IniFile::parse(&e.to_text()).get("s/k").cloned().unwrap()
    }

    #[test]
    fn strings_survive_the_reader() {
        for s in [
            "plain",
            "with space",
            " lead",
            "trail ",
            "a,b",
            "x=y;z",
            "quote\"back\\slash",
            "/home/user/.config/deskrust-remote/deskrust-remote-server.conf",
            "C:\\Users\\me\\deskrust-remote.conf",
            "@at",
            "línea\nnueva\ttab",
            "ünïcödé 日本",
            "\u{1}0",
            "",
        ] {
            assert_eq!(roundtrip(s), IniValue::Str(s.to_owned()), "{s:?}");
        }
    }

    #[test]
    fn qt_spelling() {
        assert_eq!(escape_value(&"a b".into()), "a b");
        assert_eq!(escape_value(&"a,b".into()), "\"a,b\"");
        assert_eq!(escape_value(&" a".into()), "\" a\"");
        assert_eq!(escape_value(&"@x".into()), "@@x");
        assert_eq!(escape_value(&true.into()), "true");
        assert_eq!(escape_value(&Value::List(vec![])), "@Invalid()");
        assert_eq!(
            escape_value(&Value::List(vec!["a".into(), "b c".into()])),
            "a, b c"
        );
        assert_eq!(escape_key("screens/1/name"), "screens\\1\\name");
        assert_eq!(escape_key("my key"), "my%20key");
        assert_eq!(escape_key("ñ"), "%F1");
        assert_eq!(escape_key("日"), "%U65E5");
    }

    #[test]
    fn lists_survive_the_reader() {
        let mut e = SettingsEditor::parse("");
        e.set(
            "c/aliases",
            Value::List(vec!["one".into(), "two, x".into()]),
        );
        e.set("c/empty", Value::List(vec![]));
        let ini = IniFile::parse(&e.to_text());
        assert_eq!(ini.get("c/aliases").unwrap().as_list(), ["one", "two, x"]);
        assert!(ini.get("c/empty").unwrap().as_list().is_empty());
    }

    #[test]
    fn keeps_untouched_lines_and_order() {
        let text = "; comment\n[core]\nport=24801\nunknown=keep me\n\n[log]\nlevel=INFO\n";
        let mut e = SettingsEditor::parse(text);
        e.set("core/port", 24802);
        e.set("core/computerName", "desk top");
        e.set("server/gridWidth", 5);
        e.set("top", "level");
        assert_eq!(
            e.to_text(),
            "; comment\ntop=level\n\n[core]\nport=24802\nunknown=keep me\n\
             computerName=desk top\n\n[log]\nlevel=INFO\n\n[server]\ngridWidth=5\n"
        );
    }

    #[test]
    fn remove_group_and_arrays() {
        let text = "[internalConfig]\nscreens\\1\\name=a\nscreens\\size=1\nhotkeys\\size=0\n\
                    [computer_a]\nname=a\n[core]\nport=1\n";
        let mut e = SettingsEditor::parse(text);
        e.remove_group("internalConfig/screens");
        let ini = IniFile::parse(&e.to_text());
        assert!(!ini.contains("internalConfig/screens/1/name"));
        assert!(ini.contains("internalConfig/hotkeys/size"));
        e.remove_group("computer_a");
        e.remove_group("internalConfig");
        e.set("internalConfig/screens/1/name", "b");
        let text = e.to_text();
        assert_eq!(
            text,
            "[core]\nport=1\n\n[internalConfig]\nscreens\\1\\name=b\n"
        );
        let ini = IniFile::parse(&text);
        assert_eq!(
            ini.get("internalConfig/screens/1/name")
                .unwrap()
                .as_string(),
            "b"
        );
    }

    #[test]
    fn duplicates_collapse() {
        let mut e = SettingsEditor::parse("[a]\nk=1\n[a]\nk=2\n");
        e.set("a/k", 3);
        assert_eq!(IniFile::parse(&e.to_text()).get("a/k").unwrap().as_int(), 3);
        assert_eq!(e.to_text().matches("k=").count(), 1);
    }

    #[test]
    fn file_is_written_under_lock() {
        let dir = std::env::temp_dir().join(format!("deskrust-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("deskrust-remote.conf");
        std::fs::write(&path, "[core]\nport=24800\n").unwrap();
        edit_settings_file(&path, |e| e.set("client/remoteHost", "my server")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "[core]\nport=24800\n\n[client]\nremoteHost=my server\n"
        );
        assert!(!path.with_extension("conf.lock").exists());
        std::fs::remove_file(&path).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }
}
