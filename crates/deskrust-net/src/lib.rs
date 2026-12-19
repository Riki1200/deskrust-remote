//! Deskflow transport.
//!
//! - [`fingerprint`]: SHA-256 fingerprints and the `trusted-servers` /
//!   `trusted-clients` files;
//! - [`identity`]: the local certificate and key (`tls/deskflow.pem`);
//! - [`connection`]: TCP, TLS with fingerprint pinning, framed messages.
//!
//! All cryptography is pure Rust (rustls with the RustCrypto provider): no
//! OpenSSL, ring or aws-lc, nothing compiled from C.

pub mod connection;
pub mod fingerprint;
pub mod identity;
pub mod netwatch;
mod tls;
pub mod traffic;

pub use connection::{
    BoxIo, ClientSecurity, Connection, DEFAULT_HANDSHAKE_TIMEOUT, DialFuture, Dialer, FrameReader,
    FrameWriter, Incoming, Io, Listener, NetError, Peer, ServerSecurity, connect, connect_over,
};
pub use fingerprint::{Fingerprint, FingerprintDb};
pub use identity::{Identity, IdentityError};
