//! Load the settings the GUI uses on this machine and the server layout, and
//! print what the Rust core understands from them.
//!
//! ```sh
//! cargo run -p deskrust-config --example check-config [settings.conf] [server.conf]
//! ```

use deskrust_config::{ServerConfig, Settings};
use deskrust_protocol::options;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let settings = match args.next() {
        Some(p) => Settings::load(&p),
        None => Settings::load_default(),
    };
    let settings = match settings {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot read settings: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("settings file: {:?}", settings.path());
    let core = settings.core();
    println!(
        "port {}, interface {:?}, name {:?}",
        core.port, core.interface, core.computer_name
    );
    let server = settings.server();
    println!(
        "protocol {}, clipboard {}",
        server.protocol, server.enable_clipboard
    );
    for c in settings.computers() {
        println!("computer {:?} aliases {:?}", c.name, c.aliases);
    }

    let server_file = args.next().or(server.external_config_file.clone());
    let text = match &server_file {
        Some(p) => match std::fs::read_to_string(p) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("cannot read {}: {e}", p.display());
                return ExitCode::FAILURE;
            }
        },
        None => String::new(),
    };
    println!("server config: {server_file:?}");
    match ServerConfig::parse(&text, &settings) {
        Ok(cfg) => {
            for w in &cfg.warnings {
                println!("warning: {w}");
            }
            for (id, v) in &cfg.global_options {
                println!("option {} = {v}", options::name(*id));
            }
            print!("{cfg}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("server config error: {e}");
            ExitCode::FAILURE
        }
    }
}
