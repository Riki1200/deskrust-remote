//! The service's own copy of the settings.
//!
//! The service runs the core as SYSTEM, so it must not read files an
//! ordinary user can change: a user could then point SYSTEM at any file.
//! `install` and `sync` (run by an administrator) copy the user's
//! settings, certificate, trusted computers and server layout into the
//! service's folder under Program Files, which only administrators can
//! change, and rewrite every path in the copy to point inside it. Writing
//! a log file is turned off in the copy: the service saves the core's
//! output in its own folder.

use deskrust_config::settings::APP_ID;
use deskrust_config::{Settings, SettingsEditor};
use std::io;
use std::path::{Path, PathBuf};

/// The core's mode, as `core/coreMode` stores it (1 client, else server).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Server,
    Client,
}

impl Mode {
    pub(crate) fn arg(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Client => "client",
        }
    }

    pub(crate) fn of(settings: &Settings) -> Self {
        match settings.value("core/coreMode").map(|v| v.as_int()) {
            Some(1) => Self::Client,
            _ => Self::Server,
        }
    }
}

/// What [`prepare`] did.
#[derive(Debug)]
pub(crate) struct Prepared {
    pub(crate) settings: PathBuf,
    pub(crate) mode: Mode,
    /// Things the user should know (a missing certificate…).
    pub(crate) notes: Vec<String>,
}

/// The settings file inside the service folder `dir`.
pub(crate) fn settings_file(dir: &Path) -> PathBuf {
    dir.join(format!("{APP_ID}.conf"))
}

