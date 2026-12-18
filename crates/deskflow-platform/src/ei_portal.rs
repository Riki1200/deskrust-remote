//! The RemoteDesktop portal session behind [`crate::ei::EiScreen`]: device
//! permission, the EIS socket, and the clipboard (C++
//! `PortalRemoteDesktop` + `PortalClipboard`).
//!
//! The portal clipboard is asynchronous while [`crate::ClientScreen`] is
//! not, so a task keeps a copy: it reads a local app's clipboard as soon as
//! it changes, and serves ours when an app pastes.

use crate::ei::EiError;
use crate::{ScreenEvent, ScreenEvents};
use ashpd::desktop::PersistMode;
use ashpd::desktop::Session;
use ashpd::desktop::clipboard::Clipboard;
use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop};
use deskflow_protocol::clipboard::{ClipboardData, Format};
use deskflow_protocol::message::ClipboardId;
use futures_util::StreamExt as _;
use std::io::{Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};

const TEXT_MIMES: [&str; 3] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
const HTML_MIME: &str = "text/html";
/// Largest local clipboard read, like the C++ default limit (3 MiB... with room).
const MAX_READ: u64 = 16 * 1024 * 1024;

struct Inner {
    proxy: RemoteDesktop<'static>,
    session: Session<'static, RemoteDesktop<'static>>,
    clipboard: Option<Clipboard<'static>>,
    /// What we offer to local apps (set by the server).
    ours: Mutex<Option<ClipboardData>>,
    /// The last clipboard a local app set.
    local: Mutex<Option<ClipboardData>>,
}

pub(crate) struct PortalSession {
    inner: Arc<Inner>,
    task: Option<tokio::task::JoinHandle<()>>,
}

fn portal(e: ashpd::Error) -> EiError {
    EiError::Portal(e.to_string())
}

impl PortalSession {
    /// Ask for keyboard and pointer (and the clipboard), start the session,
    /// connect to EIS. Returns the EIS socket, the session and the new
    /// restore token.
    pub(crate) async fn start(
        restore_token: Option<&str>,
        events: ScreenEvents,
    ) -> Result<(OwnedFd, Self, Option<String>), EiError> {
        let proxy = RemoteDesktop::new().await.map_err(portal)?;
        let session = proxy.create_session().await.map_err(portal)?;
        proxy
            .select_devices(
                &session,
                DeviceType::Keyboard | DeviceType::Pointer,
                restore_token.filter(|t| !t.is_empty()),
                PersistMode::ExplicitlyRevoked,
            )
            .await
            .map_err(portal)?;
        // The clipboard must be requested before Start.
        let clipboard = match Clipboard::new().await {
            Ok(c) => match c.request(&session).await {
                Ok(()) => Some(c),
                Err(e) => {
                    log::warn!("clipboard portal unavailable: {e}");
                    None
                }
            },
            Err(e) => {
                log::warn!("clipboard portal unavailable: {e}");
                None
            }
        };
        let started = proxy
            .start(&session, None)
            .await
            .map_err(portal)?
            .response()
            .map_err(portal)?;
        let token = started.restore_token().map(str::to_owned);
        let fd = proxy.connect_to_eis(&session).await.map_err(portal)?;
        let has_clipboard = clipboard.is_some();
        let inner = Arc::new(Inner {
            proxy,
            session,
            clipboard,
            ours: Mutex::new(None),
            local: Mutex::new(None),
        });
        let task = has_clipboard.then(|| tokio::spawn(clipboard_task(Arc::clone(&inner), events)));
        Ok((fd, Self { inner, task }, token))
    }

