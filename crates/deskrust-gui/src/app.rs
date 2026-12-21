//! The main window (C++ `MainWindow`).

use crate::core::{CoreProcess, Event, Mode};
use crate::i18n::tr;
use crate::layout_editor::{self, LayoutEditor};
use crate::qr;
use crate::settings_page::{self, SettingsPage};
use crate::theme;
use crate::tray::{self, Tray};
use crate::trust::{self, Side};
use deskrust_config::layout::options_section;
use deskrust_config::server_config::is_valid_screen_name;
use deskrust_config::settings::{ComputerSettings, clean_computer_name};
use deskrust_config::{Layout, Settings, SettingsEditor, edit_settings_file};
use deskrust_ipc::{ConnectProblem, ConnectionRefusal, ConnectionState, CoreEvent};
use deskrust_net::Fingerprint;
use eframe::egui;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

/// Start the core when the app opens. Ours, off by default.
pub(crate) const AUTOSTART_KEY: &str = "gui/startOnOpen";

const LOG_LINES: usize = 5000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum StartPage {
    #[default]
    Main,
    Activity,
    Screens,
    Settings,
    Log,
    Remote,
}

/// Command-line options.
#[derive(Debug, Clone)]
pub(crate) struct Options {
    pub(crate) dry_run: bool,
    pub(crate) page: StartPage,
    pub(crate) screenshot: Option<PathBuf>,
    pub(crate) screenshot_delay: f32,
    /// Scroll the page this far before the screenshot.
    pub(crate) screenshot_scroll: f32,
    /// Open the remote control page and look at this computer.
    pub(crate) view: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            dry_run: false,
            page: StartPage::Main,
            screenshot: None,
            screenshot_delay: 3.0,
            screenshot_scroll: 0.0,
            view: None,
        }
    }
}

#[derive(Debug)]
struct Screenshot {
    path: PathBuf,
    scroll: f32,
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
    /// The desktop shows a permission dialog and the core waits for it.
    waiting_permission: bool,
    /// Client: why the last connection attempt failed.
    problem: Option<ConnectProblem>,
    /// Client: what the connection runs over, once connected.
    transport: Option<deskrust_ipc::Transport>,
}

#[derive(Debug)]
enum Page {
    Main,
    Activity,
    Layout(Box<LayoutEditor>),
    Settings(Box<SettingsPage>),
    Log,
    Remote,
}

/// A button pressed on the home page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HomeAction {
    Start,
    Stop,
    Restart,
}

/// How navigation is shown, by window width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavLayout {
    Sidebar,
    Rail,
    Bars,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Nav {
    Home,
    Activity,
    Screens,
    Settings,
    Log,
    Remote,
}

#[derive(Debug)]
struct TrustPrompt {
    fp: Fingerprint,
    side: Side,
    shown_at: std::time::Instant,
}

/// How long the trust button stays disabled after the dialog appears.
const TRUST_ARM_DELAY: std::time::Duration = std::time::Duration::from_millis(1500);

/// How long a newly opened window ignores clicks and keys. On Wayland a
/// new window can receive the end of a click (or a key) that was meant for
/// the window under it, and egui then "clicks" whatever button is there:
/// Start, or Trust. Seen on GNOME.
const INPUT_GUARD: std::time::Duration = std::time::Duration::from_millis(1000);

