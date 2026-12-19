//! Wayland client backend: input injection through libei (the `reis`
//! crate), connected via the RemoteDesktop portal (`ashpd`), as the C++
//! `EiComputer` + `PortalRemoteDesktop`.
//!
//! The compositor asks the user once; the portal's restore token returned
//! by [`EiScreen::connect`] skips the dialog next time when saved in
//! `client/xdpRestoreToken`.

use crate::keyboard::{KeySink, Keyboard};
use crate::{ClientScreen, Rect, ScreenEvent, ScreenEvents};
use deskrust_protocol::clipboard::ClipboardData;
use deskrust_protocol::keys::{ButtonId, KeyButton, KeyId, ModifierMask};
use deskrust_protocol::message::ClipboardId;
use futures_util::StreamExt as _;
use reis::ei;
use reis::event::{DeviceCapability, EiEvent};
use std::collections::HashSet;
use std::fmt;
use std::os::unix::fs::FileExt as _;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard};

/// Why the backend could not start.
#[derive(Debug)]
pub enum EiError {
    /// The portal call failed or the user cancelled the dialog.
    Portal(String),
    /// The EIS connection failed.
    Ei(String),
}

impl fmt::Display for EiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Portal(e) => write!(f, "remote desktop portal: {e}"),
            Self::Ei(e) => write!(f, "libei: {e}"),
        }
    }
}

impl std::error::Error for EiError {}

/// How to reach the compositor.
#[derive(Debug, Clone, Default)]
pub struct EiOptions {
    /// Portal restore token from a previous session.
    pub restore_token: Option<String>,
    /// Use `$LIBEI_SOCKET` instead of the portal (tests, compositors that
    /// hand out sockets directly).
    pub use_env_socket: bool,
}

const NAME: &str = "deskrust-client";

/// Linux input button codes (`linux/input-event-codes.h`).
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;

/// Deskflow button id to evdev code, as C++ `EiComputer::fakeMouseButton`.
#[must_use]
pub fn evdev_button(button: ButtonId) -> u32 {
    match button {
        1 => BTN_LEFT,
        2 => BTN_MIDDLE,
        3 => BTN_RIGHT,
        n => BTN_LEFT + u32::from(n.saturating_sub(1)),
    }
}

struct DeviceSlot {
    device: reis::event::Device,
    resumed: bool,
}

struct Shared {
    conn: reis::event::Connection,
    devices: Vec<DeviceSlot>,
    emulating: HashSet<reis::event::Device>,
    sequence: u32,
    shape: Rect,
    cursor: (i32, i32),
    on_screen: bool,
    keyboard: Keyboard,
    buttons: HashSet<u32>,
    clipboards: [Option<ClipboardData>; 2],
    /// Press the server's physical keys and let this layout type.
    physical: Option<crate::phys_keys::KeyOrigin>,
}

impl Shared {
    fn device_for(&self, cap: DeviceCapability) -> Option<reis::event::Device> {
        self.devices
            .iter()
            .find(|s| s.resumed && s.device.has_capability(cap))
            .map(|s| s.device.clone())
    }

    /// Run `f` on the device with `cap`, inside an emulation sequence,
    /// followed by a frame and a flush.
    fn emit(&mut self, cap: DeviceCapability, f: impl FnOnce(&reis::event::Device)) {
        let Some(device) = self.device_for(cap) else {
            return;
        };
        if !self.emulating.contains(&device) {
            device
                .device()
                .start_emulating(self.conn.serial(), self.sequence);
            self.sequence = self.sequence.wrapping_add(1);
            self.emulating.insert(device.clone());
        }
        f(&device);
        device.device().frame(self.conn.serial(), now_us());
        let _ = self.conn.flush();
    }

    fn stop_emulating(&mut self) {
        for device in self.emulating.drain() {
            device.device().stop_emulating(self.conn.serial());
        }
        let _ = self.conn.flush();
    }

