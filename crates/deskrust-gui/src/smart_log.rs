//! The log page: the core's output, easier to read. Lines can be filtered
//! by level and searched, repeats fold into one line with a count, and
//! known problems are recognised and explained with what to do about them.

use crate::i18n::tr;
use crate::theme;
use eframe::egui;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    Debug,
    Info,
    Warning,
    Error,
}

/// One line taken apart: `[time] LEVEL: message`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry<'a> {
    pub(crate) time: &'a str,
    pub(crate) level: Level,
    pub(crate) message: &'a str,
}

pub(crate) fn parse(line: &str) -> Entry<'_> {
    let (time, rest) = match line.strip_prefix('[').and_then(|l| l.split_once("] ")) {
        Some((t, r)) => (t, r),
        None => ("", line),
    };
    let levels = [
        ("ERROR: ", Level::Error),
        ("FATAL: ", Level::Error),
        ("WARNING: ", Level::Warning),
        ("NOTE: ", Level::Info),
        ("INFO: ", Level::Info),
        ("DEBUG: ", Level::Debug),
        ("DEBUG1: ", Level::Debug),
        ("DEBUG2: ", Level::Debug),
    ];
    for (prefix, level) in levels {
        if let Some(message) = rest.strip_prefix(prefix) {
            return Entry {
                time,
                level,
                message,
            };
        }
    }
    Entry {
        time,
        level: Level::Info,
        message: rest,
    }
}

/// A known problem: how to spot it and what to say.
struct Rule {
    /// Any of these, case ignored, in a warning or an error.
    needles: &'static [&'static str],
    title: &'static str,
    advice: &'static str,
}

const RULES: &[Rule] = &[
    Rule {
        needles: &[
            "no route to host",
            "host is down",
            "os error 113",
            "os error 64",
            "os error 65",
        ],
        title: "The other computer cannot be reached",
        advice: "Both computers must be on the same network, and the router must let them see each other: turn off \"AP isolation\" or \"client isolation\" in it, or use a cable, a hotspot or Bluetooth. On a Mac, also allow Local Network for DeskRust Remote.",
    },
    Rule {
        needles: &[
            "connection refused",
            "os error 111",
            "os error 61",
            "os error 10061",
        ],
        title: "Nothing answers on the server",
        advice: "Press Start on the server, check that both use the same port (24800 by default) and that the server's firewall lets it in.",
    },
    Rule {
        needles: &[
            "timed out",
            "os error 110",
            "os error 60",
            "did not finish the handshake",
        ],
        title: "The server takes too long to answer",
        advice: "A firewall may be dropping the connection, or the address may be wrong. Check the server's address and its firewall.",
    },
    Rule {
        needles: &["is not trusted", "fingerprint"],
        title: "A computer with an unknown signature",
        advice: "Compare the signature (the QR code on the home page) on both computers. If they match, trust it when asked.",
    },
    Rule {
        needles: &["accessibility"],
        title: "macOS has not given the permission to control this Mac",
        advice: "Quit the app, run `tccutil reset Accessibility io.github.riki1200.deskrust-remote` in Terminal, open the app, allow it in System Settings → Privacy & Security → Accessibility, then quit and open it again.",
    },
    Rule {
        needles: &["is dead", "not responding"],
        title: "The connection went silent",
        advice: "The other computer stopped answering: it may have gone to sleep, or the Wi-Fi is weak. It reconnects by itself when it is back.",
    },
    Rule {
        needles: &[
            "pointer barriers",
            "input capture",
            "the desktop refused",
            "remote desktop",
        ],
        title: "The desktop does not let this computer share its mouse",
        advice: "Accept the desktop's sharing prompt when it appears, then stop and start the server. On GNOME, the cursor crosses only at the edges next to a connected computer.",
    },
    Rule {
        needles: &[
            "bluetooth is off",
            "bluetooth service is not running",
            "no bluetooth adapter",
            "bluetooth is not available",
        ],
        title: "Bluetooth is not ready",
        advice: "Turn Bluetooth on and pair the computers in the system settings. The network keeps working meanwhile.",
    },
    Rule {
        needles: &[
            "unknown client",
            "not in the layout",
            "unrecognised",
            "unrecognized",
        ],
        title: "A computer is not in the layout",
        advice: "Open Screens on the server and add a screen with exactly the name the other computer uses.",
    },
    Rule {
        needles: &["exceeds limit", "clipboard of", "clipboard from"],
        title: "Something copied was too large to share",
        advice: "The clipboard limit is 3 MB by default. Raise it in Screens → options, or share large files another way.",
    },
    Rule {
        needles: &[
            "address already in use",
            "os error 98",
            "os error 48",
            "os error 10048",
        ],
        title: "The port is already in use",
        advice: "Another copy of DeskRust Remote (or Deskflow) is running. Close it, or choose another port in Settings.",
    },
    Rule {
        needles: &["is already running", "did not stop"],
        title: "DeskRust Remote is already running",
        advice: "Another copy is already sharing on this computer. Close the other window (look in the tray too), then press Start here. If none is open, end the leftover program: pkill -f deskrust-remote-core (Mac or Linux) or Task Manager (Windows).",
    },
    Rule {
        needles: &["incompatible version", "different protocol"],
        title: "The versions do not match",
        advice: "Install the same version of DeskRust Remote on both computers.",
    },
];

