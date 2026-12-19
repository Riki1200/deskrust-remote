//! Vector drawings for the activity and home pages: link icons, a lock, a
//! battery, computers with their screen's shape, a ring chart, and the
//! connection between two computers with its traffic moving along it.
//!
//! Drawn with the painter rather than taken from a font, so they look the
//! same on every system and at every size.

use crate::theme::{self, Palette};
use deskrust_protocol::about::{About, Battery, Link, Monitor, System};
use eframe::egui::{
    Align2, Color32, CornerRadius, FontId, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind,
    Vec2,
};
use std::f32::consts::{FRAC_PI_2, PI, TAU};

/// Violet for key events, next to the palette's colours.
pub(crate) const KEYS: Color32 = Color32::from_rgb(167, 139, 250);

/// A colour for each system: the screen's tint and its badge.
pub(crate) fn system_color(system: System, p: Palette) -> Color32 {
    match system {
        System::Linux => Color32::from_rgb(251, 146, 60),
        System::MacOs => Color32::from_rgb(148, 163, 184),
        System::Windows => Color32::from_rgb(56, 189, 248),
        System::Bsd => Color32::from_rgb(248, 113, 113),
        System::Unknown => p.accent,
    }
}

/// A short name for the screen: `Fedora`, `macOS`, `Windows 11`.
pub(crate) fn short_os(about: &About) -> String {
    let words: Vec<&str> = about.os.split_whitespace().collect();
    match about.system {
        System::MacOs => "macOS".to_owned(),
        System::Windows => words.iter().take(2).copied().collect::<Vec<_>>().join(" "),
        _ => words.first().map_or_else(String::new, |w| (*w).to_owned()),
    }
}

fn arc(center: Pos2, radius: f32, from: f32, to: f32) -> Vec<Pos2> {
    let steps = ((to - from).abs() / 0.12).ceil().max(2.0) as usize;
    (0..=steps)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let a = from + (to - from) * i as f32 / steps as f32;
            center + Vec2::new(a.cos(), a.sin()) * radius
        })
        .collect()
}

/// The icon for a link, centred on `c`, about `s` points across.
pub(crate) fn link_icon(painter: &Painter, c: Pos2, s: f32, link: Link, color: Color32) {
    let k = s / 16.0;
    let w = Stroke::new(1.6 * k.max(0.8), color);
    let at = |x: f32, y: f32| c + Vec2::new(x, y) * k;
    match link {
        Link::WiFi => {
            let base = at(0.0, 5.0);
            for r in [4.5, 8.0, 11.5] {
                painter.add(Shape::line(arc(base, r * k, -PI * 0.78, -PI * 0.22), w));
            }
            painter.circle_filled(base, 1.6 * k, color);
        }
        Link::Ethernet => {
            let body = Rect::from_center_size(at(0.0, 0.5), Vec2::new(13.0, 11.0) * k);
            painter.rect_stroke(body, CornerRadius::same(2), w, StrokeKind::Middle);
            let tab = Rect::from_center_size(at(0.0, 5.0), Vec2::new(5.0, 3.0) * k);
            painter.rect_filled(tab, CornerRadius::ZERO, color);
            for x in [-3.5, -1.2, 1.2, 3.5] {
                painter.line_segment([at(x, -4.0), at(x, -1.5)], w);
            }
        }
        Link::Bluetooth => {
            painter.add(Shape::line(
                vec![
                    at(-4.0, -3.5),
                    at(4.0, 3.5),
                    at(0.0, 7.0),
                    at(0.0, -7.0),
                    at(4.0, -3.5),
                    at(-4.0, 3.5),
                ],
                w,
            ));
        }
        Link::Usb => {
            painter.line_segment([at(0.0, 7.0), at(0.0, -6.0)], w);
            painter.add(Shape::convex_polygon(
                vec![at(0.0, -8.0), at(-2.5, -4.5), at(2.5, -4.5)],
                color,
                Stroke::NONE,
            ));
            painter.add(Shape::line(
                vec![at(0.0, 3.0), at(-4.5, 0.0), at(-4.5, -2.0)],
                w,
            ));
            painter.circle_filled(at(-4.5, -2.5), 1.5 * k, color);
            painter.add(Shape::line(
                vec![at(0.0, 1.0), at(4.5, -1.5), at(4.5, -3.0)],
                w,
            ));
            painter.rect_filled(
                Rect::from_center_size(at(4.5, -3.5), Vec2::splat(2.6 * k)),
                CornerRadius::ZERO,
                color,
            );
            painter.circle_filled(at(0.0, 7.0), 1.8 * k, color);
        }
        Link::Vpn => {
            painter.add(Shape::closed_line(
                vec![
                    at(0.0, -7.5),
                    at(6.0, -5.0),
                    at(5.0, 2.5),
                    at(0.0, 7.5),
                    at(-5.0, 2.5),
                    at(-6.0, -5.0),
                ],
                w,
            ));
            painter.circle_filled(at(0.0, -1.0), 1.6 * k, color);
            painter.line_segment([at(0.0, -1.0), at(0.0, 3.0)], w);
        }
        Link::Loopback => {
            painter.add(Shape::line(arc(c, 6.0 * k, -PI * 0.3, PI * 1.45), w));
            let tip = c + Vec2::angled(-PI * 0.3) * 6.0 * k;
            painter.add(Shape::convex_polygon(
                vec![
                    tip + Vec2::new(-3.5, -1.5) * k,
                    tip + Vec2::new(1.5, -3.5) * k,
                    tip + Vec2::new(0.5, 2.5) * k,
                ],
                color,
                Stroke::NONE,
            ));
        }
        Link::Unknown => {
            painter.circle_stroke(c, 7.0 * k, w);
            painter.line_segment([at(-7.0, 0.0), at(7.0, 0.0)], w);
            painter.add(Shape::line(arc(at(-5.5, 0.0), 8.5 * k, -0.95, 0.95), w));
            painter.add(Shape::line(
                arc(at(5.5, 0.0), 8.5 * k, PI - 0.95, PI + 0.95),
                w,
            ));
        }
    }
}

