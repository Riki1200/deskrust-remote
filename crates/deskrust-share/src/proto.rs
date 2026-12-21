//! Screen sharing messages, one per frame of the network layer.
//!
//! The host (the computer being seen) sends its screen as tiles of the
//! parts that changed; the viewer answers each picture with an [`ToHost::Ack`]
//! so at most one picture is on the way (latency stays low on a slow link)
//! and sends mouse and keyboard input. All numbers are little endian.

use deskrust_protocol::about::Monitor;
use deskrust_protocol::keys::{ButtonId, KeyButton, KeyId, ModifierMask};

/// Version of these messages, in both hellos.
pub const VERSION: u8 = 1;
/// Largest side of a tile, in pixels.
pub const MAX_TILE: u16 = 256;
/// Largest screen side accepted, in pixels.
pub const MAX_SIDE: u32 = 16384;
const MAX_TEXT: usize = 256;
const MAX_TILES: usize = 1 << 16;

/// From the host to the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToViewer {
    Hello {
        version: u8,
        name: String,
    },
    /// The screen's size and monitors. A new one restarts the picture: the
    /// next tiles cover the whole screen.
    Screen {
        width: u32,
        height: u32,
        monitors: Vec<Monitor>,
    },
    /// The parts of picture `seq` that changed.
    Tiles {
        seq: u32,
        tiles: Vec<Tile>,
    },
    /// Where the host's cursor is, in screen pixels.
    Cursor {
        x: i32,
        y: i32,
    },
    /// The host ends the session (stopped on the host, not allowed...).
    Bye {
        reason: String,
    },
}

/// From the viewer to the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToHost {
    Hello {
        version: u8,
        name: String,
    },
    /// Picture `seq` was drawn: send the next one.
    Ack {
        seq: u32,
    },
    /// Move the cursor to a screen pixel.
    MouseMove {
        x: i32,
        y: i32,
    },
    Button {
        button: ButtonId,
        down: bool,
    },
    /// Wheel in protocol units (120 per notch).
    Wheel {
        dx: i32,
        dy: i32,
    },
    Key {
        id: KeyId,
        mask: ModifierMask,
        button: KeyButton,
        down: bool,
    },
    /// JPEG quality, 10 to 95.
    Quality(u8),
}

/// A rectangle of the screen and its pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tile {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub data: TileData,
}

/// How a tile's pixels travel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileData {
    /// One colour, RGBA.
    Solid([u8; 4]),
    /// A baseline JPEG of the tile.
    Jpeg(Vec<u8>),
}

struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn i32(&mut self, v: i32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.u32(u32::try_from(v.len()).unwrap_or(u32::MAX));
        self.0.extend_from_slice(v);
        self
    }
    fn text(&mut self, v: &str) -> &mut Self {
        let mut end = v.len().min(MAX_TEXT);
        while !v.is_char_boundary(end) {
            end -= 1;
        }
        self.bytes(&v.as_bytes()[..end])
    }
}

struct In<'a>(&'a [u8]);

