//! The Bluetooth part of the home page: the fallback when the network does
//! not reach the other computer. The network always comes first; this only
//! says what to do when it fails.

use crate::i18n::tr;
use crate::theme;
use deskrust_bluetooth::Device;
use deskrust_config::Settings;
use eframe::egui;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

/// How often the page looks at Bluetooth again while it shows it, so it
/// follows Bluetooth being turned on or off and computers being paired.
const REFRESH_EVERY: Duration = Duration::from_secs(3);

/// What the home page edits, saved with the rest of the page.
#[derive(Debug)]
pub(crate) struct BluetoothForm {
    pub(crate) enabled: bool,
    /// Client: the server's address.
    pub(crate) server: String,
    pub(crate) server_name: String,
    devices: Option<Result<Vec<Device>, String>>,
    loading: Option<Receiver<Result<Vec<Device>, String>>>,
    checked_at: Option<Instant>,
}

impl BluetoothForm {
    pub(crate) fn from_settings(settings: &Settings) -> Self {
        let bt = settings.bluetooth();
        Self {
            enabled: bt.enabled,
            server: bt.server,
            server_name: bt.server_name,
            devices: None,
            loading: None,
            checked_at: None,
        }
    }

    pub(crate) fn save(&self, ed: &mut deskrust_config::SettingsEditor) {
        ed.set("bluetooth/enabled", self.enabled);
        ed.set("bluetooth/server", self.server.trim());
        ed.set("bluetooth/serverName", self.server_name.trim());
    }

    /// Look the paired computers up again, off the UI thread.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.checked_at = Some(Instant::now());
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let started = std::thread::Builder::new()
            .name("bluetooth-devices".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|rt| {
                        rt.block_on(deskrust_bluetooth::paired_devices())
                            .map_err(|e| e.to_string())
                    });
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        match started {
            Ok(_) => self.loading = Some(rx),
            Err(e) => self.devices = Some(Err(e.to_string())),
        }
    }

    /// Picks up a finished lookup and starts the next one when it is due,
    /// so the page follows Bluetooth as it changes.
    fn follow(&mut self, ctx: &egui::Context) {
        self.poll();
        let due = self.checked_at.is_none_or(|t| t.elapsed() >= REFRESH_EVERY);
        if due && self.loading.is_none() {
            self.refresh(ctx);
        }
        ctx.request_repaint_after(REFRESH_EVERY);
    }

    /// One line on how Bluetooth is now, under the switch.
    fn state_line(&self, ui: &mut egui::Ui) {
        let p = theme::pal(ui);
        let (text, color) = match &self.devices {
            None => (tr("Looking for paired computers…").to_owned(), p.dim),
            Some(Err(e)) => (e.clone(), p.warning),
            Some(Ok(d)) if d.is_empty() => (
                tr("No paired computers. Pair them first in the system's Bluetooth settings.")
                    .to_owned(),
                p.warning,
            ),
            Some(Ok(d)) => (
                format!("{} · {}", tr("Bluetooth is on"), paired_count(d.len())),
                p.dim,
            ),
        };
        ui.label(egui::RichText::new(text).small().color(color));
    }

    fn poll(&mut self) {
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(result) => {
                    self.devices = Some(result);
                    self.loading = None;
                }
                Err(TryRecvError::Disconnected) => self.loading = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    /// Server: one switch.
    pub(crate) fn server_ui(&mut self, ui: &mut egui::Ui, running: bool) {
        if !deskrust_bluetooth::supported() {
            return;
        }
        ui.add_space(6.0);
        ui.add_enabled(
            !running,
            egui::Checkbox::new(
                &mut self.enabled,
                tr("Also accept computers over Bluetooth"),
            ),
        )
        .on_hover_text(tr(
            "For when the network does not reach them. Pair the computers first in the system's Bluetooth settings.",
        ));
        if self.enabled {
            self.follow(ui.ctx());
            self.state_line(ui);
        }
    }

    /// Client: the switch and, when on, which paired computer is the server.
    pub(crate) fn client_ui(&mut self, ui: &mut egui::Ui, running: bool) {
        if !deskrust_bluetooth::supported() {
            return;
        }
        ui.add_space(6.0);
        ui.add_enabled(
            !running,
            egui::Checkbox::new(
                &mut self.enabled,
                tr("If the network fails, connect over Bluetooth"),
            ),
        )
        .on_hover_text(tr(
            "The network is always tried first. Pair the computers first in the system's Bluetooth settings.",
        ));
        if !self.enabled {
            return;
        }
        self.follow(ui.ctx());
        theme::field_row(ui, tr("Bluetooth server"), |ui| {
            ui.horizontal(|ui| {
                let shown = if self.server.is_empty() {
                    tr("Choose a paired computer").to_owned()
                } else if self.server_name.is_empty() {
                    self.server.clone()
                } else {
                    format!("{}  ({})", self.server_name, self.server)
                };
                let devices = match &self.devices {
                    Some(Ok(d)) => d.clone(),
                    _ => Vec::new(),
                };
                ui.add_enabled_ui(!running, |ui| {
                    egui::ComboBox::from_id_salt("bluetooth-server")
                        .selected_text(shown)
                        .width(ui.available_width() - 40.0)
                        .show_ui(ui, |ui| {
                            for d in &devices {
                                let label = format!("{}  ({})", d.name, d.address);
                                if ui
                                    .selectable_label(self.server == d.address, label)
                                    .clicked()
                                {
                                    self.server.clone_from(&d.address);
                                    self.server_name.clone_from(&d.name);
                                }
                            }
                        });
                });
                if theme::icon_button(ui, "↻", tr("Look for paired computers again")).clicked()
                    && self.loading.is_none()
                {
                    self.refresh(ui.ctx());
                }
            });
        });
        let unpaired = match &self.devices {
            Some(Ok(d)) => !self.server.is_empty() && !d.iter().any(|d| d.address == self.server),
            _ => false,
        };
        if unpaired {
            let p = theme::pal(ui);
            ui.label(
                egui::RichText::new(tr(
                    "The chosen computer is no longer paired with this one. Pair it again or choose another.",
                ))
                .small()
                .color(p.warning),
            );
        } else {
            self.state_line(ui);
        }
    }
}

/// "1 paired computer", "3 paired computers".
fn paired_count(n: usize) -> String {
    if n == 1 {
        tr("1 paired computer").to_owned()
    } else {
        format!("{n} {}", tr("paired computers"))
    }
}
