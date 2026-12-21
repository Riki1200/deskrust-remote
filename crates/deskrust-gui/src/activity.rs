//! The activity page: what is happening right now. Key figures, a live map
//! of the screens with the cursor on it, and for each connected computer
//! what goes each way (mouse, keyboard, clipboard), how fast, and over what.
//!
//! The core sends a picture about twice a second ([`Stats`]); rates come
//! from the difference between two pictures.

use crate::draw;
use crate::i18n::tr;
use crate::theme;
use deskrust_config::Layout;
use deskrust_ipc::{Flow, PeerStats, Role, Stats, Transport};
use deskrust_protocol::about::{About, Link, TYPING_CMD, TYPING_MAC, TYPING_OWN, TYPING_POS};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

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

    #[cfg(test)]
    fn last(&self, peer: &str) -> Sample {
        self.history
            .get(peer)
            .and_then(|h| h.samples.back().copied())
            .unwrap_or_default()
    }

    /// Whether some computer is connected right now.
    pub(crate) fn has_peers(&self) -> bool {
        self.stats.as_ref().is_some_and(|s| !s.peers.is_empty())
    }

    /// The connected computers as rows for the home page: a small drawing,
    /// what each one is and how it is reached. True when one was clicked.
    pub(crate) fn peer_rows(&self, ui: &mut egui::Ui) -> bool {
        let Some(stats) = &self.stats else {
            return false;
        };
        let p = theme::pal(ui);
        let time = ui.input(|i| i.time);
        let mut clicked = false;
        for peer in &stats.peers {
            let link = if peer.link == Link::Unknown && peer.transport == Some(Transport::Bluetooth)
            {
                Link::Bluetooth
            } else {
                peer.link
            };
            let row = egui::Frame::new()
                .fill(p.raised)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::new(64.0, 46.0), Sense::hover());
                        draw::computer(
                            ui.painter(),
                            rect,
                            draw::Machine {
                                about: peer.about.as_ref(),
                                width: peer.width,
                                height: peer.height,
                                cursor: None,
                                active: false,
                            },
                            p,
                            time,
                        );
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                egui::RichText::new(peer_title(peer))
                                    .family(theme::strong_family())
                                    .size(15.0),
                            );
                            let mut line = Vec::new();
                            if let Some(a) = peer.about.as_ref().filter(|a| !a.os.is_empty()) {
                                line.push(a.os.clone());
                            }
                            if peer.width > 0 {
                                line.push(format!("{} × {}", peer.width, peer.height));
                            }
                            if !line.is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(line.join(" · "))
                                            .size(12.5)
                                            .color(p.dim),
                                    )
                                    .truncate(),
                                );
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(egui::RichText::new("›").size(20.0).color(p.dim));
                            if let Some(b) = peer.about.as_ref().and_then(|a| a.battery) {
                                ui.label(egui::RichText::new(format!("{}%", b.percent)).size(13.0));
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::new(22.0, 12.0), Sense::hover());
                                draw::battery(ui.painter(), r, b, p);
                                ui.add_space(6.0);
                            }
                            if let Some(rtt) = peer.rtt_ms {
                                ui.label(
                                    egui::RichText::new(millis(u64::from(rtt)))
                                        .size(13.0)
                                        .color(p.dim),
                                );
                                ui.add_space(6.0);
                            }
                            ui.label(
                                egui::RichText::new(link_name(link, peer.transport)).size(13.0),
                            );
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
                            draw::link_icon(ui.painter(), r.center(), 16.0, link, p.accent);
                        });
                    });
                })
                .response
                .interact(Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tr("See the activity"));
            clicked |= row.clicked();
            ui.add_space(2.0);
        }
        // The rows draw computers; keep them current.
        ui.ctx().request_repaint_after(Duration::from_millis(1000));
        clicked
    }

    /// The samples of every connection added up, for the tiles' lines.
    fn totals(&self) -> Vec<Sample> {
        let longest = self
            .history
            .values()
            .map(|h| h.samples.len())
            .max()
            .unwrap_or(0);
        (0..longest)
            .map(|i| {
                let mut s = Sample::default();
                for h in self.history.values() {
                    // Align the ends: the newest samples line up.
                    if let Some(x) = (i + h.samples.len())
                        .checked_sub(longest)
                        .and_then(|j| h.samples.get(j))
                    {
                        s.up += x.up;
                        s.down += x.down;
                        s.events += x.events;
                    }
                }
                s
            })
            .collect()
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, running: bool, layout: Option<&Layout>) {
        let p = theme::pal(ui);
        let time = ui.input(|i| i.time);
        let Some(stats) = self.stats.clone() else {
            theme::card(ui, |ui| empty(ui, running, p, time));
            ui.ctx().request_repaint_after(Duration::from_millis(500));
            return;
        };
        let stale = self
            .updated
            .is_none_or(|t| t.elapsed() > Duration::from_secs(6));
        if stale {
            ui.label(egui::RichText::new(tr("No new figures for a few seconds.")).color(p.warning));
        }
        self.tiles(ui, &stats);
        ui.add_space(6.0);
        if stats.peers.is_empty() {
            theme::card(ui, |ui| {
                theme::card_title(
                    ui,
                    tr("No computers connected yet"),
                    Some(tr("Each computer that connects gets a card here.")),
                );
            });
            ui.add_space(8.0);
        }
        for peer in &stats.peers {
            let history: Vec<Sample> = self
                .history
                .get(&key(peer))
                .map(|h| h.samples.iter().copied().collect())
                .unwrap_or_default();
            theme::card(ui, |ui| connection_card(ui, &stats, peer, &history, time));
            ui.add_space(8.0);
        }
        theme::card(ui, |ui| map(ui, &stats, layout, time));
        // Smooth while something moves on screen; slow when idle.
        let moving = !stats.peers.is_empty() || stats.cursor.is_some();
        ui.ctx()
            .request_repaint_after(Duration::from_millis(if moving { 40 } else { 500 }));
    }

    fn tiles(&self, ui: &mut egui::Ui, stats: &Stats) {
        let p = theme::pal(ui);
        let total = |f: fn(&PeerStats) -> u64| stats.peers.iter().map(f).sum::<u64>();
        #[allow(clippy::cast_precision_loss)]
        let (sent, received) = (
            total(|p| p.sent.bytes) as f64,
            total(|p| p.received.bytes) as f64,
        );
        let history = self.totals();
        let last = history.last().copied().unwrap_or_default();
        let rtts: Vec<u32> = stats.peers.iter().filter_map(|p| p.rtt_ms).collect();
        let latency = if rtts.is_empty() {
            "—".to_owned()
        } else {
            let avg = rtts.iter().map(|&r| u64::from(r)).sum::<u64>() / rtts.len() as u64;
            millis(avg)
        };
        let cursor = match &stats.cursor {
            Some(c) => c.screen.clone(),
            None if stats.role == Role::Client => server_name(stats.peers.first()),
            None => "—".to_owned(),
        };
        let ups: Vec<f32> = history.iter().map(|s| s.up).collect();
        let downs: Vec<f32> = history.iter().map(|s| s.down).collect();
        let tiles: [Tile<'_>; 5] = [
            Tile {
                icon: "💻",
                color: p.success,
                label: tr("Connected"),
                value: stats.peers.len().to_string(),
                sub: None,
                line: None,
            },
            Tile {
                icon: "🖱",
                color: p.accent,
                label: tr("Cursor on"),
                value: cursor,
                sub: stats.cursor.as_ref().map(|c| {
                    let mut s = format!("{}, {}", c.x, c.y);
                    let list = if c.screen.eq_ignore_ascii_case(&stats.name) {
                        stats.about.as_ref()
                    } else {
                        stats
                            .peers
                            .iter()
                            .find(|p| p.name.eq_ignore_ascii_case(&c.screen))
                            .and_then(|p| p.about.as_ref())
                    }
                    .map_or(&[][..], |a| a.screens.as_slice());
                    if list.len() >= 2 {
                        if let Some((i, _)) = draw::monitor_at(list, (c.x, c.y)) {
                            s.push_str(&format!(" · {} {}/{}", tr("monitor"), i + 1, list.len()));
                        }
                    }
                    s
                }),
                line: None,
            },
            Tile {
                icon: "⏱",
                color: draw::KEYS,
                label: tr("Latency"),
                value: latency,
                sub: None,
                line: None,
            },
            Tile {
                icon: "↑",
                color: p.accent,
                label: tr("Sent"),
                value: bytes(sent),
                sub: Some(format!("{}/s", bytes(f64::from(last.up)))),
                line: Some(&ups),
            },
            Tile {
                icon: "↓",
                color: p.success,
                label: tr("Received"),
                value: bytes(received),
                sub: Some(format!("{}/s", bytes(f64::from(last.down)))),
                line: Some(&downs),
            },
        ];
        let width = ui.available_width();
        // Rows that come out even: 5, or 3 + 2, or 2 + 2 + 1.
        let per_row = if width >= 5.0 * 150.0 {
            5
        } else if width >= 3.0 * 150.0 {
            3
        } else {
            2
        };
        // A shorter last row is spread over the whole width: no hole.
        for row in tiles.chunks(per_row) {
            ui.columns(row.len(), |cols| {
                for (col, t) in cols.iter_mut().zip(row) {
                    tile(col, t, p);
                }
            });
            ui.add_space(2.0);
        }
    }
}

