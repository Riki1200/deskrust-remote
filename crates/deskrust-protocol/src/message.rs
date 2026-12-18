//! Every message exchanged after the handshake (C++ `ProtocolTypes.cpp`).
//!
//! A message is a 4-byte ASCII code followed by fixed fields. One frame carries
//! exactly one message. Some codes changed layout between protocol versions
//! (`DKDN`, `DKRP`, `DKUP`, `DMWM`), so both directions take the negotiated
//! minor version.
//!
//! Field widths follow the wire: key ids and modifier masks are 16-bit there,
//! even though the C++ in-memory types are 32-bit.

use crate::options::{OptionId, OptionValue};
use crate::wire::{DecodeError, MAX_STRING_LEN, Reader, Writer};
use std::fmt;

/// Clipboard selector: 0 is the regular clipboard, 1 the X11 primary selection.
pub type ClipboardId = u8;
/// Number of clipboards (C++ `kClipboardEnd`).
pub const CLIPBOARD_COUNT: u8 = 2;

/// Screen geometry and cursor position sent by a client (`DINF`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScreenInfo {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
    pub mouse_x: i16,
    pub mouse_y: i16,
}

/// A decoded protocol message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// `CNOP`, client to server.
    Noop,
    /// `CBYE`, server asks the client to disconnect.
    Close,
    /// `CINN`, cursor enters the client at (`x`, `y`).
    Enter { x: i16, y: i16, seq: u32, mask: u16 },
    /// `COUT`, cursor leaves the client.
    Leave,
    /// `CCLP`, a side took ownership of a clipboard.
    GrabClipboard { id: ClipboardId, seq: u32 },
    /// `CSEC`, primary screensaver started or stopped.
    ScreenSaver { active: bool },
    /// `CROP`, reset all options to defaults.
    ResetOptions,
    /// `CIAK`, server acknowledges a `DINF`.
    InfoAck,
    /// `CALV`, keep-alive, echoed by the client (1.3+).
    KeepAlive,
    /// Key press: `DKDN` (1.0: no button; 1.1+: with button) or `DKDL` (1.8, with language).
    KeyDown {
        key: u16,
        mask: u16,
        button: u16,
        language: String,
    },
    /// `DKRP`: 1.0 without button, 1.1 to 1.7 with button, 1.8 with button and language.
    KeyRepeat {
        key: u16,
        mask: u16,
        count: u16,
        button: u16,
        language: String,
    },
    /// `DKUP`: 1.0 without button.
    KeyUp { key: u16, mask: u16, button: u16 },
    /// `DMDN`.
    MouseDown { button: u8 },
    /// `DMUP`.
    MouseUp { button: u8 },
    /// `DMMV`, absolute position.
    MouseMove { x: i16, y: i16 },
    /// `DMRM`, relative movement (1.2+).
    MouseRelMove { dx: i16, dy: i16 },
    /// `DMWM`: 1.0 to 1.2 carry only the vertical delta.
    MouseWheel { x_delta: i16, y_delta: i16 },
    /// `DCLP`, one chunk of clipboard data (1.6+); see [`crate::clipboard`].
    Clipboard {
        id: ClipboardId,
        seq: u32,
        mark: u8,
        data: Vec<u8>,
    },
    /// `DINF`, client screen information.
    Info(ScreenInfo),
    /// `DSOP`, option id/value pairs.
    SetOptions(Vec<(OptionId, OptionValue)>),
    /// `DFTR`, file transfer chunk (1.5+, no longer used by Deskflow).
    FileTransfer { mark: u8, data: Vec<u8> },
    /// `DDRG`, drag-and-drop file list (1.5+, no longer used by Deskflow).
    DragInfo { count: u16, data: Vec<u8> },
    /// `SECN`, an app on the primary enabled secure input (1.7+).
    SecureInput { app: String },
    /// `LSYN`, comma-separated keyboard languages of the server (1.8+).
    LanguageSync { languages: String },
    /// `QINF`, server asks for a `DINF`.
    QueryInfo,
    /// `EICV`, incompatible version; carries the server's version.
    Incompatible { major: u16, minor: u16 },
    /// `EBSY`, client name already connected.
    Busy,
    /// `EUNK`, client name not in the server configuration.
    UnknownClient,
    /// `EBAD`, protocol violation.
    Bad,
    /// A code this implementation does not know; kept so the caller decides.
    Unknown { code: [u8; 4], payload: Vec<u8> },
}

