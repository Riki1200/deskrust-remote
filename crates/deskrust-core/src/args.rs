//! Command line, as C++ `CoreArgParser`: `deskrust-remote-core <server|client>
//! [-s|--settings FILE] [--new-instance]`, plus `-h` and `-v`.
//! Single-dash long options are accepted too (`-settings`), as Qt does.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Server,
    Client,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Version,
    Run {
        mode: Mode,
        settings: Option<PathBuf>,
        new_instance: bool,
        /// Rust-only: print what the client would inject instead of
        /// touching the desktop.
        dry_run: bool,
    },
}

pub(crate) const HELP: &str = "\
deskrust-remote-core: share a mouse and keyboard between computers

Usage: deskrust-remote-core <server|client> [options]

Options:
  -h, --help             Display help on the command line
  -v, --version          Display version information
  --new-instance         Skip the check for a running instance
  -s, --settings <file>  Use this settings file instead of the default
  --dry-run              Touch no input: a client prints what it receives,
                         a server captures nothing
";

/// Parse the arguments after the program name.
///
/// # Errors
/// A message for the user.
pub(crate) fn parse<I: IntoIterator<Item = std::ffi::OsString>>(
    args: I,
) -> Result<Command, String> {
    let mut mode = None;
    let mut settings = None;
    let mut new_instance = false;
    let mut dry_run = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let s = arg.to_string_lossy().into_owned();
        let opt = s.strip_prefix("--").or_else(|| s.strip_prefix('-'));
        match opt {
            Some("h" | "help") => return Ok(Command::Help),
            Some("v" | "version") => return Ok(Command::Version),
            Some("new-instance") => new_instance = true,
            Some("dry-run") => dry_run = true,
            Some("s" | "settings") => {
                let v = it.next().ok_or("missing value after option '-s'")?;
                settings = Some(PathBuf::from(v));
            }
            Some(o) if o.starts_with("settings=") => {
                settings = Some(PathBuf::from(&o["settings=".len()..]))
            }
            Some(o) => return Err(format!("unknown option '{o}'")),
            None => {
                let m = match s.to_ascii_lowercase().as_str() {
                    "server" => Mode::Server,
                    "client" => Mode::Client,
                    _ => return Err(format!("unknown mode '{s}': use server or client")),
                };
                if mode.replace(m).is_some() {
                    return Err("only one mode can be given".into());
                }
            }
        }
    }
    match mode {
        Some(mode) => Ok(Command::Run {
            mode,
            settings,
            new_instance,
            dry_run,
        }),
        None => Ok(Command::Help),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(a: &[&str]) -> Result<Command, String> {
        parse(a.iter().map(std::ffi::OsString::from))
    }

    #[test]
    fn like_the_cpp_parser() {
        assert_eq!(
            p(&["client", "-s", "/x/deskrust-remote.conf"]),
            Ok(Command::Run {
                mode: Mode::Client,
                settings: Some("/x/deskrust-remote.conf".into()),
                new_instance: false,
                dry_run: false
            })
        );
        assert_eq!(
            p(&["--new-instance", "SERVER"]),
            Ok(Command::Run {
                mode: Mode::Server,
                settings: None,
                new_instance: true,
                dry_run: false
            })
        );
        assert_eq!(
            p(&["-settings", "a", "client"]).map(|c| matches!(c, Command::Run { .. })),
            Ok(true)
        );
        assert_eq!(p(&[]), Ok(Command::Help));
        assert_eq!(p(&["-v"]), Ok(Command::Version));
        assert!(p(&["dance"]).is_err());
        assert!(p(&["client", "-s"]).is_err());
    }
}
