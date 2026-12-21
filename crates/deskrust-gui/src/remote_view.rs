//! "Remote control": see another computer's screen and use it with this
//! mouse and keyboard. The other computer must allow it and trust this one.

use crate::i18n::tr;
use crate::theme;
use deskrust_config::Settings;
use deskrust_net::{ClientSecurity, Identity};
use deskrust_protocol::about::Monitor;
use deskrust_protocol::keys::{self, KeyId, ModifierMask};
use deskrust_share::proto::ToHost;
use deskrust_share::viewer::{ViewerEvent, ViewerHandle, ViewerOptions, spawn};
use eframe::egui::{
    self, Color32, Event, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke, Vec2,
};
use std::sync::Arc;
use std::time::Duration;

/// The page; it lives as long as the window so a session goes on while
/// another page is shown.
#[derive(Default)]
pub(crate) struct RemoteView {
    address: String,
    session: Option<Session>,
    /// Why the last session ended.
    message: Option<String>,
}

impl std::fmt::Debug for RemoteView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteView")
            .field("connected", &self.session.is_some())
            .finish_non_exhaustive()
    }
}

struct Session {
    handle: ViewerHandle,
    address: String,
    /// The other computer's name, once it said hello.
    name: Option<String>,
    texture: Option<egui::TextureHandle>,
    size: [usize; 2],
    monitors: Vec<Monitor>,
    cursor: Option<(i32, i32)>,
    last_move: Option<(i32, i32)>,
    modifiers: Modifiers,
    held_keys: Vec<KeyId>,
    held_buttons: Vec<u8>,
}

impl Session {
    fn send(&self, msg: ToHost) {
        self.handle.send(msg);
    }

    fn mask(&self) -> ModifierMask {
        mask_of(self.modifiers)
    }

    fn key(&mut self, id: KeyId, down: bool) {
        if down {
            if !self.held_keys.contains(&id) {
                self.held_keys.push(id);
            }
        } else if let Some(i) = self.held_keys.iter().position(|k| *k == id) {
            self.held_keys.swap_remove(i);
        } else {
            // Its press went elsewhere (egui turned it into Copy...).
            return;
        }
        self.send(ToHost::Key {
            id,
            mask: self.mask(),
            button: 0,
            down,
        });
    }

    fn tap(&mut self, id: KeyId) {
        self.key(id, true);
        self.key(id, false);
    }

    /// Let go of everything: the view lost the keyboard or the session ends.
    fn release_all(&mut self) {
        for id in std::mem::take(&mut self.held_keys) {
            self.send(ToHost::Key {
                id,
                mask: 0,
                button: 0,
                down: false,
            });
        }
        for button in std::mem::take(&mut self.held_buttons) {
            self.send(ToHost::Button {
                button,
                down: false,
            });
        }
        self.modifiers = Modifiers::NONE;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.release_all();
    }
}

fn mask_of(m: Modifiers) -> ModifierMask {
    let mut mask = 0;
    if m.shift {
        mask |= keys::MOD_SHIFT;
    }
    if m.ctrl {
        mask |= keys::MOD_CONTROL;
    }
    if m.alt {
        mask |= keys::MOD_ALT;
    }
    if m.mac_cmd {
        mask |= keys::MOD_SUPER;
    }
    mask
}

/// The modifier keys, as the protocol names them.
type Held = fn(&Modifiers) -> bool;
const MODIFIER_KEYS: [(Held, KeyId); 4] = [
    (|m| m.shift, keys::KEY_SHIFT_L),
    (|m| m.ctrl, keys::KEY_CONTROL_L),
    (|m| m.alt, keys::KEY_ALT_L),
    (|m| m.mac_cmd, keys::KEY_SUPER_L),
];

