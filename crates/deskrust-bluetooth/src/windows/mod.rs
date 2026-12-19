//! Windows: Winsock Bluetooth (RFCOMM) sockets.
//!
//! The sockets are blocking; each connection gets a reading and a writing
//! thread, linked to the async side by [`crate::bridge`]. A server
//! publishes its SDP record with `WSASetService`; a client connects by
//! service UUID and Windows finds the channel.

mod sys;

use crate::Device;
use crate::bridge::{Pipes, bridge};
use deskrust_net::{BoxIo, Peer};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc::UnboundedSender;

pub(crate) async fn paired_devices() -> io::Result<Vec<Device>> {
    tokio::task::spawn_blocking(sys::paired_devices)
        .await
        .map_err(io::Error::other)?
}

/// Copy between a connected socket and the async side until either closes.
fn pump(socket: sys::Socket, pipes: Pipes) -> io::Result<()> {
    let socket = Arc::new(socket);
    let Pipes { received, to_send } = pipes;
    let reader = Arc::clone(&socket);
    std::thread::Builder::new()
        .name("bluetooth-read".into())
        .spawn(move || {
            let mut buf = vec![0; 16 * 1024];
            loop {
                match reader.recv(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if received.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        log::debug!("Bluetooth read: {e}");
                        break;
                    }
                }
            }
            // Dropping `received` ends the stream for the app.
        })?;
    std::thread::Builder::new()
        .name("bluetooth-write".into())
        .spawn(move || {
            while let Ok(bytes) = to_send.recv() {
                if let Err(e) = socket.send_all(&bytes) {
                    log::debug!("Bluetooth write: {e}");
                    break;
                }
            }
            // The app closed (or the link failed): wake the reader.
            socket.shutdown();
        })?;
    Ok(())
}

pub(crate) async fn dial(address: &str) -> io::Result<BoxIo> {
    let number = crate::address_number(address)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a Bluetooth address"))?;
    let socket = tokio::task::spawn_blocking(move || sys::connect(number))
        .await
        .map_err(io::Error::other)??;
    let (io, pipes) = bridge();
    pump(socket, pipes)?;
    Ok(io)
}

pub(crate) struct Serving {
    listener: Arc<sys::Socket>,
    stopped: Arc<AtomicBool>,
    /// Set when the accept thread ends (Bluetooth was turned off).
    ended: Arc<AtomicBool>,
    _registration: sys::Registration,
}

impl Serving {
    #[allow(clippy::unused_async)] // async on the other systems
    pub(crate) async fn check(&self) -> io::Result<()> {
        if self.ended.load(Ordering::SeqCst) {
            Err(io::Error::other("Bluetooth stopped accepting clients"))
        } else {
            Ok(())
        }
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        // Closing the socket ends the blocking accept.
        self.listener.close();
    }
}

pub(crate) async fn serve(incoming: UnboundedSender<(BoxIo, Peer)>) -> io::Result<Serving> {
    let (listener, registration) = tokio::task::spawn_blocking(sys::listen)
        .await
        .map_err(io::Error::other)??;
    let listener = Arc::new(listener);
    let stopped = Arc::new(AtomicBool::new(false));
    let runtime = tokio::runtime::Handle::current();
    let ended = Arc::new(AtomicBool::new(false));
    let (accepting, stop, done) = (
        Arc::clone(&listener),
        Arc::clone(&stopped),
        Arc::clone(&ended),
    );
    std::thread::Builder::new()
        .name("bluetooth-accept".into())
        .spawn(move || {
            loop {
                let (socket, number) = match accepting.accept() {
                    Ok(v) => v,
                    Err(e) => {
                        if !stop.load(Ordering::SeqCst) {
                            log::warn!("Bluetooth accept failed: {e}");
                        }
                        break;
                    }
                };
                let address = crate::address_text(number);
                log::info!("Bluetooth connection from {address}");
                let _entered = runtime.enter();
                let (io, pipes) = bridge();
                if let Err(e) = pump(socket, pipes) {
                    log::warn!("Bluetooth connection from {address}: {e}");
                    continue;
                }
                if incoming.send((io, Peer::Bluetooth(address))).is_err() {
                    break;
                }
            }
            done.store(true, Ordering::SeqCst);
        })?;
    log::info!("accepting clients over Bluetooth");
    Ok(Serving {
        listener,
        stopped,
        ended,
        _registration: registration,
    })
}
