//! The activity page: what is happening right now. Key figures, a live map
//! of the screens with the cursor on it, and for each connected computer
//! what goes each way (mouse, keyboard, clipboard), how fast, and over what.
//!
//! The core sends a picture about twice a second ([`Stats`]); rates come
//! from the difference between two pictures.

use crate::i18n::tr;
use crate::theme;
use deskrust_config::Layout;
use deskrust_ipc::{Flow, PeerStats, Role, Stats, Transport};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Reads one count out of a [`Flow`].
type FlowField = fn(&Flow) -> u64;

/// Seconds of history in the graphs.
const HISTORY: usize = 60;

/// Bytes per second each way, one sample a second.
#[derive(Debug, Clone, Copy, Default)]
struct Sample {
    up: f32,
    down: f32,
    events: f32,
}

#[derive(Debug)]
struct PeerHistory {
    at: Instant,
    received: Flow,
    sent: Flow,
    samples: VecDeque<Sample>,
}

#[derive(Debug, Default)]
pub(crate) struct Activity {
    stats: Option<Stats>,
    updated: Option<Instant>,
    history: HashMap<String, PeerHistory>,
}

/// A peer's key in the history: its name, or its address on a client.
fn key(p: &PeerStats) -> String {
    if p.name.is_empty() {
        p.address.clone()
    } else {
        p.name.clone()
    }
}

/// `1.2 MB`, `340 KB`, `12 B`.
pub(crate) fn bytes(n: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n;
    let mut u = 0;
    while v >= 1000.0 && u + 1 < UNITS.len() {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{v:.0} {}", UNITS[u])
    } else if v < 10.0 {
        format!("{v:.1} {}", UNITS[u])
    } else {
        format!("{v:.0} {}", UNITS[u])
    }
}

/// `12 ms`, or `<1 ms` on a fast local network.
fn millis(ms: u64) -> String {
    if ms == 0 {
        "<1 ms".to_owned()
    } else {
        format!("{ms} ms")
    }
}

/// `1:02:03` or `2:03`.
fn duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

impl Activity {
    pub(crate) fn on_stats(&mut self, stats: Stats) {
        let now = Instant::now();
        for p in &stats.peers {
            let h = self.history.entry(key(p)).or_insert_with(|| PeerHistory {
                at: now,
                received: p.received,
                sent: p.sent,
                samples: VecDeque::with_capacity(HISTORY),
            });
            let dt = now.duration_since(h.at).as_secs_f32();
            if dt >= 1.0 {
                #[allow(clippy::cast_precision_loss)]
                let rate = |a: u64, b: u64| a.saturating_sub(b) as f32 / dt;
                let sample = Sample {
                    up: rate(p.sent.bytes, h.sent.bytes),
                    down: rate(p.received.bytes, h.received.bytes),
                    events: rate(
                        p.sent.messages() + p.received.messages(),
                        h.sent.messages() + h.received.messages(),
                    ),
                };
                if h.samples.len() == HISTORY {
                    h.samples.pop_front();
                }
                h.samples.push_back(sample);
                h.at = now;
                h.received = p.received;
                h.sent = p.sent;
            }
        }
        let alive: Vec<String> = stats.peers.iter().map(key).collect();
        self.history.retain(|k, _| alive.contains(k));
        self.stats = Some(stats);
        self.updated = Some(now);
    }

