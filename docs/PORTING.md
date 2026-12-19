# Porting notes: Deskflow (C++) to deskrust-remote (Rust)

Rewrite of Deskflow in Rust, one crate at a time. The C++ tree stays the
shipping product and the reference specification until each Rust part
reaches parity.

## Rules

- **No C or C++ code**: no `-sys` crates that compile C, no `build.rs` that
  compiles C, no linking against C libraries (OpenSSL, libei, libportal,
  libX11, Qt).
- **No `unsafe`**, with two exceptions: `crates/deskrust-platform/src/mswin/sys.rs`
  and `crates/deskrust-platform/src/macos/sys.rs`, the Windows and macOS
  system calls. The workspace denies `unsafe_code`; those files alone allow
  it, and each block there says why the call is sound.
- **MSRV 1.87**: the floor of the pure-Rust crypto stack. Debian 13 ships
  1.85, so its packages are built with a rustup toolchain; the other distros
  in the CI matrix ship 1.87 or newer. `deskrust-protocol` and
  `deskrust-config` alone still build with 1.85. Clippy's `incompatible_msrv`
  lint enforces it.
- **Compatibility**: the wire protocol must stay byte-for-byte compatible with
  Deskflow, Barrier, Input Leap and Synergy 1, and the settings files must be
  the ones the current GUI writes.

The operating system boundary is the one exception to "no C API": Windows and
macOS only expose input injection, hooks and the clipboard through their
system APIs. On Windows those calls go through `windows-sys` (Rust
declarations and import libraries, no C code), all in `mswin/sys.rs`; on
macOS through the `objc2-*` crates (Rust declarations generated from Apple's
headers), all in `macos/sys.rs`. On
Linux and the BSDs the protocols are spoken directly in Rust (X11 via
`x11rb`, libei via `reis`, portals via `zbus`/`ashpd`), with no C library
involved.

The GUI is the second exception: drawing a window needs the system's
graphics stack. `eframe` (egui) compiles no C, but at run time it loads the
system's OpenGL/EGL and, on Linux, `libxkbcommon`, `libwayland-client` or
`libX11` with `dlopen`, as every toolkit does. The core (`deskrust-remote-core`)
does not use them.

## Crates

| Crate | Contents | Status |
|---|---|---|
| `deskrust-protocol` | Framing, handshake, messages 1.0–1.8, clipboard chunks, key names. No I/O, no dependencies. | done |
| `deskrust-config` | QSettings INI reader, typed `Deskflow.conf`, server layout and hotkey rule parser. | done |
| `deskrust-net` | TLS (rustls + pure-Rust crypto), certificate generation, fingerprint database, client/server connections. | done |
| `deskrust-ipc` | Line protocol between the GUI, the core and the daemon: Unix socket or named pipe, as `QLocalServer` places them. | done |
| `deskrust-client` | Client session: handshake, keep-alive, input replay, clipboard, reconnection. | done |
| `deskrust-server` | Server: screen switching, jump zones, switch delay and double tap, corners, locking, clipboard ownership, hotkey rules; TLS listener and per-client sessions. | done |
| `deskrust-platform` | Screen backends (below) and the shared keyboard logic. | X11, Windows and macOS done, Wayland done; only X11 tried live |
| `deskrust-remote-core` | The `deskrust-remote-core` binary the GUI starts: `server` or `client`, IPC, logging. | done |
| `deskrust-gui` | The `deskflow` window (egui): mode, computer name, server address, start/stop, status over IPC, log, screen layout editor, settings, trust dialogs, tray icon, English and Spanish. | done; **not yet opened on a real desktop** |

`deskrust-daemon` (`deskrust-remote-daemon`) is the Windows service: it runs
the core as SYSTEM in the console session and sends Ctrl+Alt+Del with
`SendSAS` (built, not yet run on Windows). macOS servers do not report their
screensaver yet, and macOS does not report its keyboard layouts.

## Platform backends

| Backend | Client (inject) | Server (capture) | Tested |
|---|---|---|---|
| X11 (`x11`) | XTEST, XFIXES selections | XInput2 raw motion, grabs | live, against an Xwayland server |
| Wayland (`ei`, `ei_capture`) | libei sender via the RemoteDesktop portal | libei receiver via the InputCapture portal | client against a fake compositor in tests; neither side tried on a real desktop yet |
| Windows (`mswin`) | `SendInput`, layout-aware keys, Unicode fallback | low-level hooks, hidden parked cursor | compiles for x64 and ARM64; the logic (`win_keys`) is unit tested on every platform; **not yet run on Windows** |
| macOS (`macos`) | CoreGraphics events; characters as Unicode text, shortcuts as US keys | CoreGraphics event tap, frozen and hidden cursor | client: **run live** on Apple Silicon; server: compiles for Intel and Apple Silicon, not yet run; the key tables (`mac_keys`) are unit tested on every platform |

