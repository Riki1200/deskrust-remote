//! Screen sharing: see another computer's screen and control it.
//!
//! The host ([`host::serve`]) sends pictures of its screen as tiles that
//! changed and replays the viewer's input; the viewer ([`viewer::spawn`])
//! decodes the tiles and sends mouse and keyboard. Both ends are computers
//! that already trust each other: the connection is TLS with the same
//! certificates as the rest of the app.

pub mod demo;
pub mod host;
pub mod proto;
pub mod tiles;
pub mod viewer;

/// The port the host listens on unless set otherwise.
pub const DEFAULT_PORT: u16 = 24802;