/// Why a message cannot be encoded for a given version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeError {
    /// The message does not exist before minor version `min`.
    NotInVersion { code: [u8; 4], minor: u16, min: u16 },
    /// A string or data field is longer than the peer accepts.
    FieldTooLong { code: [u8; 4], len: usize },
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInVersion { code, minor, min } => write!(
                f,
                "{} needs protocol 1.{min}, connection uses 1.{minor}",
                String::from_utf8_lossy(code)
            ),
            Self::FieldTooLong { code, len } => write!(
                f,
                "{} field of {len} bytes exceeds {MAX_STRING_LEN}",
                String::from_utf8_lossy(code)
            ),
        }
    }
}

impl std::error::Error for EncodeError {}

impl Message {
    /// The 4-byte code this message is sent with at `minor`.
    pub fn code(&self, minor: u16) -> [u8; 4] {
        *match self {
            Self::Noop => b"CNOP",
            Self::Close => b"CBYE",
            Self::Enter { .. } => b"CINN",
            Self::Leave => b"COUT",
            Self::GrabClipboard { .. } => b"CCLP",
            Self::ScreenSaver { .. } => b"CSEC",
            Self::ResetOptions => b"CROP",
            Self::InfoAck => b"CIAK",
            Self::KeepAlive => b"CALV",
            Self::KeyDown { .. } if minor >= 8 => b"DKDL",
            Self::KeyDown { .. } => b"DKDN",
            Self::KeyRepeat { .. } => b"DKRP",
            Self::KeyUp { .. } => b"DKUP",
            Self::MouseDown { .. } => b"DMDN",
            Self::MouseUp { .. } => b"DMUP",
            Self::MouseMove { .. } => b"DMMV",
            Self::MouseRelMove { .. } => b"DMRM",
            Self::MouseWheel { .. } => b"DMWM",
            Self::Clipboard { .. } => b"DCLP",
            Self::Info(_) => b"DINF",
            Self::SetOptions(_) => b"DSOP",
            Self::FileTransfer { .. } => b"DFTR",
            Self::DragInfo { .. } => b"DDRG",
            Self::SecureInput { .. } => b"SECN",
            Self::LanguageSync { .. } => b"LSYN",
            Self::QueryInfo => b"QINF",
            Self::Incompatible { .. } => b"EICV",
            Self::Busy => b"EBSY",
            Self::UnknownClient => b"EUNK",
            Self::Bad => b"EBAD",
            Self::Unknown { code, .. } => code,
        }
    }

    /// Lowest protocol minor version in which the message exists.
    pub fn min_minor(&self) -> u16 {
        match self {
            Self::MouseRelMove { .. } => 2,
            Self::KeepAlive => 3,
            Self::FileTransfer { .. } | Self::DragInfo { .. } => 5,
            Self::Clipboard { .. } => 6,
            Self::SecureInput { .. } => 7,
            Self::LanguageSync { .. } => 8,
            _ => 0,
        }
    }

