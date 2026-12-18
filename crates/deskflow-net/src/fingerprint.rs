//! Certificate fingerprints and the trusted-fingerprint files
//! (C++ `Fingerprint`, `FingerprintDatabase`, `SecureUtils`).
//!
//! A file holds one fingerprint per line:
//! - `v2:sha256:<64 lowercase hex>` (current format, the only one checked),
//! - `v2:sha1:<40 hex>` or `AA:BB:...` (legacy SHA-1, kept but never matched,
//!   because peers are always identified by SHA-256).

use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io;
use std::path::Path;

/// Hash algorithm of a fingerprint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Algorithm {
    Sha1,
    Sha256,
}

impl Algorithm {
    fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }

    fn len(self) -> usize {
        match self {
            Self::Sha1 => 20,
            Self::Sha256 => 32,
        }
    }
}

/// A certificate fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Fingerprint {
    algorithm: Algorithm,
    bytes: Vec<u8>,
}

impl Fingerprint {
    /// SHA-256 of a DER certificate, which is how peers are identified.
    pub fn sha256_of(cert_der: &[u8]) -> Self {
        Self {
            algorithm: Algorithm::Sha256,
            bytes: Sha256::digest(cert_der).to_vec(),
        }
    }

    /// `None` if the length does not match the algorithm.
    pub fn new(algorithm: Algorithm, bytes: Vec<u8>) -> Option<Self> {
        (bytes.len() == algorithm.len()).then_some(Self { algorithm, bytes })
    }

    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Line written to the trusted-fingerprint files.
    pub fn to_db_line(&self) -> String {
        format!(
            "v2:{}:{}",
            self.algorithm.name(),
            hex(&self.bytes, None, false)
        )
    }

    /// Parse a database line; `None` for anything invalid (such lines are
    /// skipped, as in the C++ reader).
    pub fn from_db_line(line: &str) -> Option<Self> {
        let line = line.trim_end_matches(['\r', '\n']);
        if let Some(rest) = line.strip_prefix("v2:") {
            let (alg, data) = rest.split_once(':')?;
            if data.contains(':') {
                return None;
            }
            let algorithm = match alg.to_ascii_lowercase().as_str() {
                "sha1" => Algorithm::Sha1,
                "sha256" => Algorithm::Sha256,
                _ => return None,
            };
            return Self::new(algorithm, from_hex(data)?);
        }
        // v1: SHA-1 as 20 colon-separated hex pairs
        if line.len() == 59 && line.matches(':').count() == 19 {
            return Self::new(Algorithm::Sha1, from_hex(&line.replace(':', ""))?);
        }
        None
    }

    /// Upper-case hex, as the C++ shows and logs it (`AB12...` or `AB:12:...`).
    pub fn to_hex(&self, separators: bool) -> String {
        hex(&self.bytes, separators.then_some(':'), true)
    }

    /// The "randomart" picture the GUI shows next to the fingerprint
    /// (C++ `generateFingerprintArt`, after OpenSSH).
    pub fn art(&self) -> String {
        const COLS: usize = 17;
        const ROWS: usize = 9;
        let pool: Vec<char> = " .o+=*BOX@%&#/^SE".chars().collect();
        let max = pool.len() - 1;
        let mut field = [[0usize; ROWS]; COLS];
        let (mut x, mut y) = (COLS / 2, ROWS / 2);
        for &byte in &self.bytes {
            let mut b = byte;
            for _ in 0..4 {
                x = if b & 1 != 0 {
                    (x + 1).min(COLS - 1)
                } else {
                    x.saturating_sub(1)
                };
                y = if b & 2 != 0 {
                    (y + 1).min(ROWS - 1)
                } else {
                    y.saturating_sub(1)
                };
                if field[x][y] < max - 2 {
                    field[x][y] += 1;
                }
                b >>= 2;
            }
        }
        field[COLS / 2][ROWS / 2] = max - 1;
        field[x][y] = max;

        let mut out = String::from("╔═════════════════╗\n");
        for row in 0..ROWS {
            out.push('║');
            for col in field.iter() {
                out.push(pool[col[row].min(max)]);
            }
            out.push_str("║\n");
        }
        out.push_str("╚═════════════════╝");
        out
    }
}

fn hex(bytes: &[u8], sep: Option<char>, upper: bool) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            if let Some(s) = sep {
                out.push(s);
            }
        }
        let _ = if upper {
            write!(out, "{b:02X}")
        } else {
            write!(out, "{b:02x}")
        };
    }
    out
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// A trusted-fingerprint file (`tls/trusted-servers`, `tls/trusted-clients`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FingerprintDb {
    entries: Vec<Fingerprint>,
}