/// A key figure.
struct Tile<'a> {
    icon: &'static str,
    color: Color32,
    label: &'a str,
    value: String,
    sub: Option<String>,
    /// The last minute, drawn under the value.
    line: Option<&'a [f32]>,
}

fn tile(ui: &mut egui::Ui, t: &Tile<'_>, p: theme::Palette) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(112.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::hover());
                ui.painter()
                    .circle_filled(r.center(), 13.0, t.color.gamma_multiply(0.16));
                ui.painter().text(
                    r.center(),
                    egui::Align2::CENTER_CENTER,
                    t.icon,
                    egui::FontId::proportional(13.0),
                    t.color,
                );
                ui.label(
                    egui::RichText::new(t.label.to_uppercase())
                        .size(11.0)
                        .color(p.dim)
                        .family(theme::strong_family()),
                );
            });
            // Long names get a smaller size before they are cut.
            let size = if t.value.chars().count() > 9 {
                17.0
            } else {
                21.0
            };
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&t.value)
                        .size(size)
                        .family(theme::strong_family()),
                )
                .truncate(),
            );
            if let Some(sub) = &t.sub {
                ui.add_space(-6.0);
                ui.label(egui::RichText::new(sub).size(12.0).color(p.dim));
            }
            if let Some(line) = t.line {
                sparkline(ui, line, t.color);
            }
        });
}