/// A padlock, open when `locked` is false.
pub(crate) fn lock(painter: &Painter, c: Pos2, s: f32, locked: bool, color: Color32) {
    let k = s / 16.0;
    let w = Stroke::new(1.6 * k.max(0.8), color);
    let body = Rect::from_center_size(c + Vec2::new(0.0, 2.5) * k, Vec2::new(11.0, 8.5) * k);
    painter.rect_filled(body, CornerRadius::same(2), color);
    let top = c + Vec2::new(0.0, -2.0) * k;
    let shackle = if locked {
        arc(top, 3.5 * k, PI, TAU)
    } else {
        arc(top + Vec2::new(4.0, -1.0) * k, 3.5 * k, PI, TAU)
    };
    painter.add(Shape::line(shackle, w));
    if locked {
        painter.line_segment(
            [
                top + Vec2::new(-3.5, 0.0) * k,
                body.left_top() + Vec2::new(2.0 * k, 0.0),
            ],
            w,
        );
        painter.line_segment(
            [
                top + Vec2::new(3.5, 0.0) * k,
                body.right_top() - Vec2::new(2.0 * k, 0.0),
            ],
            w,
        );
    }
}

/// The colour a battery level is drawn in.
pub(crate) fn battery_color(b: Battery, p: Palette) -> Color32 {
    if b.charging || b.plugged {
        p.success
    } else if b.percent <= 15 {
        p.danger
    } else if b.percent <= 35 {
        p.warning
    } else {
        p.text
    }
}

/// A battery `w` points wide, filled to its level, with a bolt when it
/// charges.
pub(crate) fn battery(painter: &Painter, rect: Rect, b: Battery, p: Palette) {
    let color = battery_color(b, p);
    let body = Rect::from_min_max(rect.min, rect.max - Vec2::new(2.5, 0.0));
    painter.rect_stroke(
        body,
        CornerRadius::same(3),
        Stroke::new(1.3_f32, color),
        StrokeKind::Inside,
    );
    let tip = Rect::from_center_size(
        Pos2::new(rect.right() - 1.0, rect.center().y),
        Vec2::new(2.5, rect.height() * 0.45),
    );
    painter.rect_filled(tip, CornerRadius::same(1), color);
    let inner = body.shrink(2.5);
    let fill = Rect::from_min_size(
        inner.min,
        Vec2::new(
            inner.width() * f32::from(b.percent.min(100)) / 100.0,
            inner.height(),
        ),
    );
    painter.rect_filled(fill, CornerRadius::same(1), color.gamma_multiply(0.85));
    if b.charging {
        let c = body.center();
        let h = body.height() * 0.42;
        painter.add(Shape::convex_polygon(
            vec![
                c + Vec2::new(1.0, -h),
                c + Vec2::new(-2.5, 0.8),
                c + Vec2::new(2.5, -0.8),
                c + Vec2::new(-1.0, h),
            ],
            p.card,
            Stroke::new(1.0_f32, p.card),
        ));
    }
}