/// Keys that type no text. Letters and digits are here for shortcuts
/// (Ctrl+S): typed text comes as text.
fn key_id(key: Key) -> Option<KeyId> {
    use Key as K;
    let id = match key {
        K::ArrowLeft => keys::KEY_LEFT,
        K::ArrowRight => keys::KEY_RIGHT,
        K::ArrowUp => keys::KEY_UP,
        K::ArrowDown => keys::KEY_DOWN,
        K::Escape => keys::KEY_ESCAPE,
        K::Tab => keys::KEY_TAB,
        K::Backspace => keys::KEY_BACK_SPACE,
        K::Enter => keys::KEY_RETURN,
        K::Insert => keys::KEY_INSERT,
        K::Delete => keys::KEY_DELETE,
        K::Home => keys::KEY_HOME,
        K::End => keys::KEY_END,
        K::PageUp => keys::KEY_PAGE_UP,
        K::PageDown => keys::KEY_PAGE_DOWN,
        K::Space => 0x20,
        _ => {
            if let Some(n) = key
                .name()
                .strip_prefix('F')
                .and_then(|n| n.parse::<u32>().ok())
            {
                return (1..=20).contains(&n).then_some(keys::KEY_F1 + n - 1);
            }
            let mut chars = key.symbol_or_name().chars();
            let (Some(c), None) = (chars.next(), chars.next()) else {
                return None;
            };
            if !c.is_ascii_graphic() {
                return None;
            }
            KeyId::from(c.to_ascii_lowercase())
        }
    };
    Some(id)
}

/// Keys whose press is sent as a key even without a shortcut modifier;
/// the others type text, which comes as text.
fn always_a_key(key: Key) -> bool {
    key != Key::Space && key.symbol_or_name().chars().count() != 1
}

impl RemoteView {
    pub(crate) fn new(settings: &Settings, server: &str) -> Self {
        let last = settings.remote().last_address;
        Self {
            address: if last.is_empty() {
                server.to_owned()
            } else {
                last
            },
            ..Self::default()
        }
    }

    fn connect(&mut self, ctx: &egui::Context, settings: &Settings) {
        self.message = None;
        let sec = settings.security();
        if !sec.tls_enabled {
            self.message = Some(tr("Remote control needs encrypted connections (TLS).").into());
            return;
        }
        let identity = match Identity::load_or_generate(&sec.certificate) {
            Ok(i) => Arc::new(i),
            Err(e) => {
                self.message = Some(format!("{}: {e}", sec.certificate.display()));
                return;
            }
        };
        let Some((host, port)) = split_address(&self.address, settings.remote().port) else {
            self.message = Some(tr("Type the other computer's address.").into());
            return;
        };
        if let Some(path) = settings.path() {
            if let Err(e) =
                deskrust_config::write_value(path, "remote/lastAddress", self.address.trim())
            {
                log::warn!("cannot remember the address: {e}");
            }
        }
        let ctx = ctx.clone();
        let handle = spawn(
            ViewerOptions {
                address: host,
                port,
                security: ClientSecurity::TlsAny {
                    identity,
                    trusted: vec![sec.trusted_servers, sec.trusted_clients],
                },
                name: settings.computer_name(),
                timeout: Duration::from_secs(8),
            },
            Box::new(move || ctx.request_repaint()),
        );
        self.session = Some(Session {
            handle,
            address: self.address.trim().to_owned(),
            name: None,
            texture: None,
            size: [0, 0],
            monitors: Vec::new(),
            cursor: None,
            last_move: None,
            modifiers: Modifiers::NONE,
            held_keys: Vec::new(),
            held_buttons: Vec::new(),
        });
    }

    /// Look at `address` now (`--view`).
    pub(crate) fn open(&mut self, ctx: &egui::Context, settings: &Settings, address: &str) {
        address.clone_into(&mut self.address);
        self.connect(ctx, settings);
    }

    fn disconnect(&mut self) {
        self.session = None;
    }

