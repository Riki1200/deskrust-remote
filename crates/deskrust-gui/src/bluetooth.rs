//! The Bluetooth part of the home page: the fallback when the network does
//! not reach the other computer. The network always comes first; this only
//! says what to do when it fails.

use crate::i18n::tr;
use crate::theme;
use deskrust_bluetooth::Device;
use deskrust_config::Settings;
use eframe::egui;
use std::sync::mpsc::{Receiver, TryRecvError};

/// What the home page edits, saved with the rest of the page.
#[derive(Debug)]
pub(crate) struct BluetoothForm {
    pub(crate) enabled: bool,
    /// Client: the server's address.
    pub(crate) server: String,
    pub(crate) server_name: String,
    devices: Option<Result<Vec<Device>, String>>,
    loading: Option<Receiver<Result<Vec<Device>, String>>>,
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
        }
    }

    pub(crate) fn save(&self, ed: &mut deskrust_config::SettingsEditor) {
        ed.set("bluetooth/enabled", self.enabled);
        ed.set("bluetooth/server", self.server.trim());
        ed.set("bluetooth/serverName", self.server_name.trim());
    }

    /// Look the paired computers up again, off the UI thread.
    fn refresh(&mut self, ctx: &egui::Context) {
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
    }

    /// Client: the switch and, when on, which paired computer is the server.
    pub(crate) fn client_ui(&mut self, ui: &mut egui::Ui, running: bool) {
        if !deskrust_bluetooth::supported() {
            return;
        }
        self.poll();
        ui.add_space(6.0);
        let was = self.enabled;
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
        if (!was || self.devices.is_none()) && self.loading.is_none() {
            self.refresh(ui.ctx());
        }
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
        let p = theme::pal(ui);
        let note = match &self.devices {
            _ if self.loading.is_some() => Some(tr("Looking for paired computers…").to_owned()),
            Some(Err(e)) => Some(e.clone()),
            Some(Ok(d)) if d.is_empty() => Some(
                tr("No paired computers. Pair them first in the system's Bluetooth settings.")
                    .to_owned(),
            ),
            _ => None,
        };
        if let Some(note) = note {
            ui.label(egui::RichText::new(note).small().color(p.dim));
        }
    }
}