    /// Serialize for a connection that negotiated protocol 1.`minor`.
    ///
    /// Fields the version cannot carry are dropped, as the C++ proxies do
    /// (the key button before 1.1, the language before 1.8, the horizontal
    /// wheel delta before 1.3).
    ///
    /// # Errors
    /// The message does not exist at `minor`, or a field is too long.
    pub fn encode(&self, minor: u16) -> Result<Vec<u8>, EncodeError> {
        let code = self.code(minor);
        let min = self.min_minor();
        if minor < min {
            return Err(EncodeError::NotInVersion { code, minor, min });
        }
        let too_long = |len: usize| EncodeError::FieldTooLong { code, len };
        let check = |b: &[u8]| {
            if b.len() > MAX_STRING_LEN as usize {
                Err(too_long(b.len()))
            } else {
                Ok(())
            }
        };

        let mut w = Writer::with_code(&code);
        match self {
            Self::Noop
            | Self::Close
            | Self::Leave
            | Self::ResetOptions
            | Self::InfoAck
            | Self::KeepAlive
            | Self::QueryInfo
            | Self::Busy
            | Self::UnknownClient
            | Self::Bad => {}
            Self::Enter { x, y, seq, mask } => {
                w.i16(*x).i16(*y).u32(*seq).u16(*mask);
            }
            Self::GrabClipboard { id, seq } => {
                w.u8(*id).u32(*seq);
            }
            Self::ScreenSaver { active } => {
                w.u8(u8::from(*active));
            }
            Self::KeyDown {
                key,
                mask,
                button,
                language,
            } => {
                w.u16(*key).u16(*mask);
                if minor >= 1 {
                    w.u16(*button);
                }
                if minor >= 8 {
                    check(language.as_bytes())?;
                    w.string(language.as_bytes());
                }
            }
            Self::KeyRepeat {
                key,
                mask,
                count,
                button,
                language,
            } => {
                w.u16(*key).u16(*mask).u16(*count);
                if minor >= 1 {
                    w.u16(*button);
                }
                if minor >= 8 {
                    check(language.as_bytes())?;
                    w.string(language.as_bytes());
                }
            }
            Self::KeyUp { key, mask, button } => {
                w.u16(*key).u16(*mask);
                if minor >= 1 {
                    w.u16(*button);
                }
            }
            Self::MouseDown { button } | Self::MouseUp { button } => {
                w.u8(*button);
            }
            Self::MouseMove { x, y } => {
                w.i16(*x).i16(*y);
            }
            Self::MouseRelMove { dx, dy } => {
                w.i16(*dx).i16(*dy);
            }
            Self::MouseWheel { x_delta, y_delta } => {
                if minor >= 3 {
                    w.i16(*x_delta);
                }
                w.i16(*y_delta);
            }
            Self::Clipboard {
                id,
                seq,
                mark,
                data,
            } => {
                check(data)?;
                w.u8(*id).u32(*seq).u8(*mark).string(data);
            }
            Self::Info(i) => {
                // the fifth field is the obsolete jump-zone size, always 0
                w.i16(i.x)
                    .i16(i.y)
                    .u16(i.width)
                    .u16(i.height)
                    .u16(0)
                    .i16(i.mouse_x)
                    .i16(i.mouse_y);
            }
            Self::SetOptions(pairs) => {
                // the count is the number of 4-byte values, i.e. twice the pairs
                let flat: Vec<u32> = pairs.iter().flat_map(|&(id, v)| [id, v as u32]).collect();
                if flat.len() > crate::wire::MAX_LIST_LEN as usize {
                    return Err(too_long(flat.len()));
                }
                w.list_u32(&flat);
            }
            Self::FileTransfer { mark, data } => {
                check(data)?;
                w.u8(*mark).string(data);
            }
            Self::DragInfo { count, data } => {
                check(data)?;
                w.u16(*count).string(data);
            }
            Self::SecureInput { app } => {
                check(app.as_bytes())?;
                w.string(app.as_bytes());
            }
            Self::LanguageSync { languages } => {
                check(languages.as_bytes())?;
                w.string(languages.as_bytes());
            }
            Self::Incompatible { major, minor } => {
                w.u16(*major).u16(*minor);
            }
            Self::Unknown { payload, .. } => {
                w.bytes(payload);
            }
        }
        Ok(w.finish())
    }

