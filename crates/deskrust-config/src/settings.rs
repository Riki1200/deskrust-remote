//! Typed view of `deskrust-remote.conf`, with the defaults of Deskflow's C++
//! `Settings` (same keys, same format), so a Deskflow configuration can be
//! imported as is. Keys that are
//! absent fall back to the C++ default; keys that are present but malformed
//! convert the way `QVariant` does (bool "false"/"0"/"" is false, a bad
//! integer is 0).

use crate::qsettings::{IniFile, IniValue};
use deskrust_protocol::hello::{DEFAULT_PORT, NetworkProtocol};
use deskrust_protocol::keys::modifier_id;
use deskrust_protocol::options::{self, OptionId, OptionValue, corner};
use std::io;
use std::path::{Path, PathBuf};

/// Application directory and settings file name.
pub const APP_NAME: &str = "deskrust-remote";
/// Prefix of generated files (`deskrust-remote-server.conf`,
/// `tls/deskrust-remote.pem`).
pub const APP_ID: &str = "deskrust-remote";

/// The name people see: window title, tray, documentation.
pub const DISPLAY_NAME: &str = "DeskRust Remote";

/// Deskflow's names (C++ `kAppName` and `kAppId`), to import its settings.
pub const DESKFLOW_APP_NAME: &str = "Deskflow";
pub const DESKFLOW_APP_ID: &str = "deskflow";

/// Operating system family, for path resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    /// Linux, the BSDs and other Unix-likes.
    Unix,
}

impl Os {
    pub const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::MacOs
        } else {
            Self::Unix
        }
    }
}

/// Inputs to [`locate_settings_file`], injectable for tests.
#[derive(Debug, Clone, Default)]
pub struct Environment {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    /// Directory of the running executable (portable mode on Windows).
    pub exe_dir: Option<PathBuf>,
    /// Root of the system drive on Windows (`C:\`).
    pub system_root: Option<PathBuf>,
}

impl Environment {
    /// Read the real process environment.
    pub fn from_process() -> Self {
        let var = |k: &str| {
            std::env::var_os(k)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        let home = if cfg!(windows) {
            var("USERPROFILE")
        } else {
            var("HOME")
        };
        Self {
            home,
            xdg_config_home: var("XDG_CONFIG_HOME"),
            exe_dir: std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf)),
            // QDir::rootPath() is "C:/": build `C:\` by hand, `Path::join("\\")` would replace the path
            system_root: std::env::var("SystemDrive")
                .ok()
                .filter(|d| !d.is_empty())
                .map(|d| PathBuf::from(format!("{d}\\"))),
        }
    }
}

/// Where an application keeps its settings: its folder name, and on macOS
/// the folder under the home directory (Qt puts Deskflow in `~/Library`,
/// this app follows Apple's `~/Library/Application Support`).
#[derive(Debug, Clone, Copy)]
struct Naming {
    name: &'static str,
    mac_user_base: &'static [&'static str],
}

const OURS: Naming = Naming {
    name: APP_NAME,
    mac_user_base: &["Library", "Application Support"],
};

const DESKFLOW: Naming = Naming {
    name: DESKFLOW_APP_NAME,
    mac_user_base: &["Library"],
};

fn user_dir(os: Os, env: &Environment, n: Naming) -> PathBuf {
    let home = env.home.clone().unwrap_or_default();
    match os {
        Os::Windows => home.join("AppData").join("Roaming").join(n.name),
        Os::MacOs => n
            .mac_user_base
            .iter()
            .fold(home, |p, part| p.join(part))
            .join(n.name),
        Os::Unix => home.join(".config").join(n.name),
    }
}

fn system_dir(os: Os, env: &Environment, n: Naming) -> PathBuf {
    match os {
        Os::Windows => env
            .system_root
            .clone()
            .unwrap_or_else(|| PathBuf::from("C:\\"))
            .join("ProgramData")
            .join(n.name),
        Os::MacOs => PathBuf::from("/Library").join(n.name),
        Os::Unix => PathBuf::from("/etc").join(n.name),
    }
}

/// Which settings file to open, in the order Deskflow's C++ `Settings` uses.
///
/// Windows: the portable file next to the executable if it exists.
/// Elsewhere: `$XDG_CONFIG_HOME/deskrust-remote/deskrust-remote.conf` whenever
/// the variable is set. Then the user file if it exists, then the system file
/// if it exists, else the user file (which will be created).
pub fn locate_settings_file(os: Os, env: &Environment, exists: impl Fn(&Path) -> bool) -> PathBuf {
    locate(os, env, exists, OURS)
}

/// Deskflow's own settings file, if there is one, to import from.
pub fn locate_deskflow_settings_file(
    os: Os,
    env: &Environment,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let path = locate(os, env, &exists, DESKFLOW);
    exists(&path).then_some(path)
}

