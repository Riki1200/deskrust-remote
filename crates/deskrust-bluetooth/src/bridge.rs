//! Turns a channel that the system drives from its own thread (macOS run
//! loop, Windows blocking socket) into an async byte stream.
//!
//! The system side pushes what it receives into [`Pipes::received`] and
//! takes what to send from [`Pipes::to_send`]. Either side closing is seen
//! by the other: the async side reads end-of-stream once `received` is
//! dropped, and `to_send` disconnects once the async side is dropped.

use deskrust_net::BoxIo;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

/// Largest piece handed to the system side at once.
const CHUNK: usize = 16 * 1024;

/// The system side of a bridged channel.
#[derive(Debug)]
pub(crate) struct Pipes {
    /// Bytes that arrived over Bluetooth.
    pub(crate) received: mpsc::UnboundedSender<Vec<u8>>,
    /// Bytes to send over Bluetooth.
    pub(crate) to_send: std::sync::mpsc::Receiver<Vec<u8>>,
}

/// Make the async stream and its system side. Must run inside a Tokio
/// runtime: it spawns the two copying tasks.
pub(crate) fn bridge() -> (BoxIo, Pipes) {
    let (app, inner) = tokio::io::duplex(4 * CHUNK);
    let (mut inner_rx, mut inner_tx) = tokio::io::split(inner);
    let (received, mut received_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (to_send_tx, to_send) = std::sync::mpsc::channel::<Vec<u8>>();

    // Bluetooth → app.
    tokio::spawn(async move {
        while let Some(bytes) = received_rx.recv().await {
            if inner_tx.write_all(&bytes).await.is_err() {
                break;
            }
        }
        let _ = inner_tx.shutdown().await;
    });
    // App → Bluetooth.
    tokio::spawn(async move {
        let mut buf = vec![0; CHUNK];
        loop {
            match inner_rx.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if to_send_tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });
    (Box::new(app), Pipes { received, to_send })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bytes_cross_both_ways_and_closing_is_seen() {
        let (mut app, pipes) = bridge();
        let system = std::thread::spawn(move || {
            // Echo until the app side closes.
            while let Ok(bytes) = pipes.to_send.recv() {
                if pipes.received.send(bytes).is_err() {
                    break;
                }
            }
        });
        app.write_all(b"hola").await.unwrap();
        let mut got = [0; 4];
        app.read_exact(&mut got).await.unwrap();
        assert_eq!(&got, b"hola");
        drop(app);
        // Joined off the runtime's thread: the copying tasks must keep
        // running for the close to reach the system side.
        tokio::task::spawn_blocking(move || system.join())
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn the_system_closing_ends_the_stream() {
        let (mut app, pipes) = bridge();
        pipes.received.send(b"bye".to_vec()).unwrap();
        drop(pipes);
        let mut all = Vec::new();
        app.read_to_end(&mut all).await.unwrap();
        assert_eq!(all, b"bye");
    }
}
