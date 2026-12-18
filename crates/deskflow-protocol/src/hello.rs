//! Connection handshake (`kMsgHello` / `kMsgHelloBack`).
//!
//! The server speaks first with a 7-byte protocol name and its version; the
//! client answers with the same name, the version it will use and its name.
//! The 7-byte name is the one exception to the length-prefixed string rule.

use crate::wire::{DecodeError, Reader, Writer};
use std::fmt;

/// Protocol major version. Peers with a different major cannot talk.
pub const PROTOCOL_MAJOR: u16 = 1;
/// Highest protocol minor version this implementation speaks.
pub const PROTOCOL_MINOR: u16 = 8;
/// Lowest minor version a client of this implementation accepts (C++ `Client::setupComputer`).
pub const CLIENT_MIN_MINOR: u16 = 6;
/// Default TCP port.
pub const DEFAULT_PORT: u16 = 24800;
/// Largest hello reply the server accepts (C++ `kMaxHelloLength`).
pub const MAX_HELLO_LEN: usize = 1024;

/// Name sent in the first 7 bytes of the handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum NetworkProtocol {
    /// Default: Deskflow, Barrier and Input Leap.
    #[default]
    Barrier,
    /// Compatibility with Synergy 1 clients.
    Synergy,
}

impl NetworkProtocol {
    pub const fn wire_name(self) -> &'static [u8; 7] {
        match self {
            Self::Barrier => b"Barrier",
            Self::Synergy => b"Synergy",
        }
    }

    /// Case-insensitive, like the C++ `networkProtocolFromString`.
    pub fn from_wire(name: &[u8]) -> Option<Self> {
        [Self::Barrier, Self::Synergy]
            .into_iter()
            .find(|p| p.wire_name().eq_ignore_ascii_case(name))
    }

    /// Value used in the settings file (`server/protocol`).
    pub fn from_option(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "barrier" => Some(Self::Barrier),
            "synergy" => Some(Self::Synergy),
            _ => None,
        }
    }
}

impl fmt::Display for NetworkProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Barrier => "Barrier",
            Self::Synergy => "Synergy",
        })
    }
}

/// First message, server to client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hello {
    pub protocol: NetworkProtocol,
    pub major: u16,
    pub minor: u16,
}

impl Hello {
    pub fn current(protocol: NetworkProtocol) -> Self {
        Self {
            protocol,
            major: PROTOCOL_MAJOR,
            minor: PROTOCOL_MINOR,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(self.protocol.wire_name())
            .u16(self.major)
            .u16(self.minor);
        w.finish()
    }

    /// # Errors
    /// Truncated message, or a protocol name other than Barrier/Synergy.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(payload);
        let protocol = NetworkProtocol::from_wire(r.bytes(7)?)
            .ok_or(DecodeError::InvalidValue("unknown protocol name"))?;
        Ok(Self {
            protocol,
            major: r.u16()?,
            minor: r.u16()?,
        })
    }
}

/// Client reply to [`Hello`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloBack {
    pub protocol: NetworkProtocol,
    pub major: u16,
    pub minor: u16,
    pub name: String,
}

impl HelloBack {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.bytes(self.protocol.wire_name())
            .u16(self.major)
            .u16(self.minor)
            .string(self.name.as_bytes());
        w.finish()
    }

    /// # Errors
    /// Truncated or oversized message, or an unknown protocol name.
    pub fn decode(payload: &[u8]) -> Result<Self, DecodeError> {
        if payload.len() > MAX_HELLO_LEN {
            return Err(DecodeError::InvalidValue("hello reply too long"));
        }
        let mut r = Reader::new(payload);
        let protocol = NetworkProtocol::from_wire(r.bytes(7)?)
            .ok_or(DecodeError::InvalidValue("unknown protocol name"))?;
        Ok(Self {
            protocol,
            major: r.u16()?,
            minor: r.u16()?,
            name: r.text()?,
        })
    }
}

/// Result of the client side of version negotiation (C++ `Client::handleHello`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientNegotiation {
    /// Answer with this minor version.
    Use(u16),
    /// Different major, or a minor below what the client implements.
    Incompatible,
}

/// The client answers with the lower of the two minors, and refuses
/// versions it has no implementation for.
pub fn negotiate_client(server: &Hello) -> ClientNegotiation {
    if server.major != PROTOCOL_MAJOR {
        return ClientNegotiation::Incompatible;
    }
    let minor = server.minor.min(PROTOCOL_MINOR);
    if minor < CLIENT_MIN_MINOR {
        ClientNegotiation::Incompatible
    } else {
        ClientNegotiation::Use(minor)
    }
}

/// Server side: does it have a proxy for the version the client chose?
/// (C++ `ClientProxyUnknown::initProxy` supports 1.0 to 1.8.)
pub fn server_supports(major: u16, minor: u16) -> bool {
    major == PROTOCOL_MAJOR && minor <= PROTOCOL_MINOR
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_matches_documented_bytes() {
        // ProtocolTypes.h: "Barrier\x00\x01\x00\x08"
        assert_eq!(
            Hello::current(NetworkProtocol::Barrier).encode(),
            b"Barrier\x00\x01\x00\x08"
        );
    }

    #[test]
    fn hello_back_matches_documented_bytes() {
        // ProtocolTypes.h: "Barrier\x00\x01\x00\x08\x00\x00\x00\x0Bworkstation"
        let hb = HelloBack {
            protocol: NetworkProtocol::Barrier,
            major: 1,
            minor: 8,
            name: "workstation".into(),
        };
        let bytes = hb.encode();
        assert_eq!(bytes, b"Barrier\x00\x01\x00\x08\x00\x00\x00\x0Bworkstation");
        assert_eq!(HelloBack::decode(&bytes).unwrap(), hb);
    }

    #[test]
    fn protocol_name_is_case_insensitive() {
        let h = Hello::decode(b"SYNERGY\x00\x01\x00\x06").unwrap();
        assert_eq!(h.protocol, NetworkProtocol::Synergy);
        assert_eq!(h.minor, 6);
    }

    #[test]
    fn unknown_protocol_rejected() {
        assert!(Hello::decode(b"Foobar!\x00\x01\x00\x08").is_err());
    }

    #[test]
    fn client_downgrades_to_server_minor() {
        let h = Hello {
            protocol: NetworkProtocol::Barrier,
            major: 1,
            minor: 7,
        };
        assert_eq!(negotiate_client(&h), ClientNegotiation::Use(7));
        let newer = Hello {
            minor: 9,
            ..h.clone()
        };
        assert_eq!(negotiate_client(&newer), ClientNegotiation::Use(8));
        let old = Hello {
            minor: 5,
            ..h.clone()
        };
        assert_eq!(negotiate_client(&old), ClientNegotiation::Incompatible);
        let major = Hello { major: 2, ..h };
        assert_eq!(negotiate_client(&major), ClientNegotiation::Incompatible);
    }

    #[test]
    fn oversized_hello_back_rejected() {
        let hb = HelloBack {
            protocol: NetworkProtocol::Barrier,
            major: 1,
            minor: 8,
            name: "x".repeat(MAX_HELLO_LEN),
        };
        assert!(HelloBack::decode(&hb.encode()).is_err());
    }

    #[test]
    fn server_version_support() {
        assert!(server_supports(1, 0));
        assert!(server_supports(1, 8));
        assert!(!server_supports(1, 9));
        assert!(!server_supports(2, 0));
    }
}
