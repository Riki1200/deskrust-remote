//! Reader for the INI dialect `QSettings::IniFormat` writes.
//!
//! The existing settings files were written by Qt, so this follows Qt's
//! escaping rules (`qsettings.cpp`: `iniUnescapedKey`,
//! `iniUnescapedStringList`, `stringToVariant`) rather than generic INI:
//! - keys: `\` means `/`, `%XX` and `%UXXXX` are escaped characters;
//! - values: double quotes protect spaces and commas, C-style backslash
//!   escapes, an unquoted comma turns the value into a string list;
//! - `@Invalid()` is an unset value, `@@` a literal `@`;
//! - section `[General]` holds the top-level keys.

use std::collections::BTreeMap;

/// One stored value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IniValue {
    /// A plain string (Qt converts it on read: bool, int, ...).
    Str(String),
    /// A comma-separated string list.
    List(Vec<String>),
    /// `@Invalid()`: present but unset.
    Invalid,
    /// `@ByteArray(...)`, `@Variant(...)` and other typed values, kept raw.
    Typed(String),
}

impl IniValue {
    /// `QVariant::toString()`: a one-item list is that item.
    pub fn as_string(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::List(l) if l.len() == 1 => l[0].clone(),
            Self::List(_) | Self::Invalid => String::new(),
            Self::Typed(raw) => raw.clone(),
        }
    }

    /// `QVariant::toStringList()`.
    pub fn as_list(&self) -> Vec<String> {
        match self {
            Self::Str(s) => vec![s.clone()],
            Self::List(l) => l.clone(),
            Self::Invalid | Self::Typed(_) => Vec::new(),
        }
    }

    /// `QVariant(QString)::toBool()`: false for "", "0" and "false" (any case).
    pub fn as_bool(&self) -> bool {
        let s = self.as_string();
        let s = s.trim();
        !(s.is_empty() || s == "0" || s.eq_ignore_ascii_case("false"))
    }

    /// `QVariant(QString)::toLongLong()`: 0 when the text is not a number.
    pub fn as_int(&self) -> i64 {
        self.as_string().trim().parse().unwrap_or(0)
    }
}

/// A parsed settings file: full key (`group/key`) to value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IniFile {
    values: BTreeMap<String, IniValue>,
}

impl IniFile {
    pub fn parse(text: &str) -> Self {
        let mut values = BTreeMap::new();
        let mut section = String::new();
        for line in logical_lines(text) {
            let line = line.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let name = rest.trim_end();
                let name = name.strip_suffix(']').unwrap_or(name);
                section = match unescape_key(name).as_str() {
                    "General" => String::new(),
                    "%General" => "General".to_owned(),
                    other => other.to_owned(),
                };
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = unescape_key(key.trim());
            if key.is_empty() {
                continue;
            }
            let full = if section.is_empty() {
                key
            } else {
                format!("{section}/{key}")
            };
            values.insert(full, unescape_value(value));
        }
        Self { values }
    }

    pub fn get(&self, key: &str) -> Option<&IniValue> {
        self.values.get(key)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }

    /// Top-level groups in key order (`QSettings::childGroups`).
    pub fn child_groups(&self) -> Vec<String> {
        let mut groups: Vec<String> = Vec::new();
        for key in self.values.keys() {
            if let Some((group, _)) = key.split_once('/') {
                if groups.last().map(String::as_str) != Some(group) {
                    groups.push(group.to_owned());
                }
            }
        }
        groups.dedup();
        groups
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.values.keys().map(String::as_str)
    }
}

