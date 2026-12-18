//! Command line: `deskrust-remote-daemon <command> [options]`.

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Command {
    Help,
    Version,
    /// Install (or reinstall) the service with a copy of the settings.
    Install {
        settings: Option<PathBuf>,
        at_boot: bool,
    },
    /// Copy the settings again and restart the service.
    Sync {
        settings: Option<PathBuf>,
    },
    Start,
    Stop,
    Uninstall,
    Status,
    /// What Windows runs: the service itself.
    Run,
}

pub(crate) const HELP: &str = "\
deskrust-remote-daemon: the DeskRust Remote service for Windows

It runs the core as SYSTEM in the session at the screen, so the keyboard
and mouse reach UAC prompts, the logon and lock screens, and Ctrl+Alt+Del
works. Install, sync, start, stop and uninstall need a terminal opened as
administrator.

Usage: deskrust-remote-daemon <command> [options]

Commands:
  install          Copy the program to Program Files, copy your settings,
                   certificate and trusted computers, and install the
                   service. It starts now, but not with Windows unless
                   --start-at-boot is given.
  sync             Copy your settings again (after changing them in the
                   app) and restart the service
  start, stop      Start or stop the service
  status           Show whether the service is installed and running
  uninstall        Stop and remove the service (the files stay)
  run              Used by Windows to run the service

Options:
  -s, --settings <file>  Settings to copy (default: yours)
  --start-at-boot        install: start the service with Windows
  -h, --help             Show this help
  -v, --version          Show the version
";

/// Parse the arguments after the program name.
///
/// # Errors
/// A message for the user.
pub(crate) fn parse<I: IntoIterator<Item = OsString>>(args: I) -> Result<Command, String> {
    let mut command: Option<String> = None;
    let mut settings = None;
    let mut at_boot = false;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy().into_owned();
        match s.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-v" | "--version" => return Ok(Command::Version),
            "-s" | "--settings" => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("missing value after {s}"))?;
                settings = Some(PathBuf::from(value));
            }
            "--start-at-boot" => at_boot = true,
            _ if s.starts_with('-') => return Err(format!("unknown option '{s}'")),
            _ if command.is_none() => command = Some(s),
            _ => return Err(format!("unexpected argument '{s}'")),
        }
    }
    let Some(command) = command else {
        return Ok(Command::Help);
    };
    let no_options = |c: Command| {
        if settings.is_some() || at_boot {
            Err(format!("'{command}' takes no options"))
        } else {
            Ok(c)
        }
    };
    match command.as_str() {
        "install" => Ok(Command::Install { settings, at_boot }),
        "sync" if !at_boot => Ok(Command::Sync { settings }),
        "start" => no_options(Command::Start),
        "stop" => no_options(Command::Stop),
        "uninstall" => no_options(Command::Uninstall),
        "status" => no_options(Command::Status),
        "run" => no_options(Command::Run),
        "sync" => Err("'sync' takes no --start-at-boot".into()),
        other => Err(format!("unknown command '{other}'")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn commands() {
        assert_eq!(p(&[]), Ok(Command::Help));
        assert_eq!(
            p(&["install"]),
            Ok(Command::Install {
                settings: None,
                at_boot: false
            })
        );
        assert_eq!(
            p(&["install", "--start-at-boot", "-s", "C:\\a.conf"]),
            Ok(Command::Install {
                settings: Some(PathBuf::from("C:\\a.conf")),
                at_boot: true
            })
        );
        assert_eq!(
            p(&["sync", "--settings", "x"]),
            Ok(Command::Sync {
                settings: Some(PathBuf::from("x"))
            })
        );
        assert_eq!(p(&["run"]), Ok(Command::Run));
        assert_eq!(p(&["status"]), Ok(Command::Status));
    }

    #[test]
    fn mistakes() {
        assert!(p(&["install", "--settings"]).is_err());
        assert!(p(&["start", "--start-at-boot"]).is_err());
        assert!(p(&["sync", "--start-at-boot"]).is_err());
        assert!(p(&["frobnicate"]).is_err());
        assert!(p(&["start", "stop"]).is_err());
        assert!(p(&["--nope"]).is_err());
    }
}
