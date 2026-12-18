//! Configuration for the Deskflow core.
//!
//! - [`qsettings`]: reader for the INI files Qt's `QSettings` writes;
//! - [`settings`]: typed view of `Deskflow.conf`, with the C++ defaults;
//! - [`server_config`]: the server layout (links) and hotkey rules.
//!
//! The GUI still writes these files; this crate only reads them, so the C++
//! GUI and the Rust core can share the same configuration during the migration.

pub mod qsettings;
pub mod server_config;
pub mod settings;

pub use server_config::{ConfigError, Direction, ServerConfig};
pub use settings::{Settings, write_value};
