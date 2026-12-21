//! Pick the screen backend for this session.

use deskrust_config::Settings;
use deskrust_platform::{
    ClientScreen, RecordingScreen, Rect, ScreenEvents, ServerScreen, ServerScreenEvents,
};
use deskrust_protocol::clipboard::ClipboardData;

/// The display system the session runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Session {
    Wayland,
    X11,
    Windows,
    MacOs,
    Unknown,
}

/// Whether opening the screen shows the user a permission dialog and
/// waits for the answer: the Wayland portals do.
#[must_use]
pub(crate) fn asks_permission() -> bool {
    matches!(detect(), Session::Wayland)
}

/// Same rule as the C++ core: Wayland when the session says so.
#[must_use]
pub(crate) fn detect() -> Session {
    if cfg!(windows) {
        return Session::Windows;
    }
    if cfg!(target_os = "macos") {
        return Session::MacOs;
    }
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if var("XDG_SESSION_TYPE").as_deref() == Some("wayland") || var("WAYLAND_DISPLAY").is_some() {
        Session::Wayland
    } else if var("DISPLAY").is_some() {
        Session::X11
    } else {
        Session::Unknown
    }
}

/// `DESKRUST_DRY_RUN_MONITORS=1512x982,1920x1080`: the dry-run client
/// pretends to have these monitors side by side (for screenshots of a
/// multi-monitor computer).
pub(crate) fn dry_run_monitors() -> Vec<(i32, i32)> {
    parse_sizes(&std::env::var("DESKRUST_DRY_RUN_MONITORS").unwrap_or_default())
}

fn parse_sizes(text: &str) -> Vec<(i32, i32)> {
    text.split(',')
        .filter_map(|one| {
            let (w, h) = one.trim().split_once('x')?;
            let (w, h) = (w.parse::<i32>().ok()?, h.parse::<i32>().ok()?);
            ((1..=16384).contains(&w) && (1..=16384).contains(&h)).then_some((w, h))
        })
        .take(deskrust_protocol::about::MAX_MONITORS)
        .collect()
}

