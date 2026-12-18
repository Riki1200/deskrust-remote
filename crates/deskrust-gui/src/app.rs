//! The main window (C++ `MainWindow`).

use crate::core::{CoreProcess, Event, Mode};
use crate::i18n::tr;
use crate::layout_editor::{self, LayoutEditor};
use crate::settings_page::{self, SettingsPage};
use crate::tray::{self, Tray};
use crate::trust::{self, Side};
use deskrust_config::layout::options_section;
use deskrust_config::server_config::is_valid_screen_name;
use deskrust_config::settings::{ComputerSettings, clean_computer_name};
use deskrust_config::{Layout, Settings, SettingsEditor, edit_settings_file};
use deskrust_ipc::{ConnectionRefusal, ConnectionState, CoreEvent};
use deskrust_net::Fingerprint;
use eframe::egui;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

const LOG_LINES: usize = 5000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum StartPage {
    #[default]
    Main,
    Screens,
    Settings,
}

/// Command-line options.
#[derive(Debug, Clone)]
pub(crate) struct Options {
    pub(crate) dry_run: bool,
    pub(crate) page: StartPage,
    pub(crate) screenshot: Option<PathBuf>,
    pub(crate) screenshot_delay: f32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dry_run: false,
            page: StartPage::Main,
            screenshot: None,
            screenshot_delay: 3.0,
        }
    }
}

#[derive(Debug)]
struct Screenshot {
    path: PathBuf,
    at: std::time::Instant,
    requested: bool,
}

/// Save egui's screenshot as a PNG.
fn save_png(image: &egui::ColorImage, path: &std::path::Path) -> Result<(), String> {
    let [w, h] = image.size;
    let raw: Vec<u8> = image
        .pixels
        .iter()
        .flat_map(|c| c.to_srgba_unmultiplied())
        .collect();
    let buf = image::RgbaImage::from_raw(w as u32, h as u32, raw)
        .ok_or_else(|| "bad screenshot size".to_owned())?;
    buf.save_with_format(path, image::ImageFormat::Png)
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(Debug, Default)]
struct Status {
    running: bool,
    stopping: bool,
    state: Option<ConnectionState>,
    tls: Option<String>,
    clients: Vec<String>,
    retry_in: Option<u32>,
}

#[derive(Debug)]
enum Page {
    Main,
    Layout(Box<LayoutEditor>),
    Settings(Box<SettingsPage>),
}

#[derive(Debug)]
struct TrustPrompt {
    fp: Fingerprint,
    side: Side,
}

pub(crate) struct App {
    settings_path: PathBuf,
    settings: Settings,
    mode: Mode,
    computer_name: String,
    remote_host: String,
    core: CoreProcess,
    events: Receiver<Event>,
    tray_actions: Receiver<tray::Action>,
    tray: Option<Tray>,
    status: Status,
    log: VecDeque<String>,
    page: Page,
    trust_prompt: Option<TrustPrompt>,
    unknown_client: Option<String>,
    error: Option<String>,
    notice: Option<String>,
    own_fingerprint: Result<Fingerprint, String>,
    local_ip: Option<std::net::IpAddr>,
    restart_when_stopped: bool,
    quitting: bool,
    last_tray_state: Option<(bool, String)>,
    screenshot: Option<Screenshot>,
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("App")
            .field("settings_path", &self.settings_path)
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

/// The address other computers reach this one at: the source address of
/// the default route. Connecting a UDP socket sends nothing; 192.0.2.1 is a
/// documentation address, so no real host is involved.
fn local_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    socket
        .local_addr()
        .ok()
        .map(|a| a.ip())
        .filter(|ip| !ip.is_unspecified())
}

fn load_settings(path: &std::path::Path) -> Settings {
    Settings::load(path).unwrap_or_else(|e| {
        log::warn!("cannot read {}: {e}", path.display());
        Settings::parse("")
    })
}

