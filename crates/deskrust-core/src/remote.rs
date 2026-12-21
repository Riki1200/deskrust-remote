//! Remote control: a computer that already trusts this one may see this
//! screen and control it, when the user turned it on (off by default).
//!
//! One viewer at a time. The GUI is told who is viewing and can stop it.

use crate::screens;
use deskrust_client::Notifier;
use deskrust_config::Settings;
use deskrust_ipc::CoreEvent;
use deskrust_net::{Connection, Identity, Listener, ServerSecurity};
use deskrust_platform::{ClientScreen, Rect};
use deskrust_protocol::about::Monitor;
use deskrust_share::demo::DemoScreen;
use deskrust_share::host::{Capture, Ended, HostOptions, Input, serve};
use deskrust_share::proto::{ToHost, ToViewer};
use deskrust_share::tiles::Frame;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

const HANDSHAKE: Duration = Duration::from_secs(15);

/// The session now running, so the GUI can stop it.
#[derive(Debug, Default)]
pub(crate) struct RemoteHost {
    current: Mutex<Option<watch::Sender<bool>>>,
}

impl RemoteHost {
    /// End the session now running; `false` if there was none.
    pub(crate) fn stop_viewing(&self) -> bool {
        let tx = self.current.lock().ok().and_then(|mut c| c.take());
        tx.is_some_and(|tx| tx.send(true).is_ok())
    }

    /// Take the place of the running session; `None` if one is running.
    fn begin(&self) -> Option<watch::Receiver<bool>> {
        let mut current = self.current.lock().ok()?;
        if current.as_ref().is_some_and(|tx| !tx.is_closed()) {
            return None;
        }
        let (tx, rx) = watch::channel(false);
        *current = Some(tx);
        Some(rx)
    }
}

/// Listen for viewers while the core runs, if the user allowed it.
pub(crate) async fn run(
    settings: Settings,
    dry_run: bool,
    notify: Notifier,
    host: Arc<RemoteHost>,
) {
    let remote = settings.remote();
    if !remote.allow_control {
        return;
    }
    let sec = settings.security();
    if !sec.tls_enabled {
        log::warn!("remote control needs TLS: turn TLS on to let another computer see this one");
        return;
    }
    if let Err(e) = open_capture(dry_run) {
        log::warn!("remote control: {e}");
        return;
    }
    if !dry_run && !deskrust_platform::capture::allowed() {
        // macOS: shows its Screen Recording dialog once.
        let _ = deskrust_platform::capture::request();
        log::warn!(
            "remote control: allow DeskRust Remote in System Settings → Privacy & Security → \
             Screen & System Audio Recording, then restart it, so other computers can see \
             this screen"
        );
    }
    let identity = match Identity::load_or_generate(&sec.certificate) {
        Ok(i) => Arc::new(i),
        Err(e) => {
            log::error!(
                "remote control: cannot load {}: {e}",
                sec.certificate.display()
            );
            return;
        }
    };
    // A computer known either way (as a server or as a client) is trusted.
    let security = ServerSecurity::PeerAuthAny {
        identity,
        trusted: vec![sec.trusted_clients, sec.trusted_servers],
    };
    let listener =
        match Listener::bind((std::net::Ipv4Addr::UNSPECIFIED, remote.port), &security).await {
            Ok(l) => l,
            Err(e) => {
                log::error!("remote control: cannot listen on port {}: {e}", remote.port);
                return;
            }
        };
    log::info!(
        "remote control is on: trusted computers may see and control this screen (port {})",
        remote.port
    );
    let name = settings.computer_name();
    let settings = Arc::new(settings);
    loop {
        let incoming = match listener.accept().await {
            Ok(i) => i,
            Err(e) => {
                log::warn!("remote control: {e}");
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
        };
        let (host, notify, settings, name) = (
            Arc::clone(&host),
            Arc::clone(&notify),
            Arc::clone(&settings),
            name.clone(),
        );
        tokio::spawn(async move {
            let peer = format!("{:?}", incoming.peer());
            let conn = match incoming.handshake(HANDSHAKE).await {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("remote control: refused {peer}: {e}");
                    return;
                }
            };
            session(conn, &host, &notify, &settings, &name, dry_run).await;
        });
    }
}