/// Join lines ending in a backslash with the next one, as Qt does.
fn logical_lines(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for raw in text.lines() {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        if let Some(cont) = raw.strip_suffix('\\') {
            // An even number of backslashes is an escaped backslash, not a continuation.
            let trailing = raw.len() - raw.trim_end_matches('\\').len();
            if trailing % 2 == 1 {
                current.push_str(cont);
                continue;
            }
        }
        current.push_str(raw);
        out.push(std::mem::take(&mut current));
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// `iniUnescapedKey`.
pub fn unescape_key(key: &str) -> String {
    let b = key.as_bytes();
    let mut out = String::with_capacity(key.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                out.push('/');
                i += 1;
            }
            b'%' if i + 1 < b.len() => {
                let (start, digits) = if b[i + 1] == b'U' {
                    (i + 2, 4)
                } else {
                    (i + 1, 2)
                };
                let code = key
                    .get(start..start + digits)
                    .filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .and_then(char::from_u32);
                match code {
                    Some(c) => {
                        out.push(c);
                        i = start + digits;
                    }
                    None => {
                        out.push('%');
                        i += 1;
                    }
                }
            }
            _ => {
                let end = b[i + 1..]
                    .iter()
                    .position(|&c| c == b'%' || c == b'\\')
                    .map_or(b.len(), |p| i + 1 + p);
                out.push_str(&key[i..end]);
                i = end;
            }
        }
    }
    out
}

fn chop_trailing_spaces(s: &mut String, limit: usize) {
    while s.len() > limit && (s.ends_with(' ') || s.ends_with('\t')) {
        s.pop();
    }
}

/// `iniUnescapedStringList` followed by `stringToVariant`.
pub fn unescape_value(raw: &str) -> IniValue {
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    let mut cur = String::new();
    let mut list: Option<Vec<String>> = None;
    let mut in_quotes = false;
    let mut quoted = false;
    let skip_spaces = |i: &mut usize| {
        while *i < chars.len() && (chars[*i] == ' ' || chars[*i] == '\t') {
            *i += 1;
        }
    };
    skip_spaces(&mut i);
    let mut chop_limit = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                i += 1;
                let Some(&c) = chars.get(i) else { break };
                i += 1;
                let simple = match c {
                    'a' => Some('\x07'),
                    'b' => Some('\x08'),
                    'f' => Some('\x0c'),
                    'n' => Some('\n'),
                    'r' => Some('\r'),
                    't' => Some('\t'),
                    'v' => Some('\x0b'),
                    '"' | '?' | '\'' | '\\' => Some(c),
                    _ => None,
                };
                if let Some(s) = simple {
                    cur.push(s);
                } else if c == 'x' {
                    let mut v: u32 = 0;
                    while let Some(d) = chars.get(i).and_then(|d| d.to_digit(16)) {
                        v = v.saturating_mul(16).saturating_add(d);
                        i += 1;
                    }
                    cur.extend(char::from_u32(v));
                } else if let Some(d) = c.to_digit(8) {
                    let mut v = d;
                    while let Some(d) = chars.get(i).and_then(|d| d.to_digit(8)) {
                        v = v.saturating_mul(8).saturating_add(d);
                        i += 1;
                    }
                    cur.extend(char::from_u32(v));
                }
                // any other escaped character is dropped, as in Qt
                chop_limit = cur.len();
            }
            '"' => {
                i += 1;
                quoted = true;
                in_quotes = !in_quotes;
                if !in_quotes {
                    skip_spaces(&mut i);
                }
            }
            ',' if !in_quotes => {
                if !quoted {
                    chop_trailing_spaces(&mut cur, chop_limit);
                }
                list.get_or_insert_with(Vec::new)
                    .push(std::mem::take(&mut cur));
                quoted = false;
                chop_limit = 0;
                i += 1;
                skip_spaces(&mut i);
            }
            _ => {
                let start = i;
                i += 1;
                while i < chars.len() && !matches!(chars[i], '\\' | '"' | ',') {
                    i += 1;
                }
                cur.extend(&chars[start..i]);
            }
        }
    }
    if !quoted {
        chop_trailing_spaces(&mut cur, chop_limit);
    }
    match list {
        Some(mut l) => {
            l.push(cur);
            IniValue::List(l.into_iter().map(|s| strip_at(&s)).collect())
        }
        None => typed_value(cur),
    }
}