impl App {
    pub(crate) fn new(
        cc: &eframe::CreationContext<'_>,
        settings_path: PathBuf,
        imported: Option<PathBuf>,
        opts: Options,
    ) -> Self {
        let settings = load_settings(&settings_path);
        let ctx = cc.egui_ctx.clone();
        let wake: crate::core::Waker = Arc::new(move || ctx.request_repaint());
        let (events_tx, events) = channel();
        let core = match CoreProcess::new(events_tx, Arc::clone(&wake)) {
            Ok(mut c) => {
                c.dry_run = opts.dry_run;
                c
            }
            Err(e) => panic!("cannot start the async runtime: {e}"),
        };
        let (tray_tx, tray_actions) = channel();
        let tray = tray::create(core.runtime(), tray_tx, wake);
        let mode = match settings.value("core/coreMode").map(|v| v.as_int()) {
            Some(1) => Mode::Client,
            _ => Mode::Server,
        };
        let has_mode = matches!(
            settings.value("core/coreMode").map(|v| v.as_int()),
            Some(1 | 2)
        );
        let own_fingerprint = if settings.security().tls_enabled {
            trust::own_fingerprint(&settings)
        } else {
            Err(String::new())
        };
        let mut app = Self {
            computer_name: settings.computer_name(),
            remote_host: settings.client().remote_host,
            mode,
            settings,
            settings_path,
            core,
            events,
            tray_actions,
            tray,
            status: Status::default(),
            log: VecDeque::new(),
            page: Page::Main,
            trust_prompt: None,
            unknown_client: None,
            error: None,
            notice: None,
            own_fingerprint,
            // Never in a screenshot: it may end up in public documentation.
            local_ip: if opts.screenshot.is_some() {
                None
            } else {
                local_ip()
            },
            restart_when_stopped: false,
            quitting: false,
            last_tray_state: None,
            screenshot: opts.screenshot.map(|path| Screenshot {
                path,
                at: std::time::Instant::now()
                    + std::time::Duration::from_secs_f32(opts.screenshot_delay),
                requested: false,
            }),
        };
        if let Some(from) = imported {
            app.push_log(format!(
                "[gui] copied the Deskflow settings from {} to {}",
                from.display(),
                app.settings_path.display()
            ));
        }
        let autostart = app
            .settings
            .value("gui/startCoreWithGui")
            .is_none_or(|v| v.as_bool());
        if autostart && has_mode {
            app.start();
        }
        match opts.page {
            StartPage::Main => {}
            StartPage::Screens => app.open_layout(),
            StartPage::Settings => {
                app.page = Page::Settings(Box::new(SettingsPage::new(&app.settings)));
            }
        }
        app
    }

    fn reload(&mut self) {
        self.settings = load_settings(&self.settings_path);
    }

    fn side(&self) -> Side {
        match self.mode {
            Mode::Server => Side::Clients,
            Mode::Client => Side::Servers,
        }
    }

    fn push_log(&mut self, line: String) {
        if self.log.len() >= LOG_LINES {
            self.log.pop_front();
        }
        self.log.push_back(line);
    }