async fn session(
    mut conn: Connection,
    host: &RemoteHost,
    notify: &Notifier,
    settings: &Settings,
    name: &str,
    dry_run: bool,
) {
    let Some(stop) = host.begin() else {
        let bye = ToViewer::Bye {
            reason: "Another computer is viewing this one".into(),
        };
        let _ = conn.writer.send_frame(&bye.encode()).await;
        return;
    };
    let capture = match open_capture(dry_run) {
        Ok(c) => c,
        Err(e) => {
            let bye = ToViewer::Bye { reason: e };
            let _ = conn.writer.send_frame(&bye.encode()).await;
            return;
        }
    };
    let mut input: Box<dyn Input> = if dry_run {
        Box::new(DemoInput)
    } else {
        let (events, _ignored) = tokio::sync::mpsc::unbounded_channel();
        match screens::open_client_screen(settings, events, false).await {
            Ok(screen) => Box::new(ScreenInput::new(screen)),
            Err(e) => {
                log::error!("remote control: cannot control this computer: {e}");
                let bye = ToViewer::Bye {
                    reason: "This computer cannot be controlled right now".into(),
                };
                let _ = conn.writer.send_frame(&bye.encode()).await;
                return;
            }
        }
    };
    let options = HostOptions {
        name: name.to_owned(),
        ..HostOptions::default()
    };
    let on_viewer = |viewer: &str| notify(CoreEvent::RemoteViewers(vec![viewer.to_owned()]));
    match serve(conn, capture, input.as_mut(), stop, &options, &on_viewer).await {
        Ok(Ended::Stopped) => log::info!("remote control: stopped on this computer"),
        Ok(Ended::ViewerLeft) => log::info!("remote control: the viewer left"),
        Err(e) => log::warn!("remote control: {e}"),
    }
    // Free the place unless a newer session already took it.
    if let Ok(mut c) = host.current.lock() {
        if c.as_ref().is_some_and(watch::Sender::is_closed) {
            *c = None;
        }
    }
    notify(CoreEvent::RemoteViewers(Vec::new()));
}

/// The screen to send: a made-up one in a dry run.
fn open_capture(dry_run: bool) -> Result<Box<dyn Capture>, String> {
    if dry_run {
        let sizes = screens::dry_run_monitors();
        if sizes.is_empty() {
            return Ok(Box::new(DemoScreen::new(1280, 800)));
        }
        let (mut x, mut monitors) = (0, Vec::new());
        for (i, (w, h)) in sizes.iter().enumerate() {
            monitors.push(Monitor {
                x,
                y: 0,
                width: *w,
                height: *h,
                main: i == 0,
            });
            x += w;
        }
        let height = sizes.iter().map(|s| s.1).max().unwrap_or(1);
        let (w, h) = (
            u32::try_from(x).unwrap_or(1),
            u32::try_from(height).unwrap_or(1),
        );
        return Ok(Box::new(DemoScreen::with_monitors(w, h, monitors)));
    }
    let capture = deskrust_platform::capture::ScreenCapture::open()?;
    Ok(Box::new(DesktopCapture {
        capture,
        monitors: Vec::new(),
    }))
}

/// This computer's desktop.
struct DesktopCapture {
    capture: deskrust_platform::capture::ScreenCapture,
    monitors: Vec<Monitor>,
}

impl Capture for DesktopCapture {
    fn grab(&mut self) -> Result<Frame, String> {
        let shot = self.capture.grab()?;
        self.monitors = shot
            .monitors
            .iter()
            .map(|(r, main)| Monitor {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
                main: *main,
            })
            .collect();
        Frame::new(shot.width, shot.height, shot.bgra).ok_or_else(|| "odd picture size".into())
    }

    fn monitors(&self) -> Vec<Monitor> {
        self.monitors.clone()
    }
}

/// In a dry run the viewer's input is only printed.
struct DemoInput;

impl Input for DemoInput {
    fn apply(&mut self, event: &ToHost) {
        log::info!("remote control (dry run): {event:?}");
    }
}