    /// Take what the viewer thread sent; call every frame.
    pub(crate) fn poll(&mut self, ctx: &egui::Context) {
        let Some(s) = self.session.as_mut() else {
            return;
        };
        let mut closed = None;
        while let Ok(event) = s.handle.events.try_recv() {
            match event {
                ViewerEvent::Connected { name } => s.name = Some(name),
                ViewerEvent::Screen {
                    width,
                    height,
                    monitors,
                } => {
                    let size = [width as usize, height as usize];
                    let max = ctx.input(|i| i.max_texture_side);
                    if size[0] > max || size[1] > max {
                        closed = Some(format!(
                            "{} ({width}×{height})",
                            tr("The other screen is too large to show here")
                        ));
                        break;
                    }
                    s.size = size;
                    s.monitors = monitors;
                    let blank = egui::ColorImage::filled(size, Color32::from_gray(18));
                    s.texture = Some(ctx.load_texture(
                        "remote-screen",
                        blank,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                ViewerEvent::Patches(patches) => {
                    if let Some(t) = s.texture.as_mut() {
                        for p in patches {
                            let image = egui::ColorImage::from_rgba_unmultiplied(
                                [p.width as usize, p.height as usize],
                                &p.rgba,
                            );
                            t.set_partial(
                                [p.x as usize, p.y as usize],
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                        }
                    }
                }
                ViewerEvent::Cursor { x, y } => s.cursor = Some((x, y)),
                ViewerEvent::Closed(reason) => {
                    closed = Some(reason);
                    break;
                }
            }
        }
        if let Some(reason) = closed {
            self.message = Some(reason);
            self.session = None;
        }
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let p = theme::pal(ui);
        let connected = self.session.is_some();
        theme::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Computer"));
                let edit = ui.add_enabled(
                    !connected,
                    egui::TextEdit::singleline(&mut self.address)
                        .hint_text(tr("Name or IP address"))
                        .desired_width(220.0),
                );
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if connected {
                    if theme::danger_button(ui, &format!("■  {}", tr("Disconnect"))).clicked() {
                        self.disconnect();
                    }
                } else if theme::primary_button(ui, &format!("▶  {}", tr("Connect")), true)
                    .clicked()
                    || enter
                {
                    self.connect(ui.ctx(), settings);
                }
                let status = match &self.session {
                    Some(s) => match &s.name {
                        Some(name) => format!("{} {name}", tr("Viewing")),
                        None => format!("{} {}…", tr("Connecting to"), s.address),
                    },
                    None => self.message.clone().unwrap_or_default(),
                };
                ui.label(egui::RichText::new(status).color(p.dim));
            });
        });
        ui.add_space(8.0);
        let Some(session) = self.session.as_mut() else {
            theme::card(ui, |ui| {
                ui.label(tr(
                    "See another computer's screen and use it with this mouse and keyboard.",
                ));
                ui.label(
                    egui::RichText::new(tr(
                        "On the other computer, turn on Settings → Remote control → \"Let trusted computers see and control this one\". The two computers must already trust each other (connected once).",
                    ))
                    .size(12.5)
                    .color(p.dim),
                );
            });
            return;
        };
        screen_view(ui, session);
    }
}

/// `host`, `host:port` or `[v6]:port`.
fn split_address(text: &str, default_port: u16) -> Option<(String, u16)> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(rest) = t.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => p.parse().ok()?,
            None if after.is_empty() => default_port,
            None => return None,
        };
        return Some((host.to_owned(), port));
    }
    match t.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => Some((host.to_owned(), port.parse().ok()?)),
        _ => Some((t.to_owned(), default_port)),
    }
}

/// The picture fitted in `area`, keeping its shape.
fn fit(area: Rect, size: [usize; 2]) -> Rect {
    let (w, h) = (size[0].max(1) as f32, size[1].max(1) as f32);
    let scale = (area.width() / w).min(area.height() / h);
    Rect::from_center_size(area.center(), Vec2::new(w * scale, h * scale))
}

