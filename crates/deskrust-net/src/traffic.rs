//! What runs over one connection, counted as frames pass, for the GUI's
//! activity page. Shared by the reading and the writing half; reading the
//! counts never blocks either.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// What a message is, by its four-letter code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mouse,
    Keys,
    Clipboard,
    Other,
}

impl Kind {
    /// The kind of a frame's payload.
    #[must_use]
    pub fn of(payload: &[u8]) -> Self {
        match payload.get(..4) {
            Some(b"DMMV" | b"DMRM" | b"DMDN" | b"DMUP" | b"DMWM") => Self::Mouse,
            Some(b"DKDN" | b"DKUP" | b"DKRP" | b"DKDL") => Self::Keys,
            Some(b"DCLP" | b"CCLP") => Self::Clipboard,
            _ => Self::Other,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

const KINDS: usize = 4;

/// Counts one way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub bytes: u64,
    pub mouse: u64,
    pub keys: u64,
    pub clipboard: u64,
    pub other: u64,
}

#[derive(Debug, Default)]
struct Way {
    bytes: AtomicU64,
    frames: [AtomicU64; KINDS],
}

impl Way {
    fn add(&self, payload: &[u8]) {
        // The 4-byte length prefix is on the wire too.
        self.bytes
            .fetch_add(payload.len() as u64 + 4, Ordering::Relaxed);
        self.frames[Kind::of(payload).index()].fetch_add(1, Ordering::Relaxed);
    }

    fn counts(&self) -> Counts {
        let f = |k: Kind| self.frames[k.index()].load(Ordering::Relaxed);
        Counts {
            bytes: self.bytes.load(Ordering::Relaxed),
            mouse: f(Kind::Mouse),
            keys: f(Kind::Keys),
            clipboard: f(Kind::Clipboard),
            other: f(Kind::Other),
        }
    }
}

/// The counters of one connection.
#[derive(Debug, Default)]
pub struct Traffic {
    received: Way,
    sent: Way,
    /// When our last keep-alive left and was not answered yet.
    ping: Mutex<Option<Instant>>,
    rtt_micros: AtomicU64,
}

impl Traffic {
    pub(crate) fn on_received(&self, payload: &[u8]) {
        self.received.add(payload);
        if payload.starts_with(b"CALV") {
            let sent = self.ping.lock().ok().and_then(|mut p| p.take());
            if let Some(t) = sent {
                let micros = u64::try_from(t.elapsed().as_micros()).unwrap_or(u64::MAX);
                self.rtt_micros.store(micros.max(1), Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn on_sent(&self, payload: &[u8]) {
        self.sent.add(payload);
    }

    /// Call when this side sends a keep-alive the other side answers (the
    /// server: clients echo each one). The answer gives the round trip.
    pub fn ping_sent(&self) {
        if let Ok(mut p) = self.ping.lock() {
            *p = Some(Instant::now());
        }
    }

    #[must_use]
    pub fn received(&self) -> Counts {
        self.received.counts()
    }

    #[must_use]
    pub fn sent(&self) -> Counts {
        self.sent.counts()
    }

    /// The last measured round trip, once there is one.
    #[must_use]
    pub fn round_trip(&self) -> Option<Duration> {
        match self.rtt_micros.load(Ordering::Relaxed) {
            0 => None,
            us => Some(Duration::from_micros(us)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_by_kind() {
        let t = Traffic::default();
        t.on_sent(b"DMMV\0\x01\0\x02");
        t.on_sent(b"DKDN....");
        t.on_sent(b"DCLP....");
        t.on_sent(b"CALV");
        t.on_received(b"CINN");
        let s = t.sent();
        assert_eq!((s.mouse, s.keys, s.clipboard, s.other), (1, 1, 1, 1));
        assert_eq!(s.bytes, (8 + 4) * 3 + 4 + 4);
        assert_eq!(t.received().other, 1);
    }

    #[test]
    fn round_trip_from_an_answered_keep_alive() {
        let t = Traffic::default();
        assert_eq!(t.round_trip(), None);
        t.on_received(b"CALV"); // not ours: no ping out
        assert_eq!(t.round_trip(), None);
        t.ping_sent();
        t.on_received(b"CALV");
        assert!(t.round_trip().is_some());
    }
}
