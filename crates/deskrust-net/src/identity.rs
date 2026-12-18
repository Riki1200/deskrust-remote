//! The local TLS identity: a self-signed certificate and its private key,
//! stored together in one PEM file (C++ `generatePemSelfSignedCert`,
//! default `tls/deskflow.pem`).
//!
//! Existing files from the C++ GUI hold an RSA key (PKCS#8) followed by the
//! certificate; they load as they are. New identities are ECDSA P-256: same
//! security as RSA-3072, much faster to generate and to handshake, and
//! accepted by the OpenSSL-based peers (Deskflow C++, Barrier, Input Leap).

use crate::fingerprint::Fingerprint;
use p256::ecdsa::signature::Signer as _;
use p256::ecdsa::{DerSignature, SigningKey};
use p256::elliptic_curve::Generate as _;
use p256::pkcs8::{EncodePrivateKey, LineEnding};
use rustls::pki_types::pem::{self, PemObject, SectionKind};
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use std::fmt;
use std::io;
use std::path::Path;

/// Validity of generated certificates, as in the C++ (peers pin the
/// fingerprint and do not check dates).
pub const VALIDITY_DAYS: i64 = 365;
/// Subject common name of generated certificates.
pub const COMMON_NAME: &str = "deskrust-remote";

/// Why an identity could not be loaded or created.
#[derive(Debug)]
pub enum IdentityError {
    Io(io::Error),
    /// The file has no `CERTIFICATE` block.
    MissingCertificate,
    /// The file has no private key block.
    MissingKey,
    /// The PEM or the key is malformed, or of an unsupported type.
    Invalid(String),
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "cannot access tls certificate: {e}"),
            Self::MissingCertificate => f.write_str("tls certificate file has no certificate"),
            Self::MissingKey => f.write_str("tls certificate file has no private key"),
            Self::Invalid(e) => write!(f, "invalid tls certificate: {e}"),
        }
    }
}

impl std::error::Error for IdentityError {}

impl From<io::Error> for IdentityError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Certificate chain and private key.
pub struct Identity {
    certs: Vec<CertificateDer<'static>>,
    key: PrivateKeyDer<'static>,
}

impl fmt::Debug for Identity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // never print the key
        f.debug_struct("Identity")
            .field("fingerprint", &self.fingerprint().to_hex(true))
            .finish_non_exhaustive()
    }
}

impl Clone for Identity {
    fn clone(&self) -> Self {
        Self {
            certs: self.certs.clone(),
            key: self.key.clone_key(),
        }
    }
}

impl Identity {
    /// Parse a PEM file holding a private key and certificate(s), in any order.
    /// Accepts PKCS#8, PKCS#1 (RSA) and SEC1 (EC) keys.
    ///
    /// # Errors
    /// No certificate, no key, or malformed PEM.
    pub fn from_pem(text: &[u8]) -> Result<Self, IdentityError> {
        let mut certs = Vec::new();
        let mut key = None;
        for item in <(SectionKind, Vec<u8>)>::pem_slice_iter(text) {
            let (kind, der) = item.map_err(|e| IdentityError::Invalid(pem_error(&e)))?;
            match kind {
                SectionKind::Certificate => certs.push(CertificateDer::from(der)),
                SectionKind::PrivateKey => key = Some(PrivateKeyDer::Pkcs8(der.into())),
                SectionKind::RsaPrivateKey => key = Some(PrivateKeyDer::Pkcs1(der.into())),
                SectionKind::EcPrivateKey => key = Some(PrivateKeyDer::Sec1(der.into())),
                _ => {}
            }
        }
        if certs.is_empty() {
            return Err(IdentityError::MissingCertificate);
        }
        let key = key.ok_or(IdentityError::MissingKey)?;
        let identity = Self { certs, key };
        identity.check_key()?;
        Ok(identity)
    }

    /// # Errors
    /// See [`Identity::from_pem`].
    pub fn load(path: &Path) -> Result<Self, IdentityError> {
        Self::from_pem(&std::fs::read(path)?)
    }

    /// Fail early, with a clear message, if the TLS provider cannot use the key
    /// (C++ `SSL_CTX_check_private_key`).
    fn check_key(&self) -> Result<(), IdentityError> {
        rustls_rustcrypto::provider()
            .key_provider
            .load_private_key(self.key.clone_key())
            .map(|_| ())
            .map_err(|e| IdentityError::Invalid(format!("unsupported private key: {e}")))
    }