    /// Save the main window's fields. A new computer name also renames
    /// this computer in the server layout, as C++ `updateServerName`.
    fn save_form(&mut self) -> Result<(), String> {
        let name = clean_computer_name(self.computer_name.trim());
        if !is_valid_screen_name(&name) {
            return Err(format!("{}: {name}", tr("The computer name is not valid")));
        }
        self.computer_name = name.clone();
        let old_name = self.settings.computer_name();
        let mut layout = Layout::load(&self.settings, &old_name);
        let old_computer = self
            .settings
            .computers()
            .into_iter()
            .find(|c| c.name.eq_ignore_ascii_case(&old_name));
        let renamed = !old_name.eq_ignore_ascii_case(&name);
        if renamed {
            if let Some((c, r)) = layout.position(&old_name) {
                layout.set(c, r, &name);
            }
        }
        let mode = self.mode;
        let remote = self.remote_host.trim().to_owned();
        edit_settings_file(&self.settings_path, |ed| {
            ed.set("core/computerName", name.as_str());
            ed.set(
                "core/coreMode",
                match mode {
                    Mode::Client => 1i64,
                    Mode::Server => 2,
                },
            );
            ed.set("client/remoteHost", remote.as_str());
            if renamed {
                layout.save(ed);
                ed.remove_group(&format!("computer_{old_name}"));
                let mut c = old_computer.unwrap_or_else(|| ComputerSettings::new(&name));
                c.name = name.clone();
                c.save(ed);
            }
        })
        .map_err(|e| format!("{}: {e}", tr("Cannot save the settings")))?;
        self.reload();
        Ok(())
    }

