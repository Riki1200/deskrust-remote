//! Bluetooth for DeskRust Remote: the way to reach the other computer when
//! the network does not (a router that keeps Wi-Fi devices apart, no
//! shared network at all).
//!
//! The network stays the first choice. A client tries it first and uses
//! Bluetooth only when it fails ([`BluetoothDialer`] is its fallback); a
//! server takes clients from both ([`serve`]).
//!
//! The link is Bluetooth Classic RFCOMM: a reliable byte stream, like TCP.
//! The same TLS, signatures and messages run over it unchanged. Computers
//! must be paired first, in the system's Bluetooth settings; we never pair.
//!
//! | System  | How                                   | Client | Server |
//! |---------|---------------------------------------|--------|--------|
//! | Linux   | BlueZ over D-Bus (zbus)               | yes    | yes    |
//! | macOS   | IOBluetooth (objc2)                   | yes    | yes    |
//! | Windows | Winsock Bluetooth sockets (windows-sys) | yes  | yes    |
//! | others  | —                                     | no     | no     |

use deskrust_net::{BoxIo, DialFuture, Dialer, Peer};
use std::fmt;
use std::io;
use tokio::sync::mpsc::UnboundedSender;

#[cfg(any(target_os = "macos", windows, test))]
mod bridge;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as imp;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod unsupported;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
use unsupported as imp;

/// The service DeskRust Remote publishes and looks for. Random, made for
/// this program; the server's SDP record carries it with its RFCOMM channel.
pub const SERVICE_UUID: &str = "6f3c9a1e-5b2d-4e8f-9c47-2a1d0b7e8f31";

/// The same, as bytes (big-endian, as SDP and Windows' GUID fields order
/// them from it).
pub const SERVICE_UUID_BYTES: [u8; 16] = [
    0x6f, 0x3c, 0x9a, 0x1e, 0x5b, 0x2d, 0x4e, 0x8f, 0x9c, 0x47, 0x2a, 0x1d, 0x0b, 0x7e, 0x8f, 0x31,
];

/// The name the service is published under.
pub const SERVICE_NAME: &str = "DeskRust Remote";

/// Whether this build can use Bluetooth at all.
#[must_use]
pub const fn supported() -> bool {
    cfg!(any(target_os = "linux", target_os = "macos", windows))
}

/// A computer paired with this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// `AA:BB:CC:DD:EE:FF`, upper case.
    pub address: String,
    /// The name the user knows it by.
    pub name: String,
    pub connected: bool,
}

/// The computers paired with this one, by name. Fails when Bluetooth is
/// missing, off, or (macOS) not allowed.
///
/// # Errors
/// Bluetooth is unavailable; the message says why.
pub async fn paired_devices() -> io::Result<Vec<Device>> {
    let mut devices = imp::paired_devices().await?;
    devices.sort_by_key(|d| d.name.to_lowercase());
    Ok(devices)
}

/// Accept clients over Bluetooth until the returned [`Serving`] is dropped.
/// Each one arrives on `incoming` with its address, to go through the same
/// TLS and handshake as a TCP client.
///
/// # Errors
/// Bluetooth is unavailable, or the service cannot be published.
pub async fn serve(incoming: UnboundedSender<(BoxIo, Peer)>) -> io::Result<Serving> {
    imp::serve(incoming)
        .await
        .map(|inner| Serving { _inner: inner })
}

/// Publishing the service; dropping it stops.
pub struct Serving {
    _inner: imp::Serving,
}

impl Serving {
    /// Whether clients can still reach the service: Bluetooth is on and
    /// the system's Bluetooth service did not restart (which drops the
    /// service without telling us). Cheap enough to call every few seconds.
    ///
    /// # Errors
    /// Clients cannot reach it any more; drop it and [`serve`] again.
    pub async fn check(&self) -> io::Result<()> {
        self._inner.check().await
    }
}

impl fmt::Debug for Serving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Serving")
    }
}

/// Opens an RFCOMM channel to the server: a client's fallback.
#[derive(Debug, Clone)]
pub struct BluetoothDialer {
    address: String,
    name: String,
}

impl BluetoothDialer {
    /// `address` as `AA:BB:CC:DD:EE:FF` (any case, `-` allowed); `name` is
    /// only for messages.
    ///
    /// # Errors
    /// The address is not a Bluetooth address.
    pub fn new(address: &str, name: &str) -> io::Result<Self> {
        let address = normalize_address(address).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not a Bluetooth address: {address:?}"),
            )
        })?;
        let name = if name.trim().is_empty() {
            address.clone()
        } else {
            name.trim().to_owned()
        };
        Ok(Self { address, name })
    }

    #[must_use]
    pub fn address(&self) -> &str {
        &self.address
    }
}

impl Dialer for BluetoothDialer {
    fn describe(&self) -> String {
        format!("Bluetooth to {}", self.name)
    }

    fn dial(&self) -> DialFuture<'_> {
        Box::pin(async move {
            let io = imp::dial(&self.address).await?;
            Ok((io, Peer::Bluetooth(self.address.clone())))
        })
    }
}

/// `aa-bb-cc-dd-ee-ff` or `AABBCCDDEEFF` → `AA:BB:CC:DD:EE:FF`.
#[must_use]
pub fn normalize_address(text: &str) -> Option<String> {
    let hex: String = text
        .trim()
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '_'))
        .collect();
    if hex.len() != 12 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_uppercase();
    let pairs: Vec<&str> = (0..6).map(|i| &hex[i * 2..i * 2 + 2]).collect();
    Some(pairs.join(":"))
}

/// The 48-bit number of a normalized address.
#[cfg_attr(not(windows), allow(dead_code))]
fn address_number(address: &str) -> Option<u64> {
    u64::from_str_radix(&normalize_address(address)?.replace(':', ""), 16).ok()
}

/// A 48-bit device number as `AA:BB:CC:DD:EE:FF`.
#[cfg_attr(not(windows), allow(dead_code))]
fn address_text(number: u64) -> String {
    let b = number.to_be_bytes();
    format!(
        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
        b[2], b[3], b[4], b[5], b[6], b[7]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(
            normalize_address("aa-bb-cc-dd-ee-0f").as_deref(),
            Some("AA:BB:CC:DD:EE:0F")
        );
        assert_eq!(
            normalize_address(" AABBCCDDEEFF ").as_deref(),
            Some("AA:BB:CC:DD:EE:FF")
        );
        assert_eq!(normalize_address("AA:BB:CC:DD:EE"), None);
        assert_eq!(normalize_address("AA:BB:CC:DD:EE:GG"), None);
        assert_eq!(address_number("00:1A:7D:DA:71:13"), Some(0x001A_7DDA_7113));
        assert_eq!(address_text(0x001A_7DDA_7113), "00:1A:7D:DA:71:13");
    }

    #[test]
    fn uuid_bytes_match_the_text() {
        let hex: String = SERVICE_UUID.chars().filter(|c| *c != '-').collect();
        let bytes: Vec<u8> = (0..16)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        assert_eq!(bytes, SERVICE_UUID_BYTES);
    }

    #[test]
    fn a_dialer_needs_a_real_address() {
        assert!(BluetoothDialer::new("not an address", "x").is_err());
        let d = BluetoothDialer::new("aa:bb:cc:dd:ee:ff", "").unwrap();
        assert_eq!(d.address(), "AA:BB:CC:DD:EE:FF");
        assert_eq!(d.describe(), "Bluetooth to AA:BB:CC:DD:EE:FF");
    }
}
