//! Print the fingerprint of a Deskflow TLS identity (`tls/deskflow.pem`),
//! as it would be stored in `trusted-servers` / `trusted-clients`.
//! The private key is checked but never printed.
//!
//! cargo run -p deskrust-net --example cert-fingerprint -- PATH/tls/deskrust-remote.pem

use deskrust_net::Identity;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: cert-fingerprint PATH/tls/deskrust-remote.pem");
        return ExitCode::from(2);
    };
    match Identity::load(&path) {
        Ok(identity) => {
            let fp = identity.fingerprint();
            println!("{}", fp.to_db_line());
            println!("{}", fp.to_hex(true));
            println!("{}", fp.art());
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}
