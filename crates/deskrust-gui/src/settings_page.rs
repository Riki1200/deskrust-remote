//! The settings page (C++ `SettingsDialog`, `ClientConfigDialog` and the
//! server options of `ServerConfigDialog`).

use crate::i18n::tr;
use crate::trust::{self, Side};
use deskrust_config::{Settings, SettingsEditor};
use deskrust_net::Fingerprint;
use eframe::egui;

const LOG_LEVELS: [&str; 7] = [
    "ERROR", "WARNING", "NOTE", "INFO", "DEBUG", "DEBUG1", "DEBUG2",
];

/// Everything the page edits, as stored.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Form {
    language: String,
    start_core_with_gui: bool,
    close_to_tray: bool,
    log_level: String,
    log_to_file: bool,
    log_file: String,

    port: u16,
    interface: String,
    tls: bool,
    check_peers: bool,
    protocol: String,

    heartbeat_on: bool,
    heartbeat: i32,
    switch_delay_on: bool,
    switch_delay: i32,
    double_tap_on: bool,
    double_tap: i32,
    clipboard: bool,
    clipboard_mb: u32,
    relative_moves: bool,
    allow_lock: bool,
    default_lock: bool,
    keep_foreground: bool,

    invert_y: bool,
    invert_x: bool,
    y_scale: f64,
    x_scale: f64,
    dynamic_retry: bool,
    language_sync: bool,
}