/// A small line of the last minute.
fn sparkline(ui: &mut egui::Ui, values: &[f32], color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 22.0), Sense::hover());
    if values.len() < 2 {
        return;
    }
    let max = values.iter().copied().fold(1.0_f32, f32::max);
    #[allow(clippy::cast_precision_loss)]
    let points: Vec<Pos2> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            Pos2::new(
                rect.right() - (values.len() - 1 - i) as f32 * rect.width() / (HISTORY - 1) as f32,
                rect.bottom() - v / max * rect.height(),
            )
        })
        .collect();
    area(ui.painter(), &points, rect.bottom(), color, 0.22);
    ui.painter()
        .add(egui::Shape::line(points, Stroke::new(1.5_f32, color)));
}

/// The area under a line, fading towards the bottom.
fn area(painter: &egui::Painter, points: &[Pos2], bottom: f32, color: Color32, alpha: f32) {
    let mut mesh = egui::Mesh::default();
    for pt in points {
        mesh.colored_vertex(*pt, color.gamma_multiply(alpha));
        mesh.colored_vertex(Pos2::new(pt.x, bottom), color.gamma_multiply(0.0));
    }
    #[allow(clippy::cast_possible_truncation)]
    for s in 0..(points.len().saturating_sub(1) as u32) {
        let a = s * 2;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 1, a + 3, a + 2);
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// Before the first figures: two quiet computers and how to start.
fn empty(ui: &mut egui::Ui, running: bool, p: theme::Palette, time: f64) {
    let width = ui.available_width();
    let dev_w = (width * 0.22).min(150.0);
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(width, draw::height_for(dev_w) + 8.0),
        Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    let left = Rect::from_center_size(
        rect.center() - Vec2::new(dev_w * 1.1, 0.0),
        Vec2::new(dev_w, draw::height_for(dev_w)),
    );
    let right = Rect::from_center_size(
        rect.center() + Vec2::new(dev_w * 1.1, 0.0),
        Vec2::new(dev_w, draw::height_for(dev_w)),
    );
    let quiet = draw::Machine {
        about: None,
        width: 0,
        height: 0,
        cursor: None,
        active: false,
    };
    let a = draw::computer(&painter, left, quiet, p, time);
    let b = draw::computer(&painter, right, quiet, p, time);
    painter.extend(egui::Shape::dashed_line(
        &[
            Pos2::new(a.right() + 14.0, a.center().y),
            Pos2::new(b.left() - 14.0, b.center().y),
        ],
        Stroke::new(1.5_f32, p.border),
        6.0,
        5.0,
    ));
    ui.vertical_centered(|ui| {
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
}

/// The server's name on a client: what it says, or just "Server".
fn server_name(peer: Option<&PeerStats>) -> String {
    peer.and_then(|p| p.about.as_ref())
        .map(|a| a.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| tr("Server").to_owned())
}

/// A peer's title: its screen name, or the server's.
fn peer_title(peer: &PeerStats) -> String {
    if peer.name.is_empty() {
        server_name(Some(peer))
    } else {
        peer.name.clone()
    }
}

/// What a link is called.
fn link_name(link: Link, transport: Option<Transport>) -> &'static str {
    match link {
        Link::WiFi => tr("Wi-Fi"),
        Link::Ethernet => tr("Cable"),
        Link::Bluetooth => tr("Bluetooth"),
        Link::Usb => tr("USB"),
        Link::Vpn => tr("VPN"),
        Link::Loopback => tr("Same computer"),
        Link::Unknown if transport == Some(Transport::Bluetooth) => tr("Bluetooth"),
        Link::Unknown => tr("Network"),
    }
}

/// A row with a small drawing on the left and text.
fn icon_row(ui: &mut egui::Ui, text: &str, paint: impl FnOnce(&egui::Painter, Rect)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (r, _) = ui.allocate_exact_size(Vec2::new(18.0, 16.0), Sense::hover());
        paint(ui.painter(), r);
        ui.label(egui::RichText::new(text).size(13.0));
    });
}

