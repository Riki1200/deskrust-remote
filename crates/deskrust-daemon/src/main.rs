//! `deskrust-remote-daemon`: the DeskRust Remote service for Windows.
//!
//! A program running as the logged-in user cannot reach the secure
//! desktop (UAC prompts, the logon and lock screens) and cannot send
//! Ctrl+Alt+Del. This service, running as SYSTEM, starts the core as
//! SYSTEM in the session at the screen, restarts it when it stops or the
//! session changes, and sends Ctrl+Alt+Del (`SendSAS`) when the core asks.
//!
//! On other systems there is nothing to do: the app starts the core.

mod args;
#[cfg_attr(not(windows), allow(dead_code))]
mod logger;
#[cfg_attr(not(windows), allow(dead_code))]
mod service_config;
#[cfg_attr(not(windows), allow(dead_code))]
mod supervisor;
#[cfg(windows)]
mod windows;

use args::Command;
use std::process::ExitCode;

fn main() -> ExitCode {
    let command = match args::parse(std::env::args_os().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n\n{}", args::HELP);
            return ExitCode::from(3);
        }
    };
    match command {
        Command::Help => {
            print!("{}", args::HELP);
            ExitCode::SUCCESS
        }
        Command::Version => {
            println!("deskrust-remote-daemon {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        other => run(other),
    }
}

#[cfg(windows)]
fn run(command: Command) -> ExitCode {
    windows::run(command)
}

#[cfg(not(windows))]
fn run(_command: Command) -> ExitCode {
    eprintln!(
        "deskrust-remote-daemon is the Windows service. On this system the app \
         starts the core itself; nothing to install."
    );
    ExitCode::from(2)
}