    /// The core stopped: nothing is live any more.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    fn last(&self, peer: &str) -> Sample {
        self.history
            .get(peer)
            .and_then(|h| h.samples.back().copied())
            .unwrap_or_default()
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, running: bool, layout: Option<&Layout>) {
        let p = theme::pal(ui);
        let Some(stats) = self.stats.clone() else {
            theme::card(ui, |ui| {
                theme::card_title(
                    ui,
                    tr("Nothing to show yet"),
                    Some(if running {
                        tr("Waiting for the first figures from the core…")
                    } else {
                        tr("Press Start on the home page to see live activity here.")
                    }),
                );
            });
            return;
        };
        let stale = self
            .updated
            .is_none_or(|t| t.elapsed() > Duration::from_secs(6));
        if stale {
            ui.label(egui::RichText::new(tr("No new figures for a few seconds.")).color(p.warning));
        }
        self.tiles(ui, &stats);
        ui.add_space(8.0);
        theme::card(ui, |ui| map(ui, &stats, layout));
        ui.add_space(8.0);
        if stats.peers.is_empty() {
            theme::card(ui, |ui| {
                theme::card_title(
                    ui,
                    tr("No computers connected yet"),
                    Some(tr("Each computer that connects gets a card here.")),
                );
            });
        }
        for peer in &stats.peers {
            let history: Vec<Sample> = self
                .history
                .get(&key(peer))
                .map(|h| h.samples.iter().copied().collect())
                .unwrap_or_default();
            theme::card(ui, |ui| peer_card(ui, &stats, peer, &history));
            ui.add_space(8.0);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(500));
    }

    fn tiles(&self, ui: &mut egui::Ui, stats: &Stats) {
        let total = |f: fn(&PeerStats) -> u64| stats.peers.iter().map(f).sum::<u64>();
        #[allow(clippy::cast_precision_loss)]
        let (sent, received) = (
            total(|p| p.sent.bytes) as f64,
            total(|p| p.received.bytes) as f64,
        );
        let (up, down) = stats.peers.iter().fold((0.0_f32, 0.0_f32), |(u, d), p| {
            let s = self.last(&key(p));
            (u + s.up, d + s.down)
        });
        let rtts: Vec<u32> = stats.peers.iter().filter_map(|p| p.rtt_ms).collect();
        let latency = if rtts.is_empty() {
            "—".to_owned()
        } else {
            let avg = rtts.iter().map(|&r| u64::from(r)).sum::<u64>() / rtts.len() as u64;
            millis(avg)
        };
        let cursor = match &stats.cursor {
            Some(c) => c.screen.clone(),
            None if stats.role == Role::Client => tr("Server").to_owned(),
            None => "—".to_owned(),
        };
        let connected = stats.peers.len().to_string();
        let tiles = [
            ("💻", tr("Connected"), connected, None),
            ("🖱", tr("Cursor on"), cursor, None),
            ("⏱", tr("Latency"), latency, None),
            (
                "↑",
                tr("Sent"),
                bytes(sent),
                Some(format!("{}/s", bytes(f64::from(up)))),
            ),
            (
                "↓",
                tr("Received"),
                bytes(received),
                Some(format!("{}/s", bytes(f64::from(down)))),
            ),
        ];
        let p = theme::pal(ui);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            for (icon, label, value, sub) in tiles {
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_min_width(130.0);
                        ui.vertical(|ui| {
                            ui.label(
                                egui::RichText::new(format!("{icon}  {}", label.to_uppercase()))
                                    .size(11.0)
                                    .color(p.dim)
                                    .family(theme::strong_family()),
                            );
                            ui.label(
                                egui::RichText::new(value)
                                    .size(20.0)
                                    .family(theme::strong_family()),
                            );
                            if let Some(sub) = sub {
                                ui.label(egui::RichText::new(sub).size(12.0).color(p.dim));
                            }
                        });
                    });
            }
        });
    }
}

/// One screen on the map.
struct Tile {
    name: String,
    column: f32,
    row: f32,
    width: i32,
    height: i32,
    connected: bool,
}