### Windows

- `win_keys` holds everything that needs no system call, ported from
  `MSWindowsKeyState`, `MSWindowsHook`, `MSWindowsDesks` and the clipboard
  converters: the virtual-key table, the key map built from a layout, key
  translation and modifier state for the hook, mouse buttons, wheel and
  coordinates, `CF_UNICODETEXT` and CF_HTML. Tests run it against fake US
  and German layouts.
- `mswin` is the backend: one thread with a hidden window (clipboard and
  display notifications) and, on a server, the low-level hooks.
- The client types characters its layout lacks with `KEYEVENTF_UNICODE`; the
  C++ client drops them.
- Secure desktop: every thread that injects input, hooks it or owns the
  window follows the desktop that receives input (`OpenInputDesktop` /
  `SetThreadDesktop`), which works when the service runs the core as
  SYSTEM. Ctrl+Alt+Del signals an event only SYSTEM may signal; the service
  then calls `SendSAS`, as C++ `MSWindowsWatchdog` does.
- Unlike the C++ daemon, the service reads a copy of the settings under
  Program Files (only administrators can change it), never the user's own
  files, and the GUI does not talk to it.
- Missing compared to C++: the screensaver; switching the client's keyboard layout to the server's;
  hotkeys while the cursor is on the server; bitmaps on the clipboard.

## TLS

Same model as the C++ `SecureSocket`: self-signed certificates, peers
identified by the SHA-256 fingerprint of their certificate, stored as
`v2:sha256:<hex>` lines in `tls/trusted-servers` and `tls/trusted-clients`.

- Crypto: `rustls` with the `rustls-rustcrypto` provider, so no C or assembly
  (`ring`, `aws-lc-rs`, OpenSSL). That provider is a pre-release and has not
  had an independent audit; the protocol logic is rustls's own.
- TLS 1.2 and 1.3. The client always presents its certificate; the server
  either does not ask (`Encrypted`) or requires one and checks it
  (`PeerAuth`), as with the C++ "check peer fingerprints" setting.
- New identities are ECDSA P-256 (CN `Deskflow`, 365 days, key and
  certificate in one PEM, written with mode 0600). Existing RSA
  `deskflow.pem` files made by the C++ version load unchanged and keep their
  fingerprint, so already-trusted computers stay trusted.
- An unknown peer fails with `NetError::UntrustedPeer { fingerprint }`, which
  the GUI shows to the user. A trust file that exists but holds no valid
  fingerprint is an error, as in C++.
- Checked against OpenSSL 3.5 in both directions (TLS 1.2 and 1.3), with RSA
  and ECDSA certificates and mandatory client certificates.

## GUI (`deskrust-gui`)

The `deskflow` binary replaces the Qt GUI. It reads and writes the same
`Deskflow.conf` (through `deskrust_config::editor`, which escapes keys and
values as `QSettings` does and keeps lines it does not touch), writes the
server layout file as the Qt GUI does, and starts `deskrust-remote-core` from its
own folder (or `PATH`), stopping it with the IPC `stop` command.