impl FingerprintDb {
    pub fn parse(text: &str) -> Self {
        Self {
            entries: text.lines().filter_map(Fingerprint::from_db_line).collect(),
        }
    }

    /// Read `path`. A missing file is an empty database.
    ///
    /// # Errors
    /// The file exists but cannot be read.
    pub fn load(path: &Path) -> io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(t) => Ok(Self::parse(&t)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Write atomically: a temporary file next to `path`, then a rename, so a
    /// crash never leaves a truncated trust list.
    ///
    /// # Errors
    /// The directory is not writable.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(&tmp, path)
    }

    pub fn to_text(&self) -> String {
        self.entries.iter().map(|f| f.to_db_line() + "\n").collect()
    }

    pub fn entries(&self) -> &[Fingerprint] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_trusted(&self, fp: &Fingerprint) -> bool {
        self.entries.contains(fp)
    }

    pub fn add(&mut self, fp: Fingerprint) {
        if !self.is_trusted(&fp) {
            self.entries.push(fp);
        }
    }

    pub fn remove(&mut self, fp: &Fingerprint) {
        self.entries.retain(|e| e != fp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA256_LINE: &str =
        "v2:sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn db_line_round_trip() {
        let fp = Fingerprint::from_db_line(SHA256_LINE).unwrap();
        assert_eq!(fp.algorithm(), Algorithm::Sha256);
        assert_eq!(fp.to_db_line(), SHA256_LINE);
        // algorithm and hex are case-insensitive on read, lower-case on write
        let upper = "v2:SHA256:0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF";
        assert_eq!(Fingerprint::from_db_line(upper), Some(fp));
    }

    #[test]
    fn legacy_sha1_line() {
        let v1 = "AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD";
        let fp = Fingerprint::from_db_line(v1).unwrap();
        assert_eq!(fp.algorithm(), Algorithm::Sha1);
        assert_eq!(
            fp.to_db_line(),
            "v2:sha1:aabbccddeeff00112233445566778899aabbccdd"
        );
    }

    #[test]
    fn invalid_lines_skipped() {
        for bad in [
            "",
            "v2:sha256:00",
            "v2:md5:00112233445566778899aabbccddeeff",
            "v2:sha256:zz23456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
            "v2:sha256:01:23",
            "garbage",
        ] {
            assert_eq!(Fingerprint::from_db_line(bad), None, "{bad}");
        }
        let db = FingerprintDb::parse(&format!("garbage\n\n{SHA256_LINE}\r\n"));
        assert_eq!(db.entries().len(), 1);
    }

    #[test]
    fn hex_forms() {
        let fp = Fingerprint::new(Algorithm::Sha1, vec![0xab; 20]).unwrap();
        assert!(fp.to_hex(false).starts_with("ABAB"));
        assert!(fp.to_hex(true).starts_with("AB:AB:"));
        assert_eq!(fp.to_hex(true).len(), 59);
    }

    #[test]
    fn sha256_of_matches_known_vector() {
        // SHA-256("abc")
        assert_eq!(
            Fingerprint::sha256_of(b"abc").to_hex(false),
            "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"
        );
    }

    #[test]
    fn art_shape() {
        let art = Fingerprint::sha256_of(b"abc").art();
        let lines: Vec<&str> = art.lines().collect();
        assert_eq!(lines.len(), 11);
        assert!(lines[1..10].iter().all(|l| l.chars().count() == 19));
        assert_eq!(art.matches('S').count(), 1, "start marker");
        assert_eq!(art.matches('E').count(), 1, "end marker");
    }

    #[test]
    fn add_remove_save_load() {
        let dir = std::env::temp_dir().join(format!("deskflow-fpdb-{}", std::process::id()));
        let path = dir.join("trusted-servers");
        let fp = Fingerprint::sha256_of(b"peer");
        let mut db = FingerprintDb::default();
        db.add(fp.clone());
        db.add(fp.clone());
        assert_eq!(db.entries().len(), 1);
        db.save(&path).unwrap();
        let loaded = FingerprintDb::load(&path).unwrap();
        assert!(loaded.is_trusted(&fp));
        db.remove(&fp);
        assert!(db.is_empty());
        assert!(
            FingerprintDb::load(&dir.join("missing"))
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
