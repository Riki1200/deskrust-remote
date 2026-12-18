//! The server's screen layout: a grid of computers (C++
//! `ServerConfigDialog` and `ComputerSettingsDialog`).

use crate::i18n::tr;
use deskrust_config::layout::options_section;
use deskrust_config::server_config::is_valid_screen_name;
use deskrust_config::settings::ComputerSettings;
use deskrust_config::{Layout, ServerConfig, Settings, SettingsEditor};
use deskrust_protocol::keys::modifier_id;
use deskrust_protocol::options::corner;
use eframe::egui;
use std::collections::BTreeMap;

/// Largest cell; cells shrink to fit the window.
const CELL: egui::Vec2 = egui::vec2(116.0, 64.0);
const GAP: f32 = 6.0;

/// What the editor saves.
#[derive(Debug, Clone)]
pub(crate) struct LayoutChanges {
    pub(crate) layout: Layout,
    pub(crate) computers: Vec<ComputerSettings>,
    /// `[computer_<name>]` groups to delete (removed or renamed computers).
    pub(crate) removed: Vec<String>,
    pub(crate) options: String,
    pub(crate) external: bool,
    pub(crate) external_file: String,
}

impl LayoutChanges {
    /// Apply to the settings file.
    pub(crate) fn save(&self, editor: &mut SettingsEditor) {
        self.layout.save(editor);
        for name in &self.removed {
            editor.remove_group(&format!("computer_{name}"));
        }
        for c in &self.computers {
            c.save(editor);
        }
        editor.set("server/externalConfig", self.external);
        if self.external {
            editor.set("server/externalConfigFile", self.external_file.as_str());
        }
    }

    /// The server configuration file text.
    pub(crate) fn server_config_text(&self) -> String {
        self.layout.server_config_text(&self.options)
    }
}

pub(crate) enum Outcome {
    Open,
    Cancel,
    Save(Box<LayoutChanges>),
}

#[derive(Debug)]
pub(crate) struct LayoutEditor {
    layout: Layout,
    computers: BTreeMap<String, ComputerSettings>,
    removed: Vec<String>,
    server_name: String,
    selected: Option<(usize, usize)>,
    options: String,
    external: bool,
    external_file: String,
    new_name: String,
    /// The name being typed for the selected computer.
    rename: String,
    aliases: String,
    error: Option<String>,
    columns: usize,
    rows: usize,
    base_settings_text: String,
}

fn key(name: &str) -> String {
    name.to_lowercase()
}

