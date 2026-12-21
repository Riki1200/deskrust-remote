# DeskRust Remote

**Share one keyboard and mouse between several computers, written in Rust.**

Move the pointer off the edge of one screen and it appears on the next
computer; type, scroll and copy-paste there as if it were the same machine.
DeskRust Remote is a Rust rewrite inspired by and derived from
[Deskflow](https://github.com/deskflow/deskflow), and it speaks the same
network protocol, so it works with Deskflow, Barrier, Input Leap and
Synergy 1 computers on your local network. There is no cloud service and no
account: computers talk to each other directly, encrypted with TLS.

<p align="center">
  <img src="docs/screenshots/home-server.png" width="720" alt="Home page of the server: connected, one computer connected, encrypted with TLS 1.3, and this computer's signature as a QR code">
</p>

> **Status: early.** A Linux server (GNOME on Wayland) driving a Mac client
> works on real computers. Windows and a Mac as the server have not been run
> on real hardware yet; see [Platform status](#platform-status) before
> relying on them.

## Features

- **Server or client in one click.** The server shares its keyboard and
  mouse; clients follow it.
- **Screen layout editor.** Drag computers on a grid; neighbours are linked
  across that edge. Aliases, modifier-key remapping and switch corners per
  computer, and hotkeys for the server.
- **Encrypted by default.** TLS 1.2/1.3 with certificate pinning. Every
  computer has a **signature** (its certificate fingerprint), shown as a QR
  code and a short code; the first connection asks you to compare it with the
  one on the other computer.
- **Network first, Bluetooth when it fails.** Wi-Fi or cable is always
  tried first. When the network does not reach the server (a router that
  keeps Wi-Fi devices apart, no shared network), a client can fall back to
  Bluetooth, and moves back to the network as soon as it answers again.
  Same encryption and signatures over both. See [Bluetooth](#bluetooth).
- **Follows network changes**: switching Wi-Fi, joining a hotspot or
  plugging a cable in reconnects within a second.
- **Reconnects almost at once**: a lost computer is noticed in about three
  seconds, retries come every half second at first, and a client waits
  only one second for the network before trying Bluetooth too.
- **Live activity, drawn**: each connection as two computers joined by
  their link (Wi-Fi, cable, Bluetooth, USB, VPN or the same computer) with
  the traffic flowing along it, latency and encryption; a map of the
  screens with the cursor on it; what each computer sends and receives
  (mouse, keys, clipboard, bytes) as rings and a one-minute graph.
- **Knows the other computer**: two DeskRust Remotes tell each other their
  system and version, desktop, screen size, each monitor and where it
  sits, keyboard layout, battery, and how they are connected. A computer
  with two monitors is drawn as one computer with both, numbered, the one
  with the cursor lit. With Deskflow on the other side
  everything else still works; that part just stays empty.
- **A log that explains itself**: recognised problems with what to do,
  filters, search and folded repeats.
- **Clipboard sharing**: text, HTML and images.
- **Each computer keeps its own keyboard**: with a DeskRust server, a
  client (macOS, Windows, Linux) types the server's physical keys with its
  own layout, as if the keyboard were plugged into it. A Mac takes a PC
  keyboard's Ctrl, Windows and Alt keys as its own Modifier Keys settings
  say (Control+arrows switch desktops, as on the Mac), or by position, or
  with Ctrl as Command: chosen on the Mac (Settings → Keyboard of this
  computer). Activity warns when the two layouts differ.
- **Remote control**: see another computer's screen from anywhere in the
  house and use it with this mouse and keyboard, on the Remote control
  page. Off unless turned on, on the computer to be seen; only computers
  that already trust each other connect, and while someone is looking the
  app on that computer says who, with a Stop button. See
  [Remote control](#remote-control).
- **Keyboard layouts**: a client warns when it lacks one of the server's
  layouts (X11 and Windows).
- **Screensaver**: clients follow the server's screensaver (X11, Windows;
  macOS clients too).
- **Adapts to the window**: sidebar, icon rail or bottom tabs depending on
  the width; light and dark themes that follow the system.
- **Languages**: English (default), Español, Português, Français, Deutsch.
- **Tray icon** on Linux, the BSDs, Windows and macOS.
- **Imports Deskflow settings** on first start (copied, never moved).

## Screenshots

| Server with a client connected | Narrow window |
|---|---|
| ![Server home page](docs/screenshots/home-server.png) | ![The same page in a narrow window, with bottom tabs](docs/screenshots/narrow.png) |

| Screen layout | First connection: compare the signature |
|---|---|
| ![Screen layout editor with two computers](docs/screenshots/screens.png) | ![Trust dialog with the server's signature as a QR code](docs/screenshots/trust.png) |

| Client | Settings |
|---|---|
| ![Client home page, connected](docs/screenshots/home-client.png) | ![Settings page](docs/screenshots/settings.png) |

| Activity | Log |
|---|---|
| ![Activity page: live map with the cursor, latency and traffic per computer](docs/screenshots/activity.png) | ![Log page explaining a refused connection](docs/screenshots/log.png) |

The screenshots were taken on Linux (Wayland) with a server and a client on
one machine (`127.0.0.1`), the core in `--dry-run` mode.

## Platform status

| Platform | Client (follows the server) | Server (shares its input) | Tested |
|---|---|---|---|
| Linux, X11 | XTEST | XInput2 | yes, live |
| Linux, Wayland | libei via the RemoteDesktop portal | libei via the InputCapture portal | server: **yes, live** (GNOME, Fedora); client: against a fake compositor only |
| Windows (x64, ARM64) | `SendInput`; UAC, logon screen and Ctrl+Alt+Del with the service | low-level hooks | builds and passes the tests on Windows; **not yet run against a real computer** |
| macOS (Intel, Apple Silicon) | CoreGraphics events | CoreGraphics event tap | client: **yes, live** (Apple Silicon); server: not yet run |
| FreeBSD and other BSDs | X11 path | X11 path | builds and passes the tests on FreeBSD in CI; not run on a desktop |

The window runs on Linux (X11 and Wayland), Windows and macOS; it was used
on Linux (Wayland) and on macOS.

## Download

Each [release](https://github.com/Riki1200/deskrust-remote/releases) has:

- Linux: `.deb` (Debian, Ubuntu), `.rpm` (Fedora, openSUSE) and a
  `.tar.gz`, for x86_64 and ARM64;
- Windows: a `.zip` for x64 (and ARM64 when its build succeeds);
- macOS: `DeskRust Remote.app` zipped, for Apple Silicon and Intel. It is
  not signed with an Apple Developer ID yet: the first time, try to open it,
  then press **Open Anyway** in System Settings → Privacy & Security
  ([details](docs/TESTING.md#mac)). Releases signed with the project's own
  certificate keep the Accessibility permission across updates; until
  then, give it again after each update
  ([how to set up signing](docs/TESTING.md#mac)).

Builds and tests run on every push for Linux, Windows and macOS, and in
Debian 13, Ubuntu 24.04, Fedora, openSUSE Tumbleweed and Arch Linux
containers ([`ci.yml`](.github/workflows/ci.yml)). When CI passes on `main`
with a version in `Cargo.toml` that has no tag yet, the tag is created and
the release built and published ([`tag.yml`](.github/workflows/tag.yml),
[`release.yml`](.github/workflows/release.yml)). To release, raise the
version and add its `## v<version>` section to `CHANGELOG.md`.

## Install from source

You need Rust 1.87 or newer (`rustup` is the easiest way to get it).

```sh
git clone https://github.com/Riki1200/deskrust-remote.git
cd deskrust-remote
cargo build --release
./target/release/deskrust-remote
```

Both programs end up in `target/release/`: `deskrust-remote` (the window)
and `deskrust-remote-core` (the background process the window starts). Keep
them in the same folder.

On Linux the window needs the usual desktop libraries at run time (OpenGL or
EGL, and `libxkbcommon`, `libwayland-client` or `libX11`); every desktop
distribution has them.

## Use

1. On the computer whose keyboard and mouse you want to share, choose
   **Server**, open **Screens** and put the other computers where they are on
   your desk.
2. On each other computer choose **Client**, type the server's address
   (shown on the server's home page) and press **Start**.
3. The first time, each side shows the other's **signature**. Check that the
   QR code or the short code matches what the other computer shows on its
   home page, then press **Trust**.

The settings live in `~/.config/deskrust-remote/` on Linux,
`%APPDATA%\deskrust-remote\` on Windows and
`~/Library/Application Support/deskrust-remote/` on macOS, in the same INI
format as Deskflow's.

The app never starts sharing by itself: press **Start**, or turn on "Start
the core when the app opens" in **Settings**.

### Bluetooth

The network stays the first choice; Bluetooth is for when it does not reach
the other computer. It uses Bluetooth Classic (RFCOMM) with the same TLS,
signatures and messages as the network.

1. Pair the two computers once, in the system's Bluetooth settings.
2. On the server, turn on **Also accept computers over Bluetooth**.
3. On the client, turn on **If the network fails, connect over Bluetooth**
   and choose the server in the list of paired computers.
4. Press **Start** as usual. The client tries the network; if that fails it
   uses Bluetooth (the status says "over Bluetooth"), and every 10 seconds
   it checks whether the network reaches the server again, moving back to
   it when it does.

Bluetooth is followed as it changes. The home page shows whether it is on
and how many computers are paired, updated every 3 seconds. A server that
loses Bluetooth (turned off, or the system's Bluetooth service restarted)
starts accepting clients over it again as soon as it is back, without a
restart.

| System | Client | Server |
|---|---|---|
| Linux (BlueZ) | yes | yes |
| Windows | yes | yes |
| macOS | yes | yes (new in 0.1.11, not yet tried on a Mac) |
| FreeBSD | no | no |

Bluetooth is slower than the network: the mouse may lag a little, and large
clipboard images take a while (Bluetooth moves a few hundred KB a second).
The clipboard goes in small pieces sent only between mouse and keyboard
events, so the mouse keeps moving while an image is on its way. Not yet tested on real computers.

### Remote control

See and use a computer that is on the network but not at hand.

1. On the computer to be seen, open **Settings → Remote control**, turn on
   **Let trusted computers see and control this one** and press Start (the
   core listens on port 24802 while it runs). On a Mac, also allow
   **Screen Recording** when macOS asks (the home page says so), then
   restart the app.
2. On the other computer, open **Remote control**, type the first one's
   name or address (`host` or `host:port`) and press **Connect**.
3. Click the picture to type there; move the pointer out to use this
   computer again. **Disconnect** ends it; so does **Stop** on the
   computer being seen.

Only a computer the other already trusts gets in: one that connected
once, as a server or as a client, in either direction. One viewer at a
time.

| Computer being seen | Picture | Mouse and keyboard |
|---|---|---|
| macOS 14 and later | ScreenCaptureKit (earlier: CoreGraphics) | as a client |
| Windows | GDI | as a client |
| Linux, X11 | the X protocol | XTEST |
| Linux, Wayland | not yet (next: the ScreenCast portal) | — |

The picture travels as the 64-pixel squares that changed (JPEG, or a
single colour), one picture at a time, so a slow link gets fewer pictures
instead of a growing delay. Meant for the local network for now.

### Windows: UAC prompts, the logon screen and Ctrl+Alt+Del

A program running as you cannot reach UAC prompts, the logon and lock
screens, or send Ctrl+Alt+Del. For that, install the service
(`deskrust-remote-daemon.exe`, in the Windows `.zip`). It runs the core as
SYSTEM in the session at the screen. Set everything up in the app first
(mode, screens, and trust the other computers once), stop it there, then,
in a terminal opened as administrator, in the folder you unzipped:

```powershell
.\deskrust-remote-daemon.exe install                  # starts now, not with Windows
.\deskrust-remote-daemon.exe install --start-at-boot  # also with Windows
.\deskrust-remote-daemon.exe sync       # after changing settings in the app
.\deskrust-remote-daemon.exe status
.\deskrust-remote-daemon.exe stop       # or start
.\deskrust-remote-daemon.exe uninstall
```

`install` copies the programs to `C:\Program Files\DeskRust Remote` and your
settings, certificate and trusted computers to its `config` folder, which
only administrators can change: SYSTEM never reads files an ordinary user
could edit. The core's output goes to `config\core.log`. While the service
runs, do not press Start in the app (both would share the computer), and
new computers cannot be trusted from the service: trust them in the app,
then `sync`. Only the session at the physical screen is followed, not
Remote Desktop sessions.

## Languages

English is the default. Pick another one in **Settings → Language**. Each
language is a plain text file in
[`crates/deskrust-gui/locales/`](crates/deskrust-gui/locales): a line with
the English text (`> …`) followed by its translation (`< …`). To add one,
copy a file, translate it and add it to the list in
[`i18n.rs`](crates/deskrust-gui/src/i18n.rs). A test fails if any text of the
interface is missing from any language.

## How it is built

- **All Rust.** No C or C++ is compiled: no `-sys` crates that build C, no
  OpenSSL, no Qt. X11, Wayland portals and libei are spoken in Rust
  (`x11rb`, `zbus`, `reis`); so is BlueZ, Linux's Bluetooth service. TLS
  uses `rustls` with the pure-Rust `rustls-rustcrypto` provider. The
  exceptions are the operating system itself: the Windows and macOS input
  and Bluetooth APIs, and the graphics libraries the window loads at run
  time.
- **No `unsafe`** except in the files that call the Windows and macOS APIs
  (the `sys.rs` files of `deskrust-platform`, `deskrust-daemon` and
  `deskrust-bluetooth`).
- **Same protocol** as Deskflow, byte for byte, with tests against the
  documented messages.

| Crate | What it does |
|---|---|
| `deskrust-protocol` | Messages, framing, handshake (protocol 1.0 to 1.8) |
| `deskrust-config` | Settings file, screen layout, hotkey rules |
| `deskrust-net` | TCP and TLS, certificates, trusted signatures, network changes |
| `deskrust-ipc` | Local link between the window and the core |
| `deskrust-client`, `deskrust-server` | The two sides of a session |
| `deskrust-platform` | Input capture and injection, clipboard, per system |
| `deskrust-bluetooth` | Bluetooth RFCOMM streams: BlueZ, IOBluetooth, Winsock |
| `deskrust-share` | Remote control: screen tiles (pure-Rust JPEG), host and viewer |
| `deskrust-core` | `deskrust-remote-core`, the background process |
| `deskrust-gui` | `deskrust-remote`, the window |
| `deskrust-daemon` | `deskrust-remote-daemon`, the Windows service |

[`docs/UI.md`](docs/UI.md) describes the interface: pages, adaptive
layout, design tokens and components. [`docs/PORTING.md`](docs/PORTING.md)
has the details of the port, including the bugs found in the C++ code along
the way. [`docs/TESTING.md`](docs/TESTING.md) is the manual test for a
release on real computers (Linux, Windows and macOS).

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
```

## Security notes

- The TLS crypto provider (`rustls-rustcrypto`) is a pre-release and has
  not had an independent audit. The TLS protocol itself is `rustls`.
- The trust button of the first-connection dialog only becomes clickable
  after a moment, so a click meant for something else cannot accept a
  computer by accident.
- The Windows service runs the core as SYSTEM. It is installed under
  Program Files with a copy of the settings that only administrators can
  change, and only SYSTEM can ask it for Ctrl+Alt+Del.
- Only use it on networks you trust; anyone who can reach the server's port
  can ask to connect (you still have to accept their signature).
- Remote control is off by default. When on, only computers whose
  signature is already trusted are let in; there is no password and no
  dialog, so turn it on only where every trusted computer may see and use
  this one.

## License and credits

DeskRust Remote is free software under the **GNU General Public License,
version 2 only** ([`LICENSE`](LICENSE)), the license of the project it
derives from.

It is a rewrite of [Deskflow](https://github.com/deskflow/deskflow), which
itself continues Synergy by Symless and Chris Schoeneman, and follows its
behaviour, protocol and settings closely. DeskRust Remote is an independent
project and is not affiliated with or endorsed by Deskflow or Symless.

The interface uses the [Inter](https://rsms.me/inter/) font by Rasmus
Andersson, under the SIL Open Font License 1.1
([`crates/deskrust-gui/assets/fonts/Inter-OFL.txt`](crates/deskrust-gui/assets/fonts/Inter-OFL.txt)).