    /// New self-signed ECDSA P-256 identity.
    ///
    /// # Errors
    /// Only if certificate encoding fails, which would be a bug.
    pub fn generate() -> Result<(Self, String), IdentityError> {
        let mut rng = getrandom::rand_core::UnwrapErr(getrandom::SysRng);
        let key = EcdsaKey::new(SigningKey::generate_from_rng(&mut rng));

        let mut params = rcgen::CertificateParams::default();
        params.distinguished_name = rcgen::DistinguishedName::new();
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, COMMON_NAME);
        let now = time::OffsetDateTime::now_utc();
        params.not_before = now;
        params.not_after = now + time::Duration::days(VALIDITY_DAYS);
        let mut serial = [0u8; 16];
        getrandom::fill(&mut serial)
            .map_err(|e| IdentityError::Invalid(format!("no system randomness: {e}")))?;
        serial[0] &= 0x7f; // positive DER INTEGER
        serial[0] |= 0x01; // and never shorter than 16 bytes
        params.serial_number = Some(rcgen::SerialNumber::from_slice(&serial));
        let cert = params
            .self_signed(&key)
            .map_err(|e| IdentityError::Invalid(e.to_string()))?;

        let key_pem = key
            .signing
            .to_pkcs8_pem(LineEnding::LF)
            .map_err(|e| IdentityError::Invalid(e.to_string()))?;
        // key first, then certificate: the C++ layout
        let pem = format!("{}{}", key_pem.as_str(), cert.pem());
        let identity = Self::from_pem(pem.as_bytes())?;
        Ok((identity, pem))
    }

    /// Generate and write a new identity to `path`, readable only by the owner.
    ///
    /// # Errors
    /// The file cannot be written.
    pub fn generate_to(path: &Path) -> Result<Self, IdentityError> {
        let (identity, pem) = Self::generate()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        write_private(path, pem.as_bytes())?;
        Ok(identity)
    }

    /// Load `path`, or create it if it does not exist.
    ///
    /// # Errors
    /// The file exists but is invalid, or cannot be created.
    pub fn load_or_generate(path: &Path) -> Result<Self, IdentityError> {
        match Self::load(path) {
            Err(IdentityError::Io(e)) if e.kind() == io::ErrorKind::NotFound => {
                Self::generate_to(path)
            }
            other => other,
        }
    }

    /// SHA-256 of the leaf certificate: what peers pin.
    pub fn fingerprint(&self) -> Fingerprint {
        Fingerprint::sha256_of(&self.certs[0])
    }

    pub(crate) fn cert_chain(&self) -> Vec<CertificateDer<'static>> {
        self.certs.clone()
    }

    pub(crate) fn key(&self) -> PrivateKeyDer<'static> {
        self.key.clone_key()
    }
}

fn pem_error(e: &pem::Error) -> String {
    format!("{e:?}")
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    // On Windows the file inherits the ACL of the per-user settings directory.
    std::fs::write(path, data)
}

/// P-256 key usable by rcgen without ring or aws-lc.
struct EcdsaKey {
    signing: SigningKey,
    public: Box<[u8]>,
}

impl EcdsaKey {
    fn new(signing: SigningKey) -> Self {
        // uncompressed SEC1 point, as X.509 SubjectPublicKeyInfo expects
        let public = signing.verifying_key().to_sec1_bytes();
        Self { signing, public }
    }
}

impl rcgen::PublicKeyData for EcdsaKey {
    fn der_bytes(&self) -> &[u8] {
        &self.public
    }

    fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
        &rcgen::PKCS_ECDSA_P256_SHA256
    }
}

impl rcgen::SigningKey for EcdsaKey {
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rcgen::Error> {
        let sig: DerSignature = self.signing.sign(msg);
        Ok(sig.as_bytes().to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_identity_reloads_with_same_fingerprint() {
        let (identity, pem) = Identity::generate().unwrap();
        assert!(pem.starts_with("-----BEGIN PRIVATE KEY-----"));
        assert!(pem.contains("-----BEGIN CERTIFICATE-----"));
        let again = Identity::from_pem(pem.as_bytes()).unwrap();
        assert_eq!(identity.fingerprint(), again.fingerprint());
        assert!(!format!("{identity:?}").contains("PRIVATE"));
    }

    #[test]
    fn two_identities_differ() {
        let (a, _) = Identity::generate().unwrap();
        let (b, _) = Identity::generate().unwrap();
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn missing_parts_reported() {
        let (_, pem) = Identity::generate().unwrap();
        let cert_only = &pem[pem.find("-----BEGIN CERTIFICATE").unwrap()..];
        assert!(matches!(
            Identity::from_pem(cert_only.as_bytes()),
            Err(IdentityError::MissingKey)
        ));
        let key_only = &pem[..pem.find("-----BEGIN CERTIFICATE").unwrap()];
        assert!(matches!(
            Identity::from_pem(key_only.as_bytes()),
            Err(IdentityError::MissingCertificate)
        ));
    }

    #[test]
    fn load_or_generate_creates_private_file() {
        let dir = std::env::temp_dir().join(format!("deskrust-id-{}", std::process::id()));
        let path = dir.join("tls").join("deskrust-remote.pem");
        let created = Identity::load_or_generate(&path).unwrap();
        let loaded = Identity::load_or_generate(&path).unwrap();
        assert_eq!(created.fingerprint(), loaded.fingerprint());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