/// A vertical gradient rectangle.
fn gradient(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(Shape::mesh(mesh));
}

/// What [`computer`] draws.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Machine<'a> {
    pub(crate) about: Option<&'a About>,
    /// The screen in pixels; 0 when unknown.
    pub(crate) width: i32,
    pub(crate) height: i32,
    /// The cursor on this screen, in its pixels.
    pub(crate) cursor: Option<(i32, i32)>,
    /// Lit: the cursor is here.
    pub(crate) active: bool,
}

/// A computer inside `rect`: a laptop when it has a battery, else a
/// monitor on a stand, its screen in the real proportions, tinted by its
/// system, with the cursor on it. Returns the screen's rectangle.
pub(crate) fn computer(
    painter: &Painter,
    rect: Rect,
    m: Machine<'_>,
    p: Palette,
    time: f64,
) -> Rect {
    let laptop = m.about.is_some_and(|a| a.battery.is_some());
    let monitors = m
        .about
        .map(|a| a.screens.as_slice())
        .filter(|s| s.len() >= 2);
    let bounds = monitors.map(union);
    #[allow(clippy::cast_precision_loss)]
    let aspect = match bounds {
        Some(b) => (b.width as f32 / b.height as f32).clamp(0.5, 4.5),
        None if m.width > 0 && m.height > 0 => (m.width as f32 / m.height as f32).clamp(0.5, 3.6),
        None => 16.0 / 10.0,
    };
    let base_h = if laptop {
        rect.height() * 0.07
    } else {
        rect.height() * 0.2
    };
    let room = Vec2::new(rect.width(), rect.height() - base_h);
    let (mut w, mut h) = (room.x, room.x / aspect);
    if h > room.y {
        h = room.y;
        w = h * aspect;
    }
    let frame = Rect::from_min_size(
        Pos2::new(rect.center().x - w / 2.0, rect.top() + (room.y - h) / 2.0),
        Vec2::new(w, h),
    );
    let system = m.about.map_or(System::Unknown, |a| a.system);
    let tint = system_color(system, p);
    if m.active {
        for (grow, alpha) in [(10.0, 0.06), (5.0, 0.1)] {
            painter.rect_filled(
                frame.expand(grow),
                CornerRadius::same(14),
                p.accent.gamma_multiply(alpha),
            );
        }
    }
    painter.rect(
        frame,
        CornerRadius::same(8),
        p.raised,
        Stroke::new(
            if m.active { 2.0_f32 } else { 1.0 },
            if m.active { p.accent } else { p.border },
        ),
        StrokeKind::Inside,
    );
    let screen = frame.shrink(frame.width().min(frame.height()) * 0.05 + 2.0);
    if let (Some(list), Some(b)) = (monitors, bounds) {
        let at = monitor_panels(painter, screen, list, b, m.cursor, tint, p);
        stand(painter, frame, base_h, laptop, p);
        if let Some(a) = m.about {
            let label = short_os(a);
            let main = list.iter().position(|x| x.main).unwrap_or(0);
            if let Some(r) = at
                .get(main)
                .filter(|r| r.height() > 30.0 && !label.is_empty())
            {
                painter.text(
                    r.left_bottom() + Vec2::new(6.0, -4.0),
                    Align2::LEFT_BOTTOM,
                    label,
                    FontId::new((r.height() * 0.14).clamp(9.0, 12.0), theme::strong_family()),
                    p.text.gamma_multiply(0.75),
                );
            }
        }
        if let Some((x, y)) = m.cursor {
            let dot = Pos2::new(screen_x(screen, b, x), screen_y(screen, b, y));
            cursor_dot(painter, dot, p, time);
        }
        return screen;
    }
    gradient(
        painter,
        screen,
        tint.gamma_multiply(0.38),
        tint.gamma_multiply(0.08),
    );
    if let Some(a) = m.about {
        let label = short_os(a);
        // In a corner, so the cursor never hides it.
        if !label.is_empty() && screen.height() > 26.0 {
            painter.text(
                screen.left_bottom() + Vec2::new(7.0, -5.0),
                Align2::LEFT_BOTTOM,
                label,
                FontId::new(
                    (screen.height() * 0.13).clamp(9.5, 12.5),
                    theme::strong_family(),
                ),
                p.text.gamma_multiply(0.75),
            );
        }
    }
    stand(painter, frame, base_h, laptop, p);
    if let (Some((x, y)), true) = (m.cursor, m.width > 0 && m.height > 0) {
        #[allow(clippy::cast_precision_loss)]
        let at = Pos2::new(
            screen.left() + screen.width() * (x as f32 / m.width as f32).clamp(0.0, 1.0),
            screen.top() + screen.height() * (y as f32 / m.height as f32).clamp(0.0, 1.0),
        );
        cursor_dot(painter, at, p, time);
    }
    screen
}

