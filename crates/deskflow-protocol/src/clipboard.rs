//! Clipboard contents and their transfer in `DCLP` chunks (protocol 1.6+).
//!
//! Ported from `IClipboard::{marshall,unmarshall}`, `StreamChunker` and
//! `ClipboardChunk::assemble`.
//!
//! A transfer is: a start chunk whose data is the total size in decimal ASCII,
//! one or more data chunks of at most 512 KiB, and an end chunk with no data.

use crate::message::{ClipboardId, Message};
use std::collections::BTreeMap;

/// Size of the data chunks the C++ implementation sends.
pub const CHUNK_SIZE: usize = 512 * 1024;

/// Value of the `mark` byte of a `DCLP` message.
pub mod mark {
    pub const START: u8 = 1;
    pub const DATA: u8 = 2;
    pub const END: u8 = 3;
}

/// Clipboard formats, numbered as on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Format {
    /// UTF-8, LF line endings.
    Text = 0,
    /// HTML fragment, UTF-8, LF line endings.
    Html = 1,
    /// BMP, 24 or 32 bpp, `BI_RGB`.
    Bitmap = 2,
}

impl Format {
    pub fn from_wire(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Text),
            1 => Some(Self::Html),
            2 => Some(Self::Bitmap),
            _ => None,
        }
    }
}

/// The contents of one clipboard, one entry per available format.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardData {
    pub formats: BTreeMap<Format, Vec<u8>>,
}

/// Problem found while reading marshalled clipboard data. Everything parsed
/// before the problem is kept, as the C++ code does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnmarshalWarning {
    TruncatedHeader,
    TruncatedFormat { index: u32, count: u32 },
    PayloadTooLong { size: u32, remaining: usize },
}

impl ClipboardData {
    pub fn text(s: &str) -> Self {
        let mut d = Self::default();
        d.formats.insert(Format::Text, s.as_bytes().to_vec());
        d
    }

    /// `u32 count`, then for each format `u32 id`, `u32 size`, `size` bytes,
    /// all big-endian, formats in ascending order.
    pub fn marshal(&self) -> Vec<u8> {
        let size = 4 + self.formats.values().map(|v| 8 + v.len()).sum::<usize>();
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&(self.formats.len() as u32).to_be_bytes());
        for (fmt, data) in &self.formats {
            out.extend_from_slice(&(*fmt as u32).to_be_bytes());
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    /// Lenient parse: unknown formats (from a newer peer) are skipped, and on
    /// malformed input the formats read so far are returned with a warning.
    pub fn unmarshal(data: &[u8]) -> (Self, Option<UnmarshalWarning>) {
        let mut out = Self::default();
        let read_u32 = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
        if data.len() < 4 {
            return (out, Some(UnmarshalWarning::TruncatedHeader));
        }
        let count = read_u32(data);
        let mut rest = &data[4..];
        for index in 0..count {
            if rest.len() < 8 {
                return (
                    out,
                    Some(UnmarshalWarning::TruncatedFormat { index, count }),
                );
            }
            let id = read_u32(rest);
            let size = read_u32(&rest[4..]);
            rest = &rest[8..];
            if size as usize > rest.len() {
                let remaining = rest.len();
                return (
                    out,
                    Some(UnmarshalWarning::PayloadTooLong { size, remaining }),
                );
            }
            let (payload, tail) = rest.split_at(size as usize);
            if let Some(fmt) = Format::from_wire(id) {
                out.formats.insert(fmt, payload.to_vec());
            }
            rest = tail;
        }
        (out, None)
    }
}

/// Split marshalled clipboard data into the `DCLP` messages that carry it.
///
/// Like the C++ sender, an empty clipboard still sends one empty data chunk.
pub fn chunk(id: ClipboardId, seq: u32, data: &[u8]) -> Vec<Message> {
    let mut out = Vec::with_capacity(3 + data.len() / CHUNK_SIZE);
    out.push(Message::Clipboard {
        id,
        seq,
        mark: mark::START,
        data: data.len().to_string().into_bytes(),
    });
    if data.is_empty() {
        out.push(Message::Clipboard {
            id,
            seq,
            mark: mark::DATA,
            data: Vec::new(),
        });
    }
    for piece in data.chunks(CHUNK_SIZE) {
        out.push(Message::Clipboard {
            id,
            seq,
            mark: mark::DATA,
            data: piece.to_vec(),
        });
    }
    out.push(Message::Clipboard {
        id,
        seq,
        mark: mark::END,
        data: Vec::new(),
    });
    out
}

/// What happened after feeding one chunk to the [`Assembler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// A start chunk was accepted.
    Started,
    /// A data chunk was appended.
    InProgress,
    /// The transfer completed; `data` is the marshalled clipboard.
    Finished {
        id: ClipboardId,
        seq: u32,
        data: Vec<u8>,
    },
    /// The announced size is over the limit; chunks are being discarded.
    Oversize { announced: u64, limit: usize },
    /// The transfer was malformed and has been reset.
    Error(AssembleError),
}