fn strip_at(s: &str) -> String {
    s.strip_prefix("@@")
        .map_or_else(|| s.to_owned(), |r| format!("@{r}"))
}

fn typed_value(s: String) -> IniValue {
    if s == "@Invalid()" {
        IniValue::Invalid
    } else if let Some(rest) = s.strip_prefix("@@") {
        IniValue::Str(format!("@{rest}"))
    } else if s.starts_with('@') && s.ends_with(')') {
        IniValue::Typed(s)
    } else {
        IniValue::Str(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_and_general() {
        let ini = IniFile::parse("top=1\n[General]\nalso=2\n[core]\nport=24801\n[%General]\nx=3\n");
        assert_eq!(ini.get("top"), Some(&IniValue::Str("1".into())));
        assert_eq!(ini.get("also"), Some(&IniValue::Str("2".into())));
        assert_eq!(ini.get("core/port").unwrap().as_int(), 24801);
        assert_eq!(ini.get("General/x").unwrap().as_int(), 3);
    }

    #[test]
    fn key_escapes() {
        assert_eq!(unescape_key("a\\b"), "a/b");
        assert_eq!(unescape_key("my%20key"), "my key");
        assert_eq!(unescape_key("caf%U00e9"), "café");
        assert_eq!(unescape_key("100%"), "100%");
        assert_eq!(unescape_key("%zz"), "%zz");
    }

    #[test]
    fn value_forms() {
        assert_eq!(
            unescape_value("  plain text  "),
            IniValue::Str("plain text".into())
        );
        assert_eq!(
            unescape_value("\" spaced \""),
            IniValue::Str(" spaced ".into())
        );
        assert_eq!(
            unescape_value("a, b ,c"),
            IniValue::List(vec!["a".into(), "b".into(), "c".into()])
        );
        assert_eq!(unescape_value("\"a,b\""), IniValue::Str("a,b".into()));
        assert_eq!(
            unescape_value("line\\nnext\\ttab"),
            IniValue::Str("line\nnext\ttab".into())
        );
        assert_eq!(unescape_value("\\x41\\102"), IniValue::Str("AB".into()));
        assert_eq!(unescape_value("@Invalid()"), IniValue::Invalid);
        assert_eq!(
            unescape_value("@@literal"),
            IniValue::Str("@literal".into())
        );
        assert!(matches!(
            unescape_value("@ByteArray(abc)"),
            IniValue::Typed(_)
        ));
        assert_eq!(unescape_value(""), IniValue::Str(String::new()));
        assert_eq!(
            unescape_value("trailing\\ "),
            IniValue::Str("trailing".into())
        );
    }

    #[test]
    fn conversions() {
        assert!(IniValue::Str("true".into()).as_bool());
        assert!(IniValue::Str("yes".into()).as_bool());
        assert!(!IniValue::Str("False".into()).as_bool());
        assert!(!IniValue::Str("0".into()).as_bool());
        assert_eq!(IniValue::Str("abc".into()).as_int(), 0);
        assert_eq!(IniValue::Str("one".into()).as_list(), vec!["one"]);
        assert!(IniValue::Invalid.as_list().is_empty());
    }

    #[test]
    fn child_groups_and_comments() {
        let ini = IniFile::parse("; comment\n# other\n[b]\nk=1\n[a]\nk=2\nj=3\n[c]\n");
        assert_eq!(ini.child_groups(), vec!["a", "b"]);
    }

    #[test]
    fn crlf_and_continuation() {
        let ini = IniFile::parse("[g]\r\nlong=part1\\\npart2\r\nnext=ok\r\n");
        assert_eq!(ini.get("g/long").unwrap().as_string(), "part1part2");
        assert_eq!(ini.get("g/next").unwrap().as_string(), "ok");
    }
}