/// The laptop's lip or the monitor's stand under `frame`.
fn stand(painter: &Painter, frame: Rect, base_h: f32, laptop: bool, p: Palette) {
    if laptop {
        let lip = Rect::from_min_max(
            Pos2::new(frame.left() - frame.width() * 0.08, frame.bottom()),
            Pos2::new(
                frame.right() + frame.width() * 0.08,
                frame.bottom() + base_h,
            ),
        );
        painter.rect_filled(
            lip,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: 6,
                se: 6,
            },
            p.border,
        );
        let notch = Rect::from_center_size(
            lip.center_top() + Vec2::new(0.0, 1.5),
            Vec2::new(lip.width() * 0.16, 2.0),
        );
        painter.rect_filled(notch, CornerRadius::same(1), p.raised);
    } else {
        let neck = Rect::from_center_size(
            Pos2::new(frame.center().x, frame.bottom() + base_h * 0.45),
            Vec2::new(frame.width() * 0.08, base_h * 0.9),
        );
        painter.rect_filled(neck, CornerRadius::ZERO, p.border);
        let foot = Rect::from_center_size(
            Pos2::new(frame.center().x, frame.bottom() + base_h * 0.92),
            Vec2::new(frame.width() * 0.34, base_h * 0.16 + 2.0),
        );
        painter.rect_filled(foot, CornerRadius::same(3), p.border);
    }
}

/// How much wider than usual to draw a computer whose monitors sit side
/// by side, so they are not tiny: 1 for one monitor, up to 1.7.
pub(crate) fn wide_factor(about: Option<&About>) -> f32 {
    let Some(list) = about.map(|a| a.screens.as_slice()).filter(|s| s.len() >= 2) else {
        return 1.0;
    };
    let b = union(list);
    #[allow(clippy::cast_precision_loss)]
    let aspect = b.width as f32 / b.height as f32;
    (aspect / 1.7).clamp(1.0, 1.7)
}

/// The smallest rectangle holding every monitor.
pub(crate) fn union(list: &[Monitor]) -> Monitor {
    let left = list.iter().map(|m| m.x).min().unwrap_or(0);
    let top = list.iter().map(|m| m.y).min().unwrap_or(0);
    let right = list.iter().map(|m| m.x + m.width).max().unwrap_or(1);
    let bottom = list.iter().map(|m| m.y + m.height).max().unwrap_or(1);
    Monitor {
        x: left,
        y: top,
        width: (right - left).max(1),
        height: (bottom - top).max(1),
        main: false,
    }
}

/// The monitor holding the cursor: its index (from 0) and itself.
pub(crate) fn monitor_at(list: &[Monitor], cursor: (i32, i32)) -> Option<(usize, Monitor)> {
    list.iter()
        .copied()
        .enumerate()
        .find(|(_, m)| m.contains(cursor.0, cursor.1))
}

/// Where the arrangement `b` sits in `screen`: scaled to fit, centred.
fn fit(screen: Rect, b: Monitor) -> (f32, Vec2) {
    #[allow(clippy::cast_precision_loss)]
    let (bw, bh) = (b.width as f32, b.height as f32);
    let scale = (screen.width() / bw).min(screen.height() / bh);
    let offset = Vec2::new(
        (screen.width() - bw * scale) / 2.0,
        (screen.height() - bh * scale) / 2.0,
    );
    (scale, offset)
}

