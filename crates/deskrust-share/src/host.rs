//! The computer being seen: sends its screen and replays the viewer's mouse
//! and keyboard.
//!
//! One picture at a time: the next is taken only after the viewer has
//! acknowledged the last, so a slow link gets fewer pictures instead of a
//! growing delay.

use crate::proto::{Tile, TileData, ToHost, ToViewer, VERSION};
use crate::tiles::{Encoder, Frame};
use deskrust_net::{Connection, FrameReader, FrameWriter};
use deskrust_protocol::about::Monitor;
use std::collections::VecDeque;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

/// Most bytes of tiles in one message (the network layer takes 4 MiB).
const MAX_CHUNK: usize = 3 * 1024 * 1024;
/// How long the viewer has to say hello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Takes pictures of the screen.
pub trait Capture: Send {
    /// A picture of the whole screen now. May block for a few milliseconds.
    ///
    /// # Errors
    /// Why the screen cannot be captured (no permission, display gone...).
    fn grab(&mut self) -> Result<Frame, String>;

    /// Where the monitors are, in picture pixels; empty if unknown.
    fn monitors(&self) -> Vec<Monitor> {
        Vec::new()
    }
}

/// Plays the viewer's input on this computer.
pub trait Input: Send {
    /// A mouse or keyboard message ([`ToHost::MouseMove`], `Button`, `Wheel`
    /// or `Key`).
    fn apply(&mut self, event: &ToHost);

    /// The picture is now `width` x `height` pixels: the coordinates of
    /// the next mouse messages are in it.
    fn picture_size(&mut self, _width: u32, _height: u32) {}

    /// Where the cursor is, in picture pixels, if known.
    fn cursor(&mut self) -> Option<(i32, i32)> {
        None
    }

    /// The session ended: let go of every key and button still held.
    fn release_all(&mut self) {}
}

/// How the host sends pictures.
#[derive(Debug, Clone)]
pub struct HostOptions {
    /// This computer's name, shown to the viewer.
    pub name: String,
    /// JPEG quality until the viewer asks for another.
    pub quality: u8,
    /// Shortest time between two pictures.
    pub min_interval: Duration,
}

impl Default for HostOptions {
    fn default() -> Self {
        Self {
            name: String::new(),
            quality: 70,
            // About 30 pictures a second at most.
            min_interval: Duration::from_millis(33),
        }
    }
}

/// Why a session ended without an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The viewer closed the connection or said goodbye.
    ViewerLeft,
    /// Stopped on this computer.
    Stopped,
}

type Grab = (
    Box<dyn Capture>,
    Encoder,
    Result<(u32, u32, Vec<Monitor>, Vec<Tile>), String>,
);

fn start_grab(mut capture: Box<dyn Capture>, mut encoder: Encoder) -> JoinHandle<Grab> {
    tokio::task::spawn_blocking(move || {
        let result = capture.grab().map(|frame| {
            let (w, h) = (frame.width, frame.height);
            (w, h, capture.monitors(), encoder.encode(frame))
        });
        (capture, encoder, result)
    })
}

/// Split tiles into messages that fit the network layer.
fn chunks(tiles: Vec<Tile>) -> VecDeque<Vec<Tile>> {
    let mut out = VecDeque::new();
    let (mut chunk, mut size) = (Vec::new(), 0usize);
    for t in tiles {
        let len = 13
            + match &t.data {
                TileData::Solid(_) => 0,
                TileData::Jpeg(b) => b.len(),
            };
        if size + len > MAX_CHUNK && !chunk.is_empty() {
            out.push_back(std::mem::take(&mut chunk));
            size = 0;
        }
        size += len;
        chunk.push(t);
    }
    if !chunk.is_empty() {
        out.push_back(chunk);
    }
    out
}

async fn send(writer: &mut FrameWriter, msg: &ToViewer) -> Result<(), String> {
    writer
        .send_frame(&msg.encode())
        .await
        .map_err(|e| format!("cannot send to the viewer: {e}"))
}

async fn bye(writer: &mut FrameWriter, reason: &str) {
    let _ = send(
        writer,
        &ToViewer::Bye {
            reason: reason.to_owned(),
        },
    )
    .await;
    let _ = writer.shutdown().await;
}

/// `None` when the viewer closed the connection.
async fn receive(reader: &mut FrameReader) -> Result<Option<ToHost>, String> {
    match reader.next_frame().await {
        Ok(Some(bytes)) => ToHost::decode(&bytes)
            .map(Some)
            .ok_or_else(|| "the viewer sent a broken message".to_owned()),
        Ok(None) => Ok(None),
        Err(e) => Err(format!("connection to the viewer lost: {e}")),
    }
}

