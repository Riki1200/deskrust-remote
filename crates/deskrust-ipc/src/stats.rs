//! A live picture of the core for the GUI's activity page: which screen has
//! the cursor and where, and for each connected computer what runs between
//! them. The core sends one about twice a second while it runs.
//!
//! On the wire it is one `stats=` line: records split by `|`, each a kind
//! followed by `key=value` fields split by `;`. Values escape `%`, `|`, `;`
//! and `=` as `%25`, `%7C`, `%3B` and `%3D`. Unknown kinds and keys are
//! skipped, so either side can add fields.

use crate::Transport;
use deskrust_protocol::about::{About, Link};

/// Counts of what went one way on a connection.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Flow {
    /// Bytes on the wire (frames with their length prefix, before TLS).
    pub bytes: u64,
    /// Mouse moves, clicks and wheel.
    pub mouse: u64,
    /// Key presses, repeats and releases.
    pub keys: u64,
    /// Clipboard messages (chunks and grabs).
    pub clipboard: u64,
    /// Everything else: enter/leave, keep-alives, screen info, options.
    pub other: u64,
}

impl Flow {
    #[must_use]
    pub fn messages(&self) -> u64 {
        self.mouse + self.keys + self.clipboard + self.other
    }
}

/// One computer at the other end of a connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeerStats {
    /// Its screen name.
    pub name: String,
    /// `IP:port` or a Bluetooth address.
    pub address: String,
    pub transport: Option<Transport>,
    /// `TLSv1.3`; empty without TLS.
    pub tls: String,
    /// Protocol minor version (1.x).
    pub protocol_minor: u16,
    /// Its screen size, 0 when unknown.
    pub width: i32,
    pub height: i32,
    /// Seconds since it connected.
    pub connected_secs: u64,
    /// Round trip of the last keep-alive, in milliseconds (server side).
    pub rtt_ms: Option<u32>,
    /// From it to us.
    pub received: Flow,
    /// From us to it.
    pub sent: Flow,
    /// What it says about itself; only another DeskRust Remote does.
    pub about: Option<About>,
    /// How this computer reaches it, and through which interface.
    pub link: Link,
    pub interface: String,
}

/// Which screen has the cursor, and where on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CursorStats {
    pub screen: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Role {
    #[default]
    Server,
    Client,
}

/// Everything the activity page shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    pub role: Role,
    /// This computer's screen name and size.
    pub name: String,
    pub width: i32,
    pub height: i32,
    /// `None` on a client while the cursor is on another screen.
    pub cursor: Option<CursorStats>,
    pub peers: Vec<PeerStats>,
    /// This computer: system, desktop, battery.
    pub about: Option<About>,
}

fn escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for c in v.chars() {
        match c {
            '%' => out.push_str("%25"),
            '|' => out.push_str("%7C"),
            ';' => out.push_str("%3B"),
            '=' => out.push_str("%3D"),
            '\n' | '\r' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn unescape(v: &str) -> String {
    v.replace("%7C", "|")
        .replace("%3B", ";")
        .replace("%3D", "=")
        .replace("%25", "%")
}

struct Record(String);

impl Record {
    fn new(kind: &str) -> Self {
        Self(kind.to_owned())
    }

    fn field(mut self, key: &str, value: impl ToString) -> Self {
        self.0.push(';');
        self.0.push_str(key);
        self.0.push('=');
        self.0.push_str(&escape(&value.to_string()));
        self
    }

    /// About fields, prefixed `a.` so they never meet the others.
    fn about(mut self, about: Option<&About>) -> Self {
        if let Some(a) = about {
            for (k, v) in a.fields() {
                self = self.field(&format!("a.{k}"), v);
            }
        }
        self
    }

    fn flow(self, prefix: char, f: &Flow) -> Self {
        self.field(&format!("{prefix}b"), f.bytes)
            .field(&format!("{prefix}m"), f.mouse)
            .field(&format!("{prefix}k"), f.keys)
            .field(&format!("{prefix}c"), f.clipboard)
            .field(&format!("{prefix}o"), f.other)
    }
}

fn fields(record: &str) -> (&str, Vec<(&str, String)>) {
    let mut parts = record.split(';');
    let kind = parts.next().unwrap_or("");
    let list = parts
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k, unescape(v)))
        .collect();
    (kind, list)
}

fn num<T: std::str::FromStr + Default>(v: &str) -> T {
    v.parse().unwrap_or_default()
}

fn set_flow(f: &mut Flow, key: char, v: &str) {
    match key {
        'b' => f.bytes = num(v),
        'm' => f.mouse = num(v),
        'k' => f.keys = num(v),
        'c' => f.clipboard = num(v),
        'o' => f.other = num(v),
        _ => {}
    }
}

fn set_about(about: &mut Option<About>, key: &str, v: &str) {
    if let Some(k) = key.strip_prefix("a.") {
        about.get_or_insert_with(About::default).set(k, v);
    }
}