fn screen_view(ui: &mut egui::Ui, s: &mut Session) {
    let p = theme::pal(ui);
    let Some(texture) = s.texture.clone() else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| ui.spinner());
        return;
    };
    let area = ui.available_rect_before_wrap();
    let area = Rect::from_min_size(area.min, Vec2::new(area.width(), area.height().max(200.0)));
    let response = ui.allocate_rect(area, Sense::click_and_drag());
    let picture = fit(area, s.size);
    let painter = ui.painter_at(area);
    painter.rect_filled(area, 10.0, Color32::from_gray(10));
    painter.image(
        texture.id(),
        picture,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    let scale = picture.width() / s.size[0].max(1) as f32;
    let to_screen = |x: i32, y: i32| picture.min + Vec2::new(x as f32, y as f32) * scale;
    // Where one monitor ends and the next begins.
    if s.monitors.len() > 1 {
        for m in &s.monitors {
            let r = Rect::from_min_max(
                to_screen(m.x, m.y),
                to_screen(m.x + m.width, m.y + m.height),
            );
            painter.rect_stroke(
                r,
                0.0,
                Stroke::new(1.0_f32, p.accent.gamma_multiply(0.6)),
                egui::StrokeKind::Inside,
            );
        }
    }

    let id = response.id;
    if response.clicked() || response.drag_started() {
        response.request_focus();
    }
    let focused = response.has_focus();
    if focused {
        // Tab, arrows and Escape go to the other computer, not to egui.
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            );
        });
        painter.rect_stroke(
            picture,
            0.0,
            Stroke::new(2.0_f32, p.accent),
            egui::StrokeKind::Outside,
        );
    } else if !s.held_keys.is_empty() || s.modifiers != Modifiers::NONE {
        s.release_all();
    }

    let size = s.size;
    let to_picture = |pos: Pos2| -> (i32, i32) {
        let v = (pos - picture.min) / scale;
        (
            (v.x.floor() as i32).clamp(0, size[0] as i32 - 1),
            (v.y.floor() as i32).clamp(0, size[1] as i32 - 1),
        )
    };
    let hovering = response.hovered() || response.dragged();
    let events = ui.input(|i| i.events.clone());
    for event in events {
        match event {
            Event::PointerMoved(pos) if hovering && picture.contains(pos) => {
                let at = to_picture(pos);
                if s.last_move != Some(at) {
                    s.last_move = Some(at);
                    s.send(ToHost::MouseMove { x: at.0, y: at.1 });
                }
            }
            Event::PointerButton {
                pos,
                button,
                pressed,
                ..
            } => {
                let id = match button {
                    PointerButton::Primary => 1,
                    PointerButton::Middle => 2,
                    PointerButton::Secondary => 3,
                    PointerButton::Extra1 => 4,
                    PointerButton::Extra2 => 5,
                };
                if pressed && hovering && picture.contains(pos) {
                    let at = to_picture(pos);
                    s.send(ToHost::MouseMove { x: at.0, y: at.1 });
                    s.held_buttons.push(id);
                    s.send(ToHost::Button {
                        button: id,
                        down: true,
                    });
                } else if !pressed {
                    if let Some(i) = s.held_buttons.iter().position(|b| *b == id) {
                        s.held_buttons.swap_remove(i);
                        s.send(ToHost::Button {
                            button: id,
                            down: false,
                        });
                    }
                }
            }
            Event::MouseWheel { unit, delta, .. } if hovering => {
                let per_unit = match unit {
                    egui::MouseWheelUnit::Line => 120.0,
                    egui::MouseWheelUnit::Page => 360.0,
                    egui::MouseWheelUnit::Point => 3.0,
                };
                let (dx, dy) = (
                    (delta.x * per_unit).round() as i32,
                    (delta.y * per_unit).round() as i32,
                );
                if dx != 0 || dy != 0 {
                    s.send(ToHost::Wheel { dx, dy });
                }
            }
            _ if !focused => {}
            Event::Key {
                key,
                pressed,
                modifiers,
                ..
            } => {
                sync_modifiers(s, modifiers);
                let shortcut = modifiers.ctrl || modifiers.alt || modifiers.mac_cmd;
                if let Some(id) = key_id(key) {
                    if !pressed {
                        s.key(id, false);
                    } else if shortcut || always_a_key(key) {
                        s.key(id, true);
                    }
                }
            }
            Event::Text(text) => {
                for c in text.chars().filter(|c| !c.is_control()) {
                    s.tap(KeyId::from(c));
                }
            }
            Event::Copy => s.tap(if s.modifiers.command {
                'c' as KeyId
            } else {
                keys::KEY_INSERT
            }),
            Event::Cut => s.tap(if s.modifiers.command {
                'x' as KeyId
            } else {
                keys::KEY_DELETE
            }),
            Event::Paste(_) => {
                s.tap(if s.modifiers.command {
                    'v' as KeyId
                } else {
                    keys::KEY_INSERT
                });
            }
            _ => {}
        }
    }
    if focused {
        let now = ui.input(|i| i.modifiers);
        sync_modifiers(s, now);
    }

    // The other computer's cursor, when this one is not over the picture.
    if let (Some((x, y)), false) = (s.cursor, hovering) {
        let at = to_screen(x, y);
        painter.circle(at, 5.0, p.accent, Stroke::new(1.5_f32, Color32::WHITE));
    }
    if hovering {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    }
    if !focused {
        let hint = tr("Click the picture to use the keyboard there");
        painter.text(
            area.center_bottom() - Vec2::new(0.0, 14.0),
            egui::Align2::CENTER_BOTTOM,
            hint,
            egui::FontId::proportional(12.5),
            Color32::from_white_alpha(200),
        );
    }
}

