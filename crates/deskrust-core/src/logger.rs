//! Log lines in the C++ core's format, `[time] LEVEL: message`, on stdout
//! (the GUI shows them) and optionally appended to a file.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::io::Write as _;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

struct Logger {
    file: Option<Mutex<std::fs::File>>,
}

/// Deskflow level name (`log/level`) to a filter. `VERBOSE` is trace.
#[must_use]
pub(crate) fn level_from_setting(s: &str) -> LevelFilter {
    match s.trim().to_ascii_uppercase().as_str() {
        "FATAL" | "ERROR" => LevelFilter::Error,
        "WARNING" => LevelFilter::Warn,
        "DEBUG" | "DEBUG1" => LevelFilter::Debug,
        "VERBOSE" | "DEBUG2" => LevelFilter::Trace,
        _ => LevelFilter::Info,
    }
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Error => "ERROR",
        Level::Warn => "WARNING",
        Level::Info => "INFO",
        Level::Debug => "DEBUG",
        Level::Trace => "VERBOSE",
    }
}

/// UTC time as `2025-01-31T13:45:07.123Z`, without a timezone database.
#[must_use]
pub(crate) fn timestamp(t: SystemTime) -> String {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil from days (Howard Hinnant's algorithm).
    let z = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        d.subsec_millis()
    )
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // Our crates only: dependencies are quiet below warnings.
        if record.level() > Level::Warn && !record.target().starts_with("deskrust") {
            return;
        }
        let line = format!(
            "[{}] {}: {}\n",
            timestamp(SystemTime::now()),
            level_name(record.level()),
            record.args()
        );
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
        if let Some(file) = &self.file {
            if let Ok(mut f) = file.lock() {
                let _ = f.write_all(line.as_bytes());
            }
        }
    }

    fn flush(&self) {
        let _ = std::io::stdout().flush();
    }
}

/// Install the logger once.
pub(crate) fn init(level: LevelFilter, file: Option<&std::path::Path>) {
    let file = file.and_then(|p| {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()
            .map(Mutex::new)
    });
    if log::set_boxed_logger(Box::new(Logger { file })).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn timestamps() {
        assert_eq!(timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let t = UNIX_EPOCH + Duration::from_millis(1_709_210_096_789); // leap day
        assert_eq!(timestamp(t), "2024-02-29T12:34:56.789Z");
    }

    #[test]
    fn levels() {
        assert_eq!(level_from_setting("debug"), LevelFilter::Debug);
        assert_eq!(level_from_setting("WARNING"), LevelFilter::Warn);
        assert_eq!(level_from_setting(""), LevelFilter::Info);
    }
}