/// Serve one viewer until it leaves, `stop` turns true, or something fails.
/// `on_viewer` gets the viewer's name once it said hello.
///
/// # Errors
/// The connection broke, the viewer misbehaved, or the screen cannot be
/// captured; the viewer is told why when possible.
pub async fn serve(
    conn: Connection,
    capture: Box<dyn Capture>,
    input: &mut dyn Input,
    mut stop: watch::Receiver<bool>,
    options: &HostOptions,
    on_viewer: &(dyn Fn(&str) + Sync),
) -> Result<Ended, String> {
    let (mut reader, mut writer) = conn.split();
    send(
        &mut writer,
        &ToViewer::Hello {
            version: VERSION,
            name: options.name.clone(),
        },
    )
    .await?;
    match tokio::time::timeout(HELLO_TIMEOUT, receive(&mut reader)).await {
        Ok(Ok(Some(ToHost::Hello { version, name }))) => {
            if version != VERSION {
                let why = format!("the viewer speaks version {version}, this computer {VERSION}");
                bye(&mut writer, &why).await;
                return Err(why);
            }
            log::info!("remote control: \"{name}\" is viewing this screen");
            on_viewer(&name);
        }
        Ok(Ok(None)) => return Ok(Ended::ViewerLeft),
        Ok(Err(e)) => return Err(e),
        Ok(Ok(Some(_))) => return Err("the viewer did not say hello".into()),
        Err(_) => return Err("the viewer did not say hello in time".into()),
    }
    let result = session(&mut reader, &mut writer, capture, input, &mut stop, options).await;
    input.release_all();
    match &result {
        Ok(Ended::Stopped) => bye(&mut writer, "Stopped on the other computer").await,
        Ok(Ended::ViewerLeft) => {}
        Err(e) => bye(&mut writer, e).await,
    }
    result
}

async fn session(
    reader: &mut FrameReader,
    writer: &mut FrameWriter,
    capture: Box<dyn Capture>,
    input: &mut dyn Input,
    stop: &mut watch::Receiver<bool>,
    options: &HostOptions,
) -> Result<Ended, String> {
    let mut idle: Option<(Box<dyn Capture>, Encoder)> =
        Some((capture, Encoder::new(options.quality)));
    let mut grabbing: Option<JoinHandle<Grab>> = None;
    let mut queue: VecDeque<Vec<Tile>> = VecDeque::new();
    let mut waiting: Option<u32> = None;
    let mut seq: u32 = 0;
    let mut quality = options.quality;
    let mut screen: Option<(u32, u32, Vec<Monitor>)> = None;
    let mut cursor: Option<(i32, i32)> = None;
    let mut next_grab = Instant::now();

    loop {
        if *stop.borrow() {
            return Ok(Ended::Stopped);
        }
        // Send the next piece of the picture once the last was drawn.
        if waiting.is_none() {
            if let Some(tiles) = queue.pop_front() {
                seq = seq.wrapping_add(1);
                send(writer, &ToViewer::Tiles { seq, tiles }).await?;
                waiting = Some(seq);
                continue;
            }
        }
        let may_grab = waiting.is_none() && queue.is_empty() && idle.is_some();
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() {
                    return Ok(Ended::Stopped);
                }
            }
            msg = receive(reader) => {
                match msg? {
                    None => return Ok(Ended::ViewerLeft),
                    Some(ToHost::Ack { seq: s }) => {
                        if waiting == Some(s) {
                            waiting = None;
                        }
                    }
                    Some(ToHost::Quality(q)) => quality = q,
                    Some(ToHost::Hello { .. }) => {}
                    Some(event) => input.apply(&event),
                }
            }
            done = async { grabbing.as_mut().expect("checked").await }, if grabbing.is_some() => {
                grabbing = None;
                let (capture, encoder, result) =
                    done.map_err(|e| format!("screen capture stopped: {e}"))?;
                idle = Some((capture, encoder));
                let (width, height, monitors, tiles) = result?;
                let shape = (width, height, monitors);
                if screen.as_ref() != Some(&shape) {
                    input.picture_size(shape.0, shape.1);
                    send(writer, &ToViewer::Screen {
                        width: shape.0,
                        height: shape.1,
                        monitors: shape.2.clone(),
                    })
                    .await?;
                    screen = Some(shape);
                }
                queue = chunks(tiles);
                let now = input.cursor();
                if now.is_some() && now != cursor {
                    cursor = now;
                    let (x, y) = now.unwrap_or_default();
                    send(writer, &ToViewer::Cursor { x, y }).await?;
                }
            }
            () = tokio::time::sleep_until(next_grab), if may_grab => {
                let (capture, mut encoder) = idle.take().expect("checked");
                encoder.set_quality(quality);
                next_grab = Instant::now() + options.min_interval;
                grabbing = Some(start_grab(capture, encoder));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(len: usize) -> Tile {
        Tile {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            data: TileData::Jpeg(vec![0; len]),
        }
    }

    #[test]
    fn big_pictures_travel_in_pieces() {
        assert!(chunks(Vec::new()).is_empty());
        assert_eq!(chunks(vec![jpeg(10), jpeg(10)]).len(), 1);
        let big = chunks(vec![jpeg(MAX_CHUNK / 2), jpeg(MAX_CHUNK / 2), jpeg(10)]);
        assert_eq!(big.iter().map(Vec::len).collect::<Vec<_>>(), [1, 2]);
        // A tile is never dropped, even one larger than a piece.
        assert_eq!(chunks(vec![jpeg(MAX_CHUNK * 2)]).len(), 1);
    }
}
