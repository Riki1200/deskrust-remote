//! `deskrust-remote`: the window. It edits the settings file, writes the
//! server configuration and runs `deskrust-remote-core`, as Deskflow's Qt
//! GUI does with its core.

// No console window on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod core;
mod i18n;
mod layout_editor;
mod settings_page;
mod tray;
mod trust;

use deskrust_config::settings::{
    APP_NAME, Environment, Os, import_deskflow_settings, locate_settings_file,
};
use eframe::egui;
use std::path::PathBuf;

const HELP: &str = "\
deskrust-remote: share a mouse and keyboard between computers

Usage: deskrust-remote [options]

Options:
  -h, --help             Display help
  -v, --version          Display version information
  -s, --settings <file>  Use this settings file instead of the default
";

fn main() -> std::process::ExitCode {
    let mut settings: Option<PathBuf> = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_string_lossy().as_ref() {
            "-h" | "--help" => {
                print!("{HELP}");
                return std::process::ExitCode::SUCCESS;
            }
            "-v" | "--version" => {
                println!("deskrust-remote {}", env!("CARGO_PKG_VERSION"));
                return std::process::ExitCode::SUCCESS;
            }
            "-s" | "--settings" => match args.next() {
                Some(p) => settings = Some(PathBuf::from(p)),
                None => {
                    eprintln!("missing value after {}\n\n{HELP}", arg.to_string_lossy());
                    return std::process::ExitCode::from(3);
                }
            },
            other => {
                eprintln!("unknown option '{other}'\n\n{HELP}");
                return std::process::ExitCode::from(3);
            }
        }
    }
    let explicit = settings.is_some();
    let env = Environment::from_process();
    let settings_path = settings
        .unwrap_or_else(|| locate_settings_file(Os::current(), &env, std::path::Path::exists));
    // First start: copy Deskflow's settings, if it is installed.
    let imported = if explicit {
        None
    } else {
        match import_deskflow_settings(&settings_path, &env) {
            Ok(from) => from,
            Err(e) => {
                eprintln!("cannot import the Deskflow settings: {e}");
                None
            }
        }
    };
    let language = deskrust_config::Settings::load(&settings_path)
        .ok()
        .and_then(|s| s.value("core/language").map(|v| v.as_string()))
        .unwrap_or_default();
    i18n::init(&language);

    let icon = egui::IconData {
        rgba: tray::icon_rgba(64),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_app_id(APP_NAME)
            .with_inner_size([560.0, 720.0])
            .with_min_inner_size([420.0, 480.0])
            .with_icon(icon),
        ..Default::default()
    };
    let result = eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, settings_path, imported)))),
    );
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cannot open the window: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