    fn release_all(&mut self) {
        let mut keyboard = std::mem::take(&mut self.keyboard);
        keyboard.release_all(&mut KeyEmitter(self));
        self.keyboard = keyboard;
        let buttons: Vec<u32> = self.buttons.drain().collect();
        for code in buttons {
            self.emit(DeviceCapability::Button, |d| {
                if let Some(b) = d.interface::<ei::Button>() {
                    b.button(code, ei::button::ButtonState::Released);
                }
            });
        }
    }

    fn update_shape(&mut self) -> bool {
        let regions: Vec<_> = self
            .devices
            .iter()
            .filter(|s| s.device.has_capability(DeviceCapability::PointerAbsolute))
            .flat_map(|s| {
                s.device
                    .regions()
                    .iter()
                    .map(|r| (r.x, r.y, r.width, r.height))
            })
            .collect();
        if regions.is_empty() {
            return false;
        }
        let to_i32 = |v: u32| i32::try_from(v).unwrap_or(i32::MAX);
        let x0 = regions.iter().map(|r| to_i32(r.0)).min().unwrap_or(0);
        let y0 = regions.iter().map(|r| to_i32(r.1)).min().unwrap_or(0);
        let x1 = regions
            .iter()
            .map(|r| to_i32(r.0).saturating_add(to_i32(r.2)))
            .max()
            .unwrap_or(0);
        let y1 = regions
            .iter()
            .map(|r| to_i32(r.1).saturating_add(to_i32(r.3)))
            .max()
            .unwrap_or(0);
        let shape = Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        let changed = shape != self.shape;
        if changed {
            log::info!(
                "screen shape: {}x{} at {},{}",
                shape.width,
                shape.height,
                shape.x,
                shape.y
            );
            if self.shape == Rect::default() {
                self.cursor = shape.center();
            }
            self.shape = shape;
        }
        changed
    }
}

/// Sends keyboard keys for [`Keyboard`].
struct KeyEmitter<'a>(&'a mut Shared);

impl KeySink for KeyEmitter<'_> {
    fn key(&mut self, code: u32, down: bool) {
        let state = if down {
            ei::keyboard::KeyState::Press
        } else {
            ei::keyboard::KeyState::Released
        };
        self.0.emit(DeviceCapability::Keyboard, |d| {
            if let Some(k) = d.interface::<ei::Keyboard>() {
                k.key(code, state);
            }
        });
    }
}

/// CLOCK_MONOTONIC in microseconds, the libei time base.
fn now_us() -> u64 {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    u64::try_from(t.tv_sec).unwrap_or(0) * 1_000_000 + u64::try_from(t.tv_nsec).unwrap_or(0) / 1000
}

/// The Wayland client screen.
pub struct EiScreen {
    shared: Arc<Mutex<Shared>>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
    portal: Option<crate::ei_portal::PortalSession>,
}

impl fmt::Debug for EiScreen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.lock();
        f.debug_struct("EiScreen")
            .field("shape", &s.shape)
            .field("portal", &self.portal.is_some())
            .finish()
    }
}

impl EiScreen {
    /// Open the session. Returns the screen and the portal's new restore
    /// token (save it for next time). Must run inside a tokio runtime.
    ///
    /// # Errors
    /// The portal refused or the compositor has no EIS.
    pub async fn connect(
        events: ScreenEvents,
        options: EiOptions,
    ) -> Result<(Self, Option<String>), EiError> {
        let (socket, portal, token) = if options.use_env_socket {
            let path = std::env::var_os("LIBEI_SOCKET")
                .ok_or_else(|| EiError::Ei("LIBEI_SOCKET is not set".into()))?;
            let path = std::path::Path::new(&path);
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                std::env::var_os("XDG_RUNTIME_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_default()
                    .join(path)
            };
            (
                UnixStream::connect(path).map_err(|e| EiError::Ei(e.to_string()))?,
                None,
                None,
            )
        } else {
            let (fd, portal, token) = crate::ei_portal::PortalSession::start(
                options.restore_token.as_deref(),
                events.clone(),
            )
            .await?;
            (UnixStream::from(fd), Some(portal), token)
        };
        let mut screen = Self::from_socket(socket, events).await?;
        screen.portal = portal;
        Ok((screen, token))
    }