/// Copy the settings at `source` and the files they use into `dir`.
///
/// # Errors
/// The settings cannot be read, a client has no server address, or a
/// file cannot be written.
pub(crate) fn prepare(source: &Path, dir: &Path) -> io::Result<Prepared> {
    let text = std::fs::read_to_string(source)
        .map_err(|e| io::Error::new(e.kind(), format!("cannot read {}: {e}", source.display())))?;
    let settings = Settings::load(source)?;
    let mode = Mode::of(&settings);
    if mode == Mode::Client && settings.client().remote_host.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the settings are in client mode but have no server address: \
             set it in the app first",
        ));
    }
    let mut notes = Vec::new();
    let tls = dir.join("tls");
    std::fs::create_dir_all(&tls)?;

    let security = settings.security();
    let files = [
        (
            Some(security.certificate),
            tls.join(format!("{APP_ID}.pem")),
            "certificate",
        ),
        (
            Some(security.trusted_servers),
            tls.join("trusted-servers"),
            "trusted servers",
        ),
        (
            Some(security.trusted_clients),
            tls.join("trusted-clients"),
            "trusted clients",
        ),
        (
            settings.server_config_file(),
            dir.join(format!("{APP_ID}-server.conf")),
            "screen layout",
        ),
    ];
    for (from, to, what) in files {
        match from {
            Some(from) if from.is_file() => {
                std::fs::copy(&from, &to).map_err(|e| {
                    io::Error::new(e.kind(), format!("cannot copy the {what}: {e}"))
                })?;
            }
            _ => {
                // A stale list or layout from an earlier install must not
                // stay (an old certificate is still a valid identity).
                if what != "certificate" && to.is_file() {
                    std::fs::write(&to, "")?;
                }
                if what == "certificate" && security.tls_enabled {
                    notes.push(
                        "no certificate yet: open the app and start it once, then run sync".into(),
                    );
                }
                if what == "screen layout" && mode == Mode::Server {
                    notes.push(
                        "no screen layout yet: arrange the screens in the app, then run sync"
                            .into(),
                    );
                }
            }
        }
    }
    if mode == Mode::Client && !tls.join("trusted-servers").is_file() {
        notes.push(
            "no trusted server yet: the service cannot ask, so connect once from the app \
             and trust the server, then run sync"
                .into(),
        );
    }

    let mut ed = SettingsEditor::parse(&text);
    // Every path now points inside `dir`, through the defaults.
    ed.remove("security/certificate");
    ed.set("server/externalConfig", false);
    ed.remove("server/externalConfigFile");
    ed.set("log/toFile", false);
    ed.remove("log/file");
    let target = settings_file(dir);
    std::fs::write(&target, ed.to_text())?;
    Ok(Prepared {
        settings: target,
        mode,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "deskrust-daemon-test-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn copies_files_and_rewrites_paths() {
        let user = scratch("user");
        let own = user.join("elsewhere");
        std::fs::create_dir_all(user.join("tls")).unwrap();
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("cert.pem"), "CERT").unwrap();
        std::fs::write(user.join("tls/trusted-clients"), "v2:sha256:AB\n").unwrap();
        std::fs::write(own.join("layout.conf"), "section: screens\nend\n").unwrap();
        let source = user.join(format!("{APP_ID}.conf"));
        // Written as the app writes it: Windows paths need INI escaping.
        let path = |p: PathBuf| p.display().to_string();
        let mut ed = SettingsEditor::parse("");
        ed.set("core/coreMode", 2);
        ed.set("security/certificate", path(own.join("cert.pem")));
        ed.set("server/externalConfig", true);
        ed.set("server/externalConfigFile", path(own.join("layout.conf")));
        ed.set("log/toFile", true);
        ed.set("log/file", path(own.join("core.log")));
        std::fs::write(&source, ed.to_text()).unwrap();

        let service = scratch("service");
        let done = prepare(&source, &service).unwrap();
        assert_eq!(done.mode, Mode::Server);
        assert!(done.notes.is_empty(), "{:?}", done.notes);

        let copied = Settings::load(&done.settings).unwrap();
        let sec = copied.security();
        assert_eq!(
            sec.certificate,
            service.join("tls").join(format!("{APP_ID}.pem"))
        );
        assert_eq!(std::fs::read_to_string(&sec.certificate).unwrap(), "CERT");
        assert_eq!(
            std::fs::read_to_string(&sec.trusted_clients).unwrap(),
            "v2:sha256:AB\n"
        );
        assert_eq!(
            copied.server_config_file(),
            Some(service.join(format!("{APP_ID}-server.conf")))
        );
        assert!(
            std::fs::read_to_string(copied.server_config_file().unwrap())
                .unwrap()
                .contains("section: screens")
        );
        assert!(!copied.value("log/toFile").unwrap().as_bool());
        assert!(copied.value("log/file").is_none());
        // Nothing in the copy points back at the user's folder.
        let text = std::fs::read_to_string(&done.settings).unwrap();
        assert!(!text.contains("elsewhere"), "{text}");
    }

    #[test]
    fn windows_paths_survive_the_ini() {
        let file = scratch("ini").join("w.conf");
        let windows = r"C:\Users\Ana\AppData\Roaming\tls\x.pem";
        let mut ed = SettingsEditor::parse("");
        ed.set("security/certificate", windows);
        std::fs::write(&file, ed.to_text()).unwrap();
        let loaded = Settings::load(&file).unwrap();
        assert_eq!(
            loaded.value("security/certificate").unwrap().as_string(),
            windows
        );
    }

    #[test]
    fn client_needs_a_server_and_a_trusted_server() {
        let user = scratch("client");
        let source = user.join("c.conf");
        std::fs::write(&source, "[core]\ncoreMode=1\n").unwrap();
        let service = scratch("client-service");
        assert!(prepare(&source, &service).is_err());

        std::fs::write(&source, "[core]\ncoreMode=1\n\n[client]\nremoteHost=desk\n").unwrap();
        let done = prepare(&source, &service).unwrap();
        assert_eq!(done.mode, Mode::Client);
        assert!(done.notes.iter().any(|n| n.contains("trusted server")));
        assert!(done.notes.iter().any(|n| n.contains("certificate")));
    }
}