impl LayoutEditor {
    /// Open on the stored layout. `settings_text` is the settings file as
    /// it is now, used to check the result before saving.
    pub(crate) fn new(settings: &Settings, settings_text: String, server_name: &str) -> Self {
        let layout = Layout::load(settings, server_name);
        let mut computers: BTreeMap<String, ComputerSettings> = settings
            .computers()
            .into_iter()
            .map(|c| (key(&c.name), c))
            .collect();
        for name in layout.names() {
            computers
                .entry(key(name))
                .or_insert_with(|| ComputerSettings::new(name));
        }
        let server = settings.server();
        let options = settings
            .server_config_file()
            .filter(|_| !server.external_config)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| options_section(&t))
            .unwrap_or_default();
        let selected = layout.position(server_name);
        let mut me = Self {
            columns: layout.columns(),
            rows: layout.rows(),
            layout,
            computers,
            removed: Vec::new(),
            server_name: server_name.to_owned(),
            selected,
            options,
            external: server.external_config,
            external_file: server
                .external_config_file
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            new_name: String::new(),
            rename: String::new(),
            aliases: String::new(),
            error: None,
            base_settings_text: settings_text,
        };
        me.load_selected();
        me
    }

    fn selected_name(&self) -> Option<String> {
        let (c, r) = self.selected?;
        let n = self.layout.get(c, r);
        (!n.is_empty()).then(|| n.to_owned())
    }

    fn load_selected(&mut self) {
        let name = self.selected_name();
        self.rename = name.clone().unwrap_or_default();
        self.aliases = name
            .and_then(|n| self.computers.get(&key(&n)))
            .map(|c| c.aliases.join(", "))
            .unwrap_or_default();
    }

    fn select(&mut self, cell: (usize, usize)) {
        self.commit_selected();
        self.selected = Some(cell);
        self.load_selected();
    }

    /// Apply the typed name and aliases of the selected computer.
    fn commit_selected(&mut self) {
        let Some(old) = self.selected_name() else {
            return;
        };
        let aliases: Vec<String> = self
            .aliases
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_owned)
            .collect();
        if let Some(c) = self.computers.get_mut(&key(&old)) {
            c.aliases = aliases;
        }
        let new = self.rename.trim().to_owned();
        if new == old || old.eq_ignore_ascii_case(&self.server_name) {
            return;
        }
        if !is_valid_screen_name(&new) {
            self.error = Some(format!("{}: {new}", tr("The computer name is not valid")));
            self.rename = old;
            return;
        }
        if self.layout.position(&new).is_some() && !new.eq_ignore_ascii_case(&old) {
            self.error = Some(tr("That name is already in use").to_owned());
            self.rename = old;
            return;
        }
        if let Some((c, r)) = self.selected {
            self.layout.set(c, r, &new);
        }
        if let Some(mut settings) = self.computers.remove(&key(&old)) {
            settings.name = new.clone();
            self.computers.insert(key(&new), settings);
        }
        self.removed.push(old);
        self.removed.retain(|n| !n.eq_ignore_ascii_case(&new));
        self.error = None;
    }

    fn add_computer(&mut self) {
        let name = self.new_name.trim().to_owned();
        if !is_valid_screen_name(&name) {
            self.error = Some(format!("{}: {name}", tr("The computer name is not valid")));
            return;
        }
        if self.layout.position(&name).is_some() {
            self.error = Some(tr("That name is already in use").to_owned());
            return;
        }
        let placed = match self.selected {
            Some((c, r)) if self.layout.get(c, r).is_empty() => {
                self.layout.set(c, r, &name);
                true
            }
            _ => self.layout.add(&name),
        };
        if !placed {
            self.error = Some(tr("The screen layout is full").to_owned());
            return;
        }
        self.computers
            .entry(key(&name))
            .or_insert_with(|| ComputerSettings::new(&name));
        self.removed.retain(|n| !n.eq_ignore_ascii_case(&name));
        self.selected = self.layout.position(&name);
        self.load_selected();
        self.new_name.clear();
        self.error = None;
    }

    fn remove_selected(&mut self) {
        let Some(name) = self.selected_name() else {
            return;
        };
        if name.eq_ignore_ascii_case(&self.server_name) {
            return;
        }
        if let Some((c, r)) = self.selected {
            self.layout.set(c, r, "");
        }
        self.computers.remove(&key(&name));
        self.removed.push(name);
        self.load_selected();
    }

    fn changes(&mut self) -> Result<LayoutChanges, String> {
        self.commit_selected();
        if let Some(e) = self.error.clone() {
            return Err(e);
        }
        let computers: Vec<ComputerSettings> = self
            .layout
            .names()
            .filter_map(|n| self.computers.get(&key(n)).cloned())
            .collect();
        let changes = LayoutChanges {
            layout: self.layout.clone(),
            computers,
            removed: self.removed.clone(),
            options: self.options.clone(),
            external: self.external,
            external_file: self.external_file.trim().to_owned(),
        };
        if !self.external {
            // Check the result the way the core will read it.
            let mut ed = SettingsEditor::parse(&self.base_settings_text);
            changes.save(&mut ed);
            let settings = Settings::parse(&ed.to_text());
            if let Err(e) = ServerConfig::parse(&changes.server_config_text(), &settings) {
                return Err(format!(
                    "{} ({} {}): {}",
                    tr("Error in the configuration"),
                    tr("line"),
                    e.line,
                    e.message
                ));
            }
        }
        Ok(changes)
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui) -> Outcome {
        let mut outcome = Outcome::Open;
        ui.heading(tr("Screens"));
        ui.label(tr(
            "Drag a computer to move it. Computers next to each other are linked: the cursor goes from one to the other across that edge.",
        ));
        ui.add_space(6.0);

        ui.add_enabled_ui(!self.external, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Columns"));
                ui.add(egui::DragValue::new(&mut self.columns).range(1..=10));
                ui.label(tr("Rows"));
                ui.add(egui::DragValue::new(&mut self.rows).range(1..=10));
            });
            if (self.columns, self.rows) != (self.layout.columns(), self.layout.rows()) {
                self.commit_selected();
                let name = self.selected_name();
                self.layout.resize(self.columns, self.rows);
                self.selected = name.and_then(|n| self.layout.position(&n));
                self.load_selected();
            }
            ui.add_space(4.0);
            self.grid(ui);
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(tr("New computer"));
                let r = ui.text_edit_singleline(&mut self.new_name);
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button(tr("Add")).clicked() || enter {
                    self.add_computer();
                }
            });
        });

        ui.add_space(6.0);
        if !self.external {
            self.computer_panel(ui);
        }

        ui.add_space(6.0);
        ui.checkbox(&mut self.external, tr("Use an external configuration file"));
        if self.external {
            ui.label(tr(
                "Choose the screens in the file below; the grid is not used.",
            ));
            ui.text_edit_singleline(&mut self.external_file);
        } else {
            egui::CollapsingHeader::new(tr("Hotkeys and options")).show(ui, |ui| {
                ui.label(tr(
                    "Lines for the server's options section, e.g. keystroke(Control+Alt+Left) = switchInDirection(left)",
                ));
                ui.add(
                    egui::TextEdit::multiline(&mut self.options)
                        .code_editor()
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );
            });
        }

        if let Some(e) = &self.error {
            ui.colored_label(ui.visuals().error_fg_color, e);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button(tr("Save")).clicked() {
                match self.changes() {
                    Ok(c) => outcome = Outcome::Save(Box::new(c)),
                    Err(e) => self.error = Some(e),
                }
            }
            if ui.button(tr("Cancel")).clicked() {
                outcome = Outcome::Cancel;
            }
        });
        outcome
    }

    fn grid(&mut self, ui: &mut egui::Ui) {
        let mut clicked = None;
        let mut dropped = None;
        let cols = self.layout.columns().max(1) as f32;
        let width = ((ui.available_width() - GAP * (cols - 1.0)) / cols).clamp(48.0, CELL.x);
        let cell = egui::vec2(width, CELL.y * (width / CELL.x).max(0.75));
        egui::Grid::new("layout-grid")
            .spacing(egui::vec2(GAP, GAP))
            .show(ui, |ui| {
                for r in 0..self.layout.rows() {
                    for c in 0..self.layout.columns() {
                        let name = self.layout.get(c, r).to_owned();
                        let (rect, resp) =
                            ui.allocate_exact_size(cell, egui::Sense::click_and_drag());
                        let selected = self.selected == Some((c, r));
                        let is_server =
                            !name.is_empty() && name.eq_ignore_ascii_case(&self.server_name);
                        let visuals = ui.visuals();
                        let fill = if name.is_empty() {
                            visuals.extreme_bg_color
                        } else if is_server {
                            visuals.selection.bg_fill.gamma_multiply(0.6)
                        } else {
                            visuals.widgets.inactive.bg_fill
                        };
                        let stroke = if selected {
                            egui::Stroke::new(2.0_f32, visuals.selection.stroke.color)
                        } else if resp.hovered() {
                            visuals.widgets.hovered.bg_stroke
                        } else {
                            visuals.widgets.noninteractive.bg_stroke
                        };
                        ui.painter()
                            .rect(rect, 6.0, fill, stroke, egui::StrokeKind::Inside);
                        if !name.is_empty() {
                            let label = if is_server {
                                format!("{name}\n({})", tr("this computer"))
                            } else {
                                name.clone()
                            };
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                label,
                                egui::FontId::proportional((14.0 * width / CELL.x).max(10.0)),
                                visuals.text_color(),
                            );
                            if resp.drag_started() {
                                resp.dnd_set_drag_payload((c, r));
                            }
                        }
                        if let Some(from) = resp.dnd_release_payload::<(usize, usize)>() {
                            dropped = Some((*from, (c, r)));
                        }
                        if resp.clicked() {
                            clicked = Some((c, r));
                        }
                        resp.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &name)
                        });
                    }
                    ui.end_row();
                }
            });
        if let Some((from, to)) = dropped {
            self.commit_selected();
            self.layout.swap(from, to);
            self.selected = Some(to);
            self.load_selected();
        } else if let Some(cell) = clicked {
            self.select(cell);
        }
    }

    fn computer_panel(&mut self, ui: &mut egui::Ui) {
        let Some(name) = self.selected_name() else {
            return;
        };
        let is_server = name.eq_ignore_ascii_case(&self.server_name);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr("Name"));
                let r = ui.add_enabled(!is_server, egui::TextEdit::singleline(&mut self.rename));
                if r.lost_focus() {
                    self.commit_selected();
                }
                if !is_server && ui.button(tr("Remove")).clicked() {
                    self.remove_selected();
                }
            });
            ui.horizontal(|ui| {
                ui.label(tr("Aliases (comma separated)"));
                if ui.text_edit_singleline(&mut self.aliases).lost_focus() {
                    self.commit_selected();
                }
            });
            let Some(c) = self.computers.get_mut(&key(&name)) else {
                return;
            };
            egui::CollapsingHeader::new(tr("Modifier keys"))
                .id_salt("modifiers")
                .show(ui, |ui| {
                    egui::Grid::new("modifier-grid").show(ui, |ui| {
                        for (label, value) in [
                            ("Shift", &mut c.modifier_shift),
                            ("Ctrl", &mut c.modifier_ctrl),
                            ("Alt", &mut c.modifier_alt),
                            ("AltGr", &mut c.modifier_alt_gr),
                            ("Meta", &mut c.modifier_meta),
                            ("Super", &mut c.modifier_super),
                        ] {
                            ui.label(label);
                            modifier_combo(ui, label, value);
                            ui.end_row();
                        }
                    });
                });
            egui::CollapsingHeader::new(tr("Switch only from corners"))
                .id_salt("corners")
                .show(ui, |ui| {
                    for (label, bit) in [
                        ("Top left", corner::TOP_LEFT),
                        ("Top right", corner::TOP_RIGHT),
                        ("Bottom left", corner::BOTTOM_LEFT),
                        ("Bottom right", corner::BOTTOM_RIGHT),
                    ] {
                        let mut on = c.switch_corners & bit != 0;
                        if ui.checkbox(&mut on, tr(label)).changed() {
                            c.switch_corners ^= bit;
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label(tr("Corner size"));
                        ui.add(egui::DragValue::new(&mut c.switch_corner_size).range(0..=1000));
                    });
                });
            egui::CollapsingHeader::new(tr("Fixes"))
                .id_salt("fixes")
                .show(ui, |ui| {
                    ui.checkbox(&mut c.half_duplex_caps_lock, tr("Caps Lock: half duplex"));
                    ui.checkbox(&mut c.half_duplex_num_lock, tr("Num Lock: half duplex"));
                    ui.checkbox(
                        &mut c.half_duplex_scroll_lock,
                        tr("Scroll Lock: half duplex"),
                    );
                    ui.checkbox(
                        &mut c.xtest_xinerama_unaware,
                        tr("XTest is Xinerama unaware"),
                    );
                    ui.checkbox(&mut c.weak_x11_focus, tr("Weak X11 focus"));
                });
        });
    }
}

fn modifier_combo(ui: &mut egui::Ui, id: &str, value: &mut i32) {
    let names = [
        (modifier_id::SHIFT, "Shift"),
        (modifier_id::CONTROL, "Ctrl"),
        (modifier_id::ALT, "Alt"),
        (modifier_id::ALT_GR, "AltGr"),
        (modifier_id::META, "Meta"),
        (modifier_id::SUPER, "Super"),
        (modifier_id::NONE, "—"),
    ];
    let current = names
        .iter()
        .find(|(v, _)| v == value)
        .map_or("?", |(_, n)| n);
    egui::ComboBox::from_id_salt(("modifier", id))
        .selected_text(current)
        .show_ui(ui, |ui| {
            for (v, n) in names {
                ui.selectable_value(value, v, n);
            }
        });
}