/// Copy Deskflow's settings next to `target` when `target` does not exist
/// yet: the settings file, its server layout file and its `tls` folder
/// (certificate and trusted lists, so trusted peers stay trusted). Nothing
/// is moved and no existing file is replaced. Returns the file imported.
///
/// # Errors
/// A file cannot be read or written.
pub fn import_deskflow_settings(target: &Path, env: &Environment) -> io::Result<Option<PathBuf>> {
    if target.exists() {
        return Ok(None);
    }
    let Some(source) = locate_deskflow_settings_file(Os::current(), env, Path::exists) else {
        return Ok(None);
    };
    import_from(&source, target)?;
    Ok(Some(source))
}

fn copy_new(from: &Path, to: &Path) -> io::Result<bool> {
    use std::io::Write as _;
    let data = match std::fs::read(from) {
        Ok(d) => d,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
    {
        Ok(mut f) => {
            f.write_all(&data)?;
            if let Ok(meta) = std::fs::metadata(from) {
                let _ = std::fs::set_permissions(to, meta.permissions());
            }
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

fn import_from(source: &Path, target: &Path) -> io::Result<()> {
    let (Some(src_dir), Some(dst_dir)) = (source.parent(), target.parent()) else {
        return Ok(());
    };
    copy_new(source, target)?;
    copy_new(
        &src_dir.join(format!("{DESKFLOW_APP_ID}-server.conf")),
        &dst_dir.join(format!("{APP_ID}-server.conf")),
    )?;
    let (src_tls, dst_tls) = (src_dir.join("tls"), dst_dir.join("tls"));
    copy_new(
        &src_tls.join(format!("{DESKFLOW_APP_ID}.pem")),
        &dst_tls.join(format!("{APP_ID}.pem")),
    )?;
    for f in ["trusted-servers", "trusted-clients"] {
        copy_new(&src_tls.join(f), &dst_tls.join(f))?;
    }
    Ok(())
}

fn locate(os: Os, env: &Environment, exists: impl Fn(&Path) -> bool, n: Naming) -> PathBuf {
    let file = format!("{}.conf", n.name);
    if os == Os::Windows {
        if let Some(dir) = &env.exe_dir {
            let portable = dir.join("settings").join(&file);
            if exists(&portable) {
                return portable;
            }
        }
    } else if let Some(xdg) = &env.xdg_config_home {
        return xdg.join(n.name).join(&file);
    }
    let user = user_dir(os, env, n).join(&file);
    if exists(&user) {
        return user;
    }
    let system = system_dir(os, env, n).join(&file);
    if exists(&system) {
        return system;
    }
    user
}

/// Per-computer settings (`[computer_<name>]` groups).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComputerSettings {
    pub name: String,
    pub aliases: Vec<String>,
    pub half_duplex_caps_lock: bool,
    pub half_duplex_num_lock: bool,
    pub half_duplex_scroll_lock: bool,
    pub xtest_xinerama_unaware: bool,
    pub switch_corner_size: i32,
    pub weak_x11_focus: bool,
    /// Bit mask of [`corner`] values.
    pub switch_corners: i32,
    /// Modifier remapping, as `modifier_id` values (-1 when unrecognised).
    pub modifier_alt: i32,
    pub modifier_alt_gr: i32,
    pub modifier_ctrl: i32,
    pub modifier_meta: i32,
    pub modifier_shift: i32,
    pub modifier_super: i32,
}

impl ComputerSettings {
    /// The options the C++ `Config::addComputer` attaches to the computer.
    pub fn options(&self) -> Vec<(OptionId, OptionValue)> {
        vec![
            (
                options::HALF_DUPLEX_CAPS_LOCK,
                i32::from(self.half_duplex_caps_lock),
            ),
            (
                options::HALF_DUPLEX_NUM_LOCK,
                i32::from(self.half_duplex_num_lock),
            ),
            (
                options::HALF_DUPLEX_SCROLL_LOCK,
                i32::from(self.half_duplex_scroll_lock),
            ),
            (
                options::XTEST_XINERAMA_UNAWARE,
                i32::from(self.xtest_xinerama_unaware),
            ),
            (options::SWITCH_CORNER_SIZE, self.switch_corner_size),
            (options::X11_WEAK_FOCUS, i32::from(self.weak_x11_focus)),
            (options::SWITCH_CORNERS, self.switch_corners),
            (options::MODIFIER_MAP_FOR_ALT, self.modifier_alt),
            (options::MODIFIER_MAP_FOR_ALT_GR, self.modifier_alt_gr),
            (options::MODIFIER_MAP_FOR_CONTROL, self.modifier_ctrl),
            (options::MODIFIER_MAP_FOR_META, self.modifier_meta),
            (options::MODIFIER_MAP_FOR_SHIFT, self.modifier_shift),
            (options::MODIFIER_MAP_FOR_SUPER, self.modifier_super),
        ]
    }
}

/// `[server]` settings used by the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSettings {
    pub enable_heartbeat: bool,
    pub heartbeat: i32,
    pub enable_switch_delay: bool,
    pub switch_delay: i32,
    pub enable_switch_double_tap: bool,
    pub switch_double_tap: i32,
    pub default_lock_to_computer_state: bool,
    pub disable_lock_to_computer: bool,
    pub relative_mouse_moves: bool,
    pub win32_keep_foreground: bool,
    pub enable_clipboard: bool,
    /// As stored; the option sent to clients is this value times 1024.
    pub clipboard_size: u32,
    pub protocol: NetworkProtocol,
    pub external_config: bool,
    pub external_config_file: Option<PathBuf>,
}

impl ServerSettings {
    /// Global options, in the order the C++ `Config::readSectionOptions` adds them.
    pub fn global_options(&self) -> Vec<(OptionId, OptionValue)> {
        let mut out = Vec::new();
        if self.enable_heartbeat {
            out.push((options::HEARTBEAT, self.heartbeat));
        }
        if self.enable_switch_delay {
            out.push((options::SWITCH_DELAY, self.switch_delay));
        }
        if self.enable_switch_double_tap {
            out.push((options::SWITCH_TWO_TAP, self.switch_double_tap));
        }
        out.extend([
            (
                options::DEFAULT_LOCK_TO_SCREEN_STATE,
                i32::from(self.default_lock_to_computer_state),
            ),
            (
                options::DISABLE_LOCK_TO_SCREEN,
                i32::from(self.disable_lock_to_computer),
            ),
            (
                options::RELATIVE_MOUSE_MOVES,
                i32::from(self.relative_mouse_moves),
            ),
            (
                options::WIN32_KEEP_FOREGROUND,
                i32::from(self.win32_keep_foreground),
            ),
            (options::CLIPBOARD_SHARING, i32::from(self.enable_clipboard)),
            (
                options::CLIPBOARD_SHARING_SIZE,
                i32::try_from(u64::from(self.clipboard_size) * 1024).unwrap_or(i32::MAX),
            ),
        ]);
        out
    }
}

/// `[core]` settings used by the core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreSettings {
    pub port: u16,
    /// Address to listen on or connect from; empty means all interfaces.
    pub interface: String,
    pub computer_name: String,
    pub prevent_sleep: bool,
    pub use_hooks: bool,
    pub language: String,
}

/// `[client]` settings.
#[derive(Debug, Clone, PartialEq)]
pub struct ClientSettings {
    /// Server address as typed in the GUI: host name, IPv4 or IPv6.
    pub remote_host: String,
    /// Back off up to 5 minutes between attempts after 5 minutes of failures.
    pub dynamic_connection_retry: bool,
    pub invert_y_scroll: bool,
    pub invert_x_scroll: bool,
    pub y_scroll_scale: f64,
    pub x_scroll_scale: f64,
    pub language_sync: bool,
    /// Portal restore token for the Wayland remote-desktop session.
    pub xdp_restore_token: String,
    /// Type with this computer's own keyboard layout (Rust only).
    pub own_keyboard_layout: bool,
    /// On a Mac: how a PC keyboard's modifiers work, `system` (as the
    /// Mac's own settings say), `ctrl-command` or `position` (Rust only).
    pub mac_modifiers: String,
}

/// The port a computer listens on for remote control unless set.
pub const DEFAULT_REMOTE_PORT: u16 = 24802;

/// `[remote]` settings (Rust only): letting a trusted computer see this
/// screen and control it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteSettings {
    /// Off unless the user turns it on.
    pub allow_control: bool,
    pub port: u16,
    /// The last computer this one looked at, to offer it again.
    pub last_address: String,
}

