//! The service on Windows: the commands, and the loop that keeps the core
//! running in the session at the screen. Every system call is in [`sys`].

mod sys;

use crate::args::Command;
use crate::service_config::{self, Mode};
use crate::supervisor::{Backoff, EXIT_DUPLICATE, core_command_line};
use deskrust_config::Settings;
use deskrust_config::settings::{Environment, Os, locate_settings_file};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const SERVICE_NAME: &str = "DeskRustRemote";
const DISPLAY_NAME: &str = "DeskRust Remote";
const DESCRIPTION: &str = "Runs DeskRust Remote as SYSTEM so the shared keyboard and mouse \
                           reach UAC prompts, the logon and lock screens, and Ctrl+Alt+Del.";
const DAEMON_EXE: &str = "deskrust-remote-daemon.exe";
const CORE_EXE: &str = "deskrust-remote-core.exe";

/// The event the core signals for Ctrl+Alt+Del. Must match
/// `deskrust-platform`'s `SAS_EVENT_NAME`.
const SAS_EVENT_NAME: &str = r"Global\DeskRustRemoteSendSAS";

/// `ERROR_ACCESS_DENIED`.
const ACCESS_DENIED: i32 = 5;

/// `%ProgramFiles%\DeskRust Remote`: only administrators can change it,
/// so SYSTEM runs nothing an ordinary user could replace.
fn install_dir() -> PathBuf {
    std::env::var_os("ProgramFiles")
        .map_or_else(|| PathBuf::from(r"C:\Program Files"), PathBuf::from)
        .join(DISPLAY_NAME)
}

fn config_dir() -> PathBuf {
    install_dir().join("config")
}