    /// Parse one frame received on a connection that negotiated 1.`minor`.
    ///
    /// Unknown codes decode to [`Message::Unknown`]. Bytes after the last
    /// field are ignored, as the C++ reader never looks at them.
    ///
    /// # Errors
    /// The frame is shorter than its fields or a field is out of range.
    pub fn decode(frame: &[u8], minor: u16) -> Result<Self, DecodeError> {
        let mut r = Reader::new(frame);
        let code: [u8; 4] = r
            .bytes(4)
            .map_err(|_| DecodeError::MissingCode)?
            .try_into()
            .expect("4 bytes");
        Ok(match &code {
            b"CNOP" => Self::Noop,
            b"CBYE" => Self::Close,
            b"CINN" => Self::Enter {
                x: r.i16()?,
                y: r.i16()?,
                seq: r.u32()?,
                mask: r.u16()?,
            },
            b"COUT" => Self::Leave,
            b"CCLP" => Self::GrabClipboard {
                id: clipboard_id(r.u8()?)?,
                seq: r.u32()?,
            },
            b"CSEC" => Self::ScreenSaver {
                active: r.u8()? != 0,
            },
            b"CROP" => Self::ResetOptions,
            b"CIAK" => Self::InfoAck,
            b"CALV" => Self::KeepAlive,
            b"DKDL" => Self::KeyDown {
                key: r.u16()?,
                mask: r.u16()?,
                button: r.u16()?,
                language: r.text()?,
            },
            b"DKDN" => Self::KeyDown {
                key: r.u16()?,
                mask: r.u16()?,
                button: if minor >= 1 { r.u16()? } else { 0 },
                language: String::new(),
            },
            b"DKRP" => Self::KeyRepeat {
                key: r.u16()?,
                mask: r.u16()?,
                count: r.u16()?,
                button: if minor >= 1 { r.u16()? } else { 0 },
                language: if minor >= 8 { r.text()? } else { String::new() },
            },
            b"DKUP" => Self::KeyUp {
                key: r.u16()?,
                mask: r.u16()?,
                button: if minor >= 1 { r.u16()? } else { 0 },
            },
            b"DMDN" => Self::MouseDown { button: r.u8()? },
            b"DMUP" => Self::MouseUp { button: r.u8()? },
            b"DMMV" => Self::MouseMove {
                x: r.i16()?,
                y: r.i16()?,
            },
            b"DMRM" => Self::MouseRelMove {
                dx: r.i16()?,
                dy: r.i16()?,
            },
            b"DMWM" => {
                if minor >= 3 {
                    Self::MouseWheel {
                        x_delta: r.i16()?,
                        y_delta: r.i16()?,
                    }
                } else {
                    Self::MouseWheel {
                        x_delta: 0,
                        y_delta: r.i16()?,
                    }
                }
            }
            b"DCLP" => Self::Clipboard {
                id: clipboard_id(r.u8()?)?,
                seq: r.u32()?,
                mark: r.u8()?,
                data: r.string()?.to_vec(),
            },
            b"DINF" => {
                let x = r.i16()?;
                let y = r.i16()?;
                let width = r.u16()?;
                let height = r.u16()?;
                let _obsolete = r.u16()?;
                Self::Info(ScreenInfo {
                    x,
                    y,
                    width,
                    height,
                    mouse_x: r.i16()?,
                    mouse_y: r.i16()?,
                })
            }
            b"DSOP" => {
                let flat = r.list_u32()?;
                if flat.len() % 2 != 0 {
                    return Err(DecodeError::InvalidValue("odd number of option values"));
                }
                Self::SetOptions(
                    flat.chunks_exact(2)
                        .map(|p| (p[0], p[1] as OptionValue))
                        .collect(),
                )
            }
            b"DFTR" => Self::FileTransfer {
                mark: r.u8()?,
                data: r.string()?.to_vec(),
            },
            b"DDRG" => Self::DragInfo {
                count: r.u16()?,
                data: r.string()?.to_vec(),
            },
            b"SECN" => Self::SecureInput { app: r.text()? },
            b"LSYN" => Self::LanguageSync {
                languages: r.text()?,
            },
            b"QINF" => Self::QueryInfo,
            b"EICV" => Self::Incompatible {
                major: r.u16()?,
                minor: r.u16()?,
            },
            b"EBSY" => Self::Busy,
            b"EUNK" => Self::UnknownClient,
            b"EBAD" => Self::Bad,
            _ => Self::Unknown {
                code,
                payload: r.bytes(r.remaining())?.to_vec(),
            },
        })
    }
}