    /// The server's clipboard: offer it to local apps.
    pub(crate) fn set_clipboard(&self, id: ClipboardId, data: ClipboardData) {
        if id != 0 || self.inner.clipboard.is_none() {
            return; // Wayland has no primary selection through the portal
        }
        let mimes: Vec<&'static str> = offered_mimes(&data);
        *lock(&self.inner.ours) = Some(data);
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            if let Some(c) = &inner.clipboard {
                if let Err(e) = c.set_selection(&inner.session, &mimes).await {
                    log::warn!("cannot set the clipboard: {e}");
                }
            }
        });
    }

    /// The last clipboard a local app set.
    pub(crate) fn clipboard(&self, id: ClipboardId) -> Option<ClipboardData> {
        if id != 0 {
            return None;
        }
        lock(&self.inner.local).clone()
    }

    pub(crate) fn close(mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
        let inner = Arc::clone(&self.inner);
        // Best effort: the session also ends when the D-Bus connection does.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = inner.session.close().await;
                drop(inner.proxy.clone());
            });
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn offered_mimes(data: &ClipboardData) -> Vec<&'static str> {
    let mut mimes = Vec::new();
    if data.formats.contains_key(&Format::Text) {
        mimes.extend(TEXT_MIMES);
    }
    if data.formats.contains_key(&Format::Html) {
        mimes.push(HTML_MIME);
    }
    mimes
}

async fn clipboard_task(inner: Arc<Inner>, events: ScreenEvents) {
    let Some(clipboard) = &inner.clipboard else {
        return;
    };
    let (owner, transfer) = match (
        clipboard.receive_selection_owner_changed().await,
        clipboard.receive_selection_transfer().await,
    ) {
        (Ok(o), Ok(t)) => (o, t),
        (Err(e), _) | (_, Err(e)) => {
            log::warn!("clipboard portal signals unavailable: {e}");
            return;
        }
    };
    let mut owner = std::pin::pin!(owner);
    let mut transfer = std::pin::pin!(transfer);
    loop {
        tokio::select! {
            Some((_, change)) = owner.next() => {
                if change.session_is_owner() == Some(true) {
                    continue; // our own set_selection
                }
                let mimes = change.mime_types();
                if let Some(data) = read_local(&inner, clipboard, &mimes).await {
                    *lock(&inner.local) = Some(data);
                    let _ = events.send(ScreenEvent::ClipboardGrabbed(0));
                }
            }
            Some((_, mime, serial)) = transfer.next() => {
                let bytes = lock(&inner.ours).as_ref().and_then(|d| bytes_for(d, &mime));
                let ok = match (bytes, clipboard.selection_write(&inner.session, serial).await) {
                    (Some(bytes), Ok(fd)) => write_fd(fd.into(), bytes).await,
                    _ => false,
                };
                let _ = clipboard.selection_write_done(&inner.session, serial, ok).await;
            }
            else => return,
        }
    }
}

fn bytes_for(data: &ClipboardData, mime: &str) -> Option<Vec<u8>> {
    if mime == HTML_MIME {
        data.formats.get(&Format::Html).cloned()
    } else if TEXT_MIMES.contains(&mime) {
        data.formats.get(&Format::Text).cloned()
    } else {
        None
    }
}

async fn read_local(
    inner: &Inner,
    clipboard: &Clipboard<'static>,
    mimes: &[String],
) -> Option<ClipboardData> {
    let mut data = ClipboardData::default();
    if let Some(mime) = TEXT_MIMES.iter().find(|m| mimes.iter().any(|x| x == *m)) {
        if let Ok(fd) = clipboard.selection_read(&inner.session, mime).await {
            if let Some(bytes) = read_fd(fd.into()).await {
                data.formats.insert(Format::Text, bytes);
            }
        }
    }
    if mimes.iter().any(|m| m == HTML_MIME) {
        if let Ok(fd) = clipboard.selection_read(&inner.session, HTML_MIME).await {
            if let Some(bytes) = read_fd(fd.into()).await {
                data.formats.insert(Format::Html, bytes);
            }
        }
    }
    (!data.formats.is_empty()).then_some(data)
}

async fn read_fd(fd: OwnedFd) -> Option<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        std::fs::File::from(fd)
            .take(MAX_READ)
            .read_to_end(&mut out)
            .ok()
            .map(|_| out)
    })
    .await
    .ok()
    .flatten()
}

async fn write_fd(fd: OwnedFd, bytes: Vec<u8>) -> bool {
    tokio::task::spawn_blocking(move || std::fs::File::from(fd).write_all(&bytes).is_ok())
        .await
        .unwrap_or(false)
}
