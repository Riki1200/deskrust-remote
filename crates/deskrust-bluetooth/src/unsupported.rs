//! Systems without a Bluetooth backend (FreeBSD and others).

use crate::Device;
use deskrust_net::{BoxIo, Peer};
use std::io;
use tokio::sync::mpsc::UnboundedSender;

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "Bluetooth is not supported on this system",
    )
}

pub(crate) async fn paired_devices() -> io::Result<Vec<Device>> {
    Err(unsupported())
}

pub(crate) async fn dial(_address: &str) -> io::Result<BoxIo> {
    Err(unsupported())
}

pub(crate) struct Serving;

impl Serving {
    #[allow(clippy::unused_async)]
    pub(crate) async fn check(&self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) async fn serve(_incoming: UnboundedSender<(BoxIo, Peer)>) -> io::Result<Serving> {
    Err(unsupported())
}
