//! The settings page (C++ `SettingsDialog`, `ClientConfigDialog` and the
//! server options of `ServerConfigDialog`).

use crate::i18n::{self, tr};
use crate::qr;
use crate::theme;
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
    own_layout: bool,
    mac_modifiers: String,

    allow_remote: bool,
    remote_port: u16,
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
            start_core_with_gui: flag(crate::app::AUTOSTART_KEY, false),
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
            own_layout: client.own_keyboard_layout,
            mac_modifiers: client.mac_modifiers.clone(),
            allow_remote: settings.remote().allow_control,
            remote_port: settings.remote().port,
        }
    }

    pub(crate) fn save(&self, ed: &mut SettingsEditor) {
        ed.set("core/language", self.language.as_str());
        ed.set(crate::app::AUTOSTART_KEY, self.start_core_with_gui);
        // Deskflow's key (on by default) is not used: drop it.
        ed.remove("gui/startCoreWithGui");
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
        ed.set("client/ownKeyboardLayout", self.own_layout);
        ed.set("client/macModifiers", self.mac_modifiers.as_str());
        ed.set("remote/allowControl", self.allow_remote);
        ed.set("remote/port", self.remote_port);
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
        let p = theme::pal(ui);
        let f = &mut self.form;
        ui.label(
            egui::RichText::new(tr("Changes are applied by restarting the core.")).color(p.dim),
        );
        ui.add_space(4.0);

        theme::card(ui, |ui| {
            theme::card_title(ui, tr("General"), None);
            theme::field_row(ui, tr("Language"), |ui| {
                let current = i18n::language_index(&f.language).unwrap_or(0);
                egui::ComboBox::from_id_salt("language")
                    .selected_text(i18n::LANGUAGES[current].1)
                    .show_ui(ui, |ui| {
                        for (code, name, _) in i18n::LANGUAGES {
                            ui.selectable_value(&mut f.language, (*code).to_owned(), *name);
                        }
                    });
                ui.label(
                    egui::RichText::new(tr("Takes effect the next time the app starts"))
                        .size(12.5)
                        .color(p.dim),
                );
            });
            ui.checkbox(
                &mut f.start_core_with_gui,
                tr("Start the core when the app opens"),
            );
            ui.checkbox(
                &mut f.close_to_tray,
                tr("Keep running in the tray when the window is closed"),
            );
            theme::field_row(ui, tr("Log level"), |ui| {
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
                ui.add(egui::TextEdit::singleline(&mut f.log_file).desired_width(f32::INFINITY));
            }
        });

        ui.add_space(8.0);
        theme::card(ui, |ui| {
            theme::card_title(ui, tr("Network and security"), None);
            theme::field_row(ui, tr("Port"), |ui| {
                ui.add(egui::DragValue::new(&mut f.port).range(1..=65535));
            });
            theme::field_row(ui, tr("Interface (empty: all)"), |ui| {
                ui.add(egui::TextEdit::singleline(&mut f.interface).desired_width(220.0));
            });
            theme::field_row(ui, tr("Protocol"), |ui| {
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
            });
            ui.checkbox(&mut f.tls, tr("Encrypt connections (TLS)"));
            ui.add_enabled(
                f.tls,
                egui::Checkbox::new(&mut f.check_peers, tr("Ask before trusting a new computer")),
            );
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if self.confirm_regenerate {
                    ui.label(
                        egui::RichText::new(tr(
                            "Every computer that trusts this one will ask again.",
                        ))
                        .color(p.warning),
                    );
                    if theme::danger_button(ui, tr("Create a new certificate")).clicked() {
                        outcome = Outcome::Regenerate;
                        self.confirm_regenerate = false;
                    }
                    if theme::secondary_button(ui, tr("Cancel")).clicked() {
                        self.confirm_regenerate = false;
                    }
                } else if theme::secondary_button(
                    ui,
                    &format!("🔑  {}", tr("Create a new certificate")),
                )
                .clicked()
                {
                    self.confirm_regenerate = true;
                }
            });
        });

        ui.add_space(8.0);
        theme::card(ui, |ui| remote_card(ui, f));

        ui.add_space(8.0);
        let two_cards = |cols: &mut [egui::Ui], f: &mut Form| {
            theme::card(&mut cols[0], |ui| {
                theme::card_title(ui, tr("Server"), None);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.heartbeat_on, tr("Heartbeat (ms)"));
                    ui.add_enabled(
                        f.heartbeat_on,
                        egui::DragValue::new(&mut f.heartbeat).range(500..=60000),
                    );
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.switch_delay_on, tr("Switch delay (ms)"));
                    ui.add_enabled(
                        f.switch_delay_on,
                        egui::DragValue::new(&mut f.switch_delay).range(10..=10000),
                    );
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.double_tap_on, tr("Switch on double tap (ms)"));
                    ui.add_enabled(
                        f.double_tap_on,
                        egui::DragValue::new(&mut f.double_tap).range(10..=10000),
                    );
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut f.clipboard, tr("Share the clipboard"));
                    ui.add_enabled(
                        f.clipboard,
                        egui::DragValue::new(&mut f.clipboard_mb)
                            .range(1..=1000)
                            .suffix(" MB"),
                    );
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
            let second = cols.len() - 1;
            if second == 0 {
                cols[0].add_space(8.0);
            }
            theme::card(&mut cols[second], |ui| {
                theme::card_title(ui, tr("Client"), None);
                ui.checkbox(&mut f.invert_y, tr("Invert vertical scrolling"));
                ui.checkbox(&mut f.invert_x, tr("Invert horizontal scrolling"));
                ui.label(egui::RichText::new(tr("Vertical scroll speed")).color(p.dim));
                ui.add(egui::Slider::new(&mut f.y_scale, 0.1..=10.0).logarithmic(true));
                ui.label(egui::RichText::new(tr("Horizontal scroll speed")).color(p.dim));
                ui.add(egui::Slider::new(&mut f.x_scale, 0.1..=10.0).logarithmic(true));
                ui.checkbox(
                    &mut f.dynamic_retry,
                    tr("Slow down reconnection attempts after 5 minutes"),
                );
                keyboard_section(ui, f);
            });
        };
        if theme::is_narrow(ui) {
            two_cards(std::slice::from_mut(ui), f);
        } else {
            ui.columns(2, |cols| two_cards(cols, f));
        }

        ui.add_space(8.0);
        theme::card(ui, |ui| {
            theme::card_title(
                ui,
                tr("Trusted computers"),
                Some(tr("Certificates this computer accepts without asking")),
            );
            for (title, side) in [
                (tr("Trusted servers"), Side::Servers),
                (tr("Trusted clients"), Side::Clients),
            ] {
                theme::overline(ui, title);
                let list = match side {
                    Side::Servers => &mut self.trusted_servers,
                    Side::Clients => &mut self.trusted_clients,
                };
                if list.is_empty() {
                    ui.label(egui::RichText::new(tr("none")).color(p.dim));
                }
                let mut forget = None;
                for fp in list.iter() {
                    let (_, clicked) = theme::sides(
                        ui,
                        |ui| {
                            ui.label(egui::RichText::new("🔒").color(p.success));
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(qr::short_code(fp))
                                        .monospace()
                                        .size(12.5),
                                )
                                .truncate(),
                            );
                        },
                        |ui| ui.small_button(tr("Forget")).clicked(),
                    );
                    if clicked {
                        forget = Some(fp.clone());
                    }
                }
                if let Some(fp) = forget {
                    match trust::forget(settings, side, &fp) {
                        Ok(()) => list.retain(|f| f != &fp),
                        Err(e) => self.message = Some(e.to_string()),
                    }
                }
                ui.add_space(4.0);
            }
        });

        if let Some(m) = self.message.clone() {
            ui.add_space(8.0);
            if theme::banner(ui, theme::Tone::Error, &m, tr("Dismiss")) {
                self.message = None;
            }
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if theme::primary_button(ui, tr("Save"), true).clicked() {
                outcome = Outcome::Save(Box::new(self.form.clone()));
            }
            if theme::secondary_button(ui, tr("Cancel")).clicked() {
                outcome = Outcome::Cancel;
            }
        });
        outcome
    }
}

