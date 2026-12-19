//! The tray icon: a StatusNotifierItem over D-Bus on Linux and the BSDs
//! (`ksni`), the system tray APIs on Windows and macOS (`tray-icon`).

use crate::core::Waker;
use std::sync::mpsc::Sender;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Show,
    Start,
    Stop,
    Quit,
}

/// The application icon, drawn here so no image file or decoder is
/// needed: two screens side by side on a rounded blue square. RGBA.
pub(crate) fn icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    let radius = s * 0.22;
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // distance outside the rounded square
            let dx = (radius - fx).max(fx - (s - radius)).max(0.0);
            let dy = (radius - fy).max(fy - (s - radius)).max(0.0);
            let outside = (dx * dx + dy * dy).sqrt() - radius;
            let alpha = (0.5 - outside).clamp(0.0, 1.0);
            let in_rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
                fx >= x0 * s && fx < x1 * s && fy >= y0 * s && fy < y1 * s
            };
            let screen = in_rect(0.14, 0.28, 0.46, 0.62) || in_rect(0.54, 0.28, 0.86, 0.62);
            let stand = in_rect(0.27, 0.62, 0.33, 0.72)
                || in_rect(0.67, 0.62, 0.73, 0.72)
                || in_rect(0.20, 0.72, 0.40, 0.76)
                || in_rect(0.60, 0.72, 0.80, 0.76);
            let (r, g, b) = if screen || stand {
                (250, 250, 252)
            } else {
                (34, 112, 214)
            };
            out.extend_from_slice(&[r, g, b, (alpha * 255.0).round() as u8]);
        }
    }
    out
}

#[cfg(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly"
))]
mod imp {
    use super::{Action, icon_rgba};
    use crate::core::Waker;
    use crate::i18n::tr;
    use deskrust_config::settings::{APP_NAME, DISPLAY_NAME};
    use ksni::TrayMethods as _;
    use ksni::menu::{MenuItem, StandardItem};
    use std::sync::mpsc::Sender;

    struct Sni {
        actions: Sender<Action>,
        wake: Waker,
        running: bool,
        status: String,
    }