#[allow(clippy::cast_precision_loss)]
fn screen_x(screen: Rect, b: Monitor, x: i32) -> f32 {
    let (scale, offset) = fit(screen, b);
    let x = x.clamp(b.x, b.x + b.width);
    screen.left() + offset.x + (x - b.x) as f32 * scale
}

#[allow(clippy::cast_precision_loss)]
fn screen_y(screen: Rect, b: Monitor, y: i32) -> f32 {
    let (scale, offset) = fit(screen, b);
    let y = y.clamp(b.y, b.y + b.height);
    screen.top() + offset.y + (y - b.y) as f32 * scale
}

/// Each monitor as its own panel, where it really sits: numbered, the main
/// one with a menu bar, the one with the cursor lit. Returns the panels.
fn monitor_panels(
    painter: &Painter,
    screen: Rect,
    list: &[Monitor],
    b: Monitor,
    cursor: Option<(i32, i32)>,
    tint: Color32,
    p: Palette,
) -> Vec<Rect> {
    painter.rect_filled(screen, CornerRadius::same(3), p.bg);
    let lit = cursor.and_then(|c| monitor_at(list, c)).map(|(i, _)| i);
    let mut panels = Vec::with_capacity(list.len());
    for (i, mon) in list.iter().enumerate() {
        let r = Rect::from_min_max(
            Pos2::new(screen_x(screen, b, mon.x), screen_y(screen, b, mon.y)),
            Pos2::new(
                screen_x(screen, b, mon.x + mon.width),
                screen_y(screen, b, mon.y + mon.height),
            ),
        )
        .shrink(1.5);
        let on = lit == Some(i);
        gradient(
            painter,
            r,
            tint.gamma_multiply(if on { 0.55 } else { 0.32 }),
            tint.gamma_multiply(if on { 0.16 } else { 0.06 }),
        );
        if mon.main && r.height() > 18.0 {
            let bar = Rect::from_min_size(
                r.min,
                Vec2::new(r.width(), (r.height() * 0.06).clamp(2.0, 5.0)),
            );
            painter.rect_filled(bar, CornerRadius::ZERO, p.text.gamma_multiply(0.18));
        }
        painter.rect_stroke(
            r,
            CornerRadius::same(2),
            Stroke::new(
                if on { 2.0_f32 } else { 1.0 },
                if on {
                    p.accent
                } else {
                    p.text.gamma_multiply(0.22)
                },
            ),
            StrokeKind::Inside,
        );
        if r.height() > 22.0 && r.width() > 22.0 {
            let c = r.left_top() + Vec2::new(10.0, 10.0 + if mon.main { 3.0 } else { 0.0 });
            painter.circle_filled(c, 7.0, if on { p.accent } else { p.raised });
            painter.text(
                c,
                Align2::CENTER_CENTER,
                (i + 1).to_string(),
                FontId::new(9.5, theme::strong_family()),
                if on { Color32::WHITE } else { p.text },
            );
        }
        panels.push(r);
    }
    panels
}

/// The cursor: a dot with a ring that pulses.
pub(crate) fn cursor_dot(painter: &Painter, at: Pos2, p: Palette, time: f64) {
    #[allow(clippy::cast_possible_truncation)]
    let phase = (time % 1.6 / 1.6) as f32;
    painter.circle_stroke(
        at,
        5.0 + phase * 10.0,
        Stroke::new(1.5_f32, p.accent.gamma_multiply((1.0 - phase) * 0.8)),
    );
    painter.circle_filled(at, 5.0, p.accent);
    painter.circle_stroke(at, 5.0, Stroke::new(1.5_f32, Color32::WHITE));
}

/// One slice of a ring.
fn ring_slice(
    painter: &Painter,
    c: Pos2,
    r_out: f32,
    r_in: f32,
    from: f32,
    to: f32,
    color: Color32,
) {
    let outer = arc(c, r_out, from, to);
    let inner = arc(c, r_in, from, to);
    let mut mesh = Mesh::default();
    for (o, i) in outer.iter().zip(&inner) {
        mesh.colored_vertex(*o, color);
        mesh.colored_vertex(*i, color);
    }
    #[allow(clippy::cast_possible_truncation)]
    for s in 0..(outer.len() as u32 - 1) {
        let a = s * 2;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 1, a + 3, a + 2);
    }
    painter.add(Shape::mesh(mesh));
}

