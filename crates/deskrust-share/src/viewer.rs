//! The computer that looks: receives the other screen as decoded pieces and
//! sends mouse and keyboard input.
//!
//! [`spawn`] runs the connection on its own thread so a GUI without an
//! async runtime can use it: input goes in with [`ViewerHandle::send`],
//! pictures come out of [`ViewerHandle::events`].

use crate::proto::{ToHost, ToViewer, VERSION};
use crate::tiles::{Patch, decode};
use deskrust_net::{ClientSecurity, Connection, FrameWriter, connect};
use deskrust_protocol::about::Monitor;
use std::sync::mpsc;
use std::time::Duration;
use tokio::sync::mpsc as tmpsc;

/// What the viewer sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerEvent {
    /// Connected and greeted; `name` is the other computer's.
    Connected { name: String },
    /// The screen's size changed: start a new picture of this size.
    Screen {
        width: u32,
        height: u32,
        monitors: Vec<Monitor>,
    },
    /// Pieces of the picture to paste.
    Patches(Vec<Patch>),
    /// Where the other computer's cursor is.
    Cursor { x: i32, y: i32 },
    /// The session is over, and why.
    Closed(String),
}

/// Runs a session on its own thread; dropping it ends the session.
#[derive(Debug)]
pub struct ViewerHandle {
    input: tmpsc::UnboundedSender<ToHost>,
    pub events: mpsc::Receiver<ViewerEvent>,
}

impl ViewerHandle {
    /// Send mouse or keyboard input (or a quality change).
    pub fn send(&self, msg: ToHost) {
        let _ = self.input.send(msg);
    }
}

/// Where to connect and as whom.
#[derive(Debug, Clone)]
pub struct ViewerOptions {
    pub address: String,
    pub port: u16,
    pub security: ClientSecurity,
    /// This computer's name, shown on the other one.
    pub name: String,
    pub timeout: Duration,
}

/// Connect on a new thread. `wake` is called after each event (to repaint).
#[must_use]
pub fn spawn(options: ViewerOptions, wake: Box<dyn Fn() + Send + Sync>) -> ViewerHandle {
    let (input, input_rx) = tmpsc::unbounded_channel();
    let (events_tx, events) = mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("remote-view".into())
        .spawn(move || {
            let emit = |e: ViewerEvent| {
                let _ = events_tx.send(e);
                wake();
            };
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(r) => r,
                Err(e) => return emit(ViewerEvent::Closed(format!("cannot start: {e}"))),
            };
            let reason = runtime.block_on(async {
                let host = options.address.trim().to_owned();
                let conn = match connect(
                    (host.as_str(), options.port),
                    &host,
                    &options.security,
                    options.timeout,
                )
                .await
                {
                    Ok(c) => c,
                    Err(e) => return format!("Cannot connect: {e}"),
                };
                match run(conn, &options.name, input_rx, &emit).await {
                    Ok(reason) | Err(reason) => reason,
                }
            });
            emit(ViewerEvent::Closed(reason));
        });
    if let Err(e) = thread {
        log::error!("cannot start the remote view: {e}");
    }
    ViewerHandle { input, events }
}

async fn send(writer: &mut FrameWriter, msg: &ToHost) -> Result<(), String> {
    writer
        .send_frame(&msg.encode())
        .await
        .map_err(|e| format!("Connection lost: {e}"))
}

/// Talk to a host until either side ends. `Ok` carries the reason to show.
///
/// # Errors
/// The connection broke or the host sent something broken.
pub async fn run(
    conn: Connection,
    name: &str,
    mut input: tmpsc::UnboundedReceiver<ToHost>,
    emit: &(dyn Fn(ViewerEvent) + Sync),
) -> Result<String, String> {
    let (mut reader, mut writer) = conn.split();
    send(
        &mut writer,
        &ToHost::Hello {
            version: VERSION,
            name: name.to_owned(),
        },
    )
    .await?;
    let mut size: Option<(u32, u32)> = None;
    loop {
        tokio::select! {
            msg = input.recv() => {
                let Some(msg) = msg else {
                    let _ = writer.shutdown().await;
                    return Ok("Closed".into());
                };
                send(&mut writer, &msg).await?;
            }
            frame = reader.next_frame() => {
                let bytes = match frame {
                    Ok(Some(b)) => b,
                    Ok(None) => return Ok("The other computer closed the session".into()),
                    Err(e) => return Err(format!("Connection lost: {e}")),
                };
                let msg = ToViewer::decode(&bytes)
                    .ok_or_else(|| "The other computer sent a broken message".to_owned())?;
                match msg {
                    ToViewer::Hello { version, name } => {
                        if version != VERSION {
                            return Err(format!(
                                "The other computer speaks version {version}, this one {VERSION}: update both"
                            ));
                        }
                        emit(ViewerEvent::Connected { name });
                    }
                    ToViewer::Screen { width, height, monitors } => {
                        size = Some((width, height));
                        emit(ViewerEvent::Screen { width, height, monitors });
                    }
                    ToViewer::Tiles { seq, tiles } => {
                        let (w, h) = size.ok_or("Pictures came before the screen size")?;
                        let patches = tiles
                            .iter()
                            .map(|t| decode(t, w, h))
                            .collect::<Result<Vec<_>, _>>()?;
                        emit(ViewerEvent::Patches(patches));
                        send(&mut writer, &ToHost::Ack { seq }).await?;
                    }
                    ToViewer::Cursor { x, y } => emit(ViewerEvent::Cursor { x, y }),
                    ToViewer::Bye { reason } => return Ok(reason),
                }
            }
        }
    }
}