    impl std::fmt::Debug for Sni {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Sni")
                .field("running", &self.running)
                .finish()
        }
    }

    impl Sni {
        fn send(&self, a: Action) {
            let _ = self.actions.send(a);
            (self.wake)();
        }
    }

    fn item(label: &str, enabled: bool, action: Action) -> MenuItem<Sni> {
        StandardItem {
            label: label.to_owned(),
            enabled,
            activate: Box::new(move |t: &mut Sni| t.send(action)),
            ..Default::default()
        }
        .into()
    }

    impl ksni::Tray for Sni {
        fn id(&self) -> String {
            APP_NAME.into()
        }

        fn title(&self) -> String {
            DISPLAY_NAME.into()
        }

        fn icon_name(&self) -> String {
            // The installed theme icon when there is one, else the pixmap.
            APP_NAME.into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            [22u32, 32, 48]
                .into_iter()
                .map(|size| {
                    let mut data = icon_rgba(size);
                    // RGBA to ARGB, network byte order.
                    for px in data.chunks_exact_mut(4) {
                        px.rotate_right(1);
                    }
                    ksni::Icon {
                        width: size as i32,
                        height: size as i32,
                        data,
                    }
                })
                .collect()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: DISPLAY_NAME.into(),
                description: self.status.clone(),
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.send(Action::Show);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            vec![
                item(tr("Show"), true, Action::Show),
                MenuItem::Separator,
                item(tr("Start"), !self.running, Action::Start),
                item(tr("Stop"), self.running, Action::Stop),
                MenuItem::Separator,
                item(tr("Quit"), true, Action::Quit),
            ]
        }
    }

    pub(crate) struct Tray {
        handle: ksni::Handle<Sni>,
        runtime: tokio::runtime::Handle,
    }

    impl std::fmt::Debug for Tray {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Tray").finish_non_exhaustive()
        }
    }

    impl Tray {
        /// `None` when no tray host is running (e.g. GNOME without the
        /// AppIndicator extension).
        pub(crate) fn new(
            runtime: &tokio::runtime::Runtime,
            actions: Sender<Action>,
            wake: Waker,
        ) -> Option<Self> {
            let tray = Sni {
                actions,
                wake,
                running: false,
                status: String::new(),
            };
            // A tray host that never answers must not keep the window
            // from opening.
            let spawned = runtime.block_on(async {
                tokio::time::timeout(std::time::Duration::from_secs(3), tray.spawn()).await
            });
            match spawned {
                Ok(Ok(handle)) => Some(Self {
                    handle,
                    runtime: runtime.handle().clone(),
                }),
                Ok(Err(e)) => {
                    log::info!("no tray icon: {e}");
                    None
                }
                Err(_) => {
                    log::warn!("no tray icon: the desktop did not answer in time");
                    None
                }
            }
        }

        pub(crate) fn update(&self, running: bool, status: String) {
            let handle = self.handle.clone();
            self.runtime.spawn(async move {
                handle
                    .update(move |t| {
                        t.running = running;
                        t.status = status;
                    })
                    .await;
            });
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use super::{Action, icon_rgba};
    use crate::core::Waker;
    use crate::i18n::tr;
    use deskrust_config::settings::DISPLAY_NAME;
    use std::sync::mpsc::Sender;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    pub(crate) struct Tray {
        icon: TrayIcon,
        start: MenuItem,
        stop: MenuItem,
    }

    impl std::fmt::Debug for Tray {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("Tray").finish_non_exhaustive()
        }
    }

    impl Tray {
        /// Must run on the main thread, inside the event loop.
        pub(crate) fn new(
            _runtime: &tokio::runtime::Runtime,
            actions: Sender<Action>,
            wake: Waker,
        ) -> Option<Self> {
            let menu = Menu::new();
            let show = MenuItem::new(tr("Show"), true, None);
            let start = MenuItem::new(tr("Start"), true, None);
            let stop = MenuItem::new(tr("Stop"), false, None);
            let quit = MenuItem::new(tr("Quit"), true, None);
            let sep = PredefinedMenuItem::separator();
            let sep2 = PredefinedMenuItem::separator();
            if let Err(e) = menu.append_items(&[&show, &sep, &start, &stop, &sep2, &quit]) {
                log::warn!("no tray menu: {e}");
                return None;
            }
            let ids = [
                (show.id().clone(), Action::Show),
                (start.id().clone(), Action::Start),
                (stop.id().clone(), Action::Stop),
                (quit.id().clone(), Action::Quit),
            ];
            {
                let actions = actions.clone();
                let wake = wake.clone();
                MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
                    if let Some((_, a)) = ids.iter().find(|(id, _)| *id == e.id) {
                        let _ = actions.send(*a);
                        wake();
                    }
                }));
            }
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = e
                {
                    let _ = actions.send(Action::Show);
                    wake();
                }
            }));
            let icon = tray_icon::Icon::from_rgba(icon_rgba(32), 32, 32).ok()?;
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip(DISPLAY_NAME)
                .with_icon(icon)
                .build()
                .map_err(|e| log::warn!("no tray icon: {e}"))
                .ok()?;
            Some(Self { icon, start, stop })
        }

        pub(crate) fn update(&self, running: bool, status: String) {
            self.start.set_enabled(!running);
            self.stop.set_enabled(running);
            let _ = self
                .icon
                .set_tooltip(Some(format!("{DISPLAY_NAME}: {status}")));
        }
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd",
    target_os = "dragonfly",
    windows,
    target_os = "macos"
)))]
mod imp {
    use super::Action;
    use crate::core::Waker;
    use std::sync::mpsc::Sender;

    #[derive(Debug)]
    pub(crate) struct Tray;

    impl Tray {
        pub(crate) fn new(
            _runtime: &tokio::runtime::Runtime,
            _actions: Sender<Action>,
            _wake: Waker,
        ) -> Option<Self> {
            None
        }

        pub(crate) fn update(&self, _running: bool, _status: String) {}
    }
}

pub(crate) use imp::Tray;

/// Create the tray icon, if this desktop has a tray.
pub(crate) fn create(
    runtime: &tokio::runtime::Runtime,
    actions: Sender<Action>,
    wake: Waker,
) -> Option<Tray> {
    Tray::new(runtime, actions, wake)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_the_right_size_and_transparent_corners() {
        let px = icon_rgba(32);
        assert_eq!(px.len(), 32 * 32 * 4);
        assert_eq!(px[3], 0, "top-left corner is transparent");
        let mid = (16 * 32 + 16) * 4;
        assert_eq!(px[mid + 3], 255);
    }
}
