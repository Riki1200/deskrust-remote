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

/// One monitor, in the desktop's coordinates (the ones the cursor uses).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Monitor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// The main monitor (menu bar, taskbar).
    pub main: bool,
}

impl Monitor {
    /// Whether the point is on this monitor.
    #[must_use]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x
            && y >= self.y
            && i64::from(x) < i64::from(self.x) + i64::from(self.width)
            && i64::from(y) < i64::from(self.y) + i64::from(self.height)
    }
}

/// The client types the server's physical keys with its own layout.
pub const TYPING_OWN: &str = "own";
/// The client types the characters the server worked out.
pub const TYPING_CHARS: &str = "chars";
/// Added to a Mac's typing mode (`own+cmd`): Ctrl works as Command.
pub const TYPING_CMD: &str = "+cmd";
/// Added to a Mac's typing mode: modifiers by position (Alt is Command).
pub const TYPING_POS: &str = "+pos";
/// Added to a Mac's typing mode: modifiers as the Mac's own settings say.
pub const TYPING_MAC: &str = "+mac";

/// At most this many monitors are told.
pub const MAX_MONITORS: usize = 16;

/// `x,y,w,h,main;...`
fn encode_monitors(list: &[Monitor]) -> String {
    list.iter()
        .take(MAX_MONITORS)
        .map(|m| {
            format!(
                "{},{},{},{},{}",
                m.x,
                m.y,
                m.width,
                m.height,
                u8::from(m.main)
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn decode_monitors(text: &str) -> Vec<Monitor> {
    text.split(';')
        .filter_map(|one| {
            let mut n = one.split(',').map(|v| v.trim().parse::<i32>());
            let (Some(Ok(x)), Some(Ok(y)), Some(Ok(width)), Some(Ok(height))) =
                (n.next(), n.next(), n.next(), n.next())
            else {
                return None;
            };
            let main = matches!(n.next(), Some(Ok(1)));
            (width > 0 && height > 0).then_some(Monitor {
                x,
                y,
                width,
                height,
                main,
            })
        })
        .take(MAX_MONITORS)
        .collect()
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
    /// Where each monitor is, when known; may be empty even when
    /// [`monitors`](Self::monitors) is not.
    pub screens: Vec<Monitor>,
    /// The keyboard layout in use, as the system names it ("Spanish
    /// (Latin American)", "Spanish ISO"); empty when unknown.
    pub keyboard: String,
    /// On a client, how it types the server's keys: [`TYPING_OWN`] or
    /// [`TYPING_CHARS`]; a Mac adds how it takes a PC keyboard's modifiers
    /// ([`TYPING_MAC`], [`TYPING_CMD`] or [`TYPING_POS`]). Empty on servers.
    pub typing: String,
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
        if !self.screens.is_empty() {
            out.push(("scr", encode_monitors(&self.screens)));
        }
        if !self.keyboard.is_empty() {
            out.push(("kbd", clean(&self.keyboard)));
        }
        if !self.typing.is_empty() {
            out.push(("kmode", clean(&self.typing)));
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
            "scr" => self.screens = decode_monitors(value),
            "kbd" => self.keyboard = clean(value),
            "kmode" => self.typing = clean(value),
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

    /// Take a screen's monitor list when the system gave none, and count
    /// them.
    pub fn use_monitors(&mut self, list: Vec<Monitor>) {
        if self.screens.is_empty() && !list.is_empty() {
            self.monitors = u16::try_from(list.len()).unwrap_or(self.monitors);
            self.screens = list;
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
            screens: vec![
                Monitor {
                    x: 0,
                    y: 0,
                    width: 1512,
                    height: 982,
                    main: true,
                },
                Monitor {
                    x: 1512,
                    y: -200,
                    width: 1920,
                    height: 1080,
                    main: false,
                },
            ],
            keyboard: "Spanish ISO".into(),
            typing: format!("{TYPING_OWN}{TYPING_CMD}"),
        }
    }

    #[test]
    fn monitors_survive_and_junk_is_dropped() {
        let back = About::decode(&sample().encode()).unwrap();
        assert_eq!(back.screens, sample().screens);
        assert!(back.screens[1].contains(2000, 0));
        assert!(!back.screens[0].contains(2000, 0));
        let junk = About::decode(b"scr=1,2;0,0,10,10,1;a,b,c,d;5,5,0,9").unwrap();
        assert_eq!(
            junk.screens,
            vec![Monitor {
                x: 0,
                y: 0,
                width: 10,
                height: 10,
                main: true
            }]
        );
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