/// A recognised problem and how often it showed up.
struct Insight {
    rule: &'static Rule,
    count: usize,
    last_time: String,
    level: Level,
}

fn insights(log: &VecDeque<String>) -> Vec<Insight> {
    let mut found: Vec<Insight> = Vec::new();
    for line in log {
        let e = parse(line);
        if e.level < Level::Warning {
            continue;
        }
        let lower = e.message.to_lowercase();
        let Some(rule) = RULES
            .iter()
            .find(|r| r.needles.iter().any(|n| lower.contains(n)))
        else {
            continue;
        };
        match found.iter_mut().find(|i| std::ptr::eq(i.rule, rule)) {
            Some(i) => {
                i.count += 1;
                e.time.clone_into(&mut i.last_time);
                i.level = i.level.max(e.level);
            }
            None => found.push(Insight {
                rule,
                count: 1,
                last_time: e.time.to_owned(),
                level: e.level,
            }),
        }
    }
    found
}

/// `2026-12-19T06:56:50.357Z` → `06:56:50`.
fn short_time(t: &str) -> &str {
    t.split_once('T')
        .map_or(t, |(_, rest)| rest.get(..8).unwrap_or(rest))
}

/// A shown line: time of its last repeat, level, message, repeats.
type Shown<'a> = (&'a str, Level, &'a str, usize);

/// Fold a line into what is shown when it repeats the last one, or the
/// one before in a two-line cycle ("connecting…", "failed…", again and
/// again). Returns whether it was folded.
fn fold<'a>(shown: &mut [Shown<'a>], time: &'a str, level: Level, message: &'a str) -> bool {
    let n = shown.len();
    if let Some(last) = shown.last_mut() {
        if last.2 == message && last.1 == level {
            last.0 = time;
            last.3 += 1;
            return true;
        }
    }
    if n >= 2 {
        let (a, b) = (shown[n - 2], shown[n - 1]);
        if a.2 == message && a.1 == level && a.3 == b.3 {
            shown[n - 2].0 = time;
            shown[n - 2].3 += 1;
            return true;
        }
    }
    false
}

#[derive(Debug)]
pub(crate) struct LogView {
    min_level: Level,
    search: String,
    group: bool,
}

impl Default for LogView {
    fn default() -> Self {
        Self {
            min_level: Level::Info,
            search: String::new(),
            group: true,
        }
    }
}