/// Replays the viewer's input with this computer's own input backend,
/// from picture pixels to desktop coordinates.
struct ScreenInput {
    screen: Box<dyn ClientScreen>,
    picture: (u32, u32),
}

impl ScreenInput {
    fn new(mut screen: Box<dyn ClientScreen>) -> Self {
        screen.enable();
        screen.enter(0);
        let shape = screen.shape();
        let picture = (
            u32::try_from(shape.width).unwrap_or(1),
            u32::try_from(shape.height).unwrap_or(1),
        );
        Self { screen, picture }
    }
}

/// A picture pixel to desktop coordinates (the picture may have more
/// pixels than the desktop has points, as on a Retina Mac).
fn to_desktop(shape: Rect, picture: (u32, u32), x: i32, y: i32) -> (i32, i32) {
    let scale = |v: i32, from: u32, to: i32| {
        let from = i64::from(from.max(1));
        let v = i64::from(v).clamp(0, from - 1);
        i32::try_from(v * i64::from(to) / from).unwrap_or(0)
    };
    (
        shape.x + scale(x, picture.0, shape.width),
        shape.y + scale(y, picture.1, shape.height),
    )
}

fn to_picture(shape: Rect, picture: (u32, u32), x: i32, y: i32) -> (i32, i32) {
    let scale = |v: i32, from: i32, to: u32| {
        let from = i64::from(from.max(1));
        i32::try_from(i64::from(v) * i64::from(to) / from).unwrap_or(0)
    };
    (
        scale(x - shape.x, shape.width, picture.0),
        scale(y - shape.y, shape.height, picture.1),
    )
}

impl Input for ScreenInput {
    fn apply(&mut self, event: &ToHost) {
        match *event {
            ToHost::MouseMove { x, y } => {
                let (x, y) = to_desktop(self.screen.shape(), self.picture, x, y);
                self.screen.mouse_move(x, y);
            }
            ToHost::Button { button, down: true } => self.screen.mouse_down(button),
            ToHost::Button {
                button,
                down: false,
            } => self.screen.mouse_up(button),
            ToHost::Wheel { dx, dy } => self.screen.mouse_wheel(dx, dy),
            ToHost::Key {
                id,
                mask,
                button,
                down: true,
            } => self.screen.key_down(id, mask, button, ""),
            ToHost::Key {
                id,
                mask,
                button,
                down: false,
            } => self.screen.key_up(id, mask, button),
            ToHost::Hello { .. } | ToHost::Ack { .. } | ToHost::Quality(_) => {}
        }
    }

    fn picture_size(&mut self, width: u32, height: u32) {
        self.picture = (width, height);
    }

    fn cursor(&mut self) -> Option<(i32, i32)> {
        let (x, y) = self.screen.cursor_pos();
        Some(to_picture(self.screen.shape(), self.picture, x, y))
    }

    fn release_all(&mut self) {
        self.screen.leave();
        self.screen.disable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retina_pixels_become_points_and_back() {
        let shape = Rect {
            x: 0,
            y: 0,
            width: 1512,
            height: 982,
        };
        let picture = (3024, 1964);
        assert_eq!(to_desktop(shape, picture, 3024 / 2, 1964 / 2), (756, 491));
        assert_eq!(to_desktop(shape, picture, -5, 99_999), (0, 981));
        assert_eq!(to_picture(shape, picture, 756, 491), (1512, 982));
        let left_monitor = Rect {
            x: -1920,
            y: 0,
            width: 3432,
            height: 1080,
        };
        assert_eq!(to_desktop(left_monitor, (3432, 1080), 0, 0), (-1920, 0));
        assert_eq!(to_picture(left_monitor, (3432, 1080), -1920, 0), (0, 0));
    }

    #[test]
    fn one_viewer_at_a_time() {
        let host = RemoteHost::default();
        let first = host.begin().expect("free");
        assert!(host.begin().is_none(), "a second viewer waits");
        assert!(host.stop_viewing());
        assert!(*first.borrow());
        assert!(!host.stop_viewing(), "nothing left to stop");
        drop(first);
        assert!(host.begin().is_some());
    }
}