/// A ring chart of `parts` with `center` written in the middle.
pub(crate) fn ring(
    painter: &Painter,
    c: Pos2,
    radius: f32,
    parts: &[(Color32, u64)],
    center: &str,
    p: Palette,
) {
    let total: u64 = parts.iter().map(|(_, v)| v).sum();
    let r_in = radius * 0.68;
    if total == 0 {
        ring_slice(painter, c, radius, r_in, 0.0, TAU, p.raised);
    } else {
        let gap = if parts.iter().filter(|(_, v)| *v > 0).count() > 1 {
            0.03
        } else {
            0.0
        };
        let mut at = -FRAC_PI_2;
        for &(color, v) in parts {
            if v == 0 {
                continue;
            }
            #[allow(clippy::cast_precision_loss)]
            let sweep = TAU * v as f32 / total as f32;
            ring_slice(
                painter,
                c,
                radius,
                r_in,
                at + gap / 2.0,
                at + sweep - gap / 2.0,
                color,
            );
            at += sweep;
        }
    }
    painter.text(
        c,
        Align2::CENTER_CENTER,
        center,
        FontId::new(radius * 0.32, theme::strong_family()),
        p.text,
    );
}

/// The connection between two computers: a line (dotted over
/// Bluetooth) with the link's icon in a badge, and the traffic moving
/// along it, ours to the right above the line, theirs to the left below.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Wire {
    pub(crate) from: Pos2,
    pub(crate) to: Pos2,
    pub(crate) link: Link,
    /// Bytes a second each way.
    pub(crate) up: f32,
    pub(crate) down: f32,
}

/// How many dots for a rate: none when idle, more as it grows.
fn dots_for(rate: f32) -> usize {
    if rate < 1.0 {
        0
    } else {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let n = (rate.log10() * 1.6).ceil() as usize;
        n.clamp(1, 9)
    }
}

pub(crate) fn wire(painter: &Painter, w: Wire, p: Palette, time: f64) {
    let line_color = p.border.lerp_to_gamma(p.dim, 0.35);
    if w.link == Link::Bluetooth {
        painter.extend(Shape::dotted_line(&[w.from, w.to], line_color, 9.0, 1.6));
    } else {
        painter.line_segment([w.from, w.to], Stroke::new(2.0_f32, line_color));
    }
    let len = (w.to - w.from).length().max(1.0);
    let dir = (w.to - w.from) / len;
    let normal = Vec2::new(-dir.y, dir.x);
    for (rate, color, forward, side) in [
        (w.up, p.accent, true, -5.0),
        (w.down, p.success, false, 5.0),
    ] {
        let n = dots_for(rate);
        #[allow(clippy::cast_possible_truncation)]
        let speed = (0.25 + (rate.max(1.0).log10() * 0.08)).min(0.7) as f64;
        for i in 0..n {
            #[allow(clippy::cast_precision_loss)]
            let t = ((time * speed + i as f64 / n as f64) % 1.0) as f32;
            let t = if forward { t } else { 1.0 - t };
            // Fade in and out at the ends.
            let fade = (t.min(1.0 - t) * 8.0).min(1.0);
            let at = w.from + dir * (len * t) + normal * side;
            painter.circle_filled(at, 2.8, color.gamma_multiply(fade));
        }
    }
    let c = w.from + (w.to - w.from) / 2.0;
    painter.circle_filled(c, 17.0, p.card);
    painter.circle_stroke(c, 17.0, Stroke::new(1.5_f32, p.accent.gamma_multiply(0.6)));
    link_icon(painter, c, 18.0, w.link, p.text);
}

/// The space a computer of this aspect takes at a given width, for layout.
pub(crate) fn height_for(width: f32) -> f32 {
    width * 0.72
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names() {
        let a = |system, os: &str| About {
            system,
            os: os.into(),
            ..About::default()
        };
        assert_eq!(short_os(&a(System::Linux, "Fedora Linux 45")), "Fedora");
        assert_eq!(short_os(&a(System::MacOs, "macOS 26.1")), "macOS");
        assert_eq!(
            short_os(&a(System::Windows, "Windows 11 Pro 24H2")),
            "Windows 11"
        );
    }

    #[test]
    fn more_traffic_more_dots() {
        assert_eq!(dots_for(0.0), 0);
        assert!(dots_for(100.0) < dots_for(1_000_000.0));
        assert!(dots_for(1e12) <= 9);
    }
}