impl In<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn i32(&mut self) -> Option<i32> {
        self.take(4)
            .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn bytes(&mut self, max: usize) -> Option<Vec<u8>> {
        let n = usize::try_from(self.u32()?).ok()?;
        (n <= max).then_some(())?;
        self.take(n).map(<[u8]>::to_vec)
    }
    fn text(&mut self) -> Option<String> {
        String::from_utf8(self.bytes(MAX_TEXT)?).ok()
    }
    fn end(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

impl ToViewer {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Out(Vec::new());
        match self {
            Self::Hello { version, name } => {
                o.u8(1).u8(*version).text(name);
            }
            Self::Screen {
                width,
                height,
                monitors,
            } => {
                o.u8(2).u32(*width).u32(*height);
                o.u8(u8::try_from(monitors.len().min(16)).unwrap_or(16));
                for m in monitors.iter().take(16) {
                    o.i32(m.x)
                        .i32(m.y)
                        .i32(m.width)
                        .i32(m.height)
                        .u8(u8::from(m.main));
                }
            }
            Self::Tiles { seq, tiles } => {
                o.u8(3)
                    .u32(*seq)
                    .u32(u32::try_from(tiles.len()).unwrap_or(0));
                for t in tiles {
                    o.u16(t.x).u16(t.y).u16(t.width).u16(t.height);
                    match &t.data {
                        TileData::Solid(c) => {
                            o.u8(0).u8(c[0]).u8(c[1]).u8(c[2]).u8(c[3]);
                        }
                        TileData::Jpeg(bytes) => {
                            o.u8(1).bytes(bytes);
                        }
                    }
                }
            }
            Self::Cursor { x, y } => {
                o.u8(4).i32(*x).i32(*y);
            }
            Self::Bye { reason } => {
                o.u8(5).text(reason);
            }
        }
        o.0
    }

    /// `None` for anything malformed, truncated or too large.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut i = In(bytes);
        let msg = match i.u8()? {
            1 => Self::Hello {
                version: i.u8()?,
                name: i.text()?,
            },
            2 => {
                let (width, height) = (i.u32()?, i.u32()?);
                if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
                    return None;
                }
                let n = i.u8()?;
                if n > 16 {
                    return None;
                }
                let mut monitors = Vec::with_capacity(usize::from(n));
                for _ in 0..n {
                    monitors.push(Monitor {
                        x: i.i32()?,
                        y: i.i32()?,
                        width: i.i32()?,
                        height: i.i32()?,
                        main: i.bool()?,
                    });
                }
                Self::Screen {
                    width,
                    height,
                    monitors,
                }
            }
            3 => {
                let seq = i.u32()?;
                let n = usize::try_from(i.u32()?).ok()?;
                if n > MAX_TILES {
                    return None;
                }
                let mut tiles = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    let (x, y, width, height) = (i.u16()?, i.u16()?, i.u16()?, i.u16()?);
                    if width == 0 || height == 0 || width > MAX_TILE || height > MAX_TILE {
                        return None;
                    }
                    let data = match i.u8()? {
                        0 => TileData::Solid([i.u8()?, i.u8()?, i.u8()?, i.u8()?]),
                        1 => TileData::Jpeg(i.bytes(4 * 1024 * 1024)?),
                        _ => return None,
                    };
                    tiles.push(Tile {
                        x,
                        y,
                        width,
                        height,
                        data,
                    });
                }
                Self::Tiles { seq, tiles }
            }
            4 => Self::Cursor {
                x: i.i32()?,
                y: i.i32()?,
            },
            5 => Self::Bye { reason: i.text()? },
            _ => return None,
        };
        i.end()?;
        Some(msg)
    }
}

