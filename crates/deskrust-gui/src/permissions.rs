//! macOS lets an app move the mouse and type (Accessibility) or watch the
//! keyboard and mouse (Input Monitoring) only once the user allows it in
//! System Settings. Without it the events are dropped with no error, so
//! the home page shows what is missing, asks macOS for it, and opens the
//! right list. Nothing to do on other systems.
//!
//! The app is signed without an Apple certificate, so after an update
//! macOS may see a different app: the switch stays on but no longer
//! counts. The check then fails again and the card says what to do.

use eframe::egui;

#[derive(Debug, Default)]
pub(crate) struct Permissions {
    #[cfg(target_os = "macos")]
    mac: mac::State,
}

impl Permissions {
    /// On start, macOS is asked once for what every mode needs, so its own
    /// prompt appears and the app is listed in System Settings.
    pub(crate) fn new() -> Self {
        let this = Self::default();
        #[cfg(target_os = "macos")]
        mac::ask_at_start();
        this
    }

    /// A card on the home page while a permission the mode needs is
    /// missing; nothing otherwise.
    /// `remote`: remote control is on, so the screen must be recorded.
    #[allow(clippy::unused_self)] // state only on macOS
    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, server: bool, remote: bool) {
        #[cfg(target_os = "macos")]
        self.mac.ui(ui, server, remote);
        #[cfg(not(target_os = "macos"))]
        let _ = (ui, server, remote);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use crate::i18n::tr;
    use crate::theme;
    use eframe::egui;
    use objc2_core_graphics::{
        CGPreflightListenEventAccess, CGPreflightPostEventAccess, CGPreflightScreenCaptureAccess,
        CGRequestListenEventAccess, CGRequestPostEventAccess, CGRequestScreenCaptureAccess,
    };
    use std::time::{Duration, Instant};

    /// How often the page looks again, so the card goes away as soon as
    /// the permission is given.
    const CHECK_EVERY: Duration = Duration::from_secs(2);

    const ACCESSIBILITY_PANE: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";
    const INPUT_MONITORING_PANE: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent";
    const SCREEN_RECORDING_PANE: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

    pub(super) fn ask_at_start() {
        if !CGPreflightPostEventAccess() {
            let _ = CGRequestPostEventAccess();
        }
    }

    #[derive(Debug, Default)]
    pub(super) struct State {
        /// Accessibility: post mouse and keyboard events.
        post: bool,
        /// Input Monitoring: watch them (server).
        listen: bool,
        /// Screen Recording: let a trusted computer see the screen.
        record: bool,
        checked_at: Option<Instant>,
    }

    impl State {
        fn check(&mut self) {
            if self.checked_at.is_none_or(|t| t.elapsed() >= CHECK_EVERY) {
                self.post = CGPreflightPostEventAccess();
                self.listen = CGPreflightListenEventAccess();
                self.record = CGPreflightScreenCaptureAccess();
                self.checked_at = Some(Instant::now());
            }
        }

        pub(super) fn ui(&mut self, ui: &mut egui::Ui, server: bool, remote: bool) {
            self.check();
            ui.ctx().request_repaint_after(CHECK_EVERY);
            if self.post && (self.listen || !server) && (self.record || !remote) {
                return;
            }
            ui.add_space(8.0);
            theme::card(ui, |ui| {
                theme::card_title(
                    ui,
                    tr("macOS needs your permission"),
                    Some(tr(
                        "Until you allow it in System Settings, DeskRust Remote cannot control this Mac.",
                    )),
                );
                let asked = row(
                    ui,
                    self.post,
                    tr("Accessibility"),
                    tr("Lets the other computer's mouse and keyboard move this Mac."),
                    ACCESSIBILITY_PANE,
                );
                if asked {
                    let _ = CGRequestPostEventAccess();
                    self.checked_at = None;
                }
                if server {
                    ui.add_space(6.0);
                    let asked = row(
                        ui,
                        self.listen,
                        tr("Input Monitoring"),
                        tr("Lets this Mac share its own keyboard and mouse (server)."),
                        INPUT_MONITORING_PANE,
                    );
                    if asked {
                        let _ = CGRequestListenEventAccess();
                        self.checked_at = None;
                    }
                }
                if remote {
                    ui.add_space(6.0);
                    let asked = row(
                        ui,
                        self.record,
                        tr("Screen Recording"),
                        tr("Lets a trusted computer see this Mac's screen (remote control)."),
                        SCREEN_RECORDING_PANE,
                    );
                    if asked {
                        let _ = CGRequestScreenCaptureAccess();
                        self.checked_at = None;
                    }
                }
                ui.add_space(6.0);
                let p = theme::pal(ui);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(tr(
                            "After updating DeskRust Remote, remove it from these lists with the − button and add it again. Then stop and start it here.",
                        ))
                        .small()
                        .color(p.dim),
                    )
                    .wrap(),
                );
            });
        }
    }

    /// One permission: its state, what it is for, and the buttons. Returns
    /// true when "Ask macOS" was pressed.
    fn row(ui: &mut egui::Ui, given: bool, name: &str, what: &str, pane: &str) -> bool {
        let p = theme::pal(ui);
        let mut asked = false;
        ui.horizontal_wrapped(|ui| {
            let color = if given { p.success } else { p.warning };
            theme::dot(ui, color, 5.0);
            ui.label(egui::RichText::new(name).family(theme::strong_family()));
            if given {
                ui.label(egui::RichText::new(format!("✓ {}", tr("Allowed"))).color(p.success));
            } else {
                asked = theme::secondary_button(ui, tr("Ask macOS")).clicked();
                if theme::secondary_button(ui, tr("Open settings")).clicked() {
                    if let Err(e) = std::process::Command::new("/usr/bin/open")
                        .arg(pane)
                        .spawn()
                    {
                        log::warn!("cannot open System Settings: {e}");
                    }
                }
            }
        });
        ui.add(egui::Label::new(egui::RichText::new(what).small().color(p.dim)).wrap());
        asked
    }
}
