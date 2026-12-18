//! Keyboard layouts as the two-letter ISO 639 language codes the protocol's
//! `LSYN` message carries (C++ `KeyboardLayoutManager`,
//! `XkbLayoutsParser`, `AppUtilWindows::getKeyboardLayoutList`).
//!
//! Compiled on every platform so it is tested everywhere.

/// ISO 639-2 (three letters, as `evdev.xml` has them) to ISO 639-1.
const ISO639_3_TO_2: &[(&str, &str)] = &[
    ("ara", "ar"),
    ("bul", "bg"),
    ("cat", "ca"),
    ("ces", "cs"),
    ("cze", "cs"),
    ("dan", "da"),
    ("deu", "de"),
    ("ger", "de"),
    ("ell", "el"),
    ("gre", "el"),
    ("eng", "en"),
    ("spa", "es"),
    ("est", "et"),
    ("eus", "eu"),
    ("baq", "eu"),
    ("fas", "fa"),
    ("per", "fa"),
    ("fin", "fi"),
    ("fra", "fr"),
    ("fre", "fr"),
    ("glg", "gl"),
    ("heb", "he"),
    ("hin", "hi"),
    ("hrv", "hr"),
    ("hun", "hu"),
    ("ind", "id"),
    ("isl", "is"),
    ("ice", "is"),
    ("ita", "it"),
    ("jpn", "ja"),
    ("kor", "ko"),
    ("lit", "lt"),
    ("lav", "lv"),
    ("msa", "ms"),
    ("may", "ms"),
    ("nob", "nb"),
    ("nor", "nb"),
    ("nld", "nl"),
    ("dut", "nl"),
    ("pol", "pl"),
    ("por", "pt"),
    ("ron", "ro"),
    ("rum", "ro"),
    ("rus", "ru"),
    ("slk", "sk"),
    ("slo", "sk"),
    ("slv", "sl"),
    ("srp", "sr"),
    ("swe", "sv"),
    ("tha", "th"),
    ("tur", "tr"),
    ("ukr", "uk"),
    ("vie", "vi"),
    ("zho", "zh"),
    ("chi", "zh"),
];

/// XKB layout names to a language when `evdev.xml` cannot be read.
const XKB_FALLBACK: &[(&str, &str)] = &[
    ("us", "en"),
    ("gb", "en"),
    ("au", "en"),
    ("ca", "fr"),
    ("ie", "en"),
    ("latam", "es"),
    ("es", "es"),
    ("br", "pt"),
    ("pt", "pt"),
    ("fr", "fr"),
    ("be", "fr"),
    ("ch", "de"),
    ("de", "de"),
    ("at", "de"),
    ("it", "it"),
    ("nl", "nl"),
    ("se", "sv"),
    ("no", "nb"),
    ("dk", "da"),
    ("fi", "fi"),
    ("pl", "pl"),
    ("cz", "cs"),
    ("sk", "sk"),
    ("hu", "hu"),
    ("ro", "ro"),
    ("ru", "ru"),
    ("ua", "uk"),
    ("tr", "tr"),
    ("gr", "el"),
    ("il", "he"),
    ("ara", "ar"),
    ("jp", "ja"),
    ("kr", "ko"),
    ("cn", "zh"),
];

fn two_letter(code3: &str) -> Option<&'static str> {
    ISO639_3_TO_2
        .iter()
        .find(|(t, _)| t.eq_ignore_ascii_case(code3))
        .map(|&(_, two)| two)
}

/// The first `<iso639Id>` of the layout named `name` in an XKB rules XML
/// file (`evdev.xml`), ignoring its variants.
fn language_in_xml(xml: &str, name: &str) -> Option<&'static str> {
    let wanted = format!("<name>{name}</name>");
    let mut rest = xml;
    while let Some(i) = rest.find("<layout>") {
        let block_end = rest[i..].find("</layout>").map_or(rest.len(), |e| i + e);
        let block = &rest[i..block_end];
        // the layout's own configItem comes before its variantList
        let own = block.split("<variantList>").next().unwrap_or(block);
        if own.contains(&wanted) {
            let start = own.find("<iso639Id>")? + "<iso639Id>".len();
            let end = own[start..].find("</iso639Id>")? + start;
            return two_letter(own[start..end].trim());
        }
        rest = &rest[block_end.min(rest.len())..];
        if rest.len() == xml.len() {
            break;
        }
    }
    None
}

