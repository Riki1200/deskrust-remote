//! What one DeskRust Remote tells another about its computer: system,
//! desktop, how it is attached to the network, battery. Deskflow has no
//! such message, so it only travels between two DeskRust Remotes:
//!
//! 1. The server lists [`DESKRUST_ABOUT`](crate::options::DESKRUST_ABOUT)
//!    in its options. Deskflow clients skip options they do not know.
//! 2. A DeskRust client that sees it sends an [`ABOUT`] message, and again
//!    every minute (the battery changes).
//! 3. The server answers each one with its own.
//!
//! A Deskflow server never gets one, as it never sends the option.
//!
//! The payload is UTF-8 text, one `key=value` per line. Unknown keys are
//! skipped, so either side can add fields.

/// Message code of the about message.
pub const ABOUT: [u8; 4] = *b"XDRI";

/// Longest payload read; anything longer is not an about message we sent.
pub const MAX_LEN: usize = 4096;

/// The operating system family, for the icon.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum System {
    #[default]
    Unknown,
    Linux,
    MacOs,
    Windows,
    Bsd,
}

impl System {
    /// The system this program was built for.
    #[must_use]
    pub const fn this() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(any(
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )) {
            Self::Bsd
        } else {
            Self::Unknown
        }
    }

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::Linux => "linux",
            Self::MacOs => "macos",
            Self::Windows => "windows",
            Self::Bsd => "bsd",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "linux" => Self::Linux,
            "macos" => Self::MacOs,
            "windows" => Self::Windows,
            "bsd" => Self::Bsd,
            _ => Self::Unknown,
        }
    }
}

/// How a computer is attached for one connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Link {
    #[default]
    Unknown,
    /// Both ends on the same computer.
    Loopback,
    Ethernet,
    WiFi,
    Bluetooth,
    /// A phone shared over USB, or a USB network adapter.
    Usb,
    /// A tunnel: VPN, WireGuard, Tailscale.
    Vpn,
}

impl Link {
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::Loopback => "loopback",
            Self::Ethernet => "ethernet",
            Self::WiFi => "wifi",
            Self::Bluetooth => "bluetooth",
            Self::Usb => "usb",
            Self::Vpn => "vpn",
        }
    }

    #[must_use]
    pub fn from_key(key: &str) -> Self {
        match key {
            "loopback" => Self::Loopback,
            "ethernet" => Self::Ethernet,
            "wifi" => Self::WiFi,
            "bluetooth" => Self::Bluetooth,
            "usb" => Self::Usb,
            "vpn" => Self::Vpn,
            _ => Self::Unknown,
        }
    }
}

/// A battery, when the computer has one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Battery {
    /// 0 to 100.
    pub percent: u8,
    pub charging: bool,
    /// On mains power (charging, or full and plugged in).
    pub plugged: bool,
}

/// What a computer says about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct About {
    /// Its screen name, as the layout knows it.
    pub name: String,
    /// DeskRust Remote's version, `0.1.11`.
    pub app: String,
    pub system: System,
    /// `Fedora Linux 45 (Workstation Edition)`, `macOS 26.1`, `Windows 11 Pro 24H2`.
    pub os: String,
    /// `x86_64`, `aarch64`.
    pub arch: String,
    /// `GNOME · Wayland`; empty where there is only one desktop.
    pub desktop: String,
    /// How this computer reaches the other one on this connection.
    pub link: Link,
    /// The network interface of that link: `wlp2s0`, `en0`, `Wi-Fi`.
    pub interface: String,
    pub battery: Option<Battery>,
    /// How many monitors, 0 when unknown.
    pub monitors: u16,
    /// The whole desktop in pixels, all monitors; 0 when unknown.
    pub width: i32,
    pub height: i32,
}

fn clean(v: &str) -> String {
    v.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(200)
        .collect()
}