/// What a computer is: system, desktop, screens, battery, link.
fn facts(
    ui: &mut egui::Ui,
    title: &str,
    about: Option<&About>,
    size: (i32, i32),
    link: (Link, &str, Option<Transport>),
    cursor: Option<(i32, i32)>,
    p: theme::Palette,
) {
    ui.spacing_mut().item_spacing.y = 5.0;
    ui.label(
        egui::RichText::new(title)
            .family(theme::strong_family())
            .size(15.0),
    );
    let Some(a) = about else {
        if size.0 > 0 {
            icon_row(ui, &format!("{} × {}", size.0, size.1), |pt, r| {
                pt.rect_stroke(
                    r.shrink2(Vec2::new(1.0, 3.0)),
                    CornerRadius::same(2),
                    Stroke::new(1.3_f32, p.dim),
                    StrokeKind::Inside,
                );
            });
        }
        ui.label(
            egui::RichText::new(tr(
                "It does not say more: it runs Deskflow or an older DeskRust Remote.",
            ))
            .size(12.5)
            .color(p.dim),
        );
        return;
    };
    if !a.os.is_empty() {
        let tint = draw::system_color(a.system, p);
        icon_row(ui, &a.os, |pt, r| {
            pt.circle_filled(r.center(), 5.0, tint);
        });
    }
    if !a.desktop.is_empty() {
        ui.label(egui::RichText::new(&a.desktop).size(12.5).color(p.dim));
    }
    let (w, h) = if a.width > 0 {
        (a.width, a.height)
    } else {
        size
    };
    if w > 0 {
        let mut screens = format!("{w} × {h}");
        if a.monitors > 1 {
            screens.push_str(&format!(" · {} {}", a.monitors, tr("monitors")));
        }
        icon_row(ui, &screens, |pt, r| {
            pt.rect_stroke(
                r.shrink2(Vec2::new(1.0, 3.0)),
                CornerRadius::same(2),
                Stroke::new(1.3_f32, p.dim),
                StrokeKind::Inside,
            );
        });
    }
    monitor_rows(ui, &a.screens, cursor, p);
    if let Some(b) = a.battery {
        let state = if b.charging {
            tr("charging")
        } else if b.plugged {
            tr("plugged in")
        } else {
            tr("on battery")
        };
        icon_row(ui, &format!("{}% · {state}", b.percent), |pt, r| {
            draw::battery(pt, r.shrink2(Vec2::new(0.0, 3.5)), b, p);
        });
    }
    let (kind, iface, transport) = link;
    let mut via = link_name(kind, transport).to_owned();
    if !iface.is_empty() && kind != Link::Loopback {
        via.push_str(&format!(" · {iface}"));
    }
    icon_row(ui, &via, |pt, r| {
        draw::link_icon(pt, r.center(), 15.0, kind, p.dim);
    });
    keyboard_rows(ui, a, p);
    if !a.app.is_empty() {
        ui.label(
            egui::RichText::new(format!("DeskRust Remote {}", a.app))
                .size(12.0)
                .color(p.dim),
        );
    }
}

/// The keyboard layout, and on a client how it types the server's keys.
fn keyboard_rows(ui: &mut egui::Ui, a: &About, p: theme::Palette) {
    if a.keyboard.is_empty() && a.typing.is_empty() {
        return;
    }
    let name = if a.keyboard.is_empty() {
        tr("Keyboard").to_owned()
    } else {
        a.keyboard.clone()
    };
    icon_row(ui, &name, |pt, r| {
        let body = Rect::from_center_size(r.center(), Vec2::new(16.0, 10.0));
        pt.rect_stroke(
            body,
            CornerRadius::same(2),
            Stroke::new(1.3_f32, p.dim),
            StrokeKind::Inside,
        );
        for row in 0..2 {
            for col in 0..4 {
                #[allow(clippy::cast_precision_loss)]
                let at =
                    body.left_top() + Vec2::new(3.5 + col as f32 * 3.0, 3.5 + row as f32 * 3.0);
                pt.circle_filled(at, 0.8, p.dim);
            }
        }
    });
    if !a.typing.is_empty() {
        let mut text = if a.typing.starts_with(TYPING_OWN) {
            tr("Types the server's keys with its own layout")
        } else {
            tr("Types the characters the server sends")
        }
        .to_owned();
        let modifiers = if a.typing.ends_with(TYPING_CMD) {
            Some(tr("Ctrl works as Command"))
        } else if a.typing.ends_with(TYPING_POS) {
            Some(tr("By position, like a Mac keyboard"))
        } else if a.typing.ends_with(TYPING_MAC) {
            Some(tr("As this Mac's settings say"))
        } else {
            None
        };
        if let Some(m) = modifiers {
            text.push_str(" · ");
            text.push_str(m);
        }
        ui.label(egui::RichText::new(text).size(12.5).color(p.dim));
    }
}

/// Whether two layout names are the same layout, loosely: "Spanish (Latin
/// American)" and "Latin American" are; "ABC", "US" and "English (US)" are.
fn same_layout(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let n: String = s
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let n = n.strip_prefix("english").map(str::to_owned).unwrap_or(n);
        if n == "abc" { "us".to_owned() } else { n }
    };
    let (a, b) = (norm(a), norm(b));
    if a.is_empty() || b.is_empty() {
        return true;
    }
    a == b || a.contains(&b) || b.contains(&a)
}