fn clipboard_id(id: u8) -> Result<ClipboardId, DecodeError> {
    if id < CLIPBOARD_COUNT {
        Ok(id)
    } else {
        Err(DecodeError::InvalidValue("clipboard id"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options;

    /// Byte layouts documented in the C++ `ProtocolTypes.h`.
    fn golden(minor: u16, msg: Message, bytes: &[u8]) {
        assert_eq!(
            msg.encode(minor).unwrap(),
            bytes,
            "encode {msg:?} at 1.{minor}"
        );
        assert_eq!(
            Message::decode(bytes, minor).unwrap(),
            msg,
            "decode at 1.{minor}"
        );
    }

    #[test]
    fn documented_examples() {
        golden(
            8,
            Message::Enter {
                x: 400,
                y: 300,
                seq: 1,
                mask: 0,
            },
            b"CINN\x01\x90\x01\x2C\x00\x00\x00\x01\x00\x00",
        );
        golden(
            8,
            Message::GrabClipboard { id: 0, seq: 1 },
            b"CCLP\x00\x00\x00\x00\x01",
        );
        golden(8, Message::ScreenSaver { active: true }, b"CSEC\x01");
        golden(8, Message::ScreenSaver { active: false }, b"CSEC\x00");
        golden(
            8,
            Message::KeyDown {
                key: 0x61,
                mask: 0,
                button: 0x1E,
                language: "en".into(),
            },
            b"DKDL\x00\x61\x00\x00\x00\x1E\x00\x00\x00\x02en",
        );
        golden(
            7,
            Message::KeyDown {
                key: 0x61,
                mask: 0,
                button: 0x1E,
                language: String::new(),
            },
            b"DKDN\x00\x61\x00\x00\x00\x1E",
        );
        golden(
            8,
            Message::KeyRepeat {
                key: 0x61,
                mask: 0,
                count: 3,
                button: 0x1E,
                language: "en".into(),
            },
            b"DKRP\x00\x61\x00\x00\x00\x03\x00\x1E\x00\x00\x00\x02en",
        );
        golden(
            6,
            Message::KeyRepeat {
                key: 0x61,
                mask: 0,
                count: 3,
                button: 0x1E,
                language: String::new(),
            },
            b"DKRP\x00\x61\x00\x00\x00\x03\x00\x1E",
        );
        golden(
            8,
            Message::KeyUp {
                key: 0x61,
                mask: 0,
                button: 0x1E,
            },
            b"DKUP\x00\x61\x00\x00\x00\x1E",
        );
        golden(8, Message::MouseDown { button: 1 }, b"DMDN\x01");
        golden(8, Message::MouseUp { button: 1 }, b"DMUP\x01");
        golden(
            8,
            Message::Clipboard {
                id: 0,
                seq: 1,
                mark: 0,
                data: b"Hello World".to_vec(),
            },
            b"DCLP\x00\x00\x00\x00\x01\x00\x00\x00\x00\x0BHello World",
        );
        golden(
            8,
            Message::Info(ScreenInfo {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                mouse_x: 400,
                mouse_y: 300,
            }),
            b"DINF\x00\x00\x00\x00\x07\x80\x04\x38\x00\x00\x01\x90\x01\x2C",
        );
        golden(
            8,
            Message::SecureInput {
                app: "Terminal".into(),
            },
            b"SECN\x00\x00\x00\x08Terminal",
        );
        golden(
            8,
            Message::LanguageSync {
                languages: "en,fr,de,es".into(),
            },
            b"LSYN\x00\x00\x00\x0Ben,fr,de,es",
        );
        golden(
            8,
            Message::Incompatible { major: 1, minor: 8 },
            b"EICV\x00\x01\x00\x08",
        );
        golden(8, Message::QueryInfo, b"QINF");
        golden(8, Message::KeepAlive, b"CALV");
    }

    #[test]
    fn set_options_count_is_number_of_values() {
        // ProtocolUtil writes the vector size (4 values here), not the pair count.
        // The example in ProtocolTypes.h shows a count of 2; the code is what peers run.
        golden(
            8,
            Message::SetOptions(vec![(1, 1), (2, 0)]),
            b"DSOP\x00\x00\x00\x04\x00\x00\x00\x01\x00\x00\x00\x01\x00\x00\x00\x02\x00\x00\x00\x00",
        );
        let m = Message::SetOptions(vec![(options::HEARTBEAT, -1)]);
        assert_eq!(Message::decode(&m.encode(8).unwrap(), 8).unwrap(), m);
        assert!(Message::decode(b"DSOP\x00\x00\x00\x01\x00\x00\x00\x01", 8).is_err());
    }

    #[test]
    fn legacy_layouts() {
        golden(
            0,
            Message::KeyDown {
                key: 0x61,
                mask: 2,
                button: 0,
                language: String::new(),
            },
            b"DKDN\x00\x61\x00\x02",
        );
        golden(
            0,
            Message::KeyUp {
                key: 0x61,
                mask: 2,
                button: 0,
            },
            b"DKUP\x00\x61\x00\x02",
        );
        golden(
            0,
            Message::KeyRepeat {
                key: 0x61,
                mask: 0,
                count: 2,
                button: 0,
                language: String::new(),
            },
            b"DKRP\x00\x61\x00\x00\x00\x02",
        );
        golden(
            2,
            Message::MouseWheel {
                x_delta: 0,
                y_delta: 120,
            },
            b"DMWM\x00\x78",
        );
        golden(
            3,
            Message::MouseWheel {
                x_delta: -120,
                y_delta: 120,
            },
            b"DMWM\xFF\x88\x00\x78",
        );
    }

    #[test]
    fn fields_dropped_for_older_peers() {
        let down = Message::KeyDown {
            key: 0x61,
            mask: 0,
            button: 0x1E,
            language: "en".into(),
        };
        assert_eq!(down.encode(7).unwrap(), b"DKDN\x00\x61\x00\x00\x00\x1E");
        assert_eq!(down.encode(0).unwrap(), b"DKDN\x00\x61\x00\x00");
        let wheel = Message::MouseWheel {
            x_delta: 5,
            y_delta: -1,
        };
        assert_eq!(wheel.encode(2).unwrap(), b"DMWM\xFF\xFF");
    }

    #[test]
    fn version_gates() {
        assert!(matches!(
            Message::KeepAlive.encode(2),
            Err(EncodeError::NotInVersion { min: 3, .. })
        ));
        assert!(
            Message::LanguageSync {
                languages: "en".into()
            }
            .encode(7)
            .is_err()
        );
        assert!(
            Message::Clipboard {
                id: 0,
                seq: 0,
                mark: 1,
                data: vec![]
            }
            .encode(5)
            .is_err()
        );
        assert!(Message::MouseRelMove { dx: 1, dy: 1 }.encode(1).is_err());
    }

    #[test]
    fn negative_coordinates() {
        golden(
            8,
            Message::MouseMove { x: -1, y: -32768 },
            b"DMMV\xFF\xFF\x80\x00",
        );
        golden(
            8,
            Message::MouseRelMove { dx: -5, dy: 7 },
            b"DMRM\xFF\xFB\x00\x07",
        );
    }

    #[test]
    fn errors() {
        assert_eq!(Message::decode(b"CI", 8), Err(DecodeError::MissingCode));
        assert!(matches!(
            Message::decode(b"CINN\x00", 8),
            Err(DecodeError::Truncated { .. })
        ));
        assert!(Message::decode(b"CCLP\x02\x00\x00\x00\x00", 8).is_err());
        assert!(matches!(
            Message::decode(b"SECN\x00\x10\x00\x01", 8),
            Err(DecodeError::StringTooLong(_))
        ));
        let oversized = Message::SecureInput {
            app: "x".repeat(MAX_STRING_LEN as usize + 1),
        };
        assert!(matches!(
            oversized.encode(8),
            Err(EncodeError::FieldTooLong { .. })
        ));
    }

    #[test]
    fn unknown_codes_are_preserved() {
        let m = Message::decode(b"ZZZZ\x01\x02", 8).unwrap();
        assert_eq!(
            m,
            Message::Unknown {
                code: *b"ZZZZ",
                payload: vec![1, 2]
            }
        );
        assert_eq!(m.encode(8).unwrap(), b"ZZZZ\x01\x02");
    }

    #[test]
    fn trailing_bytes_ignored() {
        assert_eq!(Message::decode(b"CALVxx", 8).unwrap(), Message::KeepAlive);
    }

    /// Deterministic garbage: decoding must never panic, whatever the input.
    #[test]
    fn decode_never_panics() {
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let codes: &[&[u8; 4]] = &[
            b"CNOP", b"CBYE", b"CINN", b"COUT", b"CCLP", b"CSEC", b"CROP", b"CIAK", b"CALV",
            b"DKDL", b"DKDN", b"DKRP", b"DKUP", b"DMDN", b"DMUP", b"DMMV", b"DMRM", b"DMWM",
            b"DCLP", b"DINF", b"DSOP", b"DFTR", b"DDRG", b"SECN", b"LSYN", b"QINF", b"EICV",
            b"EBSY", b"EUNK", b"EBAD",
        ];
        for i in 0..20_000 {
            let mut frame = codes[i % codes.len()].to_vec();
            let len = (next() % 24) as usize;
            frame.extend((0..len).map(|_| next() as u8));
            for minor in [0, 1, 3, 6, 7, 8] {
                if let Ok(m) = Message::decode(&frame, minor) {
                    // Encoding may drop fields the version cannot carry (a DKDL
                    // language at 1.7), so check that encoding is stable instead.
                    if let Ok(bytes) = m.encode(minor) {
                        let again = Message::decode(&bytes, minor).unwrap();
                        assert_eq!(again.encode(minor).unwrap(), bytes);
                    }
                }
            }
        }
    }
}