impl About {
    /// The fields as `(key, value)`, for this message and the GUI's line.
    #[must_use]
    pub fn fields(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("name", clean(&self.name)),
            ("app", clean(&self.app)),
            ("sys", self.system.key().to_owned()),
            ("os", clean(&self.os)),
            ("arch", clean(&self.arch)),
            ("desk", clean(&self.desktop)),
            ("link", self.link.key().to_owned()),
            ("if", clean(&self.interface)),
            ("mon", self.monitors.to_string()),
            ("w", self.width.to_string()),
            ("h", self.height.to_string()),
        ];
        if let Some(b) = self.battery {
            out.push(("bat", b.percent.to_string()));
            out.push(("chg", u8::from(b.charging).to_string()));
            out.push(("ac", u8::from(b.plugged).to_string()));
        }
        out
    }

    /// Set one field from [`fields`](Self::fields); unknown keys are skipped.
    pub fn set(&mut self, key: &str, value: &str) {
        let battery = || self.battery.unwrap_or_default();
        match key {
            "name" => self.name = clean(value),
            "app" => self.app = clean(value),
            "sys" => self.system = System::from_key(value),
            "os" => self.os = clean(value),
            "arch" => self.arch = clean(value),
            "desk" => self.desktop = clean(value),
            "link" => self.link = Link::from_key(value),
            "if" => self.interface = clean(value),
            "mon" => self.monitors = value.parse().unwrap_or(0),
            "w" => self.width = value.parse().unwrap_or(0),
            "h" => self.height = value.parse().unwrap_or(0),
            "bat" => {
                let mut b = battery();
                b.percent = value.parse::<u8>().unwrap_or(0).min(100);
                self.battery = Some(b);
            }
            "chg" => {
                let mut b = battery();
                b.charging = value == "1";
                self.battery = Some(b);
            }
            "ac" => {
                let mut b = battery();
                b.plugged = value == "1";
                self.battery = Some(b);
            }
            _ => {}
        }
    }

    /// The message payload.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = String::new();
        for (k, v) in self.fields() {
            out.push_str(k);
            out.push('=');
            out.push_str(&v);
            out.push('\n');
        }
        out.into_bytes()
    }

    /// Read a payload; `None` when it is too long or not text.
    #[must_use]
    pub fn decode(payload: &[u8]) -> Option<Self> {
        if payload.len() > MAX_LEN {
            return None;
        }
        let text = std::str::from_utf8(payload).ok()?;
        let mut about = Self::default();
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                about.set(k, v);
            }
        }
        Some(about)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> About {
        About {
            name: "macbook".into(),
            app: "0.1.11".into(),
            system: System::MacOs,
            os: "macOS 26.1".into(),
            arch: "aarch64".into(),
            desktop: String::new(),
            link: Link::WiFi,
            interface: "en0".into(),
            battery: Some(Battery {
                percent: 87,
                charging: true,
                plugged: true,
            }),
            monitors: 2,
            width: 3024,
            height: 1964,
        }
    }

    #[test]
    fn round_trip() {
        let a = sample();
        assert_eq!(About::decode(&a.encode()), Some(a));
        let mut b = sample();
        b.battery = None;
        assert_eq!(About::decode(&b.encode()), Some(b));
    }

    #[test]
    fn newlines_cannot_add_fields() {
        let mut a = sample();
        a.os = "evil\nlink=vpn".into();
        let back = About::decode(&a.encode()).unwrap();
        assert_eq!(back.link, Link::WiFi);
        assert_eq!(back.os, "evil link=vpn");
    }

    #[test]
    fn unknown_keys_and_junk_are_skipped() {
        let a = About::decode(b"os=Linux\nfuture=1\nno equals\nbat=250").unwrap();
        assert_eq!(a.os, "Linux");
        assert_eq!(a.battery.map(|b| b.percent), Some(100));
        assert_eq!(About::decode(&[0xff, 0xfe]), None);
        assert_eq!(About::decode(&vec![b'a'; MAX_LEN + 1]), None);
    }
}