    /// Write the server configuration file from the stored layout, as C++
    /// `CoreProcess::persistServerConfig`. Computers without a settings
    /// group get one with the defaults, so the core knows them.
    fn write_server_config(&mut self) -> Result<(), String> {
        let server = self.settings.server();
        if server.external_config {
            return Ok(());
        }
        let Some(path) = self.settings.server_config_file() else {
            return Err(tr("Cannot save the settings").to_owned());
        };
        let name = self.settings.computer_name();
        let layout = Layout::load(&self.settings, &name);
        let known: Vec<String> = self
            .settings
            .computers()
            .into_iter()
            .map(|c| c.name.to_lowercase())
            .collect();
        let missing: Vec<String> = layout
            .names()
            .filter(|n| !known.contains(&n.to_lowercase()))
            .map(str::to_owned)
            .collect();
        let stored_layout = self.settings.value("internalConfig/screens/size").is_some();
        if !missing.is_empty() || !stored_layout {
            edit_settings_file(&self.settings_path, |ed| {
                if !stored_layout {
                    layout.save(ed);
                }
                for n in &missing {
                    ComputerSettings::new(n).save(ed);
                }
            })
            .map_err(|e| format!("{}: {e}", tr("Cannot save the settings")))?;
            self.reload();
        }
        let options = std::fs::read_to_string(&path)
            .map(|t| options_section(&t))
            .unwrap_or_default();
        write_file(&path, &layout.server_config_text(&options))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn start(&mut self) {
        self.error = None;
        self.notice = None;
        if self.core.is_running() {
            return;
        }
        if let Err(e) = self.save_form() {
            self.error = Some(e);
            return;
        }
        if self.mode == Mode::Client && self.remote_host.trim().is_empty() {
            self.error = Some(tr("Enter the server address first").to_owned());
            return;
        }
        if self.mode == Mode::Server {
            if let Err(e) = self.write_server_config() {
                self.error = Some(e);
                return;
            }
        }
        if self.settings.security().tls_enabled {
            self.own_fingerprint = trust::own_fingerprint(&self.settings);
        }
        match self.core.start(self.mode, &self.settings_path) {
            Ok(()) => {
                self.status = Status {
                    running: true,
                    ..Status::default()
                };
            }
            Err(e) => self.error = Some(format!("{}: {e}", tr("Cannot start the core"))),
        }
    }

    fn stop(&mut self) {
        if self.core.is_running() {
            self.status.stopping = true;
            self.core.stop();
        }
    }

    fn restart(&mut self) {
        if self.core.is_running() {
            self.restart_when_stopped = true;
            self.stop();
        } else if self.status.running {
            // still stopping: start when it is gone
            self.restart_when_stopped = true;
        } else {
            self.start();
        }
    }

    fn handle_events(&mut self) {
        while let Ok(ev) = self.events.try_recv() {
            match ev {
                Event::Log(line) => self.push_log(line),
                Event::Exited { code, requested } => {
                    self.core.exited();
                    self.status = Status::default();
                    if !requested {
                        let code = code.map_or_else(|| "-".to_owned(), |c| c.to_string());
                        self.error = Some(format!(
                            "{} ({} {code})",
                            tr("The core process stopped unexpectedly"),
                            tr("exit code")
                        ));
                    }
                    if std::mem::take(&mut self.restart_when_stopped) && !self.quitting {
                        self.start();
                    }
                }
                Event::Core(ev) => self.handle_core_event(ev),
            }
        }
    }

    fn handle_core_event(&mut self, ev: CoreEvent) {
        match ev {
            CoreEvent::ConnectionState(s) => {
                self.status.state = Some(s);
                if s == ConnectionState::Connected {
                    self.status.retry_in = None;
                }
                if s == ConnectionState::Disconnected {
                    self.status.tls = None;
                }
            }
            CoreEvent::RetryIn(secs) => self.status.retry_in = Some(secs),
            CoreEvent::SecureSocket(v) => self.status.tls = Some(v),
            CoreEvent::ConnectedClients(names) => self.status.clients = names,
            CoreEvent::ConnectionRefused(reason) => {
                let why = match reason {
                    ConnectionRefusal::IncompatibleVersion => tr("the versions are not compatible"),
                    ConnectionRefusal::AlreadyConnected => {
                        tr("a computer with this name is already connected")
                    }
                    ConnectionRefusal::UnknownClient => tr(
                        "the server does not know this computer: add it to the server's screen layout",
                    ),
                    ConnectionRefusal::ProtocolError => tr("protocol error"),
                };
                self.notice = Some(format!("{}: {why}", tr("The server refused this computer")));
            }
            CoreEvent::MissingKeyboardLayouts(list) => {
                if !list.is_empty() {
                    self.notice = Some(format!(
                        "{}: {list}",
                        tr("Keyboard layouts missing on this computer")
                    ));
                }
            }
            CoreEvent::PeerFingerprint(hex) => {
                let sec = self.settings.security();
                if !sec.tls_enabled || !sec.check_peer_fingerprints || self.trust_prompt.is_some() {
                    return;
                }
                let side = self.side();
                if let Some(fp) = trust::parse_hex(&hex) {
                    if !trust::is_trusted(&self.settings, side, &fp) {
                        self.trust_prompt = Some(TrustPrompt { fp, side });
                    }
                }
            }
            CoreEvent::UnrecognisedClient(name) => {
                if self.unknown_client.is_none() && is_valid_screen_name(&name) {
                    self.unknown_client = Some(name);
                }
            }
            CoreEvent::Bye | CoreEvent::Other(_) => {}
        }
    }

    fn handle_tray(&mut self, ctx: &egui::Context) {
        while let Ok(a) = self.tray_actions.try_recv() {
            match a {
                tray::Action::Show => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
                tray::Action::Start => self.start(),
                tray::Action::Stop => self.stop(),
                tray::Action::Quit => {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    fn status_text(&self) -> String {
        let s = &self.status;
        if !s.running {
            return tr("Not running").to_owned();
        }
        if s.stopping {
            return tr("Stopping…").to_owned();
        }
        let mut text = match s.state {
            None => tr("Starting…").to_owned(),
            Some(ConnectionState::Disconnected) => tr("Disconnected").to_owned(),
            Some(ConnectionState::Connecting) => tr("Connecting…").to_owned(),
            Some(ConnectionState::Connected) => tr("Connected").to_owned(),
            Some(ConnectionState::Listening) => tr("Waiting for clients").to_owned(),
        };
        if let (Some(secs), Some(ConnectionState::Disconnected | ConnectionState::Connecting)) =
            (s.retry_in, s.state)
        {
            text.push_str(&format!(
                " · {} {secs} {}",
                tr("Retrying in"),
                tr("seconds")
            ));
        }
        text
    }

    fn update_tray(&mut self) {
        let Some(tray) = &self.tray else { return };
        let state = (self.core.is_running(), self.status_text());
        if self.last_tray_state.as_ref() != Some(&state) {
            tray.update(state.0, state.1.clone());
            self.last_tray_state = Some(state);
        }
    }

    fn main_page(&mut self, ui: &mut egui::Ui) {
        let running = self.core.is_running();
        ui.heading(deskrust_config::settings::APP_NAME);
        ui.add_space(4.0);

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.strong(tr("This computer"));
            egui::Grid::new("this-computer")
                .num_columns(2)
                .show(ui, |ui| {
                    ui.label(tr("Computer name"));
                    ui.add_enabled(
                        !running,
                        egui::TextEdit::singleline(&mut self.computer_name),
                    );
                    ui.end_row();
                    if let Some(ip) = self.local_ip {
                        ui.label(tr("IP address of this computer"));
                        ui.horizontal(|ui| {
                            ui.monospace(ip.to_string());
                            if ui.small_button(tr("Copy")).clicked() {
                                ui.ctx().copy_text(ip.to_string());
                            }
                        });
                        ui.end_row();
                    }
                });
            if let Ok(fp) = &self.own_fingerprint {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.label(tr("Certificate fingerprint"));
                    if ui.small_button(tr("Copy")).clicked() {
                        ui.ctx().copy_text(fp.to_hex(true));
                    }
                });
                ui.add(
                    egui::Label::new(egui::RichText::new(fp.to_hex(true)).monospace().small())
                        .wrap(),
                );
            }
            if let Err(e) = &self.own_fingerprint {
                if !e.is_empty() {
                    ui.colored_label(ui.visuals().warn_fg_color, e);
                }
            }
        });

        ui.add_space(6.0);
        ui.add_enabled_ui(!running, |ui| {
            ui.radio_value(
                &mut self.mode,
                Mode::Server,
                tr("Share this computer's keyboard and mouse (server)"),
            );
            ui.radio_value(
                &mut self.mode,
                Mode::Client,
                tr("Use another computer's keyboard and mouse (client)"),
            );
        });
        ui.add_space(4.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            match self.mode {
                Mode::Server => {
                    if ui.button(tr("Configure screens…")).clicked() {
                        self.open_layout();
                    }
                    let clients = if self.status.clients.is_empty() {
                        tr("none").to_owned()
                    } else {
                        self.status.clients.join(", ")
                    };
                    ui.label(format!("{}: {clients}", tr("Connected computers")));
                }
                Mode::Client => {
                    ui.horizontal(|ui| {
                        ui.label(tr("Server address"));
                        ui.add_enabled(
                            !running,
                            egui::TextEdit::singleline(&mut self.remote_host)
                                .hint_text(tr("Host name or IP address of the server")),
                        );
                    });
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if running {
                if ui.button(tr("Stop")).clicked() {
                    self.stop();
                }
                if ui.button(tr("Restart")).clicked() {
                    self.restart();
                }
            } else {
                let can_start = !self.status.running;
                if ui
                    .add_enabled(can_start, egui::Button::new(tr("Start")))
                    .clicked()
                {
                    self.start();
                }
            }
            if ui.button(tr("Settings…")).clicked() {
                self.page = Page::Settings(Box::new(SettingsPage::new(&self.settings)));
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(self.status_text());
            if self.status.running {
                match &self.status.tls {
                    Some(v) => ui.weak(format!("· {} {v}", tr("Encrypted with"))),
                    None if !self.settings.security().tls_enabled => {
                        ui.weak(format!("· {}", tr("Not encrypted")))
                    }
                    None => ui.weak(""),
                };
            }
        });
        if let Some(e) = self.error.clone() {
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().error_fg_color, e);
                if ui.small_button(tr("Dismiss")).clicked() {
                    self.error = None;
                }
            });
        }
        if let Some(n) = self.notice.clone() {
            ui.horizontal(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, n);
                if ui.small_button(tr("Dismiss")).clicked() {
                    self.notice = None;
                }
            });
        }
    }

    fn open_layout(&mut self) {
        if let Err(e) = self.save_form() {
            self.error = Some(e);
            return;
        }
        let text = std::fs::read_to_string(&self.settings_path).unwrap_or_default();
        let name = self.settings.computer_name();
        self.page = Page::Layout(Box::new(LayoutEditor::new(&self.settings, text, &name)));
    }

    fn save_layout(&mut self, changes: &layout_editor::LayoutChanges) -> Result<(), String> {
        edit_settings_file(&self.settings_path, |ed| changes.save(ed))
            .map_err(|e| format!("{}: {e}", tr("Cannot save the settings")))?;
        self.reload();
        if !changes.external {
            if let Some(path) = self.settings.server_config_file() {
                write_file(&path, &changes.server_config_text())
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        Ok(())
    }

    fn save_settings(&mut self, form: &settings_page::Form) -> Result<(), String> {
        edit_settings_file(&self.settings_path, |ed: &mut SettingsEditor| form.save(ed))
            .map_err(|e| format!("{}: {e}", tr("Cannot save the settings")))?;
        self.reload();
        Ok(())
    }

    fn log_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("log")
            .resizable(true)
            .default_height(180.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(tr("Log"));
                    if ui.small_button(tr("Clear")).clicked() {
                        self.log.clear();
                    }
                    if ui.small_button(tr("Copy")).clicked() {
                        let all: Vec<&str> = self.log.iter().map(String::as_str).collect();
                        ui.ctx().copy_text(all.join("\n"));
                    }
                });
                egui::ScrollArea::both()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(
                        ui,
                        ui.text_style_height(&egui::TextStyle::Monospace),
                        self.log.len(),
                        |ui, rows| {
                            for line in self.log.range(rows) {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(line).monospace())
                                        .extend(),
                                );
                            }
                        },
                    );
            });
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(prompt) = &self.trust_prompt {
            let title = match prompt.side {
                Side::Servers => tr("Trust this server?"),
                Side::Clients => tr("Trust this client?"),
            };
            let mut answer = None;
            egui::Modal::new(egui::Id::new("trust")).show(ctx, |ui| {
                ui.heading(title);
                ui.label(tr(
                    "This is the first connection with this computer. Check that the fingerprint below matches the one shown on the other computer, in its main window.",
                ));
                ui.add_space(6.0);
                ui.monospace(prompt.fp.to_hex(true));
                ui.monospace(prompt.fp.art());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(tr("Trust")).clicked() {
                        answer = Some(true);
                    }
                    if ui.button(tr("Do not trust")).clicked() {
                        answer = Some(false);
                    }
                });
            });
            if let Some(yes) = answer {
                if let Some(p) = self.trust_prompt.take() {
                    if yes {
                        if let Err(e) = trust::trust(&self.settings, p.side, p.fp) {
                            self.error = Some(e.to_string());
                        }
                    } else if p.side == Side::Servers {
                        // C++: a client that does not trust its server stops.
                        self.stop();
                    }
                }
            }
        }

        if let Some(name) = self.unknown_client.clone() {
            let mut answer = None;
            egui::Modal::new(egui::Id::new("unknown-client")).show(ctx, |ui| {
                ui.heading(tr("Unknown computer"));
                ui.label(format!(
                    "«{name}» {}",
                    tr("tried to connect, but it is not in the screen layout. Add it?")
                ));
                ui.horizontal(|ui| {
                    if ui.button(tr("Add")).clicked() {
                        answer = Some(true);
                    }
                    if ui.button(tr("Ignore")).clicked() {
                        answer = Some(false);
                    }
                });
            });
            if let Some(yes) = answer {
                self.unknown_client = None;
                if yes {
                    self.add_client(&name);
                }
            }
        }
    }

    fn add_client(&mut self, name: &str) {
        let me = self.settings.computer_name();
        let mut layout = Layout::load(&self.settings, &me);
        if !layout.add(name) {
            self.error = Some(tr("The screen layout is full").to_owned());
            return;
        }
        let result = edit_settings_file(&self.settings_path, |ed| {
            layout.save(ed);
            ComputerSettings::new(name).save(ed);
        });
        match result {
            Ok(()) => {
                self.reload();
                if let Err(e) = self.write_server_config() {
                    self.error = Some(e);
                } else {
                    self.restart();
                }
            }
            Err(e) => self.error = Some(format!("{}: {e}", tr("Cannot save the settings"))),
        }
    }
}