impl Stats {
    /// The `stats=` arguments.
    #[must_use]
    pub fn encode(&self) -> String {
        let mut records = vec![
            Record::new("self")
                .field(
                    "role",
                    match self.role {
                        Role::Server => "server",
                        Role::Client => "client",
                    },
                )
                .field("name", &self.name)
                .field("w", self.width)
                .field("h", self.height)
                .about(self.about.as_ref())
                .0,
        ];
        if let Some(c) = &self.cursor {
            records.push(
                Record::new("cursor")
                    .field("screen", &c.screen)
                    .field("x", c.x)
                    .field("y", c.y)
                    .0,
            );
        }
        for p in &self.peers {
            let mut r = Record::new("peer")
                .field("name", &p.name)
                .field("addr", &p.address)
                .field("via", p.transport.map_or("", Transport::key))
                .field("tls", &p.tls)
                .field("proto", p.protocol_minor)
                .field("w", p.width)
                .field("h", p.height)
                .field("up", p.connected_secs)
                .field("link", p.link.key())
                .field("if", &p.interface)
                .about(p.about.as_ref());
            if let Some(rtt) = p.rtt_ms {
                r = r.field("rtt", rtt);
            }
            records.push(r.flow('i', &p.received).flow('o', &p.sent).0);
        }
        records.join("|")
    }

    /// Read `stats=` arguments; what cannot be read is left at its default.
    #[must_use]
    pub fn decode(args: &str) -> Self {
        let mut s = Self::default();
        for record in args.split('|') {
            let (kind, list) = fields(record);
            match kind {
                "self" => {
                    for (k, v) in list {
                        match k {
                            "role" => {
                                s.role = if v == "client" {
                                    Role::Client
                                } else {
                                    Role::Server
                                };
                            }
                            "name" => s.name = v,
                            "w" => s.width = num(&v),
                            "h" => s.height = num(&v),
                            k => set_about(&mut s.about, k, &v),
                        }
                    }
                }
                "cursor" => {
                    let mut c = CursorStats::default();
                    for (k, v) in list {
                        match k {
                            "screen" => c.screen = v,
                            "x" => c.x = num(&v),
                            "y" => c.y = num(&v),
                            _ => {}
                        }
                    }
                    s.cursor = Some(c);
                }
                "peer" => {
                    let mut p = PeerStats::default();
                    for (k, v) in list {
                        match k {
                            "name" => p.name = v,
                            "addr" => p.address = v,
                            "via" => p.transport = Transport::from_key(&v),
                            "tls" => p.tls = v,
                            "proto" => p.protocol_minor = num(&v),
                            "w" => p.width = num(&v),
                            "h" => p.height = num(&v),
                            "up" => p.connected_secs = num(&v),
                            "rtt" => p.rtt_ms = v.parse().ok(),
                            "link" => p.link = Link::from_key(&v),
                            "if" => p.interface = v,
                            k if k.starts_with("a.") => set_about(&mut p.about, k, &v),
                            k if k.len() == 2 && k.starts_with('i') => {
                                set_flow(&mut p.received, k.chars().nth(1).unwrap_or(' '), &v);
                            }
                            k if k.len() == 2 && k.starts_with('o') => {
                                set_flow(&mut p.sent, k.chars().nth(1).unwrap_or(' '), &v);
                            }
                            _ => {}
                        }
                    }
                    s.peers.push(p);
                }
                _ => {}
            }
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let s = Stats {
            role: Role::Server,
            name: "fedora".into(),
            width: 2048,
            height: 1152,
            cursor: Some(CursorStats {
                screen: "mac;book=|%".into(),
                x: 10,
                y: -3,
            }),
            peers: vec![PeerStats {
                name: "mac;book=|%".into(),
                address: "192.168.1.5:51000".into(),
                transport: Some(Transport::Bluetooth),
                tls: "TLSv1.3".into(),
                protocol_minor: 8,
                width: 1512,
                height: 982,
                connected_secs: 75,
                rtt_ms: Some(12),
                received: Flow {
                    bytes: 1,
                    mouse: 2,
                    keys: 3,
                    clipboard: 4,
                    other: 5,
                },
                sent: Flow {
                    bytes: 6,
                    mouse: 7,
                    keys: 8,
                    clipboard: 9,
                    other: 10,
                },
                about: Some(About {
                    os: "macOS 26.1".into(),
                    link: Link::WiFi,
                    battery: Some(deskrust_protocol::about::Battery {
                        percent: 50,
                        charging: false,
                        plugged: false,
                    }),
                    ..About::default()
                }),
                link: Link::Ethernet,
                interface: "enp3s0".into(),
            }],
            about: Some(About {
                os: "Fedora;Linux=45|%".into(),
                monitors: 2,
                ..About::default()
            }),
        };
        let line = s.encode();
        assert!(!line.contains('\n'));
        assert_eq!(Stats::decode(&line), s);
    }

    #[test]
    fn unknown_parts_are_skipped() {
        let s = Stats::decode("self;role=client;name=a;new=1|future;x=1|cursor;screen=a;x=5;y=6");
        assert_eq!(s.role, Role::Client);
        assert_eq!(s.name, "a");
        assert_eq!(
            s.cursor,
            Some(CursorStats {
                screen: "a".into(),
                x: 5,
                y: 6
            })
        );
        assert!(s.peers.is_empty());
    }
}
