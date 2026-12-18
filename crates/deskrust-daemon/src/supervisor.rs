//! The parts of running the core that do not touch Windows: when to try
//! again after it stops, and its command line.

use std::path::Path;
use std::time::Duration;

/// The core ran at least this long: its next stop starts the delays over.
const HEALTHY_RUN: Duration = Duration::from_secs(60);
const FIRST_DELAY: Duration = Duration::from_secs(1);
const MAX_DELAY: Duration = Duration::from_secs(30);

/// Delay before starting the core again: 1 s, 2 s, 4 s… up to 30 s while
/// it keeps stopping soon after starting.
#[derive(Debug, Default)]
pub(crate) struct Backoff {
    failures: u32,
}

impl Backoff {
    /// The core stopped (or could not start) after running `ran`.
    pub(crate) fn stopped_after(&mut self, ran: Duration) -> Duration {
        if ran >= HEALTHY_RUN {
            self.failures = 0;
        }
        let delay = FIRST_DELAY
            .saturating_mul(1u32 << self.failures.min(5))
            .min(MAX_DELAY);
        self.failures = self.failures.saturating_add(1);
        delay
    }
}

/// `"<core>" <mode> --settings "<settings>"`, quoted for
/// `CreateProcess` (Windows paths cannot contain `"`).
pub(crate) fn core_command_line(core: &Path, mode: &str, settings: &Path) -> String {
    format!(
        "\"{}\" {mode} --settings \"{}\"",
        core.display(),
        settings.display()
    )
}

/// The core's exit code when another core already runs (`EXIT_DUPLICATE`).
pub(crate) const EXIT_DUPLICATE: u32 = 5;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_then_reset() {
        let mut b = Backoff::default();
        let quick = Duration::from_secs(2);
        let got: Vec<u64> = (0..8).map(|_| b.stopped_after(quick).as_secs()).collect();
        assert_eq!(got, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(b.stopped_after(Duration::from_secs(600)), FIRST_DELAY);
        assert_eq!(b.stopped_after(quick), Duration::from_secs(2));
    }

    #[test]
    fn command_line() {
        assert_eq!(
            core_command_line(
                Path::new("C:\\Program Files\\DeskRust Remote\\deskrust-remote-core.exe"),
                "server",
                Path::new("C:\\Program Files\\DeskRust Remote\\config\\deskrust-remote.conf"),
            ),
            "\"C:\\Program Files\\DeskRust Remote\\deskrust-remote-core.exe\" server \
             --settings \"C:\\Program Files\\DeskRust Remote\\config\\deskrust-remote.conf\""
        );
    }
}