impl LogView {
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, log: &mut VecDeque<String>) {
        let p = theme::pal(ui);
        let found = insights(log);
        if !found.is_empty() {
            theme::card(ui, |ui| {
                theme::card_title(
                    ui,
                    tr("What the log says"),
                    Some(tr(
                        "Problems recognised in the log, and what to do about them",
                    )),
                );
                for i in &found {
                    let color = if i.level == Level::Error {
                        p.danger
                    } else {
                        p.warning
                    };
                    egui::Frame::new()
                        .fill(color.gamma_multiply(0.10))
                        .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
                        .corner_radius(egui::CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new("⚠").color(color));
                                ui.label(
                                    egui::RichText::new(tr(i.rule.title))
                                        .family(theme::strong_family()),
                                );
                                let when = format!(
                                    "×{}  ·  {} {}",
                                    i.count,
                                    tr("last at"),
                                    short_time(&i.last_time)
                                );
                                ui.label(egui::RichText::new(when).small().color(p.dim));
                            });
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(tr(i.rule.advice)).color(p.text),
                                )
                                .wrap(),
                            );
                        });
                    ui.add_space(4.0);
                }
            });
            ui.add_space(8.0);
        }

        let cleared = theme::card(ui, |ui| {
            let (_, (clear, copy)) = theme::sides(
                ui,
                |ui| {
                    ui.vertical(|ui| {
                        theme::card_title(
                            ui,
                            tr("Log"),
                            Some(tr("What the core is doing, newest at the bottom")),
                        );
                    });
                },
                |ui| {
                    let clear = theme::secondary_button(ui, tr("Clear")).clicked();
                    let copy = theme::secondary_button(ui, &format!("🗐  {}", tr("Copy"))).clicked();
                    (clear, copy)
                },
            );

            // Filters.
            let count = |l: Level| log.iter().filter(|x| parse(x).level == l).count();
            let (warnings, errors) = (count(Level::Warning), count(Level::Error));
            ui.horizontal_wrapped(|ui| {
                let levels = [
                    (Level::Debug, tr("Everything").to_owned()),
                    (Level::Info, tr("Normal").to_owned()),
                    (
                        Level::Warning,
                        format!("{} ({})", tr("Problems"), warnings + errors),
                    ),
                    (Level::Error, format!("{} ({errors})", tr("Errors"))),
                ];
                for (level, label) in levels {
                    if ui
                        .selectable_label(self.min_level == level, label)
                        .clicked()
                    {
                        self.min_level = level;
                    }
                }
                ui.separator();
                ui.checkbox(&mut self.group, tr("Fold repeats"));
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(format!("🔍  {}", tr("Search the log")))
                    .desired_width(f32::INFINITY),
            );
            ui.add_space(4.0);

            // The lines that pass, with repeats folded.
            let needle = self.search.trim().to_lowercase();
            let mut shown: Vec<Shown<'_>> = Vec::new();
            for line in log.iter().filter(|_| !clear) {
                let e = parse(line);
                if e.level < self.min_level
                    || (!needle.is_empty() && !line.to_lowercase().contains(&needle))
                {
                    continue;
                }
                if self.group && fold(&mut shown, e.time, e.level, e.message) {
                    continue;
                }
                shown.push((e.time, e.level, e.message, 1));
            }

            if copy {
                let text: Vec<String> = shown
                    .iter()
                    .map(|(t, _, m, n)| {
                        if *n > 1 {
                            format!("[{t}] {m} (×{n})")
                        } else {
                            format!("[{t}] {m}")
                        }
                    })
                    .collect();
                ui.ctx().copy_text(text.join("\n"));
            }

            egui::Frame::new()
                .fill(p.field)
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let height = (ui.ctx().screen_rect().height() - 300.0).max(240.0);
                    egui::ScrollArea::both()
                        .stick_to_bottom(true)
                        .auto_shrink([false, false])
                        .max_height(height)
                        .show_rows(
                            ui,
                            ui.text_style_height(&egui::TextStyle::Monospace),
                            shown.len(),
                            |ui, rows| {
                                for (time, level, message, n) in &shown[rows] {
                                    let (tag, color) = match level {
                                        Level::Error => ("ERR ", p.danger),
                                        Level::Warning => ("WARN", p.warning),
                                        Level::Info => ("INFO", p.dim),
                                        Level::Debug => ("DBG ", p.dim),
                                    };
                                    let text_color = if *level >= Level::Warning {
                                        color
                                    } else {
                                        p.text
                                    };
                                    let font = egui::TextStyle::Monospace.resolve(ui.style());
                                    let format = |c: egui::Color32| egui::TextFormat {
                                        font_id: font.clone(),
                                        color: c,
                                        ..Default::default()
                                    };
                                    let mut job = egui::text::LayoutJob::default();
                                    job.append(short_time(time), 0.0, format(p.dim));
                                    job.append(tag, 10.0, format(color));
                                    if *n > 1 {
                                        job.append(&format!("×{n}"), 10.0, format(p.accent));
                                    }
                                    job.append(message, 10.0, format(text_color));
                                    ui.add(egui::Label::new(job).extend());
                                }
                            },
                        );
                    if shown.is_empty() {
                        let text = if log.is_empty() {
                            tr("Nothing yet")
                        } else {
                            tr("No line matches")
                        };
                        ui.label(egui::RichText::new(text).color(p.dim));
                    }
                });
            clear
        });
        if cleared {
            log.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_taken_apart() {
        let e = parse("[2026-12-19T06:56:50.357Z] WARNING: failed to connect");
        assert_eq!(e.level, Level::Warning);
        assert_eq!(e.message, "failed to connect");
        assert_eq!(short_time(e.time), "06:56:50");
        let plain = parse("something else");
        assert_eq!(
            (plain.level, plain.message),
            (Level::Info, "something else")
        );
    }

    #[test]
    fn known_problems_are_recognised_once_each() {
        let log: VecDeque<String> = [
            "[2026-12-19T01:00:00.000Z] WARNING: failed to connect to server: network error: No route to host (os error 113)",
            "[2026-12-19T01:00:05.000Z] WARNING: failed to connect to server: network error: No route to host (os error 113)",
            "[2026-12-19T01:00:06.000Z] INFO: no route to host is only a note here",
            "[2026-12-19T01:00:07.000Z] ERROR: cannot listen: Address already in use (os error 98)",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let found = insights(&log);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].count, 2);
        assert_eq!(short_time(&found[0].last_time), "01:00:05");
        assert_eq!(found[1].level, Level::Error);
    }

    #[test]
    fn repeats_and_two_line_cycles_fold() {
        let mut shown: Vec<Shown<'_>> = Vec::new();
        for (t, m) in [
            ("1", "a"),
            ("2", "a"),
            ("3", "b"),
            ("4", "c"),
            ("5", "b"),
            ("6", "c"),
            ("7", "b"),
            ("8", "c"),
        ] {
            if !fold(&mut shown, t, Level::Info, m) {
                shown.push((t, Level::Info, m, 1));
            }
        }
        let got: Vec<(&str, usize)> = shown.iter().map(|s| (s.2, s.3)).collect();
        assert_eq!(got, vec![("a", 2), ("b", 3), ("c", 3)]);
    }

    #[test]
    fn every_rule_has_a_needle() {
        for r in RULES {
            assert!(!r.needles.is_empty());
            assert!(r.needles.iter().all(|n| *n == n.to_lowercase()));
        }
    }
}