/// Press or release modifier keys so the other computer holds the same.
fn sync_modifiers(s: &mut Session, now: Modifiers) {
    let before = s.modifiers;
    s.modifiers = now;
    for (held, id) in MODIFIER_KEYS {
        if held(&before) != held(&now) {
            s.key(id, held(&now));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_with_and_without_a_port() {
        assert_eq!(split_address("", 24802), None);
        assert_eq!(
            split_address(" 10.0.0.5 ", 24802),
            Some(("10.0.0.5".into(), 24802))
        );
        assert_eq!(
            split_address("mac.local:25000", 24802),
            Some(("mac.local".into(), 25000))
        );
        assert_eq!(split_address("pc:x", 24802), None);
        assert_eq!(
            split_address("[fe80::1]:25000", 24802),
            Some(("fe80::1".into(), 25000))
        );
        assert_eq!(
            split_address("fe80::1", 24802),
            Some(("fe80::1".into(), 24802))
        );
    }

    #[test]
    fn keys_that_type_no_text() {
        assert_eq!(key_id(Key::ArrowLeft), Some(keys::KEY_LEFT));
        assert_eq!(key_id(Key::F5), Some(keys::KEY_F1 + 4));
        assert_eq!(key_id(Key::A), Some('a' as KeyId));
        assert!(always_a_key(Key::Enter) && always_a_key(Key::F1));
        assert!(!always_a_key(Key::A), "letters come as text");
        assert!(!always_a_key(Key::Space) && !always_a_key(Key::Comma));
        assert_eq!(key_id(Key::Comma), Some(',' as KeyId));
    }

    #[test]
    fn modifier_masks() {
        assert_eq!(mask_of(Modifiers::NONE), 0);
        assert_eq!(
            mask_of(Modifiers::SHIFT | Modifiers::CTRL),
            keys::MOD_SHIFT | keys::MOD_CONTROL
        );
    }

    #[test]
    fn the_picture_keeps_its_shape() {
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 400.0));
        let r = fit(area, [1920, 1080]);
        assert!((r.height() - 400.0).abs() < 0.01);
        assert!((r.width() / r.height() - 1920.0 / 1080.0).abs() < 0.01);
        assert!((r.center().x - 500.0).abs() < 0.01);
    }
}
