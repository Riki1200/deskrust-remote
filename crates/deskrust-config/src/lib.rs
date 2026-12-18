//! Configuration for the Deskflow core.
//!
//! - [`qsettings`]: reader for the INI files Qt's `QSettings` writes;
//! - [`settings`]: typed view of `Deskflow.conf`, with the C++ defaults;
//! - [`server_config`]: the server layout (links) and hotkey rules;
//! - [`layout`]: the grid of computers the GUI edits;
//! - [`editor`]: writer for `Deskflow.conf` that keeps Qt's format, so the
//!   C++ and Rust GUIs can share the file.

pub mod editor;
pub mod layout;
pub mod qsettings;
pub mod server_config;
pub mod settings;

pub use editor::{SettingsEditor, Value, edit_settings_file};
pub use layout::Layout;
pub use server_config::{ConfigError, Direction, ServerConfig};
pub use settings::{Settings, write_value};