/// Languages for the comma-separated XKB `layouts` (as in
/// `_XKB_RULES_NAMES`, e.g. `us,es`), looked up in the rules XML when
/// given. Unknown layouts are skipped; duplicates are dropped.
#[must_use]
pub fn languages_from_xkb(layouts: &str, rules_xml: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in layouts.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let lang = rules_xml
            .and_then(|xml| language_in_xml(xml, name))
            .or_else(|| {
                XKB_FALLBACK
                    .iter()
                    .find(|(l, _)| *l == name)
                    .map(|&(_, two)| two)
            });
        if let Some(lang) = lang {
            if !out.iter().any(|l| l == lang) {
                out.push(lang.to_owned());
            }
        }
    }
    out
}

/// The layouts field of the `_XKB_RULES_NAMES` root property: rules,
/// model, layouts, variants and options separated by NULs.
#[must_use]
pub fn xkb_rules_names(raw: &[u8]) -> (String, String) {
    let mut fields = raw
        .split(|&b| b == 0)
        .map(|f| String::from_utf8_lossy(f).into_owned());
    let rules = fields.next().unwrap_or_default();
    let _model = fields.next();
    let layouts = fields.next().unwrap_or_default();
    (rules, layouts)
}

/// Windows primary language (`PRIMARYLANGID` of a keyboard layout's
/// language id) to ISO 639-1, as `GetLocaleInfo(LOCALE_SISO639LANGNAME)`.
#[must_use]
pub fn language_from_langid(langid: u16) -> Option<&'static str> {
    Some(match langid & 0x3FF {
        0x01 => "ar",
        0x02 => "bg",
        0x03 => "ca",
        0x04 => "zh",
        0x05 => "cs",
        0x06 => "da",
        0x07 => "de",
        0x08 => "el",
        0x09 => "en",
        0x0A => "es",
        0x0B => "fi",
        0x0C => "fr",
        0x0D => "he",
        0x0E => "hu",
        0x0F => "is",
        0x10 => "it",
        0x11 => "ja",
        0x12 => "ko",
        0x13 => "nl",
        0x14 => "nb",
        0x15 => "pl",
        0x16 => "pt",
        0x18 => "ro",
        0x19 => "ru",
        0x1A => "hr",
        0x1B => "sk",
        0x1D => "sv",
        0x1E => "th",
        0x1F => "tr",
        0x21 => "id",
        0x22 => "uk",
        0x24 => "sl",
        0x25 => "et",
        0x26 => "lv",
        0x27 => "lt",
        0x29 => "fa",
        0x2A => "vi",
        0x2D => "eu",
        0x39 => "hi",
        0x3E => "ms",
        0x56 => "gl",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = "<xkbConfigRegistry><layoutList>\
        <layout><configItem><name>us</name><languageList><iso639Id>eng</iso639Id></languageList></configItem>\
          <variantList><variant><configItem><name>intl</name><languageList><iso639Id>fra</iso639Id></languageList></configItem></variant></variantList></layout>\
        <layout><configItem><name>latam</name><languageList><iso639Id>spa</iso639Id></languageList></configItem></layout>\
        <layout><configItem><name>xx</name></configItem></layout>\
        </layoutList></xkbConfigRegistry>";

    #[test]
    fn xkb_layouts_from_the_rules_file() {
        assert_eq!(languages_from_xkb("us,latam", Some(XML)), ["en", "es"]);
        // variants do not leak their language into the layout
        assert_eq!(languages_from_xkb("us", Some(XML)), ["en"]);
        // not in the file: the fallback table; unknown: skipped
        assert_eq!(languages_from_xkb("de,xx,zz", Some(XML)), ["de"]);
        assert_eq!(languages_from_xkb("us,gb,es", None), ["en", "es"]);
        assert!(languages_from_xkb("", None).is_empty());
    }

    #[test]
    fn the_real_rules_file_when_installed() {
        let Ok(xml) = std::fs::read_to_string("/usr/share/X11/xkb/rules/evdev.xml") else {
            return; // not a desktop Linux
        };
        assert_eq!(
            languages_from_xkb("us,es,latam,de,fr,br,ru", Some(&xml)),
            ["en", "es", "de", "fr", "pt", "ru"]
        );
    }

    #[test]
    fn rules_names_property() {
        assert_eq!(
            xkb_rules_names(b"evdev\0pc105\0us,es\0,\0grp:alt_shift_toggle\0"),
            ("evdev".into(), "us,es".into())
        );
        assert_eq!(xkb_rules_names(b""), (String::new(), String::new()));
    }

    #[test]
    fn windows_language_ids() {
        assert_eq!(language_from_langid(0x0409), Some("en")); // en-US
        assert_eq!(language_from_langid(0x080A), Some("es")); // es-MX
        assert_eq!(language_from_langid(0x0416), Some("pt")); // pt-BR
        assert_eq!(language_from_langid(0x0000), None);
    }
}