pub(crate) fn run(command: Command) -> ExitCode {
    let result = match command {
        Command::Install { settings, at_boot } => install(settings, at_boot),
        Command::Sync { settings } => sync(settings),
        Command::Start => admin().and_then(|()| {
            sys::start_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot start the service"))
        }),
        Command::Stop => admin().and_then(|()| {
            sys::stop_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot stop the service"))
        }),
        Command::Uninstall => uninstall(),
        Command::Status => status(),
        Command::Run => sys::run_service(SERVICE_NAME, service_body),
        Command::Help | Command::Version => Ok(()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn admin() -> Result<(), String> {
    if sys::is_elevated() {
        Ok(())
    } else {
        Err("this needs administrator rights: open a terminal with \
             \"Run as administrator\" and try again"
            .into())
    }
}

fn explain(e: &std::io::Error, what: &str) -> String {
    if e.raw_os_error() == Some(ACCESS_DENIED) {
        format!("{what}: access denied (run it as administrator)")
    } else {
        format!("{what}: {e}")
    }
}

/// The settings to copy: the given file, else the current user's.
fn source_settings(given: Option<PathBuf>) -> PathBuf {
    given.unwrap_or_else(|| {
        locate_settings_file(Os::current(), &Environment::from_process(), Path::exists)
    })
}

fn copy_settings(given: Option<PathBuf>) -> Result<Mode, String> {
    let source = source_settings(given);
    let prepared = service_config::prepare(&source, &config_dir())
        .map_err(|e| format!("cannot copy the settings: {e}"))?;
    println!(
        "Copied the settings from {} to {} ({} mode)",
        source.display(),
        prepared.settings.display(),
        prepared.mode.arg()
    );
    for note in &prepared.notes {
        println!("  note: {note}");
    }
    Ok(prepared.mode)
}

/// Copy `from` over `to` unless they are the same file.
fn copy_program(from: &Path, to: &Path) -> Result<(), String> {
    let same = match (from.canonicalize(), to.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if same {
        return Ok(());
    }
    std::fs::copy(from, to)
        .map(|_| ())
        .map_err(|e| format!("cannot copy {} to {}: {e}", from.display(), to.display()))
}

fn install(settings: Option<PathBuf>, at_boot: bool) -> Result<(), String> {
    admin()?;
    let me = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let here = me.parent().unwrap_or(Path::new("."));
    let core = here.join(CORE_EXE);
    if !core.is_file() {
        return Err(format!(
            "{CORE_EXE} must be next to this program ({})",
            here.display()
        ));
    }
    // Replacing the programs needs the service stopped.
    sys::stop_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot stop the service"))?;

    let dir = install_dir();
    std::fs::create_dir_all(config_dir())
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    copy_program(&me, &dir.join(DAEMON_EXE))?;
    copy_program(&core, &dir.join(CORE_EXE))?;
    copy_settings(settings)?;

    match sys::allow_services_to_send_sas() {
        Ok(true) => println!("Allowed services to send Ctrl+Alt+Del (SoftwareSASGeneration)"),
        Ok(false) => {}
        Err(e) => println!("  note: Ctrl+Alt+Del will not work: {e}"),
    }
    let command = format!("\"{}\" run", dir.join(DAEMON_EXE).display());
    sys::install_service(SERVICE_NAME, DISPLAY_NAME, DESCRIPTION, &command, at_boot)
        .map_err(|e| explain(&e, "cannot install the service"))?;
    sys::start_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot start the service"))?;
    println!(
        "The service is installed in {} and running.\n\
         It starts {}.\n\
         Do not press Start in the app while the service runs: both would \
         share this computer.\n\
         After changing settings in the app, run: deskrust-remote-daemon sync",
        dir.display(),
        if at_boot {
            "with Windows"
        } else {
            "only when you start it (deskrust-remote-daemon start)"
        }
    );
    Ok(())
}

fn sync(settings: Option<PathBuf>) -> Result<(), String> {
    admin()?;
    let info = sys::service_info(SERVICE_NAME)
        .map_err(|e| explain(&e, "cannot check the service"))?
        .ok_or("the service is not installed: run deskrust-remote-daemon install")?;
    copy_settings(settings)?;
    if info.running {
        sys::stop_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot stop the service"))?;
        sys::start_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot start the service"))?;
        println!("The service restarted with the new settings.");
    }
    Ok(())
}

fn uninstall() -> Result<(), String> {
    admin()?;
    sys::stop_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot stop the service"))?;
    if sys::delete_service(SERVICE_NAME).map_err(|e| explain(&e, "cannot remove the service"))? {
        println!(
            "The service is removed. Its files stay in {}; delete that folder \
             if you no longer need them.",
            install_dir().display()
        );
    } else {
        println!("The service is not installed.");
    }
    Ok(())
}

fn status() -> Result<(), String> {
    match sys::service_info(SERVICE_NAME).map_err(|e| explain(&e, "cannot check the service"))? {
        None => println!("The service is not installed."),
        Some(info) => {
            let state = if info.running {
                "running"
            } else if info.stopped {
                "stopped"
            } else {
                "starting or stopping"
            };
            println!(
                "The service is installed and {state}; it starts {}.\n\
                 Settings and logs: {}",
                if info.at_boot {
                    "with Windows"
                } else {
                    "on request"
                },
                config_dir().display()
            );
        }
    }
    Ok(())
}

// The service itself.

fn service_body(stop: &sys::Stop) {
    let config = config_dir();
    crate::logger::init(&config.join("daemon.log"));
    log::info!(
        "deskrust-remote-daemon {} started",
        env!("CARGO_PKG_VERSION")
    );

    // The Ctrl+Alt+Del thread ends with the service (the scope joins it).
    std::thread::scope(|scope| {
        match sys::SasEvent::create(SAS_EVENT_NAME) {
            Ok(event) => {
                scope.spawn(move || {
                    while !stop.wait(Duration::ZERO) {
                        if event.wait(Duration::from_millis(500)) {
                            log::info!("sending Ctrl+Alt+Del");
                            sys::send_sas();
                        }
                    }
                });
            }
            Err(e) => log::warn!("Ctrl+Alt+Del will not work: {e}"),
        }
        supervise(stop, &config);
    });
    log::info!("deskrust-remote-daemon stopped");
}

/// Keep one core running in the console session until the service stops.
fn supervise(stop: &sys::Stop, config: &Path) {
    let core = install_dir().join(CORE_EXE);
    let settings = service_config::settings_file(config);
    let log_path = config.join("core.log");
    let mut child: Option<sys::Child> = None;
    let mut backoff = Backoff::default();
    let mut next_start = Instant::now();

    while !stop.wait(Duration::from_millis(500)) {
        let session = sys::console_session();
        if let Some(c) = &child {
            if let Some(code) = c.exit_code() {
                if code == EXIT_DUPLICATE {
                    log::warn!(
                        "the core stopped: another core already runs (did the app \
                         start one? stop it there)"
                    );
                } else {
                    log::warn!("the core stopped with exit code {code}");
                }
                next_start = Instant::now() + backoff.stopped_after(c.started.elapsed());
                child = None;
            } else if Some(c.session) != session {
                log::info!("the session at the screen changed: restarting the core");
                c.kill();
                child = None;
                next_start = Instant::now();
            }
        }
        if child.is_some() || Instant::now() < next_start {
            continue;
        }
        let Some(session) = session else {
            continue;
        };
        match start_core(session, &core, &settings, config, &log_path) {
            Ok(c) => {
                log::info!("core started in session {session} (process {})", c.pid);
                child = Some(c);
            }
            Err(e) => {
                log::error!("{e}");
                next_start = Instant::now() + backoff.stopped_after(Duration::ZERO);
            }
        }
    }
    if let Some(c) = child {
        log::info!("stopping the core");
        c.kill();
    }
}

fn start_core(
    session: u32,
    core: &Path,
    settings: &Path,
    config: &Path,
    log_path: &Path,
) -> Result<sys::Child, String> {
    // Read the mode each time: `sync` may have changed it.
    let mode = Settings::load(settings)
        .map(|s| Mode::of(&s))
        .map_err(|e| format!("cannot read {}: {e}", settings.display()))?;
    crate::logger::rotate(log_path);
    let command = core_command_line(core, mode.arg(), settings);
    sys::spawn_in_session(session, core, &command, config, log_path)
}