/// `[bluetooth]` settings (Rust only): the fallback when the network does
/// not reach the other computer. The network always comes first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BluetoothSettings {
    /// Server: also accept clients over Bluetooth. Client: try Bluetooth
    /// when the network fails.
    pub enabled: bool,
    /// Client: the server's Bluetooth address, `AA:BB:CC:DD:EE:FF`.
    pub server: String,
    /// Client: the server's Bluetooth name, for messages only.
    pub server_name: String,
}

/// `[security]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecuritySettings {
    pub tls_enabled: bool,
    pub check_peer_fingerprints: bool,
    /// The identity PEM (key and certificate).
    pub certificate: PathBuf,
    pub trusted_servers: PathBuf,
    pub trusted_clients: PathBuf,
}

/// Host name cleaned like C++ `Settings::cleanComputerName`: whitespace
/// collapsed, spaces to `_`, anything but word characters, `-` and `.`
/// removed.
#[must_use]
pub fn clean_computer_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join("_")
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        .collect()
}

/// This machine's host name, read without calling into libc.
#[must_use]
pub fn host_name() -> Option<String> {
    let from_file = |p: &str| {
        std::fs::read_to_string(p)
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    from_file("/proc/sys/kernel/hostname")
        .or_else(|| from_file("/etc/hostname"))
        .or_else(|| std::env::var("COMPUTERNAME").ok().filter(|s| !s.is_empty()))
        .or_else(|| std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty()))
}