/// The screens as they are placed, the one with the cursor lit, and the
/// cursor at its place on it.
fn map(ui: &mut egui::Ui, stats: &Stats, layout: Option<&Layout>) {
    let p = theme::pal(ui);
    let subtitle = match &stats.cursor {
        Some(c) => format!("{}  ·  {}: {}, {}", c.screen, tr("cursor at"), c.x, c.y),
        None => tr("The cursor is on the server").to_owned(),
    };
    theme::card_title(ui, tr("Live map"), Some(&subtitle));

    let connected = |name: &str| {
        name.eq_ignore_ascii_case(&stats.name)
            || stats
                .peers
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(name))
    };
    let size_of = |name: &str| -> (i32, i32) {
        if name.eq_ignore_ascii_case(&stats.name) {
            (stats.width, stats.height)
        } else {
            stats
                .peers
                .iter()
                .find(|p| p.name.eq_ignore_ascii_case(name))
                .map_or((0, 0), |p| (p.width, p.height))
        }
    };
    let mut tiles = Vec::new();
    match (stats.role, layout) {
        (Role::Server, Some(layout)) => {
            for row in 0..layout.rows() {
                for column in 0..layout.columns() {
                    let name = layout.get(column, row);
                    if name.is_empty() {
                        continue;
                    }
                    let (width, height) = size_of(name);
                    #[allow(clippy::cast_precision_loss)]
                    tiles.push(Tile {
                        name: name.to_owned(),
                        column: column as f32,
                        row: row as f32,
                        width,
                        height,
                        connected: connected(name),
                    });
                }
            }
        }
        _ => {
            // A client knows only itself and the server.
            tiles.push(Tile {
                name: tr("Server").to_owned(),
                column: 0.0,
                row: 0.0,
                width: 0,
                height: 0,
                connected: !stats.peers.is_empty(),
            });
            tiles.push(Tile {
                name: stats.name.clone(),
                column: 1.0,
                row: 0.0,
                width: stats.width,
                height: stats.height,
                connected: true,
            });
        }
    }
    if tiles.is_empty() {
        return;
    }
    let min_c = tiles.iter().map(|t| t.column).fold(f32::MAX, f32::min);
    let max_c = tiles.iter().map(|t| t.column).fold(f32::MIN, f32::max);
    let min_r = tiles.iter().map(|t| t.row).fold(f32::MAX, f32::min);
    let max_r = tiles.iter().map(|t| t.row).fold(f32::MIN, f32::max);
    let (cols, rows) = (max_c - min_c + 1.0, max_r - min_r + 1.0);

    let width = ui.available_width();
    let cell_w = (width / cols).min(240.0);
    let cell_h = cell_w * 0.62;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, cell_h * rows + 8.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let origin = Pos2::new(rect.center().x - cell_w * cols / 2.0, rect.top() + 4.0);
    for t in &tiles {
        let cell = Rect::from_min_size(
            origin + Vec2::new((t.column - min_c) * cell_w, (t.row - min_r) * cell_h),
            Vec2::new(cell_w, cell_h),
        )
        .shrink(8.0);
        // The screen's own shape inside its cell, when known.
        #[allow(clippy::cast_precision_loss)]
        let screen = if t.width > 0 && t.height > 0 {
            let aspect = t.width as f32 / t.height as f32;
            let (mut w, mut h) = (cell.width(), cell.width() / aspect);
            if h > cell.height() {
                h = cell.height();
                w = h * aspect;
            }
            Rect::from_center_size(cell.center(), Vec2::new(w, h))
        } else {
            cell
        };
        let has_cursor = stats
            .cursor
            .as_ref()
            .map_or(stats.role == Role::Client && t.column == 0.0, |c| {
                c.screen.eq_ignore_ascii_case(&t.name)
            });
        let (fill, stroke) = if has_cursor {
            (
                p.accent.gamma_multiply(0.22),
                Stroke::new(2.0_f32, p.accent),
            )
        } else if t.connected {
            (
                p.raised,
                Stroke::new(1.0_f32, p.success.gamma_multiply(0.7)),
            )
        } else {
            (p.field, Stroke::new(1.0_f32, p.border))
        };
        painter.rect(
            screen,
            CornerRadius::same(10),
            fill,
            stroke,
            StrokeKind::Inside,
        );
        let label_color = if t.connected { p.text } else { p.dim };
        painter.text(
            screen.center_top() + Vec2::new(0.0, 14.0),
            egui::Align2::CENTER_CENTER,
            &t.name,
            egui::FontId::new(13.5, theme::strong_family()),
            label_color,
        );
        let detail = if !t.connected {
            tr("not connected").to_owned()
        } else if t.width > 0 {
            format!("{} × {}", t.width, t.height)
        } else {
            String::new()
        };
        painter.text(
            screen.center_bottom() - Vec2::new(0.0, 12.0),
            egui::Align2::CENTER_CENTER,
            detail,
            egui::FontId::proportional(11.5),
            p.dim,
        );
        if has_cursor {
            if let Some(c) = &stats.cursor {
                if t.width > 0 && t.height > 0 {
                    #[allow(clippy::cast_precision_loss)]
                    let at = Pos2::new(
                        screen.left()
                            + screen.width() * (c.x as f32 / t.width as f32).clamp(0.0, 1.0),
                        screen.top()
                            + screen.height() * (c.y as f32 / t.height as f32).clamp(0.0, 1.0),
                    );
                    painter.circle_filled(at, 9.0, p.accent.gamma_multiply(0.25));
                    painter.circle_filled(at, 4.5, p.accent);
                    painter.circle_stroke(at, 4.5, Stroke::new(1.5_f32, Color32::WHITE));
                }
            }
        }
    }
}

