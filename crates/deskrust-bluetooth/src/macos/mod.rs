//! macOS: IOBluetooth RFCOMM.
//!
//! IOBluetooth delivers data through a delegate on the run loop of the
//! thread that opened the channel, so each channel gets its own thread that
//! runs that loop; [`crate::bridge`] links it to the async side.
//!
//! A Mac is a Bluetooth **client** for now: it connects to a Linux or
//! Windows server. Accepting connections needs an SDP record published
//! through an API Apple has left behind, and that is not done yet.

mod sys;

use crate::Device;
use deskrust_net::{BoxIo, Peer};
use std::io;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;

/// Time to find the service on the other computer and open the channel.
const OPEN_TIMEOUT: Duration = Duration::from_secs(40);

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

pub(crate) struct Serving;

impl Serving {
    #[allow(clippy::unused_async)]
    pub(crate) async fn check(&self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) async fn serve(_incoming: UnboundedSender<(BoxIo, Peer)>) -> io::Result<Serving> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "a Mac cannot accept Bluetooth connections yet: make the Mac the client",
    ))
}
