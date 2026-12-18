//! Length-prefixed framing (C++ `PacketStreamFilter`).
//!
//! Every message travels as a 4-byte big-endian length followed by that many
//! bytes. The decoder is incremental: feed it whatever the socket returned and
//! pull complete frames out.

use crate::wire::{DecodeError, MAX_MESSAGE_LEN};

/// Prepend the 4-byte length to `payload`.
///
/// # Errors
/// Returns [`DecodeError::FrameTooLong`] if the payload is larger than the
/// peer would accept.
pub fn encode_frame(payload: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let len = u32::try_from(payload.len()).unwrap_or(u32::MAX);
    if len > MAX_MESSAGE_LEN {
        return Err(DecodeError::FrameTooLong(len));
    }
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(out)
}

/// Incremental frame decoder.
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    start: usize,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append bytes read from the transport.
    pub fn push(&mut self, data: &[u8]) {
        // Reclaim consumed space before growing.
        if self.start > 0 && self.start >= self.buf.len() / 2 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(data);
    }

    /// Bytes received but not yet returned as a frame.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.start
    }

    /// Whether [`next_frame`](Self::next_frame) would return a frame (or an
    /// error) without more input. Used to coalesce mouse motion when more
    /// input is already waiting, as the C++ client does.
    pub fn has_frame(&self) -> bool {
        let mut at = self.start;
        loop {
            let avail = &self.buf[at..];
            if avail.len() < 4 {
                return false;
            }
            let len = u32::from_be_bytes([avail[0], avail[1], avail[2], avail[3]]);
            if len > MAX_MESSAGE_LEN {
                return true;
            }
            if len == 0 {
                at += 4;
                continue;
            }
            return avail.len() >= 4 + len as usize;
        }
    }

    /// Next complete frame, if any.
    ///
    /// The length is validated as soon as its 4 bytes arrive, so a peer cannot
    /// make us buffer an oversized frame. Zero-length frames are skipped, as the
    /// C++ implementation does.
    ///
    /// # Errors
    /// [`DecodeError::FrameTooLong`]: the connection must be dropped, the stream
    /// can no longer be resynchronised.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, DecodeError> {
        loop {
            let avail = &self.buf[self.start..];
            if avail.len() < 4 {
                return Ok(None);
            }
            let len = u32::from_be_bytes([avail[0], avail[1], avail[2], avail[3]]);
            if len > MAX_MESSAGE_LEN {
                return Err(DecodeError::FrameTooLong(len));
            }
            let len = len as usize;
            if len == 0 {
                self.start += 4;
                continue;
            }
            if avail.len() < 4 + len {
                return Ok(None);
            }
            let frame = avail[4..4 + len].to_vec();
            self.start += 4 + len;
            return Ok(Some(frame));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_frame_peeks_without_consuming() {
        let mut dec = FrameDecoder::new();
        assert!(!dec.has_frame());
        dec.push(&[0, 0, 0, 0]); // empty frame, skipped
        assert!(!dec.has_frame());
        dec.push(&[0, 0, 0, 4, b'C', b'N']);
        assert!(!dec.has_frame());
        dec.push(b"OP");
        assert!(dec.has_frame());
        assert_eq!(dec.next_frame().unwrap().unwrap(), b"CNOP");
        assert!(!dec.has_frame());
    }

    #[test]
    fn frames_split_across_reads() {
        let mut wire = encode_frame(b"CNOP").unwrap();
        wire.extend(encode_frame(b"CALV").unwrap());
        let mut dec = FrameDecoder::new();
        for b in &wire {
            dec.push(std::slice::from_ref(b));
        }
        assert_eq!(dec.next_frame().unwrap().as_deref(), Some(&b"CNOP"[..]));
        assert_eq!(dec.next_frame().unwrap().as_deref(), Some(&b"CALV"[..]));
        assert_eq!(dec.next_frame().unwrap(), None);
        assert_eq!(dec.buffered(), 0);
    }

    #[test]
    fn partial_frame_waits() {
        let wire = encode_frame(b"DMMV\x00\x01\x00\x02").unwrap();
        let mut dec = FrameDecoder::new();
        dec.push(&wire[..6]);
        assert_eq!(dec.next_frame().unwrap(), None);
        dec.push(&wire[6..]);
        assert_eq!(dec.next_frame().unwrap().unwrap(), b"DMMV\x00\x01\x00\x02");
    }

    #[test]
    fn oversized_length_rejected_before_buffering() {
        let mut dec = FrameDecoder::new();
        dec.push(&(MAX_MESSAGE_LEN + 1).to_be_bytes());
        assert_eq!(
            dec.next_frame(),
            Err(DecodeError::FrameTooLong(MAX_MESSAGE_LEN + 1))
        );
    }

    #[test]
    fn max_length_accepted() {
        let mut dec = FrameDecoder::new();
        dec.push(&MAX_MESSAGE_LEN.to_be_bytes());
        assert_eq!(dec.next_frame(), Ok(None));
    }

    #[test]
    fn zero_length_frames_skipped() {
        let mut dec = FrameDecoder::new();
        dec.push(&[0, 0, 0, 0]);
        dec.push(&encode_frame(b"CBYE").unwrap());
        assert_eq!(dec.next_frame().unwrap().unwrap(), b"CBYE");
    }

    #[test]
    fn encode_rejects_oversized_payload() {
        let big = vec![0u8; MAX_MESSAGE_LEN as usize + 1];
        assert!(encode_frame(&big).is_err());
    }
}