    /// Use an already connected EIS socket.
    ///
    /// # Errors
    /// The libei handshake failed.
    pub async fn from_socket(socket: UnixStream, events: ScreenEvents) -> Result<Self, EiError> {
        // reis' event stream is not Send: it lives on its own thread with a
        // small runtime; injection calls only share the connection.
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("deskrust-ei".into())
            .spawn(move || ei_thread(socket, events, ready_tx, stop_rx))
            .map_err(|e| EiError::Ei(e.to_string()))?;
        let shared = ready_rx
            .await
            .map_err(|_| EiError::Ei("event thread ended".into()))??;
        Ok(Self {
            shared,
            stop: Some(stop_tx),
            thread: Some(thread),
            portal: None,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Wait until the compositor has given us a usable pointer and keyboard,
    /// up to `timeout`. Returns whether it did.
    pub async fn wait_ready(&self, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            {
                let s = self.lock();
                if s.device_for(DeviceCapability::PointerAbsolute).is_some()
                    && s.device_for(DeviceCapability::Keyboard).is_some()
                    && s.shape != Rect::default()
                {
                    return true;
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

impl Drop for EiScreen {
    fn drop(&mut self) {
        {
            let mut s = self.lock();
            s.release_all();
            s.stop_emulating();
        }
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(portal) = self.portal.take() {
            portal.close();
        }
    }
}

type Ready = tokio::sync::oneshot::Sender<Result<Arc<Mutex<Shared>>, EiError>>;

fn ei_thread(
    socket: UnixStream,
    events: ScreenEvents,
    ready: Ready,
    stop: tokio::sync::oneshot::Receiver<()>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ready.send(Err(EiError::Ei(e.to_string())));
            return;
        }
    };
    rt.block_on(async move {
        let setup = async {
            let ctx = ei::Context::new(socket).map_err(|e| EiError::Ei(e.to_string()))?;
            ctx.handshake_tokio(NAME, ei::handshake::ContextType::Sender)
                .await
                .map_err(|e| EiError::Ei(e.to_string()))
        };
        let (conn, stream) = match setup.await {
            Ok(ok) => ok,
            Err(e) => {
                let _ = ready.send(Err(e));
                return;
            }
        };
        let shared = Arc::new(Mutex::new(Shared {
            conn,
            devices: Vec::new(),
            emulating: HashSet::new(),
            sequence: 1,
            shape: Rect::default(),
            cursor: (0, 0),
            on_screen: false,
            keyboard: Keyboard::default(),
            buttons: HashSet::new(),
            clipboards: [None, None],
            physical: None,
        }));
        if ready.send(Ok(Arc::clone(&shared))).is_err() {
            return;
        }
        tokio::select! {
            () = run_events(stream, shared, events) => {}
            _ = stop => {}
        }
    });
}

async fn run_events(
    mut stream: reis::tokio::EiConvertEventStream,
    shared: Arc<Mutex<Shared>>,
    events: ScreenEvents,
) {
    let caps = DeviceCapability::Pointer
        | DeviceCapability::PointerAbsolute
        | DeviceCapability::Keyboard
        | DeviceCapability::Button
        | DeviceCapability::Scroll;
    while let Some(event) = stream.next().await {
        let event = match event {
            Ok(e) => e,
            Err(e) => {
                let _ = events.send(ScreenEvent::Failed(format!("libei: {e}")));
                return;
            }
        };
        let mut s = shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match event {
            EiEvent::SeatAdded(seat) => {
                log::debug!("ei seat {:?}", seat.seat.name());
                seat.seat.bind_capabilities(caps);
                let _ = s.conn.flush();
            }
            EiEvent::DeviceAdded(added) => {
                let device = added.device;
                log::debug!("ei device added: {:?}", device.name());
                if let Some(keymap) = device.keymap() {
                    match read_keymap(keymap) {
                        Ok(index) => {
                            log::info!("keyboard layout loaded: {} symbols", index.len());
                            s.keyboard.set_index(index);
                        }
                        Err(e) => log::warn!("cannot read keymap: {e}"),
                    }
                }
                s.devices.push(DeviceSlot {
                    device,
                    resumed: false,
                });
                if s.update_shape() {
                    let _ = events.send(ScreenEvent::ShapeChanged);
                }
            }
            EiEvent::DeviceResumed(r) => {
                if let Some(slot) = s.devices.iter_mut().find(|d| d.device == r.device) {
                    slot.resumed = true;
                }
            }
            EiEvent::DevicePaused(p) => {
                if let Some(slot) = s.devices.iter_mut().find(|d| d.device == p.device) {
                    slot.resumed = false;
                }
                s.emulating.remove(&p.device);
            }
            EiEvent::DeviceRemoved(r) => {
                s.devices.retain(|d| d.device != r.device);
                s.emulating.remove(&r.device);
                if s.update_shape() {
                    let _ = events.send(ScreenEvent::ShapeChanged);
                }
            }
            EiEvent::KeyboardModifiers(m) => {
                // Real modifier bits: Lock = 1 << 1, Mod2 (Num Lock) = 1 << 4.
                s.keyboard
                    .set_locks(m.locked & 0x02 != 0, m.locked & 0x10 != 0);
            }
            EiEvent::Disconnected(d) => {
                drop(s);
                let _ = events.send(ScreenEvent::Failed(format!(
                    "the compositor ended the input session: {:?}",
                    d.reason
                )));
                return;
            }
            _ => {}
        }
    }
    let _ = events.send(ScreenEvent::Failed(
        "the compositor closed the input connection".into(),
    ));
}

fn read_keymap(keymap: &reis::event::Keymap) -> Result<crate::keyboard::KeyIndex, String> {
    if keymap.type_ != ei::keyboard::KeymapType::Xkb {
        return Err("not an XKB keymap".into());
    }
    let file = std::fs::File::from(keymap.fd.try_clone().map_err(|e| e.to_string())?);
    let mut buf = vec![0u8; keymap.size as usize];
    file.read_exact_at(&mut buf, 0).map_err(|e| e.to_string())?;
    while buf.last() == Some(&0) {
        buf.pop();
    }
    let parsed = crate::xkb::keymap_from_text(&buf)?;
    Ok(crate::xkb::key_index(&parsed, 8))
}

impl ClientScreen for EiScreen {
    fn shape(&self) -> Rect {
        self.lock().shape
    }

    fn cursor_pos(&self) -> (i32, i32) {
        self.lock().cursor
    }

    fn disable(&mut self) {
        let mut s = self.lock();
        s.release_all();
        s.stop_emulating();
        s.on_screen = false;
    }

    fn enter(&mut self, mask: ModifierMask) {
        let mut s = self.lock();
        s.on_screen = true;
        let (x, y) = s.cursor;
        s.emit(DeviceCapability::PointerAbsolute, |d| {
            if let Some(p) = d.interface::<ei::PointerAbsolute>() {
                p.motion_absolute(x as f32, y as f32);
            }
        });
        let mut keyboard = std::mem::take(&mut s.keyboard);
        keyboard.sync_locks(&mut KeyEmitter(&mut s), mask);
        s.keyboard = keyboard;
    }

    fn leave(&mut self) {
        let mut s = self.lock();
        s.release_all();
        s.stop_emulating();
        s.on_screen = false;
    }

    fn physical_keys(&mut self, origin: Option<crate::phys_keys::KeyOrigin>) {
        crate::log_physical(origin);
        self.lock().physical = origin;
    }

    fn key_down(&mut self, key: KeyId, _mask: ModifierMask, button: KeyButton, _language: &str) {
        let mut s = self.lock();
        let mut keyboard = std::mem::take(&mut s.keyboard);
        if let Some(e) = s
            .physical
            .and_then(|o| crate::phys_keys::evdev_code(o, button))
        {
            // libei takes evdev codes.
            keyboard.press_code(&mut KeyEmitter(&mut s), button, u32::from(e));
            s.keyboard = keyboard;
            return;
        }
        let typed = keyboard.key_down(&mut KeyEmitter(&mut s), key, button);
        s.keyboard = keyboard;
        if !typed {
            log::debug!("no key for id {key:#06x} in this layout");
        }
    }

    fn key_repeat(
        &mut self,
        _key: KeyId,
        _mask: ModifierMask,
        _count: u16,
        _button: KeyButton,
        _: &str,
    ) {
        // The key is held: the compositor repeats it.
    }

    fn key_up(&mut self, key: KeyId, _mask: ModifierMask, button: KeyButton) {
        let mut s = self.lock();
        let mut keyboard = std::mem::take(&mut s.keyboard);
        keyboard.key_up(&mut KeyEmitter(&mut s), key, button);
        s.keyboard = keyboard;
    }

    fn mouse_down(&mut self, button: ButtonId) {
        let code = evdev_button(button);
        let mut s = self.lock();
        s.buttons.insert(code);
        s.emit(DeviceCapability::Button, |d| {
            if let Some(b) = d.interface::<ei::Button>() {
                b.button(code, ei::button::ButtonState::Press);
            }
        });
    }

    fn mouse_up(&mut self, button: ButtonId) {
        let code = evdev_button(button);
        let mut s = self.lock();
        s.buttons.remove(&code);
        s.emit(DeviceCapability::Button, |d| {
            if let Some(b) = d.interface::<ei::Button>() {
                b.button(code, ei::button::ButtonState::Released);
            }
        });
    }

    fn mouse_move(&mut self, x: i32, y: i32) {
        let mut s = self.lock();
        s.cursor = (x, y);
        if !s.on_screen {
            return; // the position for the coming enter
        }
        s.emit(DeviceCapability::PointerAbsolute, |d| {
            if let Some(p) = d.interface::<ei::PointerAbsolute>() {
                p.motion_absolute(x as f32, y as f32);
            }
        });
    }

    fn mouse_relative_move(&mut self, dx: i32, dy: i32) {
        let mut s = self.lock();
        s.cursor = (s.cursor.0 + dx, s.cursor.1 + dy);
        s.emit(DeviceCapability::Pointer, |d| {
            if let Some(p) = d.interface::<ei::Pointer>() {
                p.motion_relative(dx as f32, dy as f32);
            }
        });
    }

    fn mouse_wheel(&mut self, x_delta: i32, y_delta: i32) {
        // libei scrolls the other way round (C++ EiComputer::fakeMouseWheel).
        let mut s = self.lock();
        s.emit(DeviceCapability::Scroll, |d| {
            if let Some(sc) = d.interface::<ei::Scroll>() {
                sc.scroll_discrete(-x_delta, -y_delta);
            }
        });
    }

    fn set_clipboard(&mut self, id: ClipboardId, data: &ClipboardData) {
        if let Some(portal) = &self.portal {
            portal.set_clipboard(id, data.clone());
        }
        if let Some(slot) = self.lock().clipboards.get_mut(usize::from(id)) {
            *slot = Some(data.clone());
        }
    }

    fn clipboard(&mut self, id: ClipboardId) -> Option<ClipboardData> {
        if let Some(portal) = &self.portal {
            if let Some(data) = portal.clipboard(id) {
                return Some(data);
            }
        }
        self.lock()
            .clipboards
            .get(usize::from(id))
            .cloned()
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_like_cpp() {
        assert_eq!(evdev_button(1), BTN_LEFT);
        assert_eq!(evdev_button(2), BTN_MIDDLE);
        assert_eq!(evdev_button(3), BTN_RIGHT);
        assert_eq!(evdev_button(4), 0x113); // BTN_SIDE
        assert_eq!(evdev_button(5), 0x114); // BTN_EXTRA
    }
}