/// Set one plain value (`section/key = value`) in a QSettings INI file,
/// keeping everything else as written. Values that need QSettings quoting
/// or escaping are refused: this is for tokens and numbers the core owns.
///
/// Takes the `<file>.lock` that `QLockFile` uses, so a GUI saving at the
/// same moment is not overwritten half-way, and replaces the file
/// atomically.
///
/// # Errors
/// Bad key or value, lock held for over 2 s, or I/O.
pub fn write_value(path: &Path, key: &str, value: &str) -> io::Result<()> {
    let invalid = |m: &str| io::Error::new(io::ErrorKind::InvalidInput, m.to_owned());
    let (section, name) = key
        .split_once('/')
        .ok_or_else(|| invalid("key must be section/name"))?;
    let plain = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '+'))
    };
    if !plain(section) || !plain(name) || !(value.is_empty() || plain(value)) {
        return Err(invalid("only plain ASCII keys and values can be written"));
    }

    let _lock = FileLock::for_settings(path)?;

    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let updated = set_in_text(&text, section, name, value);
    let tmp = path.with_extension("rs-tmp");
    std::fs::write(&tmp, updated)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path)
}

fn set_in_text(text: &str, section: &str, name: &str, value: &str) -> String {
    let header = format!("[{section}]");
    let line = format!("{name}={value}");
    let mut out: Vec<String> = Vec::new();
    let mut in_section = false;
    let mut done = false;
    let mut section_seen = false;
    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_section && !done {
                // Insert before the next section, after trailing blanks.
                let at = out
                    .iter()
                    .rposition(|l| !l.trim().is_empty())
                    .map_or(out.len(), |i| i + 1);
                out.insert(at, line.clone());
                done = true;
            }
            in_section = trimmed.eq_ignore_ascii_case(&header);
            section_seen |= in_section;
        } else if in_section && !done {
            if let Some((k, _)) = trimmed.split_once('=') {
                if k.trim() == name {
                    out.push(line.clone());
                    done = true;
                    continue;
                }
            }
        }
        out.push(raw.to_owned());
    }
    if !done {
        if section_seen {
            out.push(line);
        } else {
            if out.last().is_some_and(|l| !l.trim().is_empty()) {
                out.push(String::new());
            }
            out.push(header);
            out.push(line);
        }
    }
    let mut joined = out.join("\n");
    joined.push('\n');
    joined
}

/// A `QLockFile`-compatible lock: the file holds pid, app name, host name.
pub(crate) struct FileLock(PathBuf);

impl FileLock {
    /// The lock Qt takes for a settings file: `<file>.lock`, waited for 2 s.
    pub(crate) fn for_settings(path: &Path) -> io::Result<Self> {
        let lock_path = path.with_extension(match path.extension() {
            Some(ext) => format!("{}.lock", ext.to_string_lossy()),
            None => "lock".into(),
        });
        Self::acquire(&lock_path, std::time::Duration::from_secs(2))
    }

