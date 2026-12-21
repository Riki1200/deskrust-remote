//! `deskrust-remote`: the window. It edits the settings file, writes the
//! server configuration and runs `deskrust-remote-core`, as Deskflow's Qt
//! GUI does with its core.

// No console window on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod activity;
mod app;
mod bluetooth;
mod core;
mod draw;
mod i18n;
mod layout_editor;
mod permissions;
mod qr;
mod remote_view;
mod settings_page;
mod smart_log;
mod theme;
mod tray;
mod trust;

use deskrust_config::settings::{
    APP_NAME, DISPLAY_NAME, Environment, Os, import_deskflow_settings, locate_settings_file,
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
  --dry-run              Start the core with --dry-run (it touches no input)
  --show <page>          Open on a page: main, activity, screens, remote,
                         settings or log
  --view <address>       Open the remote control page and look at this computer
  --screenshot <file>    Save a PNG of the window after a few seconds, then
                         quit (for documentation; hides the IP address)
  --screenshot-delay <s> Seconds to wait before the screenshot (default 3)
  --screenshot-scroll <px>  Scroll the page down this far first
  --window-size <WxH>    Initial window size in points, e.g. 420x780
  --export-icon <file>   Save the application icon as a 512x512 PNG and quit
";

fn main() -> std::process::ExitCode {
    let mut settings: Option<PathBuf> = None;
    let mut opts = app::Options::default();
    let mut size = [1040.0_f32, 720.0];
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
            "--dry-run" => opts.dry_run = true,
            "--export-icon" => {
                let Some(path) = args.next() else {
                    eprintln!("missing value after --export-icon\n\n{HELP}");
                    return std::process::ExitCode::from(3);
                };
                let rgba = tray::icon_rgba(512);
                let saved = image::RgbaImage::from_raw(512, 512, rgba)
                    .map(|img| img.save_with_format(&path, image::ImageFormat::Png));
                return match saved {
                    Some(Ok(())) => std::process::ExitCode::SUCCESS,
                    _ => {
                        eprintln!("cannot write {}", PathBuf::from(path).display());
                        std::process::ExitCode::FAILURE
                    }
                };
            }
            "-s"
            | "--settings"
            | "--show"
            | "--screenshot"
            | "--screenshot-delay"
            | "--screenshot-scroll"
            | "--view"
            | "--window-size" => {
                let Some(value) = args.next() else {
                    eprintln!("missing value after {}\n\n{HELP}", arg.to_string_lossy());
                    return std::process::ExitCode::from(3);
                };
                match arg.to_string_lossy().as_ref() {
                    "--show" => match value.to_string_lossy().as_ref() {
                        "main" => opts.page = app::StartPage::Main,
                        "activity" => opts.page = app::StartPage::Activity,
                        "screens" => opts.page = app::StartPage::Screens,
                        "settings" => opts.page = app::StartPage::Settings,
                        "log" => opts.page = app::StartPage::Log,
                        "remote" => opts.page = app::StartPage::Remote,
                        other => {
                            eprintln!("unknown page '{other}'\n\n{HELP}");
                            return std::process::ExitCode::from(3);
                        }
                    },
                    "--screenshot" => opts.screenshot = Some(PathBuf::from(value)),
                    "--view" => {
                        opts.view = Some(value.to_string_lossy().into_owned());
                        opts.page = app::StartPage::Remote;
                    }
                    "--window-size" => {
                        let v = value.to_string_lossy();
                        let parsed = v.split_once('x').and_then(|(w, h)| {
                            Some((w.trim().parse::<f32>().ok()?, h.trim().parse::<f32>().ok()?))
                        });
                        match parsed {
                            Some((w, h)) if w >= 320.0 && h >= 400.0 => size = [w, h],
                            _ => {
                                eprintln!("bad size after --window-size\n\n{HELP}");
                                return std::process::ExitCode::from(3);
                            }
                        }
                    }
                    "--screenshot-scroll" => match value.to_string_lossy().parse::<f32>() {
                        Ok(s) if s.is_finite() && s >= 0.0 => opts.screenshot_scroll = s,
                        _ => {
                            eprintln!("bad number after --screenshot-scroll\n\n{HELP}");
                            return std::process::ExitCode::from(3);
                        }
                    },
                    "--screenshot-delay" => match value.to_string_lossy().parse::<f32>() {
                        Ok(s) if s.is_finite() && s >= 0.0 => opts.screenshot_delay = s,
                        _ => {
                            eprintln!("bad number after --screenshot-delay\n\n{HELP}");
                            return std::process::ExitCode::from(3);
                        }
                    },
                    _ => settings = Some(PathBuf::from(value)),
                }
            }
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
            .with_title(DISPLAY_NAME)
            .with_app_id(APP_NAME)
            .with_inner_size(size)
            .with_min_inner_size([360.0, 480.0])
            .with_icon(icon),
        ..Default::default()
    };
    let result = eframe::run_native(
        DISPLAY_NAME,
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, settings_path, imported, opts)))),
    );
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("cannot open the window: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