/// The client types the server's keys with its own layout, and the two
/// layouts differ: say what that means, once per connection card.
fn layout_hint(ui: &mut egui::Ui, server: &About, client: &About, p: theme::Palette) {
    if !client.typing.starts_with(TYPING_OWN)
        || server.keyboard.is_empty()
        || client.keyboard.is_empty()
        || same_layout(&server.keyboard, &client.keyboard)
    {
        return;
    }
    egui::Frame::new()
        .fill(p.warning.gamma_multiply(0.1))
        .stroke(Stroke::new(1.0_f32, p.warning.gamma_multiply(0.5)))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                egui::RichText::new(tr("The keyboard layouts differ"))
                    .family(theme::strong_family())
                    .color(p.warning),
            );
            ui.label(
                egui::RichText::new(format!(
                    "{}: {}  ·  {}: {}",
                    server.name, server.keyboard, client.name, client.keyboard
                ))
                .size(12.5),
            );
            ui.label(
                egui::RichText::new(tr(
                    "Each key types what the layout of the computer with the cursor says. To type what is printed on the keys, choose the same layout on both computers.",
                ))
                .size(12.5)
                .color(p.dim),
            );
        });
}

/// One line per monitor when there are several: number, size, the main
/// one, and the one the cursor is on.
fn monitor_rows(
    ui: &mut egui::Ui,
    list: &[deskrust_protocol::about::Monitor],
    cursor: Option<(i32, i32)>,
    p: theme::Palette,
) {
    if list.len() < 2 {
        return;
    }
    let lit = cursor
        .and_then(|c| draw::monitor_at(list, c))
        .map(|(i, _)| i);
    for (i, m) in list.iter().enumerate() {
        let on = lit == Some(i);
        let mut text = format!("{} {} · {} × {}", tr("Monitor"), i + 1, m.width, m.height);
        if m.main {
            text.push_str(&format!(" · {}", tr("main")));
        }
        if on {
            text.push_str(&format!(" · {}", tr("cursor here")));
        }
        icon_row(ui, &text, |pt, r| {
            let c = r.center();
            pt.circle_filled(c, 7.0, if on { p.accent } else { p.raised });
            pt.circle_stroke(
                c,
                7.0,
                Stroke::new(1.0_f32, if on { p.accent } else { p.border }),
            );
            pt.text(
                c,
                egui::Align2::CENTER_CENTER,
                (i + 1).to_string(),
                egui::FontId::new(9.5, theme::strong_family()),
                if on { Color32::WHITE } else { p.text },
            );
        });
    }
}

