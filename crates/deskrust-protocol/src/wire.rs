//! Low-level big-endian primitives shared by every message.
//!
//! Mirrors the `%1i`, `%2i`, `%4i`, `%4I` and `%s` specifiers of the C++
//! `ProtocolUtil::readf`/`writef`: integers are big-endian, strings and lists
//! carry a 4-byte big-endian length prefix.

use std::fmt;

/// Largest frame a peer may announce (C++ `PROTOCOL_MAX_MESSAGE_LENGTH`).
pub const MAX_MESSAGE_LEN: u32 = 4 * 1024 * 1024;
/// Largest list in a message (C++ `PROTOCOL_MAX_LIST_LENGTH`).
pub const MAX_LIST_LEN: u32 = 1024 * 1024;
/// Largest string in a message (C++ `PROTOCOL_MAX_STRING_LENGTH`).
pub const MAX_STRING_LEN: u32 = 1024 * 1024;

/// Why a frame or message could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The message ended before a field was complete.
    Truncated { needed: usize, available: usize },
    /// A string announced more than [`MAX_STRING_LEN`] bytes.
    StringTooLong(u32),
    /// A list announced more than [`MAX_LIST_LEN`] items.
    ListTooLong(u32),
    /// A frame announced more than [`MAX_MESSAGE_LEN`] bytes.
    FrameTooLong(u32),
    /// The message is shorter than its 4-byte code.
    MissingCode,
    /// A field holds a value the protocol does not allow.
    InvalidValue(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { needed, available } => {
                write!(
                    f,
                    "message truncated: needed {needed} bytes, {available} available"
                )
            }
            Self::StringTooLong(n) => write!(f, "string length {n} exceeds {MAX_STRING_LEN}"),
            Self::ListTooLong(n) => write!(f, "list length {n} exceeds {MAX_LIST_LEN}"),
            Self::FrameTooLong(n) => write!(f, "frame length {n} exceeds {MAX_MESSAGE_LEN}"),
            Self::MissingCode => f.write_str("message shorter than its 4-byte code"),
            Self::InvalidValue(what) => write!(f, "invalid value: {what}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Cursor over one message payload.
#[derive(Debug)]
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if self.remaining() < n {
            return Err(DecodeError::Truncated {
                needed: n,
                available: self.remaining(),
            });
        }
        let out = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(out)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.bytes(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Result<u16, DecodeError> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    pub(crate) fn i16(&mut self) -> Result<i16, DecodeError> {
        let b = self.bytes(2)?;
        Ok(i16::from_be_bytes([b[0], b[1]]))
    }

    pub(crate) fn u32(&mut self) -> Result<u32, DecodeError> {
        let b = self.bytes(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// `%s`: 4-byte length followed by raw bytes.
    pub(crate) fn string(&mut self) -> Result<&'a [u8], DecodeError> {
        let len = self.u32()?;
        if len > MAX_STRING_LEN {
            return Err(DecodeError::StringTooLong(len));
        }
        self.bytes(len as usize)
    }

    /// `%s` decoded as text. Peers are not required to send UTF-8, so invalid
    /// sequences are replaced rather than rejected (the C++ code keeps raw bytes).
    pub(crate) fn text(&mut self) -> Result<String, DecodeError> {
        Ok(String::from_utf8_lossy(self.string()?).into_owned())
    }

    /// `%4I`: 4-byte item count followed by 4-byte items.
    pub(crate) fn list_u32(&mut self) -> Result<Vec<u32>, DecodeError> {
        let len = self.u32()?;
        if len > MAX_LIST_LEN {
            return Err(DecodeError::ListTooLong(len));
        }
        // Check the size up front so a lying length cannot trigger a huge allocation.
        let needed = len as usize * 4;
        if self.remaining() < needed {
            return Err(DecodeError::Truncated {
                needed,
                available: self.remaining(),
            });
        }
        (0..len).map(|_| self.u32()).collect()
    }
}

/// Growable output buffer for one message payload.
#[derive(Debug, Default)]
pub(crate) struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub(crate) fn with_code(code: &[u8; 4]) -> Self {
        let mut w = Self::default();
        w.bytes(code);
        w
    }

    pub(crate) fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(b);
        self
    }

    pub(crate) fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    pub(crate) fn u16(&mut self, v: u16) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    pub(crate) fn i16(&mut self, v: i16) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    pub(crate) fn u32(&mut self, v: u32) -> &mut Self {
        self.bytes(&v.to_be_bytes())
    }

    /// `%s`. Callers guarantee `s.len() <= u32::MAX`; frames are capped far below that.
    pub(crate) fn string(&mut self, s: &[u8]) -> &mut Self {
        let len = u32::try_from(s.len()).expect("string longer than u32::MAX");
        self.u32(len).bytes(s)
    }

    pub(crate) fn list_u32(&mut self, items: &[u32]) -> &mut Self {
        let len = u32::try_from(items.len()).expect("list longer than u32::MAX");
        self.u32(len);
        for &v in items {
            self.u32(v);
        }
        self
    }

    pub(crate) fn finish(self) -> Vec<u8> {
        self.buf
    }
}