/// This Mac's own keyboard choices, set here and not on the server.
/// How this computer types the server's keys: set here, on each computer.
fn remote_card(ui: &mut egui::Ui, f: &mut Form) {
    theme::card_title(ui, tr("Remote control"), None);
    ui.add_enabled(
        f.tls,
        egui::Checkbox::new(
            &mut f.allow_remote,
            tr("Let trusted computers see and control this one"),
        ),
    );
    hint(
        ui,
        if f.tls {
            tr(
                "Only computers this one already trusts can connect. While one is viewing, a notice with a Stop button shows here. Off unless you turn it on.",
            )
        } else {
            tr("Needs encrypted connections (TLS).")
        },
    );
    ui.add_enabled_ui(f.allow_remote && f.tls, |ui| {
        theme::field_row(ui, tr("Port"), |ui| {
            ui.add(egui::DragValue::new(&mut f.remote_port).range(1..=65535));
        });
    });
}

fn keyboard_section(ui: &mut egui::Ui, f: &mut Form) {
    let p = theme::pal(ui);
    ui.add_space(10.0);
    ui.label(
        egui::RichText::new(tr("KEYBOARD OF THIS COMPUTER"))
            .size(11.5)
            .color(p.dim),
    );
    ui.checkbox(
        &mut f.own_layout,
        tr("Type with this computer's keyboard layout"),
    );
    hint(
        ui,
        tr(
            "Each key types what it types on this computer, as if the keyboard were plugged in here. Needs DeskRust Remote on the server; with Deskflow, the server's characters are typed.",
        ),
    );
    ui.add_enabled_ui(!f.own_layout, |ui| {
        ui.checkbox(&mut f.language_sync, tr("Use the server's keyboard layout"));
    });
    // Only a Mac has Command.
    if !cfg!(target_os = "macos") {
        return;
    }
    ui.add_space(4.0);
    ui.label(tr("The server's Ctrl, Windows and Alt keys on this Mac"));
    let choices = [
        (
            "system",
            tr("As this Mac's settings say"),
            tr(
                "As in System Settings → Keyboard → Keyboard Shortcuts → Modifier Keys. Unchanged there: Ctrl is Control, Windows is ⌘ Command, Alt is ⌥ Option, as with any PC keyboard on a Mac. Control+arrows switch desktops.",
            ),
        ),
        (
            "position",
            tr("By position, like a Mac keyboard"),
            tr(
                "Alt, next to the space bar, is ⌘ Command; Windows is ⌥ Option; Ctrl is Control. Alt+C copies, Alt+Space opens Spotlight.",
            ),
        ),
        (
            "ctrl-command",
            tr("Ctrl works as Command"),
            tr(
                "Ctrl+C, Ctrl+V and the other shortcuts work as ⌘C, ⌘V; the Windows key works as Control.",
            ),
        ),
    ];
    for (value, label, text) in choices {
        if ui
            .radio(
                f.mac_modifiers == value
                    || (value == "system" && !choices.iter().any(|c| c.0 == f.mac_modifiers)),
                label,
            )
            .clicked()
        {
            value.clone_into(&mut f.mac_modifiers);
        }
        hint(ui, text);
    }
}

fn hint(ui: &mut egui::Ui, text: &str) {
    let p = theme::pal(ui);
    ui.indent(text, |ui| {
        ui.label(egui::RichText::new(text).size(12.0).color(p.dim));
    });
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
