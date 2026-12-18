//! One IPC message per line: `command` or `command=args`.

use std::fmt;

/// Longest line accepted, newline excluded. The longest real message is
/// `connectedClients` with every screen name (at most 255 bytes each).
pub const MAX_LINE_LEN: usize = 256 * 1024;

/// One message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Text before the first `=`.
    pub command: String,
    /// Text after the first `=`, if there is one. May itself contain `=`
    /// (the C++ code split on every `=` and dropped the rest).
    pub args: Option<String>,
}

impl Line {
    /// A message with no arguments.
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            args: None,
        }
    }

    /// A message with arguments.
    pub fn with_args(command: impl Into<String>, args: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            args: Some(args.into()),
        }
    }

    /// Parse one line, without its `\n`. A trailing `\r` is dropped.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let text = text.strip_suffix('\r').unwrap_or(text);
        match text.split_once('=') {
            Some((command, args)) => Self::with_args(command, args),
            None => Self::new(text),
        }
    }

    /// The arguments, or `""` like the C++ `parts.at(1)` fallback.
    #[must_use]
    pub fn args(&self) -> &str {
        self.args.as_deref().unwrap_or("")
    }

    /// The bytes on the wire, `\n` included. Line breaks inside the fields
    /// would split the message, so they become spaces.
    #[must_use]
    pub fn to_wire(&self) -> Vec<u8> {
        let mut out = self.to_string().replace(['\n', '\r'], " ").into_bytes();
        out.push(b'\n');
        out
    }
}

impl fmt::Display for Line {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.args {
            Some(args) => write!(f, "{}={args}", self.command),
            None => f.write_str(&self.command),
        }
    }
}

/// A received line was unusable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineError {
    /// No newline within [`MAX_LINE_LEN`] bytes. The rest of that line is
    /// skipped.
    TooLong,
    /// Not UTF-8.
    NotUtf8,
}

impl fmt::Display for LineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong => write!(f, "ipc line longer than {MAX_LINE_LEN} bytes"),
            Self::NotUtf8 => f.write_str("ipc line is not UTF-8"),
        }
    }
}

impl std::error::Error for LineError {}

/// Splits a byte stream into lines. Keeps a partial line until the rest
/// arrives: the C++ server dropped it.
#[derive(Debug, Default)]
pub struct LineDecoder {
    buf: Vec<u8>,
    skipping: bool,
}

impl LineDecoder {
    /// Add received bytes.
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    /// The next complete line, if any. Empty lines are skipped.
    pub fn next_line(&mut self) -> Option<Result<Line, LineError>> {
        loop {
            let Some(end) = self.buf.iter().position(|&b| b == b'\n') else {
                if self.buf.len() > MAX_LINE_LEN {
                    self.buf.clear();
                    if !self.skipping {
                        self.skipping = true;
                        return Some(Err(LineError::TooLong));
                    }
                }
                return None;
            };
            let raw: Vec<u8> = self.buf.drain(..=end).collect();
            if std::mem::take(&mut self.skipping) {
                continue; // tail of an over-long line
            }
            let raw = &raw[..raw.len() - 1];
            if raw.len() > MAX_LINE_LEN {
                return Some(Err(LineError::TooLong));
            }
            if raw.is_empty() || raw == b"\r" {
                continue;
            }
            return Some(match std::str::from_utf8(raw) {
                Ok(text) => Ok(Line::parse(text)),
                Err(_) => Err(LineError::NotUtf8),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_keeps_everything_after_first_equals() {
        let line = Line::parse("configFile=C:\\a=b\\deskrust-remote.conf");
        assert_eq!(line.command, "configFile");
        assert_eq!(line.args(), "C:\\a=b\\deskrust-remote.conf");
        assert_eq!(Line::parse("stop"), Line::new("stop"));
        assert_eq!(Line::parse("retryIn="), Line::with_args("retryIn", ""));
        assert_eq!(Line::parse("ok\r"), Line::new("ok"));
    }

    #[test]
    fn wire_form_is_one_line() {
        assert_eq!(
            Line::with_args("hello", "1.0+abc").to_wire(),
            b"hello=1.0+abc\n"
        );
        assert_eq!(Line::with_args("x", "a\nb").to_wire(), b"x=a b\n");
    }

    #[test]
    fn decoder_joins_partial_reads() {
        let mut d = LineDecoder::default();
        d.push(b"hel");
        assert_eq!(d.next_line(), None);
        d.push(b"lo=1\n\nstop\nconnectionSt");
        assert_eq!(d.next_line(), Some(Ok(Line::with_args("hello", "1"))));
        assert_eq!(d.next_line(), Some(Ok(Line::new("stop"))));
        assert_eq!(d.next_line(), None);
        d.push(b"ate=Connected\n");
        assert_eq!(
            d.next_line(),
            Some(Ok(Line::with_args("connectionState", "Connected")))
        );
    }

    #[test]
    fn decoder_skips_over_long_line_and_recovers() {
        let mut d = LineDecoder::default();
        d.push(&vec![b'a'; MAX_LINE_LEN + 1]);
        assert_eq!(d.next_line(), Some(Err(LineError::TooLong)));
        d.push(&vec![b'a'; 1000]);
        assert_eq!(d.next_line(), None);
        d.push(b"aaa\nok\n");
        assert_eq!(d.next_line(), Some(Ok(Line::new("ok"))));
    }

    #[test]
    fn decoder_reports_bad_utf8() {
        let mut d = LineDecoder::default();
        d.push(b"\xff\xfe\nok\n");
        assert_eq!(d.next_line(), Some(Err(LineError::NotUtf8)));
        assert_eq!(d.next_line(), Some(Ok(Line::new("ok"))));
    }
}