impl ToHost {
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut o = Out(Vec::new());
        match self {
            Self::Hello { version, name } => {
                o.u8(1).u8(*version).text(name);
            }
            Self::Ack { seq } => {
                o.u8(2).u32(*seq);
            }
            Self::MouseMove { x, y } => {
                o.u8(3).i32(*x).i32(*y);
            }
            Self::Button { button, down } => {
                o.u8(4).u8(*button).u8(u8::from(*down));
            }
            Self::Wheel { dx, dy } => {
                o.u8(5).i32(*dx).i32(*dy);
            }
            Self::Key {
                id,
                mask,
                button,
                down,
            } => {
                o.u8(6).u32(*id).u32(*mask).u16(*button).u8(u8::from(*down));
            }
            Self::Quality(q) => {
                o.u8(7).u8(*q);
            }
        }
        o.0
    }

    /// `None` for anything malformed or truncated.
    #[must_use]
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut i = In(bytes);
        let msg = match i.u8()? {
            1 => Self::Hello {
                version: i.u8()?,
                name: i.text()?,
            },
            2 => Self::Ack { seq: i.u32()? },
            3 => Self::MouseMove {
                x: i.i32()?,
                y: i.i32()?,
            },
            4 => Self::Button {
                button: i.u8()?,
                down: i.bool()?,
            },
            5 => Self::Wheel {
                dx: i.i32()?,
                dy: i.i32()?,
            },
            6 => Self::Key {
                id: i.u32()?,
                mask: i.u32()?,
                button: i.u16()?,
                down: i.bool()?,
            },
            7 => Self::Quality(i.u8()?.clamp(10, 95)),
            _ => return None,
        };
        i.end()?;
        Some(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewer_messages() -> Vec<ToViewer> {
        vec![
            ToViewer::Hello {
                version: VERSION,
                name: "macbook".into(),
            },
            ToViewer::Screen {
                width: 3432,
                height: 1080,
                monitors: vec![
                    Monitor {
                        x: 0,
                        y: 0,
                        width: 1512,
                        height: 982,
                        main: true,
                    },
                    Monitor {
                        x: 1512,
                        y: 0,
                        width: 1920,
                        height: 1080,
                        main: false,
                    },
                ],
            },
            ToViewer::Tiles {
                seq: 7,
                tiles: vec![
                    Tile {
                        x: 0,
                        y: 64,
                        width: 64,
                        height: 64,
                        data: TileData::Solid([1, 2, 3, 255]),
                    },
                    Tile {
                        x: 64,
                        y: 0,
                        width: 10,
                        height: 3,
                        data: TileData::Jpeg(vec![0xFF, 0xD8, 0xFF, 0xD9]),
                    },
                ],
            },
            ToViewer::Cursor { x: -5, y: 900 },
            ToViewer::Bye {
                reason: "stopped on the Mac".into(),
            },
        ]
    }

    fn host_messages() -> Vec<ToHost> {
        vec![
            ToHost::Hello {
                version: VERSION,
                name: "fedora".into(),
            },
            ToHost::Ack { seq: 9 },
            ToHost::MouseMove { x: 10, y: -20 },
            ToHost::Button {
                button: 1,
                down: true,
            },
            ToHost::Wheel { dx: 0, dy: -120 },
            ToHost::Key {
                id: 0x61,
                mask: 0x2,
                button: 38,
                down: false,
            },
            ToHost::Quality(70),
        ]
    }

    #[test]
    fn every_message_survives_the_trip() {
        for m in viewer_messages() {
            assert_eq!(ToViewer::decode(&m.encode()), Some(m));
        }
        for m in host_messages() {
            assert_eq!(ToHost::decode(&m.encode()), Some(m));
        }
    }

    #[test]
    fn truncated_padded_or_odd_input_is_refused() {
        for m in viewer_messages() {
            let bytes = m.encode();
            for n in 0..bytes.len() {
                assert_eq!(ToViewer::decode(&bytes[..n]), None, "{m:?} cut at {n}");
            }
            let mut longer = bytes.clone();
            longer.push(0);
            assert_eq!(ToViewer::decode(&longer), None);
        }
        for m in host_messages() {
            let bytes = m.encode();
            for n in 0..bytes.len() {
                assert_eq!(ToHost::decode(&bytes[..n]), None);
            }
        }
        assert_eq!(ToViewer::decode(&[9]), None);
        assert_eq!(ToHost::decode(&[4, 1, 2]), None, "a bool is 0 or 1");
        // A zero-sized screen or an oversized tile.
        assert_eq!(ToViewer::decode(&[2, 0, 0, 0, 0, 1, 0, 0, 0, 0]), None);
        let big = ToViewer::Tiles {
            seq: 1,
            tiles: vec![Tile {
                x: 0,
                y: 0,
                width: 300,
                height: 1,
                data: TileData::Solid([0; 4]),
            }],
        };
        assert_eq!(ToViewer::decode(&big.encode()), None);
        assert_eq!(ToHost::decode(&[7, 200]), Some(ToHost::Quality(95)));
    }

    #[test]
    fn long_names_are_cut_on_a_character() {
        let name = "ñ".repeat(200);
        let m = ToHost::Hello {
            version: 1,
            name: name.clone(),
        };
        let ToHost::Hello { name: back, .. } = ToHost::decode(&m.encode()).unwrap() else {
            panic!()
        };
        assert!(back.len() <= MAX_TEXT && name.starts_with(&back));
    }
}