/// One connection: the two computers and the link between them, what each
/// one is, and what goes each way.
fn connection_card(
    ui: &mut egui::Ui,
    stats: &Stats,
    peer: &PeerStats,
    history: &[Sample],
    time: f64,
) {
    let p = theme::pal(ui);
    let title = peer_title(peer);
    let last = history.last().copied().unwrap_or_default();
    theme::sides(
        ui,
        |ui| {
            ui.vertical(|ui| {
                theme::card_title(
                    ui,
                    &title,
                    Some(&format!(
                        "{} {}",
                        tr("connected for"),
                        duration(peer.connected_secs)
                    )),
                );
            });
        },
        |ui| {
            let color = if peer.transport == Some(Transport::Bluetooth) {
                p.accent
            } else {
                p.success
            };
            theme::pill(ui, color, link_name(peer.link, peer.transport));
        },
    );

    // The two computers and the wire.
    let me_name = stats.name.clone();
    let cursor_on = |name: &str| {
        stats
            .cursor
            .as_ref()
            .filter(|c| c.screen.eq_ignore_ascii_case(name) && !name.is_empty())
            .map(|c| (c.x, c.y))
    };
    let my_cursor = cursor_on(&me_name);
    let their_cursor = if peer.name.is_empty() {
        None
    } else {
        cursor_on(&peer.name)
    };
    // On a client the cursor is on the server whenever it is not here.
    let they_have_it =
        their_cursor.is_some() || (stats.role == Role::Client && stats.cursor.is_none());
    let width = ui.available_width();
    let dev_w = (width * 0.3).clamp(90.0, 220.0);
    let dev_h = draw::height_for(dev_w);
    // Several monitors side by side get more room, within reason.
    let side_w = |about: Option<&About>| (dev_w * draw::wide_factor(about)).min(width * 0.4);
    let (left_w, right_w) = (side_w(stats.about.as_ref()), side_w(peer.about.as_ref()));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, dev_h + 16.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let left = Rect::from_min_size(
        rect.left_top() + Vec2::new(4.0, 8.0),
        Vec2::new(left_w, dev_h),
    );
    let right = Rect::from_min_size(
        Pos2::new(rect.right() - right_w - 4.0, rect.top() + 8.0),
        Vec2::new(right_w, dev_h),
    );
    let mine = draw::computer(
        &painter,
        left,
        draw::Machine {
            about: stats.about.as_ref(),
            width: stats.width,
            height: stats.height,
            cursor: my_cursor,
            active: my_cursor.is_some(),
        },
        p,
        time,
    );
    let theirs = draw::computer(
        &painter,
        right,
        draw::Machine {
            about: peer.about.as_ref(),
            width: peer.width,
            height: peer.height,
            cursor: their_cursor,
            active: they_have_it,
        },
        p,
        time,
    );
    let y = (mine.center().y + theirs.center().y) / 2.0;
    let from = Pos2::new(left.right() + 12.0, y);
    let to = Pos2::new(right.left() - 12.0, y);
    if to.x - from.x > 60.0 {
        draw::wire(
            &painter,
            draw::Wire {
                from,
                to,
                link: if peer.link == Link::Unknown && peer.transport == Some(Transport::Bluetooth)
                {
                    Link::Bluetooth
                } else {
                    peer.link
                },
                up: last.up,
                down: last.down,
            },
            p,
            time,
        );
        let mid = from + (to - from) / 2.0;
        let latency = peer
            .rtt_ms
            .map_or_else(|| "—".to_owned(), |r| millis(u64::from(r)));
        painter.text(
            mid - Vec2::new(0.0, 26.0),
            egui::Align2::CENTER_BOTTOM,
            latency,
            egui::FontId::new(14.0, theme::strong_family()),
            p.text,
        );
        let (tls, color) = if peer.tls.is_empty() {
            (tr("Not encrypted").to_owned(), p.warning)
        } else {
            (peer.tls.replace("TLSv", "TLS "), p.success)
        };
        let galley = painter.layout_no_wrap(tls, egui::FontId::proportional(12.0), color);
        let text_w = galley.size().x + 16.0;
        let at = mid + Vec2::new(-text_w / 2.0, 26.0);
        draw::lock(
            &painter,
            at + Vec2::new(6.0, 7.0),
            12.0,
            !peer.tls.is_empty(),
            color,
        );
        painter.galley(at + Vec2::new(16.0, 0.0), galley, color);
    }

    ui.add_space(4.0);
    let mine_title = format!("{} · {}", stats.name, tr("This computer"));
    let my_link = (peer.link, peer.interface.as_str(), peer.transport);
    let their_link = peer
        .about
        .as_ref()
        .map_or((Link::Unknown, "", peer.transport), |a| {
            (a.link, a.interface.as_str(), peer.transport)
        });
    let me = |ui: &mut egui::Ui| {
        facts(
            ui,
            &mine_title,
            stats.about.as_ref(),
            (stats.width, stats.height),
            my_link,
            my_cursor,
            p,
        );
    };
    let them = |ui: &mut egui::Ui| {
        facts(
            ui,
            &title,
            peer.about.as_ref(),
            (peer.width, peer.height),
            their_link,
            their_cursor,
            p,
        );
    };
    if theme::is_narrow(ui) {
        me(ui);
        ui.separator();
        them(ui);
    } else {
        ui.columns(2, |cols| {
            me(&mut cols[0]);
            cols[1].with_layout(egui::Layout::top_down(egui::Align::Max), |ui| them(ui));
        });
    }
    let (server, client) = match stats.role {
        Role::Server => (stats.about.as_ref(), peer.about.as_ref()),
        Role::Client => (peer.about.as_ref(), stats.about.as_ref()),
    };
    if let (Some(s), Some(c)) = (server, client) {
        ui.add_space(6.0);
        layout_hint(ui, s, c, p);
    }

    ui.add_space(10.0);
    theme::overline(ui, tr("Traffic"));
    let (to_label, from_label) = match stats.role {
        Role::Server => (tr("To it"), tr("From it")),
        Role::Client => (tr("To the server"), tr("From the server")),
    };
    let rings = |ui: &mut egui::Ui| {
        ui.horizontal(|ui| {
            ring_with_caption(ui, &peer.sent, to_label, p);
            ring_with_caption(ui, &peer.received, from_label, p);
        });
    };
    if width < 640.0 {
        rings(ui);
        legend_row(ui, p, last);
        graph(ui, history, p);
    } else {
        ui.horizontal_top(|ui| {
            rings(ui);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                legend_row(ui, p, last);
                graph(ui, history, p);
            });
        });
    }
}

/// A ring of what went one way, by kind, with its total.
fn ring_with_caption(ui: &mut egui::Ui, flow: &Flow, caption: &str, p: theme::Palette) {
    ui.vertical(|ui| {
        ui.set_width(118.0);
        let (rect, response) = ui.allocate_exact_size(Vec2::new(118.0, 104.0), Sense::hover());
        let kinds: [(Color32, u64, &str); 4] = [
            (p.accent, flow.mouse, tr("Mouse")),
            (draw::KEYS, flow.keys, tr("Keys")),
            (p.warning, flow.clipboard, tr("Clipboard")),
            (p.dim, flow.other, tr("Other")),
        ];
        let parts: Vec<(Color32, u64)> = kinds.iter().map(|(c, v, _)| (*c, *v)).collect();
        draw::ring(
            ui.painter(),
            rect.center(),
            46.0,
            &parts,
            &count(flow.messages()),
            p,
        );
        response.on_hover_ui(|ui| {
            for (color, v, name) in kinds {
                ui.horizontal(|ui| {
                    theme::dot(ui, color, 4.0);
                    ui.label(format!("{name}: {v}"));
                });
            }
        });
        ui.vertical_centered(|ui| {
            ui.label(egui::RichText::new(caption).size(12.5).color(p.dim));
            #[allow(clippy::cast_precision_loss)]
            ui.label(
                egui::RichText::new(bytes(flow.bytes as f64))
                    .size(13.0)
                    .family(theme::strong_family()),
            );
        });
    });
}