pub(crate) struct App {
    settings_path: PathBuf,
    settings: Settings,
    mode: Mode,
    computer_name: String,
    remote_host: String,
    bluetooth: crate::bluetooth::BluetoothForm,
    permissions: crate::permissions::Permissions,
    core: CoreProcess,
    events: Receiver<Event>,
    tray_actions: Receiver<tray::Action>,
    tray: Option<Tray>,
    status: Status,
    log: VecDeque<String>,
    log_view: crate::smart_log::LogView,
    activity: crate::activity::Activity,
    page: Page,
    trust_prompt: Option<TrustPrompt>,
    unknown_client: Option<String>,
    error: Option<String>,
    notice: Option<String>,
    own_fingerprint: Result<Fingerprint, String>,
    local_ip: Option<std::net::IpAddr>,
    /// When [`Self::local_ip`] was last looked up.
    local_ip_at: std::time::Instant,
    restart_when_stopped: bool,
    quitting: bool,
    last_tray_state: Option<(bool, String)>,
    screenshot: Option<Screenshot>,
    logo: egui::TextureHandle,
    /// When the window opened, for [`INPUT_GUARD`].
    opened_at: std::time::Instant,
    remote_view: crate::remote_view::RemoteView,
    /// Computers seeing and controlling this one now.
    remote_viewers: Vec<String>,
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
/// How often the shown IP address is looked up again, so it follows a
/// change of network (another Wi-Fi, a hotspot, a cable) at once.
const LOCAL_IP_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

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
        let remote_view =
            crate::remote_view::RemoteView::new(&settings, &settings.client().remote_host);
        theme::install(&cc.egui_ctx);
        let logo = cc.egui_ctx.load_texture(
            "logo",
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &tray::icon_rgba(128)),
            egui::TextureOptions::LINEAR,
        );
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
            bluetooth: crate::bluetooth::BluetoothForm::from_settings(&settings),
            permissions: crate::permissions::Permissions::new(),
            mode,
            settings,
            settings_path,
            core,
            events,
            tray_actions,
            tray,
            status: Status::default(),
            log: VecDeque::new(),
            log_view: crate::smart_log::LogView::default(),
            activity: crate::activity::Activity::default(),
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
            local_ip_at: std::time::Instant::now(),
            restart_when_stopped: false,
            quitting: false,
            last_tray_state: None,
            screenshot: opts.screenshot.map(|path| Screenshot {
                path,
                scroll: opts.screenshot_scroll,
                at: std::time::Instant::now()
                    + std::time::Duration::from_secs_f32(opts.screenshot_delay),
                requested: false,
            }),
            logo,
            opened_at: std::time::Instant::now(),
            remote_view,
            remote_viewers: Vec::new(),
        };
        if let Some(from) = imported {
            app.push_log(format!(
                "[gui] copied the Deskflow settings from {} to {}",
                from.display(),
                app.settings_path.display()
            ));
        }
        // Sharing starts only when the user asks: off unless turned on in
        // Settings. Deskflow's `gui/startCoreWithGui` (on by default, and
        // carried over from imported settings) is deliberately not read.
        let autostart = app
            .settings
            .value(AUTOSTART_KEY)
            .is_some_and(|v| v.as_bool());
        if autostart && has_mode {
            app.start();
        }
        if let Some(address) = &opts.view {
            let settings = app.settings.clone();
            app.remote_view.open(&cc.egui_ctx, &settings, address);
        }
        match opts.page {
            StartPage::Main => {}
            StartPage::Activity => app.page = Page::Activity,
            StartPage::Screens => app.open_layout(),
            StartPage::Settings => {
                app.page = Page::Settings(Box::new(SettingsPage::new(&app.settings)));
            }
            StartPage::Log => app.page = Page::Log,
            StartPage::Remote => app.page = Page::Remote,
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
        let bluetooth = &self.bluetooth;
        edit_settings_file(&self.settings_path, |ed| {
            bluetooth.save(ed);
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
                    self.activity.clear();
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
                self.status.waiting_permission = false;
                if s == ConnectionState::Connected {
                    self.status.retry_in = None;
                    self.status.problem = None;
                }
                if s == ConnectionState::Disconnected {
                    self.status.tls = None;
                    self.status.transport = None;
                    if self.mode == Mode::Client {
                        self.activity.clear();
                    }
                }
            }
            CoreEvent::RetryIn(secs) => self.status.retry_in = Some(secs),
            CoreEvent::ConnectFailed(p) => self.status.problem = Some(p),
            CoreEvent::WaitingForPermission => self.status.waiting_permission = true,
            CoreEvent::SecureSocket(v) => self.status.tls = Some(v),
            CoreEvent::Transport(t) => self.status.transport = Some(t),
            CoreEvent::ConnectedClients(names) => self.status.clients = names,
            CoreEvent::RemoteViewers(names) => self.remote_viewers = names,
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
                        self.trust_prompt = Some(TrustPrompt {
                            fp,
                            side,
                            shown_at: std::time::Instant::now(),
                        });
                    }
                }
            }
            CoreEvent::UnrecognisedClient(name) => {
                if self.unknown_client.is_none() && is_valid_screen_name(&name) {
                    self.unknown_client = Some(name);
                }
            }
            CoreEvent::Stats(s) => self.activity.on_stats(*s),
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
        if s.waiting_permission {
            return tr("Waiting for permission").to_owned();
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

    /// Look the IP address up again every [`LOCAL_IP_EVERY`]. Sends nothing:
    /// it only asks the system which address it would use.
    fn refresh_local_ip(&mut self, ctx: &egui::Context) {
        if self.screenshot.is_some() {
            return;
        }
        let age = self.local_ip_at.elapsed();
        if age >= LOCAL_IP_EVERY {
            self.local_ip_at = std::time::Instant::now();
            self.local_ip = local_ip();
            ctx.request_repaint_after(LOCAL_IP_EVERY);
        } else {
            ctx.request_repaint_after(LOCAL_IP_EVERY.saturating_sub(age));
        }
    }

    fn update_tray(&mut self) {
        let Some(tray) = &self.tray else { return };
        let state = (self.core.is_running(), self.status_text());
        if self.last_tray_state.as_ref() != Some(&state) {
            tray.update(state.0, state.1.clone());
            self.last_tray_state = Some(state);
        }
    }

    /// Colour and title of the connection state.
    fn status_look(&self, p: &theme::Palette) -> (egui::Color32, String) {
        let s = &self.status;
        let color = if !s.running {
            p.dim
        } else if s.stopping {
            p.warning
        } else {
            match s.state {
                Some(ConnectionState::Connected) => p.success,
                Some(ConnectionState::Listening) => p.accent,
                Some(ConnectionState::Disconnected) if s.retry_in.is_some() => p.warning,
                Some(ConnectionState::Disconnected) => p.danger,
                Some(ConnectionState::Connecting) | None => p.warning,
            }
        };
        let title = match s.state {
            Some(ConnectionState::Disconnected | ConnectionState::Connecting)
                if s.running && !s.stopping =>
            {
                tr("Connecting…").to_owned()
            }
            _ if !s.running => tr("Ready to start").to_owned(),
            _ => {
                let t = self.status_text();
                t.split(" · ").next().unwrap_or_default().to_owned()
            }
        };
        (color, title)
    }

    /// What to check when the client cannot connect.
    fn connect_hint(&self) -> Option<&'static str> {
        let s = &self.status;
        if self.mode != Mode::Client || !s.running || s.state == Some(ConnectionState::Connected) {
            return None;
        }
        Some(match s.problem? {
            ConnectProblem::Refused => tr(
                "The server computer answered, but DeskRust Remote is not sharing there. \
                 Press Start on it, and check that both use the same port.",
            ),
            ConnectProblem::Unreachable => tr(
                "Cannot reach the server. Check its address, that it is on and awake, and \
                 that both computers are on the same network (not a guest network). On a \
                 Mac, allow Local Network for DeskRust Remote in System Settings → Privacy \
                 & Security.",
            ),
            ConnectProblem::TimedOut => tr(
                "The server does not answer. Check its address, and that its firewall lets \
                 the port through.",
            ),
            ConnectProblem::NameNotFound => tr(
                "The server's name was not found. Type its IP address, shown on the server's \
                 home page.",
            ),
            ConnectProblem::Tls => tr(
                "The encrypted connection failed. Check that encryption (TLS) is on, or off, \
                 on both computers.",
            ),
            ConnectProblem::Other => return None,
        })
    }

    /// The line under the status title.
    fn status_detail(&self) -> String {
        let s = &self.status;
        let mut parts: Vec<String> = Vec::new();
        if !s.running {
            parts.push(match self.mode {
                Mode::Server => tr("Other computers will use this keyboard and mouse").to_owned(),
                Mode::Client => {
                    tr("This computer will follow the server's keyboard and mouse").to_owned()
                }
            });
        } else if s.waiting_permission {
            parts.push(tr("Allow sharing in the dialog your desktop shows").to_owned());
        } else {
            match self.mode {
                Mode::Server => {
                    let n = s.clients.len();
                    parts.push(if n == 0 {
                        tr("No computers connected yet").to_owned()
                    } else {
                        format!("{} {n}", tr("Computers connected:"))
                    });
                    parts.push(format!("{} {}", tr("port"), self.settings.core().port));
                }
                Mode::Client => {
                    parts.push(format!("{} {}", tr("Server:"), self.remote_host.trim()));
                    if s.transport == Some(deskrust_ipc::Transport::Bluetooth) {
                        parts.push(tr("over Bluetooth").to_owned());
                    }
                    if let (
                        Some(secs),
                        Some(ConnectionState::Disconnected | ConnectionState::Connecting),
                    ) = (s.retry_in, s.state)
                    {
                        parts.push(format!("{} {secs} s", tr("Retrying in")));
                    }
                }
            }
            match &s.tls {
                Some(v) => parts.push(format!("{} {v}", tr("Encrypted with"))),
                None if !self.settings.security().tls_enabled => {
                    parts.push(tr("Not encrypted").to_owned());
                }
                None => {}
            }
        }
        parts.join("  ·  ")
    }

    /// Someone is seeing and controlling this computer: say who, on every
    /// page, with a way to stop it.
    fn remote_banner(&mut self, ui: &mut egui::Ui) {
        if self.remote_viewers.is_empty() || !self.core.is_running() {
            return;
        }
        let text = format!(
            "{} {}",
            self.remote_viewers.join(", "),
            tr("is seeing and controlling this computer")
        );
        let p = theme::pal(ui);
        let mut stop = false;
        egui::Frame::new()
            .fill(p.danger.gamma_multiply(0.14))
            .stroke(egui::Stroke::new(1.0_f32, p.danger.gamma_multiply(0.6)))
            .corner_radius(egui::CornerRadius::same(12))
            .inner_margin(egui::Margin::symmetric(14, 10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("🖥").color(p.danger).size(16.0));
                    ui.label(egui::RichText::new(text).color(p.text).strong());
                    stop = theme::danger_button(ui, &format!("■  {}", tr("Stop"))).clicked();
                });
            });
        ui.add_space(8.0);
        if stop {
            self.core.send(deskrust_ipc::Line::new("stopRemote"));
            self.remote_viewers.clear();
        }
    }

    fn banners(&mut self, ui: &mut egui::Ui) {
        if let Some(e) = self.error.clone() {
            if theme::banner(ui, theme::Tone::Error, &e, tr("Dismiss")) {
                self.error = None;
            }
        }
        if let Some(n) = self.notice.clone() {
            if theme::banner(ui, theme::Tone::Warning, &n, tr("Dismiss")) {
                self.notice = None;
            }
        }
    }

    fn main_page(&mut self, ui: &mut egui::Ui) {
        let running = self.core.is_running();
        let p = theme::pal(ui);
        self.banners(ui);

        // Status and the main action.
        let (color, title) = self.status_look(&p);
        let detail = self.status_detail();
        let can_start = !self.status.running;
        let narrow = theme::is_narrow(ui);
        let action = theme::card(ui, |ui| {
            let buttons = |ui: &mut egui::Ui| {
                if running {
                    if theme::danger_button(ui, &format!("■  {}", tr("Stop"))).clicked() {
                        return Some(HomeAction::Stop);
                    }
                    if theme::secondary_button(ui, &format!("⟳  {}", tr("Restart"))).clicked() {
                        return Some(HomeAction::Restart);
                    }
                } else if theme::primary_button(ui, &format!("▶  {}", tr("Start")), can_start)
                    .clicked()
                {
                    return Some(HomeAction::Start);
                }
                None
            };
            if narrow {
                ui.horizontal(|ui| {
                    theme::dot(ui, color, 7.0);
                    ui.label(
                        egui::RichText::new(&title)
                            .family(theme::strong_family())
                            .size(20.0),
                    );
                });
                ui.add(egui::Label::new(egui::RichText::new(&detail).color(p.dim)).wrap());
                ui.add_space(4.0);
                return ui.horizontal(buttons).inner;
            }
            theme::sides(
                ui,
                |ui| {
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            theme::dot(ui, color, 7.0);
                            ui.label(
                                egui::RichText::new(title)
                                    .family(theme::strong_family())
                                    .size(22.0),
                            );
                        });
                        ui.add(egui::Label::new(egui::RichText::new(detail).color(p.dim)).wrap());
                    });
                },
                buttons,
            )
            .1
        });
        match action {
            Some(HomeAction::Stop) => self.stop(),
            Some(HomeAction::Restart) => self.restart(),
            Some(HomeAction::Start) => self.start(),
            None => {}
        }
        if let Some(hint) = self.connect_hint() {
            if theme::banner(ui, theme::Tone::Warning, hint, tr("Dismiss")) {
                self.status.problem = None;
            }
        }
        self.permissions.ui(
            ui,
            self.mode == Mode::Server,
            self.settings.remote().allow_control,
        );

        ui.add_space(8.0);
        theme::overline(ui, tr("Mode"));
        let mut chosen = None;
        let mode_cards = |cols: &mut [egui::Ui]| {
            let mut chosen = None;
            if theme::choice_card(
                &mut cols[0],
                self.mode == Mode::Server,
                !running,
                "🖥",
                tr("Server"),
                tr("Share this computer's keyboard and mouse"),
            )
            .clicked()
            {
                chosen = Some(Mode::Server);
            }
            let second = cols.len() - 1;
            if theme::choice_card(
                &mut cols[second],
                self.mode == Mode::Client,
                !running,
                "💻",
                tr("Client"),
                tr("Use another computer's keyboard and mouse"),
            )
            .clicked()
            {
                chosen = Some(Mode::Client);
            }
            chosen
        };
        if theme::is_narrow(ui) {
            // One column: both cards go into the same ui, one under the other.
            chosen = mode_cards(std::slice::from_mut(ui));
        } else {
            ui.columns(2, |cols| chosen = mode_cards(cols));
        }
        if let Some(m) = chosen {
            self.mode = m;
        }

        ui.add_space(8.0);
        match self.mode {
            Mode::Server => theme::card(ui, |ui| {
                let open = if theme::is_narrow(ui) {
                    theme::card_title(
                        ui,
                        tr("Connected computers"),
                        Some(tr("Computers using this keyboard and mouse right now")),
                    );
                    theme::secondary_button(ui, &format!("⊞  {}", tr("Configure screens…")))
                        .clicked()
                } else {
                    theme::sides(
                        ui,
                        |ui| {
                            ui.vertical(|ui| {
                                theme::card_title(
                                    ui,
                                    tr("Connected computers"),
                                    Some(tr("Computers using this keyboard and mouse right now")),
                                );
                            });
                        },
                        |ui| {
                            theme::secondary_button(ui, &format!("⊞  {}", tr("Configure screens…")))
                                .clicked()
                        },
                    )
                    .1
                };
                if open {
                    self.open_layout();
                }
                if self.status.clients.is_empty() {
                    ui.label(egui::RichText::new(tr("No computers connected yet")).color(p.dim));
                } else if self.activity.has_peers() {
                    if self.activity.peer_rows(ui) {
                        self.page = Page::Activity;
                    }
                } else {
                    ui.horizontal_wrapped(|ui| {
                        for name in &self.status.clients {
                            theme::chip(ui, "💻", name);
                        }
                    });
                }
                self.bluetooth.server_ui(ui, running);
            }),
            Mode::Client => theme::card(ui, |ui| {
                theme::card_title(
                    ui,
                    tr("Server"),
                    Some(tr("The computer whose keyboard and mouse you want to use")),
                );
                theme::field_row(ui, tr("Server address"), |ui| {
                    ui.add_enabled(
                        !running,
                        egui::TextEdit::singleline(&mut self.remote_host)
                            .hint_text(tr("Host name or IP address of the server"))
                            .desired_width(f32::INFINITY),
                    );
                });
                if self.activity.has_peers() {
                    ui.add_space(4.0);
                    if self.activity.peer_rows(ui) {
                        self.page = Page::Activity;
                    }
                }
                self.bluetooth.client_ui(ui, running);
            }),
        }

        ui.add_space(8.0);
        theme::card(ui, |ui| {
            theme::card_title(ui, tr("This computer"), None);
            let fp = self.own_fingerprint.as_ref().ok().cloned();
            let narrow = ui.available_width() < 620.0;
            let fields = |ui: &mut egui::Ui, app: &mut Self| {
                theme::field_row(ui, tr("Computer name"), |ui| {
                    ui.add_enabled(
                        !running,
                        egui::TextEdit::singleline(&mut app.computer_name)
                            .desired_width(f32::INFINITY),
                    );
                });
                if let Some(ip) = app.local_ip {
                    theme::field_row(ui, tr("IP address of this computer"), |ui| {
                        ui.label(egui::RichText::new(ip.to_string()).monospace());
                        if theme::icon_button(ui, "🗐", tr("Copy")).clicked() {
                            ui.ctx().copy_text(ip.to_string());
                        }
                    });
                }
            };
            let signature = |ui: &mut egui::Ui, fp: &deskrust_net::Fingerprint| {
                ui.vertical_centered(|ui| {
                    theme::overline(ui, tr("Signature"));
                    qr::show(ui, fp, 148.0).on_hover_text(tr(
                        "Other computers show this signature before trusting this one",
                    ));
                    ui.label(
                        egui::RichText::new(qr::short_code(fp))
                            .monospace()
                            .size(12.0)
                            .color(p.dim),
                    );
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(format!("🗐  {}", tr("Copy full signature")))
                                    .size(12.5),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        ui.ctx().copy_text(fp.to_hex(true));
                    }
                });
            };
            match (&fp, narrow) {
                (Some(fp), false) => {
                    let side = 200.0;
                    let left = (ui.available_width() - side - 16.0).max(200.0);
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(
                            egui::vec2(left, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(left);
                                fields(ui, self);
                            },
                        );
                        ui.add_space(16.0);
                        ui.allocate_ui_with_layout(
                            egui::vec2(side, 0.0),
                            egui::Layout::top_down(egui::Align::Center),
                            |ui| {
                                ui.set_width(side);
                                signature(ui, fp);
                            },
                        );
                    });
                }
                (Some(fp), true) => {
                    fields(ui, self);
                    ui.add_space(6.0);
                    signature(ui, fp);
                }
                (None, _) => fields(ui, self),
            }
            if let Err(e) = &self.own_fingerprint {
                if !e.is_empty() {
                    ui.colored_label(p.warning, e);
                }
            }
        });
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

    fn modal_frame(ctx: &egui::Context) -> egui::Frame {
        let p = theme::palette(ctx.style().visuals.dark_mode);
        egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .corner_radius(egui::CornerRadius::same(18))
            .inner_margin(egui::Margin::same(24))
            .shadow(ctx.style().visuals.window_shadow)
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(prompt) = &self.trust_prompt {
            let title = match prompt.side {
                Side::Servers => tr("Trust this server?"),
                Side::Clients => tr("Trust this client?"),
            };
            let mut answer = None;
            egui::Modal::new(egui::Id::new("trust"))
                .frame(Self::modal_frame(ctx))
                .show(ctx, |ui| {
                    let p = theme::pal(ui);
                    ui.set_max_width(460.0);
                    ui.label(egui::RichText::new("🔒").size(28.0).color(p.accent));
                    ui.label(
                        egui::RichText::new(title)
                            .family(theme::strong_family())
                            .size(20.0),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(tr(
                                "This is the first connection with this computer. Check that this signature matches the one shown on the other computer, on its home page.",
                            ))
                            .color(p.dim),
                        )
                        .wrap(),
                    );
                    ui.add_space(6.0);
                    ui.vertical_centered(|ui| {
                        qr::show(ui, &prompt.fp, 176.0);
                        ui.label(
                            egui::RichText::new(qr::short_code(&prompt.fp))
                                .monospace()
                                .size(14.0),
                        );
                    });
                    egui::CollapsingHeader::new(
                        egui::RichText::new(tr("Full signature")).size(13.0).color(p.dim),
                    )
                    .id_salt("full-signature")
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(prompt.fp.to_hex(true)).monospace().size(11.5),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        // Not clickable at once: a click meant for something
                        // else must not land on it as the dialog appears.
                        let armed = prompt.shown_at.elapsed() >= TRUST_ARM_DELAY;
                        if !armed {
                            ui.ctx().request_repaint_after(TRUST_ARM_DELAY);
                        }
                        if theme::primary_button(ui, tr("Trust"), armed).clicked() {
                            answer = Some(true);
                        }
                        if theme::secondary_button(ui, tr("Do not trust")).clicked() {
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
            egui::Modal::new(egui::Id::new("unknown-client"))
                .frame(Self::modal_frame(ctx))
                .show(ctx, |ui| {
                    let p = theme::pal(ui);
                    ui.set_max_width(420.0);
                    ui.label(egui::RichText::new("💻").size(28.0).color(p.accent));
                    ui.label(
                        egui::RichText::new(tr("Unknown computer"))
                            .family(theme::strong_family())
                            .size(20.0),
                    );
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "«{name}» {}",
                                tr("tried to connect, but it is not in the screen layout. Add it?")
                            ))
                            .color(p.dim),
                        )
                        .wrap(),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if theme::primary_button(ui, tr("Add"), true).clicked() {
                            answer = Some(true);
                        }
                        if theme::secondary_button(ui, tr("Ignore")).clicked() {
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
                } else if self.core.is_running() {
                    // Never start sharing on its own: only reload a running core.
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

impl App {
    fn nav(&self) -> Nav {
        match self.page {
            Page::Main => Nav::Home,
            Page::Activity => Nav::Activity,
            Page::Layout(_) => Nav::Screens,
            Page::Settings(_) => Nav::Settings,
            Page::Log => Nav::Log,
            Page::Remote => Nav::Remote,
        }
    }

    fn go(&mut self, to: Nav) {
        if to == self.nav() {
            return;
        }
        self.page = match to {
            Nav::Home => Page::Main,
            Nav::Activity => Page::Activity,
            Nav::Screens => {
                self.open_layout();
                return;
            }
            Nav::Settings => Page::Settings(Box::new(SettingsPage::new(&self.settings))),
            Nav::Log => Page::Log,
            Nav::Remote => Page::Remote,
        };
    }

    fn nav_items(&self) -> Vec<(Nav, &'static str, &'static str)> {
        let mut items = vec![
            (Nav::Home, "🏠", tr("Home")),
            (Nav::Activity, "📊", tr("Activity")),
        ];
        if self.mode == Mode::Server {
            items.push((Nav::Screens, "⊞", tr("Screens")));
        }
        items.push((Nav::Remote, "🖥", tr("Remote control")));
        items.push((Nav::Settings, "⚙", tr("Settings")));
        items.push((Nav::Log, "☰", tr("Log")));
        items
    }

    fn logo(&self, ui: &mut egui::Ui, size: f32) {
        ui.add(
            egui::Image::new(&self.logo)
                .fit_to_exact_size(egui::vec2(size, size))
                .corner_radius(size * 0.28),
        );
    }

    /// Full sidebar, icon rail or (narrow window) top and bottom bars.
    fn navigation(&mut self, ctx: &egui::Context, layout: NavLayout) {
        let p = theme::palette(ctx.style().visuals.dark_mode);
        let current = self.nav();
        let mut go = None;
        match layout {
            NavLayout::Sidebar | NavLayout::Rail => {
                let full = layout == NavLayout::Sidebar;
                egui::SidePanel::left("nav")
                    .exact_width(if full { 224.0 } else { 76.0 })
                    .resizable(false)
                    .frame(
                        egui::Frame::new()
                            .fill(p.sidebar)
                            .stroke(egui::Stroke::new(1.0_f32, p.border))
                            .inner_margin(egui::Margin {
                                left: if full { 14 } else { 10 },
                                right: if full { 14 } else { 10 },
                                top: 22,
                                bottom: 16,
                            }),
                    )
                    .show(ctx, |ui| {
                        if full {
                            ui.horizontal(|ui| {
                                self.logo(ui, 36.0);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 0.0;
                                    ui.label(
                                        egui::RichText::new("DeskRust")
                                            .family(theme::strong_family())
                                            .size(17.0),
                                    );
                                    ui.label(egui::RichText::new("Remote").size(12.5).color(p.dim));
                                });
                            });
                        } else {
                            ui.vertical_centered(|ui| self.logo(ui, 36.0));
                        }
                        ui.add_space(22.0);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for (nav, icon, label) in self.nav_items() {
                            let r = if full {
                                theme::nav_item(ui, current == nav, icon, label)
                            } else {
                                theme::rail_item(ui, current == nav, icon, label)
                            };
                            if r.clicked() {
                                go = Some(nav);
                            }
                        }
                        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                            let (color, title) = self.status_look(&p);
                            if full {
                                ui.label(
                                    egui::RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                        .size(11.5)
                                        .color(p.dim),
                                );
                                theme::pill(ui, color, &title);
                            } else {
                                ui.vertical_centered(|ui| {
                                    theme::dot(ui, color, 6.0);
                                })
                                .response
                                .on_hover_text(title);
                            }
                        });
                    });
            }
            NavLayout::Bars => {
                egui::TopBottomPanel::top("topbar")
                    .frame(
                        egui::Frame::new()
                            .fill(p.sidebar)
                            .stroke(egui::Stroke::new(1.0_f32, p.border))
                            .inner_margin(egui::Margin::symmetric(14, 10)),
                    )
                    .show(ctx, |ui| {
                        let (color, title) = self.status_look(&p);
                        theme::sides(
                            ui,
                            |ui| {
                                self.logo(ui, 28.0);
                                ui.label(
                                    egui::RichText::new(deskrust_config::settings::DISPLAY_NAME)
                                        .family(theme::strong_family())
                                        .size(15.5),
                                );
                            },
                            |ui| theme::pill(ui, color, &title),
                        );
                    });
                let items = self.nav_items();
                egui::TopBottomPanel::bottom("tabbar")
                    .frame(
                        egui::Frame::new()
                            .fill(p.sidebar)
                            .stroke(egui::Stroke::new(1.0_f32, p.border))
                            .inner_margin(egui::Margin::symmetric(6, 4)),
                    )
                    .show(ctx, |ui| {
                        let w = ui.available_width() / items.len() as f32;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            for (nav, icon, label) in items {
                                if theme::tab_item(ui, current == nav, icon, label, w).clicked() {
                                    go = Some(nav);
                                }
                            }
                        });
                    });
            }
        }
        if let Some(nav) = go {
            self.go(nav);
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        if self.opened_at.elapsed() < INPUT_GUARD {
            raw_input.events.retain(|e| {
                !matches!(
                    e,
                    egui::Event::PointerButton { .. }
                        | egui::Event::Key { .. }
                        | egui::Event::Text(_)
                )
            });
            ctx.request_repaint_after(INPUT_GUARD);
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.refresh_local_ip(ctx);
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

        let width = ctx.screen_rect().width();
        let layout = if width >= 1000.0 {
            NavLayout::Sidebar
        } else if width >= 680.0 {
            NavLayout::Rail
        } else {
            NavLayout::Bars
        };
        self.navigation(ctx, layout);
        self.remote_view.poll(ctx);
        let p = theme::palette(ctx.style().visuals.dark_mode);
        let margin = if layout == NavLayout::Bars { 14 } else { 28 };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.bg)
                    .inner_margin(egui::Margin::symmetric(margin, 20)),
            )
            .show(ctx, |ui| {
                self.remote_banner(ui);
                if matches!(self.page, Page::Remote) {
                    // The other screen takes all the room there is.
                    self.banners(ui);
                    let settings = self.settings.clone();
                    self.remote_view.ui(ui, &settings);
                    return;
                }
                let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
                if let Some(s) = self.screenshot.as_ref().filter(|s| s.scroll > 0.0) {
                    area = area.vertical_scroll_offset(s.scroll);
                }
                area.show(ui, |ui| {
                    ui.set_max_width(ui.available_width().min(860.0));
                    let page = std::mem::replace(&mut self.page, Page::Main);
                    let title = match &page {
                        Page::Main => tr("Home"),
                        Page::Activity => tr("Activity"),
                        Page::Layout(_) => tr("Screens"),
                        Page::Settings(_) => tr("Settings"),
                        Page::Log => tr("Log"),
                        Page::Remote => tr("Remote control"),
                    };
                    ui.heading(title);
                    ui.add_space(6.0);
                    if !matches!(page, Page::Main) {
                        self.banners(ui);
                    }
                    self.page = match page {
                        Page::Main => {
                            self.main_page(ui);
                            // main_page may have opened another page
                            std::mem::replace(&mut self.page, Page::Main)
                        }
                        Page::Log => {
                            self.log_view.ui(ui, &mut self.log);
                            Page::Log
                        }
                        Page::Remote => Page::Remote,
                        Page::Activity => {
                            let layout = (self.mode == Mode::Server).then(|| {
                                deskrust_config::Layout::load(
                                    &self.settings,
                                    &self.settings.computer_name(),
                                )
                            });
                            self.activity
                                .ui(ui, self.core.is_running(), layout.as_ref());
                            Page::Activity
                        }
                        Page::Layout(mut editor) => {
                            let connected = self.status.clients.clone();
                            match editor.ui(ui, &connected) {
                                layout_editor::Outcome::Open => Page::Layout(editor),
                                layout_editor::Outcome::Cancel => Page::Main,
                                layout_editor::Outcome::Save(changes) => {
                                    match self.save_layout(&changes) {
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
                                    }
                                }
                            }
                        }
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
                                settings_page::Outcome::Save(form) => {
                                    match self.save_settings(&form) {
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
                                    }
                                }
                            }
                        }
                    };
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