/// Open the client screen for this session.
///
/// # Errors
/// A message for the log.
#[allow(clippy::unused_async)] // async only with the Wayland backend
pub(crate) async fn open_client_screen(
    settings: &Settings,
    events: ScreenEvents,
    dry_run: bool,
) -> Result<Box<dyn ClientScreen>, String> {
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let _ = settings;
    if dry_run {
        log::info!("dry run: input is printed, not injected");
        drop(events);
        let screen = RecordingScreen::new(1920, 1080).printing();
        let sizes = dry_run_monitors();
        return Ok(Box::new(if sizes.is_empty() {
            screen
        } else {
            screen.with_monitors(&sizes)
        }));
    }
    match detect() {
        #[cfg(all(unix, not(target_os = "macos")))]
        Session::Wayland => wayland(settings, events).await,
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        Session::Wayland => Err("Wayland support is not built in".into()),
        #[cfg(all(unix, not(target_os = "macos")))]
        Session::X11 => {
            let screen =
                deskrust_platform::x11::X11Screen::open(events).map_err(|e| e.to_string())?;
            Ok(Box::new(screen))
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        Session::X11 => Err("X11 support is not built in".into()),
        #[cfg(windows)]
        Session::Windows => Ok(Box::new(deskrust_platform::mswin::WindowsScreen::open(
            events,
        )?)),
        #[cfg(not(windows))]
        Session::Windows => Err("Windows support is not built in".into()),
        #[cfg(target_os = "macos")]
        Session::MacOs => Ok(Box::new(deskrust_platform::macos::MacScreen::open(events)?)),
        #[cfg(not(target_os = "macos"))]
        Session::MacOs => Err("macOS support is not built in".into()),
        Session::Unknown => {
            Err("no graphical session found (neither WAYLAND_DISPLAY nor DISPLAY is set)".into())
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
async fn wayland(
    settings: &Settings,
    events: ScreenEvents,
) -> Result<Box<dyn ClientScreen>, String> {
    use deskrust_platform::ei::{EiOptions, EiScreen};
    let saved = settings.client().xdp_restore_token;
    let options = EiOptions {
        restore_token: (!saved.is_empty()).then_some(saved.clone()),
        use_env_socket: std::env::var_os("LIBEI_SOCKET").is_some(),
    };
    log::info!("asking the desktop for remote input (the first time it shows a dialog)");
    let (screen, token) = EiScreen::connect(events, options)
        .await
        .map_err(|e| e.to_string())?;
    if let (Some(token), Some(path)) = (token, settings.path()) {
        if token != saved {
            match deskrust_config::write_value(path, "client/xdpRestoreToken", &token) {
                Ok(()) => log::debug!("saved the portal restore token"),
                Err(e) => log::warn!("cannot save the portal restore token: {e}"),
            }
        }
    }
    if !screen.wait_ready(std::time::Duration::from_secs(10)).await {
        log::warn!("the compositor has not given us a pointer and keyboard yet");
    }
    Ok(Box::new(screen))
}

/// A server screen that never captures: for `--dry-run` (clients can
/// connect, nothing moves). It holds the event sender without using it: the
/// server stops when that channel closes.
#[derive(Debug)]
struct DryRunServerScreen {
    _events: ServerScreenEvents,
}

impl ServerScreen for DryRunServerScreen {
    fn shape(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }
    fn cursor_pos(&self) -> (i32, i32) {
        (960, 540)
    }
    fn enter(&mut self, x: i32, y: i32) {
        log::info!("dry run: cursor back at {x},{y}");
    }
    fn leave(&mut self) -> bool {
        log::info!("dry run: would capture input");
        true
    }
    fn warp(&mut self, _x: i32, _y: i32) {}
    fn set_clipboard(&mut self, id: u8, data: &ClipboardData) {
        log::info!(
            "dry run: clipboard {id} set ({} formats)",
            data.formats.len()
        );
    }
    fn clipboard(&mut self, _id: u8) -> Option<ClipboardData> {
        None
    }
}

/// Open the server screen for this session.
///
/// # Errors
/// A message for the log.
#[allow(clippy::unused_async)] // async only with the Wayland backend
pub(crate) async fn open_server_screen(
    events: ServerScreenEvents,
    dry_run: bool,
) -> Result<Box<dyn ServerScreen>, String> {
    if dry_run {
        log::info!("dry run: input is not captured");
        return Ok(Box::new(DryRunServerScreen { _events: events }));
    }
    match detect() {
        #[cfg(all(unix, not(target_os = "macos")))]
        Session::X11 => {
            let screen = deskrust_platform::x11::X11Screen::open_server(events)
                .map_err(|e| e.to_string())?;
            Ok(Box::new(screen))
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        Session::X11 => Err("X11 support is not built in".into()),
        #[cfg(all(unix, not(target_os = "macos")))]
        Session::Wayland => {
            log::info!("asking the desktop to let this computer share its keyboard and mouse");
            let screen = deskrust_platform::ei_capture::EiCaptureScreen::open(events)
                .await
                .map_err(|e| e.to_string())?;
            Ok(Box::new(screen))
        }
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        Session::Wayland => Err("Wayland support is not built in".into()),
        #[cfg(windows)]
        Session::Windows => Ok(Box::new(
            deskrust_platform::mswin::WindowsScreen::open_server(events)?,
        )),
        #[cfg(not(windows))]
        Session::Windows => Err("Windows support is not built in".into()),
        #[cfg(target_os = "macos")]
        Session::MacOs => Ok(Box::new(deskrust_platform::macos::MacServerScreen::open(
            events,
        )?)),
        #[cfg(not(target_os = "macos"))]
        Session::MacOs => Err("macOS support is not built in".into()),
        Session::Unknown => {
            Err("no graphical session found (neither WAYLAND_DISPLAY nor DISPLAY is set)".into())
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn monitor_sizes_are_read_and_junk_skipped() {
        assert_eq!(
            super::parse_sizes("1512x982, 1920x1080,0x5,axb,99999x1"),
            vec![(1512, 982), (1920, 1080)]
        );
        assert!(super::parse_sizes("").is_empty());
    }
}