/// `950`, `12.3k`, `4.5M`.
fn count(n: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let v = n as f64;
    if n < 1_000 {
        n.to_string()
    } else if n < 1_000_000 {
        format!("{:.1}k", v / 1e3)
    } else {
        format!("{:.1}M", v / 1e6)
    }
}

fn legend_row(ui: &mut egui::Ui, p: theme::Palette, last: Sample) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (color, name) in [
            (p.accent, tr("Mouse")),
            (draw::KEYS, tr("Keys")),
            (p.warning, tr("Clipboard")),
            (p.dim, tr("Other")),
        ] {
            theme::dot(ui, color, 4.0);
            ui.label(egui::RichText::new(name).size(12.5).color(p.dim));
            ui.add_space(6.0);
        }
    });
    ui.horizontal_wrapped(|ui| {
        legend(ui, p.accent, &format!("↑ {}/s", bytes(f64::from(last.up))));
        legend(
            ui,
            p.success,
            &format!("↓ {}/s", bytes(f64::from(last.down))),
        );
        ui.label(
            egui::RichText::new(format!("{:.0} {}", last.events, tr("messages/s")))
                .size(12.5)
                .color(p.dim),
        );
    });
}

fn legend(ui: &mut egui::Ui, color: Color32, text: &str) {
    theme::dot(ui, color, 4.0);
    ui.label(egui::RichText::new(text).size(12.5));
    ui.add_space(8.0);
}

/// The last minute of traffic, both ways, as two lines over fading areas.
fn graph(ui: &mut egui::Ui, history: &[Sample], p: theme::Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 104.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(12), p.field);
    let inner = rect.shrink2(Vec2::new(10.0, 12.0));
    for i in 1..4 {
        #[allow(clippy::cast_precision_loss)]
        let y = inner.top() + inner.height() * i as f32 / 4.0;
        painter.extend(egui::Shape::dashed_line(
            &[Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)],
            Stroke::new(1.0_f32, p.border),
            4.0,
            4.0,
        ));
    }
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
    #[allow(clippy::cast_precision_loss)]
    let point = |i: usize, v: f32| {
        Pos2::new(
            inner.right() - (history.len() - 1 - i) as f32 * inner.width() / (HISTORY - 1) as f32,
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
        area(&painter, &line, inner.bottom(), color, 0.3);
        if let Some(end) = line.last() {
            painter.circle_filled(*end, 3.0, color);
        }
        painter.add(egui::Shape::line(line, Stroke::new(2.0_f32, color)));
    }
    painter.text(
        rect.left_top() + Vec2::new(10.0, 6.0),
        egui::Align2::LEFT_TOP,
        format!("{}/s", bytes(f64::from(max))),
        egui::FontId::proportional(10.5),
        p.dim,
    );
    painter.text(
        rect.right_top() + Vec2::new(-10.0, 6.0),
        egui::Align2::RIGHT_TOP,
        tr("last minute"),
        egui::FontId::proportional(10.5),
        p.dim,
    );
}

/// One screen on the map.
struct Spot<'a> {
    name: String,
    column: f32,
    row: f32,
    width: i32,
    height: i32,
    connected: bool,
    about: Option<&'a About>,
}