    fn acquire(path: &Path, wait: std::time::Duration) -> io::Result<Self> {
        let deadline = std::time::Instant::now() + wait;
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
            {
                Ok(mut f) => {
                    use std::io::Write as _;
                    let host = host_name().unwrap_or_default();
                    let _ = write!(f, "{}\ndeskrust-remote-core\n{host}\n", std::process::id());
                    return Ok(Self(path.to_path_buf()));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    // QLockFile treats locks older than 30 s as stale.
                    let stale = std::fs::metadata(path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > std::time::Duration::from_secs(30));
                    if stale {
                        let _ = std::fs::remove_file(path);
                        continue;
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "settings file is locked",
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A loaded settings file.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    ini: IniFile,
    path: Option<PathBuf>,
}

impl Settings {
    pub fn parse(text: &str) -> Self {
        Self {
            ini: IniFile::parse(text),
            path: None,
        }
    }

    /// Load `path`. A missing file is an empty configuration, like QSettings.
    ///
    /// # Errors
    /// The file exists but cannot be read, or is not UTF-8.
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        Ok(Self {
            ini: IniFile::parse(&text),
            path: Some(path.to_path_buf()),
        })
    }

    /// Load the file the C++ GUI would use on this machine.
    ///
    /// # Errors
    /// See [`Settings::load`].
    pub fn load_default() -> io::Result<Self> {
        let path = locate_settings_file(Os::current(), &Environment::from_process(), Path::exists);
        Self::load(&path)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn ini(&self) -> &IniFile {
        &self.ini
    }

    /// Directory holding the settings file (C++ `Settings::settingsPath`, non-Windows).
    /// The server layout file the core reads (C++ `Settings::serverConfigFile`):
    /// the user's own file when `server/externalConfig` is set, else the one
    /// the GUI writes next to the settings.
    #[must_use]
    pub fn server_config_file(&self) -> Option<PathBuf> {
        let server = self.server();
        if server.external_config {
            server.external_config_file
        } else {
            self.settings_dir()
                .map(|d| d.join(format!("{APP_ID}-server.conf")))
        }
    }

    pub fn settings_dir(&self) -> Option<PathBuf> {
        self.path
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
    }

    pub fn value(&self, key: &str) -> Option<&IniValue> {
        self.ini.get(key)
    }

    fn bool_or(&self, key: &str, default: bool) -> bool {
        self.value(key).map_or(default, IniValue::as_bool)
    }

    fn int_or(&self, key: &str, default: i64) -> i64 {
        self.value(key).map_or(default, IniValue::as_int)
    }

    fn i32_or(&self, key: &str, default: i32) -> i32 {
        i32::try_from(self.int_or(key, i64::from(default))).unwrap_or(0)
    }

    fn string_or(&self, key: &str, default: &str) -> String {
        self.value(key)
            .map_or_else(|| default.to_owned(), IniValue::as_string)
    }

    fn f64_or(&self, key: &str, default: f64) -> f64 {
        self.value(key)
            .and_then(|v| v.as_string().trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(default)
    }

    /// `[client]` settings with the C++ defaults.
    pub fn client(&self) -> ClientSettings {
        ClientSettings {
            remote_host: self.string_or("client/remoteHost", ""),
            // The Qt GUI stores it as `dynamicConnectionInterval`; the
            // earlier Rust spelling is still read.
            dynamic_connection_retry: self.bool_or(
                "client/dynamicConnectionInterval",
                self.bool_or("client/dynamicConnectionRetry", false),
            ),
            invert_y_scroll: self.bool_or("client/invertYScroll", false),
            invert_x_scroll: self.bool_or("client/invertXScroll", false),
            y_scroll_scale: self.f64_or("client/yScrollScale", 1.0),
            x_scroll_scale: self.f64_or("client/xScrollScale", 1.0),
            language_sync: self.bool_or("client/languageSync", false),
            xdp_restore_token: self.string_or("client/xdpRestoreToken", ""),
            own_keyboard_layout: self.bool_or("client/ownKeyboardLayout", true),
            mac_modifiers: self.string_or("client/macModifiers", "system"),
        }
    }

    pub fn bluetooth(&self) -> BluetoothSettings {
        BluetoothSettings {
            enabled: self.bool_or("bluetooth/enabled", false),
            server: self.string_or("bluetooth/server", ""),
            server_name: self.string_or("bluetooth/serverName", ""),
        }
    }

    pub fn remote(&self) -> RemoteSettings {
        let port = u16::try_from(self.int_or("remote/port", i64::from(DEFAULT_REMOTE_PORT)))
            .ok()
            .filter(|p| *p != 0)
            .unwrap_or(DEFAULT_REMOTE_PORT);
        RemoteSettings {
            allow_control: self.bool_or("remote/allowControl", false),
            port,
            last_address: self.string_or("remote/lastAddress", ""),
        }
    }

    /// `<settings dir>/tls`, as C++ `Settings::tlsDir`.
    pub fn tls_dir(&self) -> PathBuf {
        self.settings_dir().unwrap_or_default().join("tls")
    }

    /// `[security]` settings with the C++ defaults.
    pub fn security(&self) -> SecuritySettings {
        let tls = self.tls_dir();
        let certificate = self
            .value("security/certificate")
            .map(IniValue::as_string)
            .filter(|s| !s.is_empty())
            .map_or_else(|| tls.join(format!("{APP_ID}.pem")), PathBuf::from);
        SecuritySettings {
            tls_enabled: self.bool_or("security/tlsEnabled", true),
            check_peer_fingerprints: self.bool_or("security/checkPeerFingerprints", true),
            certificate,
            trusted_servers: tls.join("trusted-servers"),
            trusted_clients: tls.join("trusted-clients"),
        }
    }

    /// The configured computer name, else the cleaned host name, as the GUI
    /// would set it on first start.
    pub fn computer_name(&self) -> String {
        let name = self.core().computer_name;
        if !name.is_empty() {
            return name;
        }
        host_name()
            .map(|h| clean_computer_name(&h))
            .unwrap_or_else(|| "localhost".into())
    }

    pub fn core(&self) -> CoreSettings {
        CoreSettings {
            port: u16::try_from(self.int_or("core/port", i64::from(DEFAULT_PORT))).unwrap_or(0),
            interface: self.string_or("core/interface", ""),
            computer_name: self.string_or("core/computerName", ""),
            prevent_sleep: self.bool_or("core/preventSleep", false),
            use_hooks: self.bool_or("core/useHooks", true),
            language: self.string_or("core/language", ""),
        }
    }

    pub fn server(&self) -> ServerSettings {
        let external_config_file = match self.value("server/externalConfigFile") {
            Some(v) => Some(PathBuf::from(v.as_string())),
            None => self
                .settings_dir()
                .map(|d| d.join(format!("{APP_ID}-server.conf"))),
        };
        ServerSettings {
            enable_heartbeat: self.bool_or("server/enableHeartbeat", false),
            heartbeat: self.i32_or("server/heartbeat", 5000),
            enable_switch_delay: self.bool_or("server/enableSwitchDelay", false),
            switch_delay: self.i32_or("server/switchDelay", 250),
            enable_switch_double_tap: self.bool_or("server/enableSwitchDoubleTap", false),
            switch_double_tap: self.i32_or("server/switchDoubleTap", 250),
            default_lock_to_computer_state: self
                .bool_or("server/defaultLockToComputerState", false),
            disable_lock_to_computer: self.bool_or("server/disableLockToComputer", false),
            relative_mouse_moves: self.bool_or("server/relativeMouseMoves", false),
            win32_keep_foreground: self.bool_or("server/win32KeepForeground", true),
            enable_clipboard: self.bool_or("server/enableClipboard", true),
            clipboard_size: u32::try_from(self.int_or("server/clipboardSize", 3)).unwrap_or(0),
            protocol: self
                .value("server/protocol")
                .and_then(|v| NetworkProtocol::from_option(&v.as_string()))
                .unwrap_or_default(),
            external_config: self.bool_or("server/externalConfig", false),
            external_config_file,
        }
    }

    /// Computers configured in the GUI, in group order (C++ `knownComputers`).
    /// Groups without a name are skipped.
    pub fn computers(&self) -> Vec<ComputerSettings> {
        self.ini
            .child_groups()
            .into_iter()
            .filter(|g| g.starts_with("computer_"))
            .filter_map(|group| {
                let key = |k: &str| format!("{group}/{k}");
                let name = self.value(&key("name"))?.as_string();
                if name.is_empty() {
                    return None;
                }
                let flag = |k: &str| self.bool_or(&key(k), false);
                let modifier = |k: &str, default: i32| match self.value(&key(k)) {
                    None => default,
                    Some(v) => {
                        let s = v.as_string();
                        if s.is_empty() {
                            default
                        } else {
                            modifier_id::from_setting(&s).unwrap_or(-1)
                        }
                    }
                };
                let mut corners = corner::NONE;
                for (k, bit) in [
                    ("switchCornerTopLeft", corner::TOP_LEFT),
                    ("switchCornerTopRight", corner::TOP_RIGHT),
                    ("switchCornerBottomLeft", corner::BOTTOM_LEFT),
                    ("switchCornerBottomRight", corner::BOTTOM_RIGHT),
                ] {
                    if flag(k) {
                        corners |= bit;
                    }
                }
                Some(ComputerSettings {
                    aliases: self
                        .value(&key("aliases"))
                        .map(IniValue::as_list)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|a| !a.is_empty())
                        .collect(),
                    half_duplex_caps_lock: flag("halfDuplexCapsLock"),
                    half_duplex_num_lock: flag("halfDuplexNumLock"),
                    half_duplex_scroll_lock: flag("halfDuplexScrollLock"),
                    xtest_xinerama_unaware: flag("xtestIsXineramaUnaware"),
                    switch_corner_size: self.i32_or(&key("switchCornerSize"), 0),
                    weak_x11_focus: flag("weakX11Focus"),
                    switch_corners: corners,
                    modifier_alt: modifier("modifierAlt", modifier_id::ALT),
                    modifier_alt_gr: modifier("modifierAltGr", modifier_id::ALT_GR),
                    modifier_ctrl: modifier("modifierCtrl", modifier_id::CONTROL),
                    modifier_meta: modifier("modifierMeta", modifier_id::META),
                    modifier_shift: modifier("modifierShift", modifier_id::SHIFT),
                    modifier_super: modifier("modifierSuper", modifier_id::SUPER),
                    name,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_value_in_text() {
        let text = "[client]\nremoteHost=desk\n\n[core]\nport=24801\n";
        assert_eq!(
            set_in_text(text, "client", "xdpRestoreToken", "abc-1"),
            "[client]\nremoteHost=desk\nxdpRestoreToken=abc-1\n\n[core]\nport=24801\n"
        );
        let text = "[client]\nxdpRestoreToken=old\nremoteHost=desk\n";
        assert_eq!(
            set_in_text(text, "client", "xdpRestoreToken", "new"),
            "[client]\nxdpRestoreToken=new\nremoteHost=desk\n"
        );
        assert_eq!(
            set_in_text("[core]\nport=1\n", "client", "k", "v"),
            "[core]\nport=1\n\n[client]\nk=v\n"
        );
        assert_eq!(set_in_text("", "client", "k", "v"), "[client]\nk=v\n");
    }

    #[test]
    fn write_value_round_trips_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("deskrust-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("deskrust-remote.conf");
        std::fs::write(&path, "[core]\nport=24801\n").unwrap();
        write_value(&path, "client/xdpRestoreToken", "5f1e-77").unwrap();
        let s = Settings::load(&path).unwrap();
        assert_eq!(s.client().xdp_restore_token, "5f1e-77");
        assert_eq!(s.core().port, 24801);
        assert!(write_value(&path, "client/x", "has space").is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1); // no lock or tmp left
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn client_and_security_defaults() {
        let s = Settings::parse(
            "[client]\nremoteHost=192.0.2.1\nyScrollScale=2.5\n[security]\ntlsEnabled=false\n",
        );
        let c = s.client();
        assert_eq!(c.remote_host, "192.0.2.1");
        assert!((c.y_scroll_scale - 2.5).abs() < f64::EPSILON);
        assert!((c.x_scroll_scale - 1.0).abs() < f64::EPSILON);
        let sec = s.security();
        assert!(!sec.tls_enabled);
        assert!(sec.check_peer_fingerprints);
        assert!(sec.certificate.ends_with("tls/deskrust-remote.pem"));
        assert!(sec.trusted_servers.ends_with("tls/trusted-servers"));
    }

    #[test]
    fn computer_name_cleanup_like_cpp() {
        assert_eq!(clean_computer_name("  my  laptop "), "my_laptop");
        assert_eq!(clean_computer_name("a@b#c.local"), "abc.local");
    }

    const SAMPLE: &str = "\
[computer_alpha]
name=alpha
aliases=alpha.local, alpha-laptop
halfDuplexCapsLock=true
modifierAlt=super
modifierCtrl=
switchCornerTopLeft=true
switchCornerBottomRight=true
switchCornerSize=12

[computer_beta]
name=beta

[computer_orphan]
halfDuplexNumLock=true

[core]
port=24801
computerName=alpha

[server]
enableHeartbeat=true
heartbeat=1000
protocol=synergy
clipboardSize=5
";

    #[test]
    fn remote_control_settings() {
        let s = Settings::parse("[remote]\nallowControl=true\nport=25000\nlastAddress=10.0.0.9\n");
        let r = s.remote();
        assert!(r.allow_control);
        assert_eq!((r.port, r.last_address.as_str()), (25000, "10.0.0.9"));
        for bad in ["0", "70000", "x"] {
            let s = Settings::parse(&format!("[remote]\nport={bad}\n"));
            assert_eq!(s.remote().port, DEFAULT_REMOTE_PORT, "port={bad}");
        }
    }

    #[test]
    fn defaults_when_empty() {
        let s = Settings::parse("");
        assert_eq!(s.core().port, 24800);
        assert!(!s.bluetooth().enabled, "Bluetooth is off unless asked for");
        assert!(
            !s.remote().allow_control,
            "remote control is off unless asked for"
        );
        assert_eq!(s.remote().port, DEFAULT_REMOTE_PORT);
        assert!(s.core().use_hooks);
        let server = s.server();
        assert!(server.enable_clipboard && server.win32_keep_foreground);
        assert_eq!(server.protocol, NetworkProtocol::Barrier);
        assert_eq!(server.clipboard_size, 3);
        assert!(s.computers().is_empty());
    }

    #[test]
    fn reads_sample() {
        let s = Settings::parse(SAMPLE);
        assert_eq!(s.core().port, 24801);
        assert_eq!(s.core().computer_name, "alpha");
        let server = s.server();
        assert_eq!(server.protocol, NetworkProtocol::Synergy);
        let opts = server.global_options();
        assert_eq!(opts[0], (options::HEARTBEAT, 1000));
        assert_eq!(
            opts.last(),
            Some(&(options::CLIPBOARD_SHARING_SIZE, 5 * 1024))
        );

        let computers = s.computers();
        assert_eq!(computers.len(), 2, "group without a name is skipped");
        let alpha = &computers[0];
        assert_eq!(alpha.name, "alpha");
        assert_eq!(alpha.aliases, vec!["alpha.local", "alpha-laptop"]);
        assert!(alpha.half_duplex_caps_lock);
        assert_eq!(
            alpha.switch_corners,
            corner::TOP_LEFT | corner::BOTTOM_RIGHT
        );
        assert_eq!(alpha.switch_corner_size, 12);
        assert_eq!(alpha.modifier_alt, modifier_id::SUPER);
        assert_eq!(
            alpha.modifier_ctrl,
            modifier_id::CONTROL,
            "empty falls back to default"
        );
        assert_eq!(computers[1].modifier_shift, modifier_id::SHIFT);
    }

    #[test]
    fn settings_file_location() {
        let env = Environment {
            home: Some(PathBuf::from("/home/u")),
            xdg_config_home: None,
            exe_dir: Some(PathBuf::from("C:\\apps\\deskrust-remote")),
            system_root: None,
        };
        let none = |_: &Path| false;
        assert_eq!(
            locate_settings_file(Os::Unix, &env, none),
            PathBuf::from("/home/u/.config/deskrust-remote/deskrust-remote.conf")
        );
        let only_system = |p: &Path| p == Path::new("/etc/deskrust-remote/deskrust-remote.conf");
        assert_eq!(
            locate_settings_file(Os::Unix, &env, only_system),
            PathBuf::from("/etc/deskrust-remote/deskrust-remote.conf")
        );
        let xdg = Environment {
            xdg_config_home: Some(PathBuf::from("/x")),
            ..env.clone()
        };
        assert_eq!(
            locate_settings_file(Os::Unix, &xdg, only_system),
            PathBuf::from("/x/deskrust-remote/deskrust-remote.conf"),
            "XDG_CONFIG_HOME wins even if the file is missing"
        );
        assert_eq!(
            locate_settings_file(Os::MacOs, &env, none),
            PathBuf::from(
                "/home/u/Library/Application Support/deskrust-remote/deskrust-remote.conf"
            )
        );
        // XDG is ignored on Windows; portable file wins when present
        let portable = env
            .exe_dir
            .clone()
            .unwrap()
            .join("settings")
            .join("deskrust-remote.conf");
        let is_portable = |p: &Path| p == portable;
        assert_eq!(
            locate_settings_file(Os::Windows, &xdg, is_portable),
            portable
        );
    }

    #[test]
    fn dynamic_retry_uses_the_qt_key() {
        let qt = Settings::parse("[client]\ndynamicConnectionInterval=true\n");
        assert!(qt.client().dynamic_connection_retry);
        let old = Settings::parse("[client]\ndynamicConnectionRetry=true\n");
        assert!(old.client().dynamic_connection_retry);
        let off = Settings::parse(
            "[client]\ndynamicConnectionInterval=false\ndynamicConnectionRetry=true\n",
        );
        assert!(!off.client().dynamic_connection_retry);
        assert!(!Settings::parse("").client().dynamic_connection_retry);
    }

    #[test]
    fn deskflow_settings_location() {
        let env = Environment {
            home: Some(PathBuf::from("/home/u")),
            ..Environment::default()
        };
        let deskflow = PathBuf::from("/home/u/.config/Deskflow/Deskflow.conf");
        let only = |p: &Path| p == deskflow;
        assert_eq!(
            locate_deskflow_settings_file(Os::Unix, &env, only),
            Some(deskflow.clone())
        );
        assert_eq!(
            locate_deskflow_settings_file(Os::Unix, &env, |_| false),
            None
        );
        let mac = PathBuf::from("/home/u/Library/Deskflow/Deskflow.conf");
        assert_eq!(
            locate_deskflow_settings_file(Os::MacOs, &env, |p| p == mac),
            Some(mac.clone())
        );
    }

    #[test]
    fn import_copies_and_never_replaces() {
        let base = std::env::temp_dir().join(format!("deskrust-import-{}", std::process::id()));
        let (src, dst) = (base.join("Deskflow"), base.join("deskrust-remote"));
        std::fs::create_dir_all(src.join("tls")).unwrap();
        std::fs::write(src.join("Deskflow.conf"), "[core]\nport=24801\n").unwrap();
        std::fs::write(src.join("deskflow-server.conf"), "section: links\nend\n").unwrap();
        std::fs::write(src.join("tls").join("deskflow.pem"), "PEM").unwrap();
        std::fs::write(src.join("tls").join("trusted-servers"), "v2:sha256:AB\n").unwrap();
        std::fs::create_dir_all(dst.join("tls")).unwrap();
        std::fs::write(dst.join("tls").join("trusted-servers"), "mine\n").unwrap();

        let target = dst.join("deskrust-remote.conf");
        import_from(&src.join("Deskflow.conf"), &target).unwrap();
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap();
        assert_eq!(read(target.clone()), "[core]\nport=24801\n");
        assert_eq!(
            read(dst.join("deskrust-remote-server.conf")),
            "section: links\nend\n"
        );
        assert_eq!(read(dst.join("tls").join("deskrust-remote.pem")), "PEM");
        assert_eq!(
            read(dst.join("tls").join("trusted-servers")),
            "mine\n",
            "not replaced"
        );
        // the source is untouched
        assert_eq!(read(src.join("Deskflow.conf")), "[core]\nport=24801\n");
        assert!(src.join("tls").join("deskflow.pem").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