/// A connected computer: what it is, how it is reached, and what goes each
/// way.
fn peer_card(ui: &mut egui::Ui, stats: &Stats, peer: &PeerStats, history: &[Sample]) {
    let p = theme::pal(ui);
    let title = if peer.name.is_empty() {
        tr("Server").to_owned()
    } else {
        peer.name.clone()
    };
    let since = format!("{} {}", tr("connected for"), duration(peer.connected_secs));
    theme::card_title(ui, &title, Some(&since));
    ui.horizontal_wrapped(|ui| {
        let via = match peer.transport {
            Some(Transport::Bluetooth) => ("ᛒ", tr("Bluetooth")),
            _ => ("🌐", tr("Network")),
        };
        theme::chip(ui, via.0, via.1);
        theme::chip(ui, "📍", &peer.address);
        if peer.tls.is_empty() {
            theme::chip(ui, "⚠", tr("Not encrypted"));
        } else {
            theme::chip(ui, "🔒", &peer.tls);
        }
        theme::chip(
            ui,
            "⇄",
            &format!("{} 1.{}", tr("Protocol"), peer.protocol_minor),
        );
        if peer.width > 0 {
            theme::chip(ui, "🖥", &format!("{} × {}", peer.width, peer.height));
        }
        if let Some(rtt) = peer.rtt_ms {
            theme::chip(ui, "⏱", &millis(u64::from(rtt)));
        }
    });
    ui.add_space(6.0);

    // What went each way, by kind.
    let (to, from) = match stats.role {
        Role::Server => (tr("To it"), tr("From it")),
        Role::Client => (tr("To the server"), tr("From the server")),
    };
    egui::Grid::new(("traffic", &peer.address))
        .num_columns(3)
        .spacing([28.0, 6.0])
        .striped(true)
        .show(ui, |ui| {
            ui.label("");
            ui.label(egui::RichText::new(to).color(p.dim));
            ui.label(egui::RichText::new(from).color(p.dim));
            ui.end_row();
            let rows: [(&str, FlowField); 4] = [
                (tr("Mouse events"), |f| f.mouse),
                (tr("Key events"), |f| f.keys),
                (tr("Clipboard messages"), |f| f.clipboard),
                (tr("Other messages"), |f| f.other),
            ];
            for (label, get) in rows {
                ui.label(label);
                ui.label(get(&peer.sent).to_string());
                ui.label(get(&peer.received).to_string());
                ui.end_row();
            }
            ui.label(egui::RichText::new(tr("Data")).family(theme::strong_family()));
            #[allow(clippy::cast_precision_loss)]
            {
                ui.label(bytes(peer.sent.bytes as f64));
                ui.label(bytes(peer.received.bytes as f64));
            }
            ui.end_row();
        });

    ui.add_space(8.0);
    let last = history.last().copied().unwrap_or_default();
    ui.horizontal_wrapped(|ui| {
        legend(ui, p.accent, &format!("↑ {}/s", bytes(f64::from(last.up))));
        legend(
            ui,
            p.success,
            &format!("↓ {}/s", bytes(f64::from(last.down))),
        );
        ui.label(
            egui::RichText::new(format!("{:.0} {}", last.events, tr("messages/s"))).color(p.dim),
        );
    });
    graph(ui, history, p);
}