/// Write `text` to `path` through a temporary file and a rename.
fn write_file(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".rs-tmp");
    let tmp = PathBuf::from(tmp);
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

impl App {
    fn take_screenshot(&mut self, ctx: &egui::Context) {
        let Some(shot) = &mut self.screenshot else {
            return;
        };
        let image = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(Arc::clone(image)),
                _ => None,
            })
        });
        if let Some(image) = image {
            match save_png(&image, &shot.path) {
                Ok(()) => println!("screenshot saved to {}", shot.path.display()),
                Err(e) => eprintln!("cannot save the screenshot: {e}"),
            }
            self.screenshot = None;
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !shot.requested && std::time::Instant::now() >= shot.at {
            shot.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_events();
        self.handle_tray(ctx);
        self.update_tray();

        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            let to_tray = self.tray.is_some()
                && self
                    .settings
                    .value("gui/closeToTray")
                    .is_none_or(|v| v.as_bool());
            if to_tray {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            } else {
                self.quitting = true;
            }
        }

        self.log_panel(ctx);
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let page = std::mem::replace(&mut self.page, Page::Main);
                self.page = match page {
                    Page::Main => {
                        self.main_page(ui);
                        // main_page may have opened another page
                        std::mem::replace(&mut self.page, Page::Main)
                    }
                    Page::Layout(mut editor) => match editor.ui(ui) {
                        layout_editor::Outcome::Open => Page::Layout(editor),
                        layout_editor::Outcome::Cancel => Page::Main,
                        layout_editor::Outcome::Save(changes) => match self.save_layout(&changes) {
                            Ok(()) => {
                                if self.core.is_running() {
                                    self.restart();
                                }
                                Page::Main
                            }
                            Err(e) => {
                                self.error = Some(e);
                                Page::Layout(editor)
                            }
                        },
                    },
                    Page::Settings(mut page) => {
                        let settings = self.settings.clone();
                        match page.ui(ui, &settings) {
                            settings_page::Outcome::Open => Page::Settings(page),
                            settings_page::Outcome::Cancel => Page::Main,
                            settings_page::Outcome::Regenerate => {
                                match trust::regenerate(&self.settings) {
                                    Ok(fp) => self.own_fingerprint = Ok(fp),
                                    Err(e) => self.error = Some(e),
                                }
                                if self.core.is_running() {
                                    self.restart();
                                }
                                Page::Settings(page)
                            }
                            settings_page::Outcome::Save(form) => match self.save_settings(&form) {
                                Ok(()) => {
                                    if self.settings.security().tls_enabled {
                                        self.own_fingerprint =
                                            trust::own_fingerprint(&self.settings);
                                    }
                                    if self.core.is_running() {
                                        self.restart();
                                    }
                                    Page::Main
                                }
                                Err(e) => {
                                    self.error = Some(e);
                                    Page::Settings(page)
                                }
                            },
                        }
                    }
                };
                if !matches!(self.page, Page::Main) {
                    if let Some(e) = &self.error {
                        ui.colored_label(ui.visuals().error_fg_color, e);
                    }
                }
            });
        });
        self.dialogs(ctx);
        self.take_screenshot(ctx);

        // Poll now and then so a core that died without IPC still shows.
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.core.stop_and_wait();
    }
}
