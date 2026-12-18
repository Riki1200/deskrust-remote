//! Trusted-computer lists and the identity of this computer.

use deskrust_config::Settings;
use deskrust_net::{Fingerprint, FingerprintDb, Identity};
use std::path::PathBuf;

/// Which list a peer goes to: a client trusts servers, a server clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    Servers,
    Clients,
}

pub(crate) fn db_path(settings: &Settings, side: Side) -> PathBuf {
    let sec = settings.security();
    match side {
        Side::Servers => sec.trusted_servers,
        Side::Clients => sec.trusted_clients,
    }
}

/// A SHA-256 fingerprint as the core sends it (hex, no separators).
pub(crate) fn parse_hex(hex: &str) -> Option<Fingerprint> {
    Fingerprint::from_db_line(&format!("v2:sha256:{}", hex.trim()))
}

pub(crate) fn is_trusted(settings: &Settings, side: Side, fp: &Fingerprint) -> bool {
    FingerprintDb::load(&db_path(settings, side)).is_ok_and(|db| db.is_trusted(fp))
}

/// # Errors
/// The list cannot be read or written.
pub(crate) fn trust(settings: &Settings, side: Side, fp: Fingerprint) -> std::io::Result<()> {
    let path = db_path(settings, side);
    let mut db = FingerprintDb::load(&path)?;
    db.add(fp);
    db.save(&path)
}

/// # Errors
/// The list cannot be read or written.
pub(crate) fn forget(settings: &Settings, side: Side, fp: &Fingerprint) -> std::io::Result<()> {
    let path = db_path(settings, side);
    let mut db = FingerprintDb::load(&path)?;
    db.remove(fp);
    db.save(&path)
}

pub(crate) fn list(settings: &Settings, side: Side) -> Vec<Fingerprint> {
    FingerprintDb::load(&db_path(settings, side))
        .map(|db| db.entries().to_vec())
        .unwrap_or_default()
}

/// This computer's fingerprint. The certificate is created when it does
/// not exist yet (an existing one is never replaced here).
pub(crate) fn own_fingerprint(settings: &Settings) -> Result<Fingerprint, String> {
    let path = settings.security().certificate;
    Identity::load_or_generate(&path)
        .map(|id| id.fingerprint())
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Replace this computer's certificate with a new one. The old file is
/// kept as `<name>.pem.old` (`.old.2`, `.old.3`... when that exists).
pub(crate) fn regenerate(settings: &Settings) -> Result<Fingerprint, String> {
    let path = settings.security().certificate;
    let tmp = path.with_extension("pem.new");
    let id = Identity::generate_to(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    if path.exists() {
        let old = (1..)
            .map(|n| match n {
                1 => path.with_extension("pem.old"),
                n => path.with_extension(format!("pem.old.{n}")),
            })
            .find(|p| !p.exists())
            .unwrap_or_else(|| path.with_extension("pem.old"));
        std::fs::rename(&path, &old).map_err(|e| format!("{}: {e}", old.display()))?;
    }
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(id.fingerprint())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_from_the_core() {
        let hex = "AB".repeat(32);
        let fp = parse_hex(&hex).unwrap();
        assert_eq!(fp.to_hex(false), hex);
        assert!(parse_hex("XYZ").is_none());
    }
}