- **Main window**: server or client, computer name (renaming it renames the
  server's cell in the layout), server address, this computer's IP address
  and certificate fingerprint, start/stop/restart, connection state, TLS
  version, connected clients, the core's log.
- **Screens**: the grid stored in `[internalConfig]`; drag to move, add,
  rename, remove, aliases, modifier remapping, corners, half-duplex fixes,
  grid size, and the `options` section (hotkeys) as text, checked with the
  core's own parser before saving. An external layout file can be used
  instead.
- **Settings**: language, start the core with the GUI, close to the tray,
  log level and file, port, interface, TLS, fingerprint checks, protocol,
  server options, client scrolling, trusted computers (forget), new
  certificate (the old one is kept as `.pem.old`).
- **Dialogs**: trust a new server or client (fingerprint and its picture);
  add a computer that tried to connect but is not in the layout; refusals
  and missing keyboard layouts.
- **Tray**: StatusNotifierItem over D-Bus (`ksni`) on Linux and the BSDs,
  `tray-icon` on Windows and macOS. Closing the window minimises it while a
  tray icon exists (`gui/closeToTray`); "Quit" in the tray stops the core.
  On GNOME the tray needs the AppIndicator extension; without a tray, closing
  quits.
- **Language**: Spanish when `core/language` starts with `es` or, if it is
  empty, when the system language does; English otherwise.

Not ported from the Qt GUI: the update check, the Windows daemon mode
switch (`core/processMode`; the service is installed from the command line
instead), enter/exit commands, and the hotkey editor dialog (the
hotkeys are edited as text). Hotkeys the Qt GUI keeps in
`internalConfig/hotkeys` are carried over through the layout file's options
section, not that list.

Fixed in the Rust port while writing the GUI: the core read the
"slow down reconnection" setting as `client/dynamicConnectionRetry`, but the
Qt GUI stores `client/dynamicConnectionInterval`. Both are read now, and the
Rust GUI writes the Qt key.

## Build

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo clippy --workspace --all-targets --target x86_64-pc-windows-gnu
cargo run -p deskrust-config --example check-config  # reads your real config
cargo run -p deskrust-net --example cert-fingerprint -- PATH/tls/deskflow.pem
cargo run -p deskrust-core -- client --dry-run       # prints what a server sends
cargo run -p deskrust-gui                            # the window (builds deskrust-remote-core too with --workspace)
```

`deskrust-remote-core server` and `deskrust-remote-core client` read the same
`Deskflow.conf` (and, for the server, the layout file) as the C++ core.

## Bugs found in the C++ while porting

The Rust code does not reproduce these. Each one is covered by a test.

| C++ location | Bug | Rust behaviour |
|---|---|---|
| `server/Config.cpp` `isValidComputerName` | Loop condition `b == name.size()` is false on entry, so every non-empty name is accepted. | GUI rule `[A-Za-z0-9_.-]{1,255}`. |
| `server/Config.cpp` `readSectionOptions` | Looks for `mousepress` instead of `mousebutton` and skips `connect`, so those rules are silently ignored. | Both are read. |
| `server/Config.cpp` `readSectionOptions` | Global options from the settings are only applied if the file has an options section. | Always applied. |
| `server/InputFilter.cpp` | `switchToNextScreen()` is written with `()`, which the parser rejects. | Written without, both accepted. |
| `server/Config.cpp` `parseNameWithArgs` | `right junk = x` drops a character instead of failing. | Error `expected =`. |
| `server/Config.cpp` `parseInterval` | `strtod` accepts `nan`, which passes every range check. | Rejected. |
| `server/Config.cpp` `parseMouse` | Buttons are truncated to 8 bits (`257` becomes `1`). | Values above 255 rejected. |
| `deskflow/ProtocolUtil.cpp` `vreadf` | The string length limit checks the format width (always 0), not the received length. | Received length checked. |
| `deskflow/ProtocolTypes.h` | The `DSOP` example shows a count of 2 for 4 values; the code writes 4. | Follows the code. |
| `server/Server.cpp` `getNeighbor` | `for (;;)` over linked screens with no cycle check: a ring of screens none of which is connected hangs the server (its own comment says it should stop). | Gives up after 64 hops. |

Found by reading the Windows code; not yet reproduced on a Windows machine.
The Rust side of the first and the last is unit tested; the second is a
system call, checked against the API documentation only.

| C++ location | Bug | Rust behaviour |
|---|---|---|
| `platform/MSWindowsDesks.cpp` `deskMouseMove` | Absolute moves are scaled to the primary monitor only and cast to `DWORD`, so a monitor left of or above the primary (negative coordinates) gets wrong positions. | `MOUSEEVENTF_VIRTUALDESK`, scaled to the whole desktop, clamped. |
| `platform/MSWindowsDesks.cpp` `deskMouseRelativeMove` | `SPI_SETMOUSESPEED` takes the speed as the pointer argument; the C++ passes a pointer to it. Relative moves then keep the user's pointer speed instead of 1:1. | Speed 10 (1:1) set and restored. |
| `platform/MSWindowsHook.cpp`, `MSWindowsDesks.cpp` | Horizontal wheel deltas are passed through as Windows reports them (positive = right), while X11 and macOS use positive = left, so horizontal scrolling between Windows and the others is reversed. | Sign flipped on Windows, both ways. |
