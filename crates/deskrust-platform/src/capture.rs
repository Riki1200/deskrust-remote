//! Pictures of the whole desktop, for remote control: GDI on Windows,
//! ScreenCaptureKit on macOS, the X protocol on X11. Wayland needs the
//! desktop portal and comes later.

use crate::Rect;

/// A picture of the desktop.
#[derive(Clone, PartialEq, Eq)]
pub struct Screenshot {
    /// What it shows, in desktop coordinates. The picture has one pixel
    /// per unit (points on a Mac, pixels elsewhere).
    pub area: Rect,
    pub width: u32,
    pub height: u32,
    /// BGRA rows without padding.
    pub bgra: Vec<u8>,
    /// Each monitor in picture pixels, and whether it is the main one.
    pub monitors: Vec<(Rect, bool)>,
}

impl std::fmt::Debug for Screenshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Screenshot({}x{} at {:?})",
            self.width, self.height, self.area
        )
    }
}

/// Monitors in desktop coordinates to picture pixels.
fn relative(monitors: Vec<(Rect, bool)>, area: Rect) -> Vec<(Rect, bool)> {
    monitors
        .into_iter()
        .map(|(r, main)| {
            (
                Rect {
                    x: r.x - area.x,
                    y: r.y - area.y,
                    ..r
                },
                main,
            )
        })
        .collect()
}

fn screenshot(
    area: Rect,
    bgra: Vec<u8>,
    monitors: Vec<(Rect, bool)>,
) -> Result<Screenshot, String> {
    let width = u32::try_from(area.width).map_err(|_| "odd desktop size")?;
    let height = u32::try_from(area.height).map_err(|_| "odd desktop size")?;
    if bgra.len() != width as usize * height as usize * 4 {
        return Err("the picture has the wrong size".into());
    }
    Ok(Screenshot {
        area,
        width,
        height,
        bgra,
        monitors: relative(monitors, area),
    })
}

/// Whether this app may take pictures of the screen. Only macOS asks
/// (Screen Recording); elsewhere it is always allowed.
#[must_use]
pub fn allowed() -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::sys::can_capture_screen();
    #[cfg(not(target_os = "macos"))]
    true
}

/// Ask for the permission to take pictures of the screen (macOS shows its
/// dialog once). `true` if it is already given.
#[must_use]
pub fn request() -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::sys::request_screen_capture();
    #[cfg(not(target_os = "macos"))]
    true
}

/// Takes pictures of the desktop, one at a time.
#[derive(Debug)]
pub struct ScreenCapture {
    inner: Inner,
}

#[derive(Debug)]
enum Inner {
    #[cfg(windows)]
    Windows,
    #[cfg(target_os = "macos")]
    Mac(crate::macos::sys::Capturer),
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    X11(X11Capture),
}

impl ScreenCapture {
    /// Ready to take pictures of this session's desktop.
    ///
    /// # Errors
    /// The desktop cannot be captured here (a Wayland session, for now).
    pub fn open() -> Result<Self, String> {
        #[cfg(windows)]
        {
            crate::mswin::sys::set_dpi_aware();
            Ok(Self {
                inner: Inner::Windows,
            })
        }
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                inner: Inner::Mac(crate::macos::sys::Capturer::default()),
            })
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
            if var("XDG_SESSION_TYPE").as_deref() == Some("wayland")
                || var("WAYLAND_DISPLAY").is_some()
            {
                return Err(
                    "seeing this screen from another computer does not work on Wayland yet".into(),
                );
            }
            #[cfg(feature = "x11")]
            return X11Capture::open().map(|c| Self {
                inner: Inner::X11(c),
            });
            #[cfg(not(feature = "x11"))]
            Err("X11 support is not built in".into())
        }
    }

    /// A picture of the whole desktop now.
    ///
    /// # Errors
    /// Why the picture could not be taken (no permission, display gone).
    pub fn grab(&mut self) -> Result<Screenshot, String> {
        match &mut self.inner {
            #[cfg(windows)]
            Inner::Windows => {
                use crate::mswin::sys;
                let area = sys::virtual_screen();
                let pixels = sys::capture_screen(area)?;
                screenshot(area, pixels, sys::monitor_rects())
            }
            #[cfg(target_os = "macos")]
            Inner::Mac(capturer) => {
                let (area, pixels) = capturer.grab()?;
                screenshot(area, pixels, crate::macos::sys::display_rects())
            }
            #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
            Inner::X11(x) => x.grab(),
        }
    }
}

