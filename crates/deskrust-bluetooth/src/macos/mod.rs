//! macOS: IOBluetooth RFCOMM.
//!
//! IOBluetooth delivers data through a delegate on the run loop of the
//! thread that opened the channel, so each channel gets its own thread that
//! runs that loop; [`crate::bridge`] links it to the async side.
//!
//! As a server, a Mac publishes an SDP record for the service and is told
//! of each channel a client opens; one thread serves them all.

mod sys;

use crate::Device;
use deskrust_net::{BoxIo, Peer};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// Time to find the service on the other computer and open the channel.
const OPEN_TIMEOUT: Duration = Duration::from_secs(40);
/// Time to publish the service.
const START_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) async fn paired_devices() -> io::Result<Vec<Device>> {
    tokio::task::spawn_blocking(sys::paired_devices)
        .await
        .map_err(io::Error::other)?
}

pub(crate) async fn dial(address: &str) -> io::Result<BoxIo> {
    let (io, pipes) = crate::bridge::bridge();
    let (opened_tx, opened_rx) = tokio::sync::oneshot::channel();
    let address = address.to_owned();
    std::thread::Builder::new()
        .name("bluetooth".into())
        .spawn(move || sys::run_client(&address, pipes, opened_tx))?;
    match tokio::time::timeout(OPEN_TIMEOUT, opened_rx).await {
        Ok(Ok(Ok(()))) => Ok(io),
        Ok(Ok(Err(e))) => Err(e),
        Ok(Err(_)) => Err(io::Error::other("the Bluetooth thread ended")),
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Bluetooth connection timed out",
        )),
    }
}

/// The server thread, while it runs.
pub(crate) struct Serving {
    stop: Arc<AtomicBool>,
    /// Set when the server thread ends (Bluetooth was turned off).
    ended: Arc<AtomicBool>,
}

impl Serving {
    #[allow(clippy::unused_async)] // async on Linux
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
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Publish the service and accept clients on a thread of its own, where
/// IOBluetooth delivers its callbacks.
pub(crate) async fn serve(incoming: UnboundedSender<(BoxIo, Peer)>) -> io::Result<Serving> {
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let ended = Arc::new(AtomicBool::new(false));
    let runtime = tokio::runtime::Handle::current();
    let (s, e) = (Arc::clone(&stop), Arc::clone(&ended));
    std::thread::Builder::new()
        .name("bluetooth-server".into())
        .spawn(move || sys::run_server(incoming, runtime, ready_tx, &s, &e))?;
    match tokio::time::timeout(START_TIMEOUT, ready_rx).await {
        Ok(Ok(Ok(()))) => Ok(Serving { stop, ended }),
        Ok(Ok(Err(e))) => Err(e),
        Ok(Err(_)) => Err(io::Error::other("the Bluetooth thread ended")),
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Bluetooth did not start in time",
            ))
        }
    }
}