/// The screens as they are placed, drawn as computers, the one with the
/// cursor lit and the cursor on it.
fn map(ui: &mut egui::Ui, stats: &Stats, layout: Option<&Layout>, time: f64) {
    let p = theme::pal(ui);
    let peer_of = |name: &str| {
        stats
            .peers
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
    };
    let about_of = |name: &str| {
        if name.eq_ignore_ascii_case(&stats.name) {
            stats.about.as_ref()
        } else {
            peer_of(name).and_then(|p| p.about.as_ref())
        }
    };
    let subtitle = match &stats.cursor {
        Some(c) => {
            let mut s = format!("{}  ·  {}: {}, {}", c.screen, tr("cursor at"), c.x, c.y);
            let list = about_of(&c.screen).map_or(&[][..], |a| a.screens.as_slice());
            if list.len() >= 2 {
                if let Some((i, _)) = draw::monitor_at(list, (c.x, c.y)) {
                    s.push_str(&format!(
                        "  ·  {} {} {} {}",
                        tr("monitor"),
                        i + 1,
                        tr("of"),
                        list.len()
                    ));
                }
            }
            s
        }
        None => tr("The cursor is on the server").to_owned(),
    };
    theme::card_title(ui, tr("Live map"), Some(&subtitle));
    let mut spots = Vec::new();
    match (stats.role, layout) {
        (Role::Server, Some(layout)) => {
            for row in 0..layout.rows() {
                for column in 0..layout.columns() {
                    let name = layout.get(column, row);
                    if name.is_empty() {
                        continue;
                    }
                    let me = name.eq_ignore_ascii_case(&stats.name);
                    let peer = peer_of(name);
                    let (width, height, about) = if me {
                        (stats.width, stats.height, stats.about.as_ref())
                    } else {
                        peer.map_or((0, 0, None), |p| (p.width, p.height, p.about.as_ref()))
                    };
                    #[allow(clippy::cast_precision_loss)]
                    spots.push(Spot {
                        name: name.to_owned(),
                        column: column as f32,
                        row: row as f32,
                        width,
                        height,
                        connected: me || peer.is_some(),
                        about,
                    });
                }
            }
        }
        _ => {
            // A client knows only itself and the server.
            let server = stats.peers.first();
            spots.push(Spot {
                name: server_name(server),
                column: 0.0,
                row: 0.0,
                width: server.map_or(0, |s| s.width),
                height: server.map_or(0, |s| s.height),
                connected: server.is_some(),
                about: server.and_then(|s| s.about.as_ref()),
            });
            spots.push(Spot {
                name: stats.name.clone(),
                column: 1.0,
                row: 0.0,
                width: stats.width,
                height: stats.height,
                connected: true,
                about: stats.about.as_ref(),
            });
        }
    }
    if spots.is_empty() {
        return;
    }
    let min_c = spots.iter().map(|t| t.column).fold(f32::MAX, f32::min);
    let max_c = spots.iter().map(|t| t.column).fold(f32::MIN, f32::max);
    let min_r = spots.iter().map(|t| t.row).fold(f32::MAX, f32::min);
    let max_r = spots.iter().map(|t| t.row).fold(f32::MIN, f32::max);
    let (cols, rows) = (max_c - min_c + 1.0, max_r - min_r + 1.0);

    let width = ui.available_width();
    let cell_w = (width / cols).min(230.0);
    let cell_h = draw::height_for(cell_w) + 34.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, cell_h * rows + 8.0), Sense::hover());
    let painter = ui.painter_at(rect);
    let origin = Pos2::new(rect.center().x - cell_w * cols / 2.0, rect.top() + 4.0);
    for t in &spots {
        let cell = Rect::from_min_size(
            origin + Vec2::new((t.column - min_c) * cell_w, (t.row - min_r) * cell_h),
            Vec2::new(cell_w, cell_h),
        )
        .shrink(10.0);
        let device = Rect::from_min_size(cell.min, Vec2::new(cell.width(), cell.height() - 30.0));
        let has_cursor = stats.cursor.as_ref().map_or(
            stats.role == Role::Client && t.column == 0.0 && t.connected,
            |c| c.screen.eq_ignore_ascii_case(&t.name),
        );
        let cursor = stats
            .cursor
            .as_ref()
            .filter(|_| has_cursor)
            .map(|c| (c.x, c.y));
        if t.connected {
            draw::computer(
                &painter,
                device,
                draw::Machine {
                    about: t.about,
                    width: t.width,
                    height: t.height,
                    cursor,
                    active: has_cursor,
                },
                p,
                time,
            );
        } else {
            let screen = Rect::from_center_size(
                device.center(),
                Vec2::new(device.width(), device.width() / 1.6).min(device.size()),
            );
            painter.rect_stroke(
                screen.shrink(4.0),
                CornerRadius::same(8),
                Stroke::new(1.0_f32, p.border),
                StrokeKind::Inside,
            );
            painter.extend(egui::Shape::dashed_line(
                &[
                    screen.shrink(14.0).left_top(),
                    screen.shrink(14.0).right_bottom(),
                ],
                Stroke::new(1.0_f32, p.border),
                4.0,
                4.0,
            ));
        }
        painter.text(
            Pos2::new(cell.center().x, device.bottom() + 6.0),
            egui::Align2::CENTER_TOP,
            &t.name,
            egui::FontId::new(13.5, theme::strong_family()),
            if t.connected { p.text } else { p.dim },
        );
        let monitors = t.about.map_or(0, |a| a.screens.len());
        let detail = if !t.connected {
            tr("not connected").to_owned()
        } else if monitors >= 2 {
            format!("{monitors} {} · {} × {}", tr("monitors"), t.width, t.height)
        } else if t.width > 0 {
            format!("{} × {}", t.width, t.height)
        } else {
            String::new()
        };
        painter.text(
            Pos2::new(cell.center().x, device.bottom() + 23.0),
            egui::Align2::CENTER_TOP,
            detail,
            egui::FontId::proportional(11.5),
            p.dim,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_compare_loosely() {
        assert!(same_layout("Spanish (Latin American)", "Latin American"));
        assert!(same_layout("English (US)", "ABC"));
        assert!(same_layout("English (US)", "US"));
        assert!(!same_layout("Spanish (Latin American)", "Spanish ISO"));
        assert!(!same_layout("German", "French"));
    }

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