fn str_or(settings: &Settings, key: &str, default: &str) -> String {
    settings
        .value(key)
        .map(|v| v.as_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

impl Form {
    pub(crate) fn load(settings: &Settings) -> Self {
        let core = settings.core();
        let server = settings.server();
        let client = settings.client();
        let sec = settings.security();
        let flag = |k: &str, d: bool| settings.value(k).map_or(d, |v| v.as_bool());
        let default_log = settings
            .settings_dir()
            .unwrap_or_default()
            .join("deskrust-remote.log")
            .display()
            .to_string();
        Self {
            language: core.language,
            start_core_with_gui: flag("gui/startCoreWithGui", true),
            close_to_tray: flag("gui/closeToTray", true),
            log_level: str_or(settings, "log/level", "INFO").to_ascii_uppercase(),
            log_to_file: flag("log/toFile", false),
            log_file: str_or(settings, "log/file", &default_log),
            port: core.port,
            interface: core.interface,
            tls: sec.tls_enabled,
            check_peers: sec.check_peer_fingerprints,
            protocol: str_or(settings, "server/protocol", "barrier").to_ascii_lowercase(),
            heartbeat_on: server.enable_heartbeat,
            heartbeat: server.heartbeat,
            switch_delay_on: server.enable_switch_delay,
            switch_delay: server.switch_delay,
            double_tap_on: server.enable_switch_double_tap,
            double_tap: server.switch_double_tap,
            clipboard: server.enable_clipboard,
            clipboard_mb: server.clipboard_size,
            relative_moves: server.relative_mouse_moves,
            allow_lock: !server.disable_lock_to_computer,
            default_lock: server.default_lock_to_computer_state,
            keep_foreground: server.win32_keep_foreground,
            invert_y: client.invert_y_scroll,
            invert_x: client.invert_x_scroll,
            y_scale: client.y_scroll_scale,
            x_scale: client.x_scroll_scale,
            dynamic_retry: client.dynamic_connection_retry,
            language_sync: client.language_sync,
        }
    }

    pub(crate) fn save(&self, ed: &mut SettingsEditor) {
        ed.set("core/language", self.language.as_str());
        ed.set("gui/startCoreWithGui", self.start_core_with_gui);
        ed.set("gui/closeToTray", self.close_to_tray);
        ed.set("log/level", self.log_level.as_str());
        ed.set("log/toFile", self.log_to_file);
        ed.set("log/file", self.log_file.as_str());
        ed.set("core/port", self.port);
        ed.set("core/interface", self.interface.trim());
        ed.set("security/tlsEnabled", self.tls);
        ed.set("security/checkPeerFingerprints", self.check_peers);
        ed.set("server/protocol", self.protocol.as_str());
        ed.set("server/enableHeartbeat", self.heartbeat_on);
        ed.set("server/heartbeat", self.heartbeat);
        ed.set("server/enableSwitchDelay", self.switch_delay_on);
        ed.set("server/switchDelay", self.switch_delay);
        ed.set("server/enableSwitchDoubleTap", self.double_tap_on);
        ed.set("server/switchDoubleTap", self.double_tap);
        ed.set("server/enableClipboard", self.clipboard);
        ed.set("server/clipboardSize", i64::from(self.clipboard_mb));
        ed.set("server/relativeMouseMoves", self.relative_moves);
        ed.set("server/disableLockToComputer", !self.allow_lock);
        ed.set("server/defaultLockToComputerState", self.default_lock);
        ed.set("server/win32KeepForeground", self.keep_foreground);
        ed.set("client/invertYScroll", self.invert_y);
        ed.set("client/invertXScroll", self.invert_x);
        ed.set("client/yScrollScale", format!("{}", self.y_scale));
        ed.set("client/xScrollScale", format!("{}", self.x_scale));
        ed.set("client/dynamicConnectionInterval", self.dynamic_retry);
        ed.set("client/languageSync", self.language_sync);
    }
}

pub(crate) enum Outcome {
    Open,
    Cancel,
    Save(Box<Form>),
    /// Make a new certificate (confirmed by the user).
    Regenerate,
}

#[derive(Debug)]
pub(crate) struct SettingsPage {
    form: Form,
    trusted_servers: Vec<Fingerprint>,
    trusted_clients: Vec<Fingerprint>,
    confirm_regenerate: bool,
    message: Option<String>,
}

impl SettingsPage {
    pub(crate) fn new(settings: &Settings) -> Self {
        Self {
            form: Form::load(settings),
            trusted_servers: trust::list(settings, Side::Servers),
            trusted_clients: trust::list(settings, Side::Clients),
            confirm_regenerate: false,
            message: None,
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, settings: &Settings) -> Outcome {
        let mut outcome = Outcome::Open;
        let f = &mut self.form;
        ui.heading(tr("Settings"));
        ui.label(tr("Changes are applied by restarting the core."));
        ui.add_space(4.0);

        egui::CollapsingHeader::new(tr("General"))
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(tr("Language"));
                    let shown = match f.language.as_str() {
                        "" => tr("System"),
                        l if l.starts_with("es") => "Español",
                        _ => "English",
                    };
                    egui::ComboBox::from_id_salt("language")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut f.language, String::new(), tr("System"));
                            ui.selectable_value(&mut f.language, "en".to_owned(), "English");
                            ui.selectable_value(&mut f.language, "es".to_owned(), "Español");
                        });
                    ui.weak(tr("Takes effect the next time the app starts"));
                });
                ui.checkbox(
                    &mut f.start_core_with_gui,
                    tr("Start the core when the app opens"),
                );
                ui.checkbox(
                    &mut f.close_to_tray,
                    tr("Keep running in the tray when the window is closed"),
                );
                ui.horizontal(|ui| {
                    ui.label(tr("Log level"));
                    egui::ComboBox::from_id_salt("log-level")
                        .selected_text(f.log_level.as_str())
                        .show_ui(ui, |ui| {
                            for l in LOG_LEVELS {
                                ui.selectable_value(&mut f.log_level, l.to_owned(), l);
                            }
                        });
                });
                ui.checkbox(&mut f.log_to_file, tr("Write the log to a file"));
                if f.log_to_file {
                    ui.text_edit_singleline(&mut f.log_file);
                }
            });

        egui::CollapsingHeader::new(tr("Network"))
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("network").show(ui, |ui| {
                    ui.label(tr("Port"));
                    ui.add(egui::DragValue::new(&mut f.port).range(1..=65535));
                    ui.end_row();
                    ui.label(tr("Interface (empty: all)"));
                    ui.text_edit_singleline(&mut f.interface);
                    ui.end_row();
                    ui.label(tr("Protocol"));
                    egui::ComboBox::from_id_salt("protocol")
                        .selected_text(if f.protocol == "synergy" {
                            "Synergy"
                        } else {
                            "Barrier"
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut f.protocol, "barrier".to_owned(), "Barrier");
                            ui.selectable_value(&mut f.protocol, "synergy".to_owned(), "Synergy");
                        });
                    ui.end_row();
                });
                ui.checkbox(&mut f.tls, tr("Encrypt connections (TLS)"));
                ui.add_enabled(
                    f.tls,
                    egui::Checkbox::new(
                        &mut f.check_peers,
                        tr("Ask before trusting a new computer"),
                    ),
                );
                ui.horizontal(|ui| {
                    if self.confirm_regenerate {
                        ui.label(tr("Every computer that trusts this one will ask again."));
                        if ui.button(tr("Create a new certificate")).clicked() {
                            outcome = Outcome::Regenerate;
                            self.confirm_regenerate = false;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            self.confirm_regenerate = false;
                        }
                    } else if ui.button(tr("Create a new certificate")).clicked() {
                        self.confirm_regenerate = true;
                    }
                });
            });

        egui::CollapsingHeader::new(tr("Server")).show(ui, |ui| {
            egui::Grid::new("server-opts").show(ui, |ui| {
                ui.checkbox(&mut f.heartbeat_on, tr("Heartbeat (ms)"));
                ui.add_enabled(
                    f.heartbeat_on,
                    egui::DragValue::new(&mut f.heartbeat).range(500..=60000),
                );
                ui.end_row();
                ui.checkbox(&mut f.switch_delay_on, tr("Switch delay (ms)"));
                ui.add_enabled(
                    f.switch_delay_on,
                    egui::DragValue::new(&mut f.switch_delay).range(10..=10000),
                );
                ui.end_row();
                ui.checkbox(&mut f.double_tap_on, tr("Switch on double tap (ms)"));
                ui.add_enabled(
                    f.double_tap_on,
                    egui::DragValue::new(&mut f.double_tap).range(10..=10000),
                );
                ui.end_row();
                ui.checkbox(&mut f.clipboard, tr("Share the clipboard"));
                ui.end_row();
                ui.label(tr("Clipboard limit (MB)"));
                ui.add_enabled(
                    f.clipboard,
                    egui::DragValue::new(&mut f.clipboard_mb).range(1..=1000),
                );
                ui.end_row();
            });
            ui.checkbox(&mut f.relative_moves, tr("Relative mouse moves"));
            ui.checkbox(
                &mut f.allow_lock,
                tr("Allow locking the cursor to a screen"),
            );
            ui.add_enabled(
                f.allow_lock,
                egui::Checkbox::new(
                    &mut f.default_lock,
                    tr("Lock the cursor to the screen by default"),
                ),
            );
            ui.checkbox(
                &mut f.keep_foreground,
                tr("Keep the window in front (Windows)"),
            );
        });

        egui::CollapsingHeader::new(tr("Client")).show(ui, |ui| {
            ui.checkbox(&mut f.invert_y, tr("Invert vertical scrolling"));
            ui.checkbox(&mut f.invert_x, tr("Invert horizontal scrolling"));
            egui::Grid::new("client-opts").show(ui, |ui| {
                ui.label(tr("Vertical scroll speed"));
                ui.add(egui::Slider::new(&mut f.y_scale, 0.1..=10.0).logarithmic(true));
                ui.end_row();
                ui.label(tr("Horizontal scroll speed"));
                ui.add(egui::Slider::new(&mut f.x_scale, 0.1..=10.0).logarithmic(true));
                ui.end_row();
            });
            ui.checkbox(
                &mut f.dynamic_retry,
                tr("Slow down reconnection attempts after 5 minutes"),
            );
            ui.checkbox(&mut f.language_sync, tr("Use the server's keyboard layout"));
        });

        egui::CollapsingHeader::new(tr("Trusted computers")).show(ui, |ui| {
            for (title, side) in [
                (tr("Trusted servers"), Side::Servers),
                (tr("Trusted clients"), Side::Clients),
            ] {
                ui.strong(title);
                let list = match side {
                    Side::Servers => &mut self.trusted_servers,
                    Side::Clients => &mut self.trusted_clients,
                };
                if list.is_empty() {
                    ui.weak(tr("none"));
                }
                let mut forget = None;
                for fp in list.iter() {
                    ui.horizontal(|ui| {
                        ui.monospace(fp.to_hex(true));
                        if ui.small_button(tr("Forget")).clicked() {
                            forget = Some(fp.clone());
                        }
                    });
                }
                if let Some(fp) = forget {
                    match trust::forget(settings, side, &fp) {
                        Ok(()) => list.retain(|f| f != &fp),
                        Err(e) => self.message = Some(e.to_string()),
                    }
                }
            }
        });

        if let Some(m) = &self.message {
            ui.colored_label(ui.visuals().error_fg_color, m);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(tr("Save")).clicked() {
                outcome = Outcome::Save(Box::new(self.form.clone()));
            }
            if ui.button(tr("Cancel")).clicked() {
                outcome = Outcome::Cancel;
            }
        });
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_roundtrip() {
        let s = Settings::parse(
            "[core]\nport=24801\n[client]\ndynamicConnectionInterval=true\nyScrollScale=2.5\n",
        );
        let mut f = Form::load(&s);
        assert_eq!(f.port, 24801);
        assert!(f.dynamic_retry);
        assert!((f.y_scale - 2.5).abs() < 1e-9);
        f.interface = " 192.168.1.2 ".into();
        f.allow_lock = false;
        let mut ed = SettingsEditor::parse("[core]\nport=24801\n");
        f.save(&mut ed);
        let again = Form::load(&Settings::parse(&ed.to_text()));
        f.interface = "192.168.1.2".into();
        assert_eq!(again, f);
    }
}
