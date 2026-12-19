//! The server's screen layout: a grid of computers (C++
//! `ServerConfigDialog` and `ComputerSettingsDialog`).

use crate::i18n::tr;
use crate::theme;
use deskrust_config::layout::options_section;
use deskrust_config::server_config::is_valid_screen_name;
use deskrust_config::settings::ComputerSettings;
use deskrust_config::{Layout, ServerConfig, Settings, SettingsEditor};
use deskrust_protocol::keys::modifier_id;
use deskrust_protocol::options::corner;
use eframe::egui;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CellState {
    Empty,
    Server,
    Online,
    Offline,
}

/// A rectangle filled with a vertical gradient.
fn gradient(painter: &egui::Painter, rect: egui::Rect, top: egui::Color32, bottom: egui::Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

/// The outline of an empty place: a dashed rectangle.
fn dashed_rect(painter: &egui::Painter, rect: egui::Rect, color: egui::Color32) {
    let stroke = egui::Stroke::new(1.2_f32, color);
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    for w in corners.windows(2) {
        painter.extend(egui::Shape::dashed_line(&[w[0], w[1]], stroke, 6.0, 5.0));
    }
}

/// `name` cut to `max` characters with an ellipsis.
fn elide(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        name.to_owned()
    } else {
        let mut s: String = name.chars().take(max.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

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

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, connected: &[String]) -> Outcome {
        let mut outcome = Outcome::Open;
        let p = theme::pal(ui);

        theme::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    theme::card_title(
                        ui,
                        tr("Layout"),
                        Some(tr(
                            "Drag a computer to move it. Computers next to each other are linked: the cursor goes from one to the other across that edge.",
                        )),
                    );
                });
            });
            ui.add_enabled_ui(!self.external, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(tr("Columns")).color(p.dim));
                    ui.add(egui::DragValue::new(&mut self.columns).range(1..=10));
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(tr("Rows")).color(p.dim));
                    ui.add(egui::DragValue::new(&mut self.rows).range(1..=10));
                });
                if (self.columns, self.rows) != (self.layout.columns(), self.layout.rows()) {
                    self.commit_selected();
                    let name = self.selected_name();
                    self.layout.resize(self.columns, self.rows);
                    self.selected = name.and_then(|n| self.layout.position(&n));
                    self.load_selected();
                }
                ui.add_space(6.0);
                self.grid(ui, connected);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.new_name)
                            .hint_text(tr("New computer"))
                            .desired_width(240.0),
                    );
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if theme::secondary_button(ui, &format!("+  {}", tr("Add"))).clicked() || enter
                    {
                        self.add_computer();
                    }
                });
            });
        });

        if !self.external {
            ui.add_space(8.0);
            self.computer_panel(ui);
        }

        ui.add_space(8.0);
        theme::card(ui, |ui| {
            theme::card_title(ui, tr("Hotkeys and options"), None);
            ui.checkbox(&mut self.external, tr("Use an external configuration file"));
            if self.external {
                ui.label(
                    egui::RichText::new(tr(
                        "Choose the screens in the file below; the grid is not used.",
                    ))
                    .color(p.dim),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.external_file)
                        .desired_width(f32::INFINITY),
                );
            } else {
                ui.label(
                    egui::RichText::new(tr(
                        "Lines for the server's options section, e.g. keystroke(Control+Alt+Left) = switchInDirection(left)",
                    ))
                    .color(p.dim),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut self.options)
                        .code_editor()
                        .desired_rows(4)
                        .desired_width(f32::INFINITY),
                );
            }
        });

        if let Some(e) = self.error.clone() {
            ui.add_space(8.0);
            if theme::banner(ui, theme::Tone::Error, &e, tr("Dismiss")) {
                self.error = None;
            }
        }
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if theme::primary_button(ui, tr("Save"), true).clicked() {
                match self.changes() {
                    Ok(c) => outcome = Outcome::Save(Box::new(c)),
                    Err(e) => self.error = Some(e),
                }
            }
            if theme::secondary_button(ui, tr("Cancel")).clicked() {
                outcome = Outcome::Cancel;
            }
        });
        outcome
    }

    fn grid(&mut self, ui: &mut egui::Ui, connected: &[String]) {
        let p = theme::pal(ui);
        let dark = ui.visuals().dark_mode;
        let (cols, rows) = (self.layout.columns(), self.layout.rows());
        let gap = 22.0;
        let pad = 18.0;
        let avail = ui.available_width();
        let cell_w =
            ((avail - 2.0 * pad - gap * (cols as f32 - 1.0)) / cols as f32).clamp(58.0, 150.0);
        let cell_h = cell_w * 0.86;
        let scale = cell_w / 150.0;
        let grid_w = cols as f32 * cell_w + (cols as f32 - 1.0) * gap;
        let desk_h = 2.0 * pad + rows as f32 * cell_h + (rows as f32 - 1.0) * gap;
        let (desk, _) = ui.allocate_exact_size(egui::vec2(avail, desk_h), egui::Sense::hover());
        let painter = ui.painter_at(desk);

        // The desk: a soft surface with a dot pattern.
        painter.rect_filled(desk, egui::CornerRadius::same(18), p.field);
        let dot = p.border.gamma_multiply(if dark { 0.9 } else { 1.2 });
        let mut y = desk.top() + 12.0;
        while y < desk.bottom() - 6.0 {
            let mut x = desk.left() + 12.0;
            while x < desk.right() - 6.0 {
                painter.circle_filled(egui::pos2(x, y), 1.0, dot);
                x += 18.0;
            }
            y += 18.0;
        }

        let origin = egui::pos2(desk.left() + (avail - grid_w) / 2.0, desk.top() + pad);
        let cell_rect = |c: usize, r: usize| {
            egui::Rect::from_min_size(
                origin + egui::vec2(c as f32 * (cell_w + gap), r as f32 * (cell_h + gap)),
                egui::vec2(cell_w, cell_h),
            )
        };
        let screen_of = |rect: egui::Rect| {
            egui::Rect::from_min_max(
                rect.min + egui::vec2(6.0 * scale, 4.0),
                egui::pos2(rect.max.x - 6.0 * scale, rect.min.y + rect.height() * 0.56),
            )
        };
        let state = |name: &str| -> CellState {
            if name.is_empty() {
                CellState::Empty
            } else if name.eq_ignore_ascii_case(&self.server_name) {
                CellState::Server
            } else if connected.iter().any(|n| n.eq_ignore_ascii_case(name)) {
                CellState::Online
            } else {
                CellState::Offline
            }
        };

        // Links between neighbours, under the monitors.
        for r in 0..rows {
            for c in 0..cols {
                let a = self.layout.get(c, r);
                if a.is_empty() {
                    continue;
                }
                for (dc, dr) in [(1, 0), (0, 1)] {
                    let (nc, nr) = (c + dc, r + dr);
                    if nc >= cols || nr >= rows || self.layout.get(nc, nr).is_empty() {
                        continue;
                    }
                    let b = self.layout.get(nc, nr);
                    let live = [state(a), state(b)]
                        .iter()
                        .all(|s| matches!(s, CellState::Server | CellState::Online));
                    let color = if live {
                        p.accent
                    } else {
                        p.dim.gamma_multiply(0.6)
                    };
                    let (sa, sb) = (screen_of(cell_rect(c, r)), screen_of(cell_rect(nc, nr)));
                    let (from, to) = if dc == 1 {
                        (sa.right_center(), sb.left_center())
                    } else {
                        (
                            egui::pos2(sa.center().x, cell_rect(c, r).bottom() - 2.0),
                            sb.center_top(),
                        )
                    };
                    if live {
                        painter.line_segment(
                            [from, to],
                            egui::Stroke::new(7.0_f32, p.accent.gamma_multiply(0.18)),
                        );
                    }
                    painter.line_segment([from, to], egui::Stroke::new(2.5_f32, color));
                    painter.circle_filled(from, 3.5, color);
                    painter.circle_filled(to, 3.5, color);
                }
            }
        }

        let dragging = egui::DragAndDrop::has_payload_of_type::<(usize, usize)>(ui.ctx());
        let mut clicked = None;
        let mut dropped = None;
        for r in 0..rows {
            for c in 0..cols {
                let name = self.layout.get(c, r).to_owned();
                let rect = cell_rect(c, r);
                let resp = ui.interact(
                    rect,
                    ui.id().with(("screen-cell", c, r)),
                    egui::Sense::click_and_drag(),
                );
                let selected = self.selected == Some((c, r));
                let st = state(&name);
                if st == CellState::Empty {
                    let target = dragging && resp.contains_pointer();
                    let color = if target || resp.hovered() {
                        p.accent
                    } else {
                        p.border
                    };
                    if target {
                        painter.rect_filled(
                            rect.shrink(4.0),
                            egui::CornerRadius::same(12),
                            p.accent.gamma_multiply(0.12),
                        );
                    }
                    dashed_rect(&painter, rect.shrink(4.0), color);
                    if resp.hovered() && !dragging {
                        painter.text(
                            rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "+",
                            egui::FontId::proportional(22.0 * scale.max(0.7)),
                            p.accent,
                        );
                    }
                } else {
                    self.paint_monitor(
                        &painter,
                        rect,
                        &name,
                        st,
                        selected,
                        resp.hovered(),
                        scale,
                        &p,
                        dark,
                    );
                    if resp.drag_started() {
                        resp.dnd_set_drag_payload((c, r));
                    }
                    if resp.hovered() && !dragging {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                    }
                    if resp.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
                        if let Some(pos) = ui.ctx().pointer_interact_pos() {
                            let ghost = ui.ctx().layer_painter(egui::LayerId::new(
                                egui::Order::Tooltip,
                                egui::Id::new("screen-drag"),
                            ));
                            let g = egui::Rect::from_center_size(pos, egui::vec2(110.0, 36.0));
                            ghost.rect(
                                g,
                                egui::CornerRadius::same(10),
                                p.accent,
                                egui::Stroke::NONE,
                                egui::StrokeKind::Inside,
                            );
                            ghost.text(
                                g.center(),
                                egui::Align2::CENTER_CENTER,
                                &name,
                                egui::FontId::new(13.5, theme::strong_family()),
                                p.on_accent,
                            );
                        }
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
        }

        // Legend.
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for (color, label) in [
                (p.accent, tr("This computer")),
                (p.success, tr("Connected")),
                (p.dim, tr("Not connected")),
            ] {
                theme::dot(ui, color, 4.5);
                ui.label(egui::RichText::new(label).size(12.5).color(p.dim));
                ui.add_space(8.0);
            }
            ui.label(
                egui::RichText::new(format!(
                    "—  {}",
                    tr("Lines show where the cursor goes from one computer to the next")
                ))
                .size(12.5)
                .color(p.dim),
            );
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

    /// A computer drawn as a monitor: bezel, lit display, stand, name.
    #[allow(clippy::too_many_arguments)]
    fn paint_monitor(
        &self,
        painter: &egui::Painter,
        rect: egui::Rect,
        name: &str,
        st: CellState,
        selected: bool,
        hovered: bool,
        scale: f32,
        p: &theme::Palette,
        dark: bool,
    ) {
        let (top, bottom, label) = match st {
            CellState::Server => (p.accent_hover, p.accent, tr("this computer")),
            CellState::Online => (
                egui::Color32::from_rgb(45, 212, 191),
                egui::Color32::from_rgb(16, 150, 120),
                tr("Connected"),
            ),
            _ => (
                if dark {
                    egui::Color32::from_rgb(71, 85, 105)
                } else {
                    egui::Color32::from_rgb(148, 163, 184)
                },
                if dark {
                    egui::Color32::from_rgb(45, 55, 72)
                } else {
                    egui::Color32::from_rgb(100, 116, 139)
                },
                tr("Not connected"),
            ),
        };
        let lift = if hovered { -2.0 } else { 0.0 };
        let rect = rect.translate(egui::vec2(0.0, lift));
        if selected || hovered {
            let ring = if selected {
                p.accent
            } else {
                p.accent.gamma_multiply(0.5)
            };
            painter.rect_stroke(
                rect.expand(3.0),
                egui::CornerRadius::same(14),
                egui::Stroke::new(if selected { 2.0_f32 } else { 1.0 }, ring),
                egui::StrokeKind::Outside,
            );
            if selected {
                painter.rect_stroke(
                    rect.expand(6.0),
                    egui::CornerRadius::same(16),
                    egui::Stroke::new(4.0_f32, p.accent.gamma_multiply(0.15)),
                    egui::StrokeKind::Outside,
                );
            }
        }
        let screen = egui::Rect::from_min_max(
            rect.min + egui::vec2(6.0 * scale, 4.0),
            egui::pos2(rect.max.x - 6.0 * scale, rect.min.y + rect.height() * 0.56),
        );
        // shadow, bezel, display
        painter.rect_filled(
            screen.translate(egui::vec2(0.0, 4.0)),
            egui::CornerRadius::same(10),
            egui::Color32::from_black_alpha(if dark { 90 } else { 30 }),
        );
        let bezel = if dark {
            egui::Color32::from_rgb(30, 35, 46)
        } else {
            egui::Color32::from_rgb(226, 231, 240)
        };
        painter.rect(
            screen,
            egui::CornerRadius::same(10),
            bezel,
            egui::Stroke::new(1.0_f32, p.border),
            egui::StrokeKind::Inside,
        );
        let display = screen.shrink(5.0 * scale.max(0.6));
        gradient(painter, display, top, bottom);
        // a soft highlight across the top of the display
        gradient(
            painter,
            egui::Rect::from_min_max(display.min, egui::pos2(display.max.x, display.center().y)),
            egui::Color32::from_white_alpha(28),
            egui::Color32::from_white_alpha(0),
        );
        let initial: String = name
            .chars()
            .next()
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default();
        painter.text(
            display.center(),
            egui::Align2::CENTER_CENTER,
            initial,
            egui::FontId::new(28.0 * scale.max(0.6), theme::strong_family()),
            egui::Color32::WHITE,
        );
        // status light
        let light = display.right_top() + egui::vec2(-8.0, 8.0);
        let (lc, halo) = match st {
            CellState::Online => (egui::Color32::WHITE, p.success),
            CellState::Server => (egui::Color32::WHITE, egui::Color32::WHITE),
            _ => (
                egui::Color32::from_white_alpha(90),
                egui::Color32::from_white_alpha(90),
            ),
        };
        painter.circle_filled(light, 6.5, halo.gamma_multiply(0.45));
        painter.circle_filled(light, 3.0, lc);
        // stand
        let neck = egui::Rect::from_center_size(
            egui::pos2(screen.center().x, screen.bottom() + 5.0 * scale.max(0.6)),
            egui::vec2(10.0 * scale.max(0.6), 10.0 * scale.max(0.6)),
        );
        painter.rect_filled(neck, egui::CornerRadius::ZERO, bezel);
        let base = egui::Rect::from_center_size(
            egui::pos2(screen.center().x, neck.bottom() + 2.0),
            egui::vec2(screen.width() * 0.38, 4.0),
        );
        painter.rect_filled(base, egui::CornerRadius::same(2), bezel);
        // name and state
        let text_top = base.bottom() + 6.0 * scale.max(0.6);
        painter.text(
            egui::pos2(rect.center().x, text_top),
            egui::Align2::CENTER_TOP,
            elide(name, 18),
            egui::FontId::new(13.5 * scale.max(0.75), theme::strong_family()),
            p.text,
        );
        if scale > 0.62 {
            painter.text(
                egui::pos2(rect.center().x, text_top + 17.0 * scale.max(0.75)),
                egui::Align2::CENTER_TOP,
                label,
                egui::FontId::proportional(11.5 * scale.max(0.8)),
                p.dim,
            );
        }
    }

    fn computer_panel(&mut self, ui: &mut egui::Ui) {
        let Some(name) = self.selected_name() else {
            return;
        };
        let is_server = name.eq_ignore_ascii_case(&self.server_name);
        theme::card(ui, |ui| {
            let (_, remove) = theme::sides(
                ui,
                |ui| {
                    ui.vertical(|ui| {
                        theme::card_title(
                            ui,
                            &name,
                            Some(if is_server {
                                tr("this computer")
                            } else {
                                tr("Settings for this computer")
                            }),
                        );
                    });
                },
                |ui| !is_server && theme::danger_button(ui, tr("Remove")).clicked(),
            );
            if remove {
                self.remove_selected();
            }
            if self.selected_name().is_none() {
                return;
            }
            theme::field_row(ui, tr("Name"), |ui| {
                let r = ui.add_enabled(
                    !is_server,
                    egui::TextEdit::singleline(&mut self.rename).desired_width(f32::INFINITY),
                );
                if r.lost_focus() {
                    self.commit_selected();
                }
            });
            theme::field_row(ui, tr("Aliases (comma separated)"), |ui| {
                if ui
                    .add(egui::TextEdit::singleline(&mut self.aliases).desired_width(f32::INFINITY))
                    .lost_focus()
                {
                    self.commit_selected();
                }
            });
            let Some(c) = self.computers.get_mut(&key(&name)) else {
                return;
            };
            ui.add_space(4.0);
            let mut sections = |cols: &mut [egui::Ui]| {
                let (i1, i2) = if cols.len() == 1 { (0, 0) } else { (1, 2) };
                theme::overline(&mut cols[0], tr("Modifier keys"));
                // Mac shortcuts: Ctrl+C on this keyboard becomes Command+C
                // there, and the Super (Windows) key becomes Control.
                let mut mac = c.modifier_ctrl == modifier_id::SUPER
                    && c.modifier_super == modifier_id::CONTROL;
                if cols[0]
                    .checkbox(&mut mac, tr("Ctrl works as Command (Mac)"))
                    .on_hover_text(tr(
                        "For a Mac: Ctrl+C, Ctrl+V and other shortcuts work as Command+C, Command+V. The Super (Windows) key becomes Control.",
                    ))
                    .changed()
                {
                    let (ctrl, sup) = if mac {
                        (modifier_id::SUPER, modifier_id::CONTROL)
                    } else {
                        (modifier_id::CONTROL, modifier_id::SUPER)
                    };
                    c.modifier_ctrl = ctrl;
                    c.modifier_super = sup;
                }
                cols[0].add_space(4.0);
                egui::Grid::new("modifier-grid")
                    .spacing(egui::vec2(8.0, 6.0))
                    .show(&mut cols[0], |ui| {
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
                theme::overline(&mut cols[i1], tr("Switch only from corners"));
                for (label, bit) in [
                    ("Top left", corner::TOP_LEFT),
                    ("Top right", corner::TOP_RIGHT),
                    ("Bottom left", corner::BOTTOM_LEFT),
                    ("Bottom right", corner::BOTTOM_RIGHT),
                ] {
                    let mut on = c.switch_corners & bit != 0;
                    if cols[i1].checkbox(&mut on, tr(label)).changed() {
                        c.switch_corners ^= bit;
                    }
                }
                cols[i1].horizontal(|ui| {
                    ui.label(tr("Corner size"));
                    ui.add(egui::DragValue::new(&mut c.switch_corner_size).range(0..=1000));
                });
                theme::overline(&mut cols[i2], tr("Fixes"));
                let ui = &mut cols[i2];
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
            };
            if theme::is_narrow(ui) {
                sections(std::slice::from_mut(ui));
            } else {
                ui.columns(3, sections);
            }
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