/// Why a transfer was abandoned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssembleError {
    InvalidSizeHeader,
    DataBeforeStart,
    EndBeforeStart,
    ExceedsAnnouncedSize,
    SizeMismatch { announced: usize, received: usize },
    UnknownMark(u8),
}

/// Receiver-side state machine for one connection.
#[derive(Debug)]
pub struct Assembler {
    limit: usize,
    expected: Option<u64>,
    cache: Vec<u8>,
}

impl Assembler {
    /// `limit` is the largest clipboard accepted, in bytes.
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            expected: None,
            cache: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.expected = None;
        self.cache = Vec::new();
    }

    fn fail(&mut self, e: AssembleError) -> Progress {
        self.reset();
        Progress::Error(e)
    }

    /// Feed the fields of one `DCLP` message.
    pub fn push(&mut self, id: ClipboardId, seq: u32, mark: u8, data: &[u8]) -> Progress {
        match mark {
            mark::START => {
                // Digits only: no sign, no spaces, no empty string.
                let announced = std::str::from_utf8(data)
                    .ok()
                    .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse::<u64>().ok());
                let Some(announced) = announced else {
                    return self.fail(AssembleError::InvalidSizeHeader);
                };
                self.cache = Vec::new();
                self.expected = Some(announced);
                if announced > self.limit as u64 {
                    return Progress::Oversize {
                        announced,
                        limit: self.limit,
                    };
                }
                // Reserve what was announced, never more than the limit allows.
                self.cache.reserve(announced as usize);
                Progress::Started
            }
            mark::DATA => {
                let Some(expected) = self.expected else {
                    return self.fail(AssembleError::DataBeforeStart);
                };
                if expected > self.limit as u64 {
                    return Progress::Oversize {
                        announced: expected,
                        limit: self.limit,
                    };
                }
                if (self.cache.len() + data.len()) as u64 > expected {
                    return self.fail(AssembleError::ExceedsAnnouncedSize);
                }
                self.cache.extend_from_slice(data);
                Progress::InProgress
            }
            mark::END => {
                let Some(expected) = self.expected else {
                    return self.fail(AssembleError::EndBeforeStart);
                };
                if expected > self.limit as u64 {
                    self.reset();
                    return Progress::Oversize {
                        announced: expected,
                        limit: self.limit,
                    };
                }
                let received = self.cache.len();
                if received as u64 != expected {
                    return self.fail(AssembleError::SizeMismatch {
                        announced: expected as usize,
                        received,
                    });
                }
                self.expected = None;
                Progress::Finished {
                    id,
                    seq,
                    data: std::mem::take(&mut self.cache),
                }
            }
            other => self.fail(AssembleError::UnknownMark(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(asm: &mut Assembler, msgs: &[Message]) -> Vec<Progress> {
        msgs.iter()
            .map(|m| match m {
                Message::Clipboard {
                    id,
                    seq,
                    mark,
                    data,
                } => asm.push(*id, *seq, *mark, data),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn marshal_layout() {
        let mut d = ClipboardData::text("hi");
        d.formats.insert(Format::Html, b"<b>".to_vec());
        assert_eq!(
            d.marshal(),
            b"\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x02hi\x00\x00\x00\x01\x00\x00\x00\x03<b>"
        );
        assert_eq!(ClipboardData::unmarshal(&d.marshal()), (d, None));
    }

    #[test]
    fn unmarshal_is_lenient() {
        // unknown format 7 is skipped
        let (d, w) = ClipboardData::unmarshal(
            b"\x00\x00\x00\x02\x00\x00\x00\x07\x00\x00\x00\x01x\x00\x00\x00\x00\x00\x00\x00\x01y",
        );
        assert_eq!(w, None);
        assert_eq!(d, ClipboardData::text("y"));
        // lying size keeps what was parsed
        let (d, w) = ClipboardData::unmarshal(
            b"\x00\x00\x00\x02\x00\x00\x00\x00\x00\x00\x00\x01y\x00\x00\x00\x01\x00\x00\xFF\xFF",
        );
        assert_eq!(d, ClipboardData::text("y"));
        assert!(matches!(w, Some(UnmarshalWarning::PayloadTooLong { .. })));
        assert_eq!(
            ClipboardData::unmarshal(b"\x00").1,
            Some(UnmarshalWarning::TruncatedHeader)
        );
    }

    #[test]
    fn chunk_and_assemble_large() {
        let data: Vec<u8> = (0..CHUNK_SIZE * 2 + 10).map(|i| i as u8).collect();
        let msgs = chunk(0, 5, &data);
        assert_eq!(msgs.len(), 5); // start, 3 data, end
        let mut asm = Assembler::new(4 * 1024 * 1024);
        let progress = feed(&mut asm, &msgs);
        assert_eq!(progress[0], Progress::Started);
        assert_eq!(
            progress.last().unwrap(),
            &Progress::Finished {
                id: 0,
                seq: 5,
                data
            }
        );
    }

    #[test]
    fn empty_clipboard_sends_one_empty_chunk() {
        let msgs = chunk(1, 0, b"");
        assert_eq!(msgs.len(), 3);
        assert_eq!(
            msgs[0],
            Message::Clipboard {
                id: 1,
                seq: 0,
                mark: mark::START,
                data: b"0".to_vec()
            }
        );
        let mut asm = Assembler::new(10);
        assert_eq!(
            feed(&mut asm, &msgs).last().unwrap(),
            &Progress::Finished {
                id: 1,
                seq: 0,
                data: vec![]
            }
        );
    }

    #[test]
    fn oversize_is_discarded_then_recovers() {
        let mut asm = Assembler::new(4);
        let big = feed(&mut asm, &chunk(0, 0, b"too big"));
        assert!(big.iter().all(|p| matches!(p, Progress::Oversize { .. })));
        let ok = feed(&mut asm, &chunk(0, 1, b"ok"));
        assert_eq!(
            ok.last().unwrap(),
            &Progress::Finished {
                id: 0,
                seq: 1,
                data: b"ok".to_vec()
            }
        );
    }

    #[test]
    fn malformed_transfers() {
        let mut asm = Assembler::new(100);
        assert_eq!(
            asm.push(0, 0, mark::DATA, b"x"),
            Progress::Error(AssembleError::DataBeforeStart)
        );
        assert_eq!(
            asm.push(0, 0, mark::END, b""),
            Progress::Error(AssembleError::EndBeforeStart)
        );
        assert_eq!(
            asm.push(0, 0, mark::START, b"-1"),
            Progress::Error(AssembleError::InvalidSizeHeader)
        );
        assert_eq!(
            asm.push(0, 0, mark::START, b" 1"),
            Progress::Error(AssembleError::InvalidSizeHeader)
        );
        assert_eq!(
            asm.push(0, 0, 9, b""),
            Progress::Error(AssembleError::UnknownMark(9))
        );

        assert_eq!(asm.push(0, 0, mark::START, b"2"), Progress::Started);
        assert_eq!(
            asm.push(0, 0, mark::DATA, b"abc"),
            Progress::Error(AssembleError::ExceedsAnnouncedSize)
        );

        assert_eq!(asm.push(0, 0, mark::START, b"3"), Progress::Started);
        assert_eq!(asm.push(0, 0, mark::DATA, b"ab"), Progress::InProgress);
        assert_eq!(
            asm.push(0, 0, mark::END, b""),
            Progress::Error(AssembleError::SizeMismatch {
                announced: 3,
                received: 2
            })
        );
    }

    #[test]
    fn huge_announced_size_does_not_allocate() {
        let mut asm = Assembler::new(1024);
        assert!(matches!(
            asm.push(0, 0, mark::START, b"18446744073709551615"),
            Progress::Oversize { .. }
        ));
    }
}
