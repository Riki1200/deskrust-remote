//! Interface languages. English is the default and the source text; the
//! others live in `locales/<code>.txt`, built into the program:
//!
//! ```text
//! > English text
//! < Translation
//! ```
//!
//! Strings are looked up by their English text, as Qt's `tr()` does. A test
//! checks that every `tr("...")` in the sources has an entry in every file.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Code, name in that language, translations (`None` for English).
pub(crate) const LANGUAGES: &[(&str, &str, Option<&str>)] = &[
    ("en", "English", None),
    ("es", "Español", Some(include_str!("../locales/es.txt"))),
    ("pt", "Português", Some(include_str!("../locales/pt.txt"))),
    ("fr", "Français", Some(include_str!("../locales/fr.txt"))),
    ("de", "Deutsch", Some(include_str!("../locales/de.txt"))),
];

static TABLE: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();

/// Pick the language once, at start-up, from `core/language` (`es`,
/// `pt_BR`, ...). Empty or unknown means English.
pub(crate) fn init(setting: &str) {
    let table = language_index(setting)
        .and_then(|i| LANGUAGES[i].2)
        .map(parse)
        .unwrap_or_default();
    let _ = TABLE.set(table);
}

/// Index in [`LANGUAGES`] for a setting value.
pub(crate) fn language_index(setting: &str) -> Option<usize> {
    let s = setting.trim().to_ascii_lowercase();
    let code = s.split(['_', '-', '.']).next().unwrap_or_default();
    LANGUAGES.iter().position(|(c, _, _)| *c == code)
}

fn parse(text: &'static str) -> HashMap<&'static str, &'static str> {
    let mut map = HashMap::new();
    let mut key: Option<&'static str> = None;
    for line in text.lines() {
        if let Some(k) = line.strip_prefix("> ") {
            key = Some(k);
        } else if let Some(v) = line.strip_prefix("< ") {
            if let Some(k) = key.take() {
                map.insert(k, v);
            }
        }
    }
    map
}

/// Translate an interface string.
pub(crate) fn tr(s: &'static str) -> &'static str {
    TABLE.get().and_then(|t| t.get(s).copied()).unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every string literal passed to `tr(` in the sources.
    fn used_strings() -> Vec<String> {
        let sources = [
            include_str!("activity.rs"),
            include_str!("app.rs"),
            include_str!("bluetooth.rs"),
            include_str!("permissions.rs"),
            include_str!("layout_editor.rs"),
            include_str!("remote_view.rs"),
            include_str!("settings_page.rs"),
            include_str!("smart_log.rs"),
            include_str!("tray.rs"),
            include_str!("theme.rs"),
        ];
        // The log's known problems are translated where they are shown.
        let markers: [(&str, &[&str]); 2] = [
            ("tr(", &sources),
            ("title: ", &[include_str!("smart_log.rs")]),
        ];
        let advice: [(&str, &[&str]); 1] = [("advice: ", &[include_str!("smart_log.rs")])];
        let mut out = Vec::new();
        for (marker, files) in markers.iter().chain(advice.iter()) {
            for src in files.iter() {
                let mut rest: &str = src;
                while let Some(i) = rest.find(marker) {
                    let before = rest[..i].chars().last();
                    rest = &rest[i + marker.len()..];
                    if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                        continue;
                    }
                    let t = rest.trim_start();
                    let Some(t) = t.strip_prefix('"') else {
                        continue;
                    };
                    let mut s = String::new();
                    let mut chars = t.chars();
                    while let Some(c) = chars.next() {
                        match c {
                            '"' => break,
                            '\\' => match chars.next() {
                                // A line continuation (LF, or CRLF in a
                                // Windows checkout): the next line's
                                // indentation is not part of the string.
                                Some('\n' | '\r') => {
                                    while chars.clone().next().is_some_and(char::is_whitespace) {
                                        chars.next();
                                    }
                                }
                                Some(n) => s.push(n),
                                None => {}
                            },
                            c => s.push(c),
                        }
                    }
                    out.push(s);
                }
            }
        }
        out.sort();
        out.dedup();
        out
    }

    #[test]
    fn every_language_translates_every_string() {
        let used = used_strings();
        assert!(used.len() > 100, "found only {} strings", used.len());
        for (code, _, text) in LANGUAGES {
            let Some(text) = text else { continue };
            let table = parse(text);
            let missing: Vec<&String> = used
                .iter()
                .filter(|s| !table.contains_key(s.as_str()))
                .collect();
            assert!(missing.is_empty(), "{code} lacks {missing:#?}");
        }
    }

    #[test]
    fn files_are_well_formed() {
        for (code, _, text) in LANGUAGES {
            let Some(text) = text else { continue };
            let mut keys = std::collections::HashSet::new();
            let mut expect_value = false;
            for (n, line) in text.lines().enumerate() {
                if let Some(k) = line.strip_prefix("> ") {
                    assert!(!expect_value, "{code}:{}: key without translation", n);
                    assert!(keys.insert(k), "{code}:{}: duplicate {k:?}", n + 1);
                    expect_value = true;
                } else if let Some(v) = line.strip_prefix("< ") {
                    assert!(expect_value, "{code}:{}: translation without key", n + 1);
                    assert!(!v.trim().is_empty(), "{code}:{}: empty", n + 1);
                    expect_value = false;
                } else {
                    assert!(
                        line.is_empty() || line.starts_with('#'),
                        "{code}:{}: {line:?}",
                        n + 1
                    );
                }
            }
            assert!(!expect_value, "{code}: last key has no translation");
        }
    }

    #[test]
    fn language_choice() {
        assert_eq!(language_index(""), None, "English by default");
        assert_eq!(language_index("es"), Some(1));
        assert_eq!(language_index("es_DO.UTF-8"), Some(1));
        assert_eq!(language_index("pt-BR"), Some(2));
        assert_eq!(language_index("xx"), None);
    }
}