/// The root window of the X display, read with `GetImage`.
#[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
#[derive(Debug)]
pub struct X11Capture {
    conn: x11rb::rust_connection::RustConnection,
    root: u32,
    width: u16,
    height: u16,
}

#[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
impl X11Capture {
    fn open() -> Result<Self, String> {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ImageOrder;
        let (conn, n) = x11rb::rust_connection::RustConnection::connect(None)
            .map_err(|e| format!("cannot open the X display: {e}"))?;
        let setup = conn.setup();
        if setup.image_byte_order != ImageOrder::LSB_FIRST {
            return Err("the X display sends pictures in an unusual byte order".into());
        }
        let screen = &setup.roots[n];
        let depth = screen.root_depth;
        let bpp = setup
            .pixmap_formats
            .iter()
            .find(|f| f.depth == depth)
            .map(|f| f.bits_per_pixel);
        if !matches!(depth, 24 | 32) || bpp != Some(32) {
            return Err(format!("the X display uses {depth}-bit colour, not 24"));
        }
        let (root, width, height) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
        Ok(Self {
            conn,
            root,
            width,
            height,
        })
    }

    fn grab(&mut self) -> Result<Screenshot, String> {
        use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
        let reply = self
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                self.root,
                0,
                0,
                self.width,
                self.height,
                !0,
            )
            .map_err(|e| format!("cannot read the screen: {e}"))?
            .reply()
            .map_err(|e| format!("cannot read the screen: {e}"))?;
        let area = Rect {
            x: 0,
            y: 0,
            width: i32::from(self.width),
            height: i32::from(self.height),
        };
        let mut pixels = reply.data;
        // The fourth byte is padding, not alpha.
        for p in pixels.chunks_exact_mut(4) {
            p[3] = 255;
        }
        screenshot(area, pixels, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads a real X display: run with `--ignored` where one is.
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    #[test]
    #[ignore = "needs an X display"]
    fn x11_reads_the_root_window() {
        let mut capture = X11Capture::open().unwrap();
        let shot = capture.grab().unwrap();
        assert!(shot.width > 0 && shot.height > 0);
        assert_eq!(
            shot.bgra.len(),
            shot.width as usize * shot.height as usize * 4
        );
        assert!(shot.bgra.chunks_exact(4).all(|p| p[3] == 255));
    }

    #[test]
    fn monitors_are_given_in_picture_pixels() {
        let area = Rect {
            x: -1920,
            y: -200,
            width: 3432,
            height: 1280,
        };
        let shot = screenshot(
            area,
            vec![0; 3432 * 1280 * 4],
            vec![
                (
                    Rect {
                        x: 0,
                        y: 0,
                        width: 1512,
                        height: 982,
                    },
                    true,
                ),
                (
                    Rect {
                        x: -1920,
                        y: -200,
                        width: 1920,
                        height: 1080,
                    },
                    false,
                ),
            ],
        )
        .unwrap();
        assert_eq!((shot.width, shot.height), (3432, 1280));
        assert_eq!(shot.monitors[0].0.x, 1920);
        assert_eq!(shot.monitors[0].0.y, 200);
        assert_eq!((shot.monitors[1].0.x, shot.monitors[1].0.y), (0, 0));
        assert!(screenshot(area, vec![0; 4], Vec::new()).is_err());
    }
}
