//! Deskflow network protocol, compatible with Deskflow, Barrier, Input Leap and
//! Synergy 1 (protocol versions 1.0 to 1.8).
//!
//! This crate only turns bytes into values and back: it does no I/O, owns no
//! sockets and has no dependencies, so it can be tested and fuzzed on its own
//! and reused by the client, the server and test tools.
//!
//! A connection goes through:
//! 1. framing ([`frame`]): every message is a 4-byte length plus payload;
//! 2. the handshake ([`hello`]): `Hello` from the server, `HelloBack` from the client;
//! 3. messages ([`message`]), encoded for the negotiated minor version;
//! 4. clipboard transfers ([`clipboard`]), split into `DCLP` chunks.

pub mod about;
pub mod clipboard;
pub mod frame;
pub mod hello;
pub mod keys;
pub mod message;
pub mod options;
pub mod wire;

pub use frame::{FrameDecoder, encode_frame};
pub use hello::{Hello, HelloBack, NetworkProtocol};
pub use message::{Message, ScreenInfo};
pub use wire::DecodeError;