fn legend(ui: &mut egui::Ui, color: Color32, text: &str) {
    theme::dot(ui, color, 4.0);
    ui.label(egui::RichText::new(text).color(theme::pal(ui).text));
    ui.add_space(8.0);
}

/// The last minute of traffic, both ways, as two filled lines.
fn graph(ui: &mut egui::Ui, history: &[Sample], p: theme::Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 90.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(10), p.field);
    if history.len() < 2 {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            tr("The graph fills in over the first seconds"),
            egui::FontId::proportional(12.0),
            p.dim,
        );
        return;
    }
    let max = history
        .iter()
        .map(|s| s.up.max(s.down))
        .fold(1.0_f32, f32::max);
    let inner = rect.shrink2(Vec2::new(8.0, 10.0));
    #[allow(clippy::cast_precision_loss)]
    let point = |i: usize, v: f32| {
        Pos2::new(
            inner.right()
                - (HISTORY - 1 - (HISTORY - history.len() + i)) as f32 * inner.width()
                    / (HISTORY - 1) as f32,
            inner.bottom() - v / max * inner.height(),
        )
    };
    for (color, get) in [
        (p.success, (|s: &Sample| s.down) as fn(&Sample) -> f32),
        (p.accent, |s: &Sample| s.up),
    ] {
        let line: Vec<Pos2> = history
            .iter()
            .enumerate()
            .map(|(i, s)| point(i, get(s)))
            .collect();
        for w in line.windows(2) {
            let quad = vec![
                w[0],
                w[1],
                Pos2::new(w[1].x, inner.bottom()),
                Pos2::new(w[0].x, inner.bottom()),
            ];
            painter.add(egui::Shape::convex_polygon(
                quad,
                color.gamma_multiply(0.12),
                Stroke::NONE,
            ));
        }
        painter.add(egui::Shape::line(line, Stroke::new(1.8_f32, color)));
    }
    painter.text(
        rect.left_top() + Vec2::new(8.0, 6.0),
        egui::Align2::LEFT_TOP,
        format!("{}/s", bytes(f64::from(max))),
        egui::FontId::proportional(10.5),
        p.dim,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_durations_read_well() {
        assert_eq!(bytes(12.0), "12 B");
        assert_eq!(bytes(1_500.0), "1.5 KB");
        assert_eq!(bytes(340_000.0), "340 KB");
        assert_eq!(bytes(2_000_000.0), "2.0 MB");
        assert_eq!(duration(75), "1:15");
        assert_eq!(duration(3_723), "1:02:03");
    }

    #[test]
    fn rates_come_from_two_pictures() {
        let mut a = Activity::default();
        let mut s = Stats {
            peers: vec![PeerStats {
                name: "mac".into(),
                ..PeerStats::default()
            }],
            ..Stats::default()
        };
        a.on_stats(s.clone());
        // Pretend the first picture came a second ago.
        if let Some(h) = a.history.get_mut("mac") {
            h.at -= Duration::from_secs(1);
        }
        s.peers[0].sent.bytes = 1000;
        s.peers[0].sent.mouse = 10;
        a.on_stats(s.clone());
        let last = a.last("mac");
        assert!(last.up > 900.0 && last.up <= 1000.0, "{}", last.up);
        assert!(last.events > 9.0);
        // A computer that leaves loses its history.
        s.peers.clear();
        a.on_stats(s);
        assert!(a.history.is_empty());
    }
}
