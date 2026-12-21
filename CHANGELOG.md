# Changelog

## v0.1.17 — 2026-12-21

Remote control: see another computer's screen and use it.

- **Remote control page.** Type the other computer's address and press
  Connect: its screen fills the page (each monitor outlined), and this
  mouse and keyboard work there. Click the picture to type; text goes as
  text, shortcuts and special keys as keys.
- **Off unless turned on, and only for trusted computers.** On the
  computer to be seen, Settings → Remote control → "Let trusted computers
  see and control this one" (needs TLS; port 24802). Only a computer that
  already trusts it and is trusted back gets in, one at a time. While
  someone is looking, every page there says who, with a Stop button.
- **Can be seen:** macOS (ScreenCaptureKit on macOS 14 and later; asks for
  Screen Recording), Windows (GDI) and Linux on X11. **Can look:** every
  system. A Wayland desktop cannot be seen yet; that comes next.
- The picture travels as the 64-pixel squares that changed, in JPEG or as
  one colour, encoded in Rust; the next picture is sent only after the
  last was shown, so a slow link gets fewer pictures instead of a delay.
- `--view <address>` opens the page and connects; `--show remote` opens it.

## v0.1.16 — 2026-12-21

The Mac keeps its own shortcuts.

- **The Mac decides how a PC keyboard's modifiers work.** By default it
  follows its own settings (System Settings → Keyboard → Keyboard
  Shortcuts → Modifier Keys); unchanged, that is how macOS takes any PC
  keyboard: Ctrl is Control, Windows is ⌘ Command, Alt is ⌥ Option, so
  Control+arrows switch desktops as on the Mac. Before, Ctrl was forced to
  work as Command, so the Mac's shortcuts came out as Fedora's. Two other
  choices remain on the Mac: by position (Alt is Command) and Ctrl as
  Command.
- **Arrows, F keys, Home/End and Page Up/Down carry the flags of a real
  Mac keyboard** (function, numeric pad), and modifier keys arrive as
  modifier changes, as from a real keyboard. Without them macOS ignored
  shortcuts such as Control+arrows (switch desktops) and Control+↑
  (Mission Control).

## v0.1.15 — 2026-12-19

Faster reconnection, every monitor, and each computer's own keyboard.

- **Reconnects almost at once**, over the network and Bluetooth. A lost
  computer is noticed in about three seconds (a keep-alive every second),
  retries come every half second for the first ten tries, a change of
  network triggers a retry straight away, and a client waits only one
  second for the network before trying Bluetooth in parallel. While on
  Bluetooth it checks the network every two seconds.
- **Every monitor of the other computer.** Two DeskRust Remotes tell each
  other where each monitor sits (macOS, Windows, and Wayland servers).
  Activity draws a computer with two monitors as one computer with both,
  numbered, the one with the cursor lit; the facts list each monitor, and
  the tiles and the live map say which monitor the cursor is on.
- **Each computer keeps its own keyboard, on every system.** Typing the
  server's physical keys with the client's own layout now works on
  Windows and Linux clients too, not only on a Mac, and is set on each
  computer (Settings → Keyboard of this computer).
- **No Command or Shift left pressed on the Mac.** The Mac now works out
  Ctrl, Command, Option and Shift from the keys held on the Mac itself,
  so releasing a modifier always releases it; before, the release could
  still carry the server's modifier and leave the Mac's own keyboard
  acting as if Command or Shift were held.
- **Keyboard layouts shown.** Each computer tells its layout, and a client
  how it types; Activity shows both and warns when they differ, since
  each key then types what the client's layout says.
- Activity tiles fill the width on narrow windows, and long names get a
  smaller size before they are cut.

## v0.1.14 — 2026-12-19

The Mac keeps its own keyboard, and its permissions across updates.

- **A Mac types with its own keyboard layout.** With a DeskRust server, a
  Mac client presses the same physical key the server's user pressed and
  lets the Mac's input source decide the character: a key types what it
  types on the Mac's own keyboard, dead keys and Option characters
  included. Before, the Mac typed the characters the server's layout made,
  so symbols came out wrong when the two layouts differ. With a Deskflow
  server, the server's characters are typed as before.
- **Ctrl works as Command is set on the Mac** (Settings → Keyboard of this
  Mac, on by default), no longer on the server's Screens page. While it is
  on, the Mac ignores the server's modifier remapping, so the two settings
  can no longer cancel each other out.
- **Signing the Mac app made easy**: `packaging/macos/make-signing-certificate.sh`
  creates the certificate in one step. With it as a GitHub secret, every
  release carries the same signature and Macs keep the Accessibility
  permission across updates. CI checks the certificate on every push, and
  a release whose signing fails stops instead of shipping unsigned.

## v0.1.13 — 2026-12-19

The mouse on the Mac after an update.

- **Start stops a leftover core first.** A core left running (the app
  closed without stopping it, crashed, or replaced by an update while it
  ran) kept the connection: the new one exited at once and the window
  showed the old one's state, "Connected", while the old one, without the
  permissions given to the new version, could not move the mouse on a
  Mac. Now the app asks it to stop and says so in the Log.
- The Mac always says in the Log whether it may move the mouse.

## v0.1.12 — 2026-12-19

Find out why the mouse does not show on a Mac.

- A Mac client notices when macOS ignores the mouse moves it posts (the
  Accessibility permission missing, or left over from an older version)
  and says so in the Log, with the `tccutil` command that resets it.
- Clients write in the Log where the server's mouse came in, so the Log
  tells "the mouse never arrives" apart from "it arrives but does not
  move".

## v0.1.11 — 2026-12-19

See the other computer.

- Two DeskRust Remotes tell each other about their computers when they
  connect and every minute: system and version, desktop, screen size,
  number of monitors, battery and how they are connected. Deskflow and
  older versions ignore it and keep working as before.
- **Activity** draws each connection: the two computers (a laptop or a
  monitor, with the real screen shape), the link between them with its
  kind (Wi-Fi, cable, Bluetooth, USB, VPN, same computer), the traffic
  moving along it, latency and encryption; rings for what each side sends
  and receives; the map of screens drawn as computers.
- **Home** lists each connected computer with its system, resolution,
  link, latency and battery; a click opens Activity.
- **macOS can accept clients over Bluetooth** (server side). New, not yet
  tried on a real Mac.
- README: what has run on real computers so far. The IDE's `.idea` folder
  is no longer part of the repository.

## v0.1.10 — 2026-12-19

- Screens: a **Ctrl works as Command (Mac)** switch on each computer. With
  it on, Ctrl+C, Ctrl+V and the other shortcuts typed on a Linux or Windows
  keyboard work as Command+C, Command+V on that Mac; the Super (Windows)
  key becomes Control. Before, only the Super key reached the Mac as
  Command.

## v0.1.9 — 2026-12-19

See what is going on.

- New **Activity** page: a live map of the screens with the cursor on it,
  the cursor's screen and position, the latency to each client, and what
  each connected computer sends and receives (mouse events, key events,
  clipboard messages, other messages, bytes) with a one-minute graph.
- The core sends these statistics to the app twice a second; the latency
  is the round trip of the server's keep-alive.
- The **Log** explains itself: recognised problems with what to do about
  them, filters (Everything, Normal, Problems, Errors), search, and
  repeated lines folded into one with `×n`.
- Linux: the app no longer waits forever when the tray service does not
  answer.

## v0.1.8 — 2026-12-19

The mouse no longer waits behind a large clipboard.

- Clipboard data goes in 16 KB pieces instead of 512 KB, and only when no
  mouse or keyboard event is waiting, on the server and on the client.
  Before, every piece of a copied image was queued ahead of the mouse: over
  Bluetooth, a 3 MB image froze the mouse for half a minute. Receivers
  (also Deskflow's) accept pieces of any size.
- A newer copy replaces one still being sent, instead of waiting for it.
- The server sends its keep-alive every 3 seconds even while it sends a
  clipboard, so a slow transfer no longer gets the client dropped as dead.

## v0.1.7 — 2026-12-19

macOS permissions in the app, and Bluetooth followed as it changes.

- Mac: a card on the home page shows when Accessibility (and, as server,
  Input Monitoring) is missing, with buttons that ask macOS and open the
  right list in System Settings. It goes away once the permission is given.
  macOS is asked once when the app opens.
- Mac releases can be signed with your own certificate (secret
  `MACOS_SIGNING_P12`), so the permissions stay across updates. Without it
  they are signed ad-hoc, as before. See docs/TESTING.md.
- Bluetooth is followed as it changes. The server checks it every 2 seconds:
  when it is turned off, or the system's Bluetooth service restarts, it
  stops accepting clients over it and starts again as soon as it is back.
  The home page shows whether Bluetooth is on and how many computers are
  paired, and updates the list every 3 seconds.

## v0.1.6 — 2026-12-19

The Mac asks for the permission to move the mouse.

- Mac client: checks the Accessibility permission when it starts. Without
  it, macOS drops the server's mouse and keyboard events without an error,
  so the cursor crossed to the Mac but nothing moved there. Now macOS shows
  its prompt, and the Log says what to turn on. After installing a new
  version, remove DeskRust Remote from the Accessibility list and add it
  again (see docs/TESTING.md).

## v0.1.5 — 2026-12-19

The cursor crosses on GNOME.

- GNOME on Wayland: the cursor now crosses to a computer that connects
  after the server started. GNOME takes new pointer barriers only while the
  capture is off, and refused them without an error the server could see,
  so the edge never let the cursor through. The capture is now turned off
  before the barriers change, and a refusal is logged.

## v0.1.4 — 2026-12-19

Bluetooth when the network fails.

- Bluetooth as a fallback. The network (Wi-Fi or cable) stays the first
  choice; when it does not reach the server, a client can connect over
  Bluetooth (RFCOMM) to a paired computer, and moves back to the network as
  soon as the server answers there again (checked every 10 seconds). A
  server can accept clients over both at once. The same TLS, signatures
  and messages run over Bluetooth. Linux (BlueZ, over D-Bus) and Windows
  are client and server; a Mac is a client for now. Off unless turned on,
  on the home page. Not yet tested on real computers.

## v0.1.3 — 2026-12-18

Follows a change of network.

- Follows network changes at once. A client whose network changes (another
  Wi-Fi, a hotspot, a cable plugged in) reconnects within about a second
  instead of waiting for the server to stop answering, and a server drops a
  client whose address went away. The home page shows the new IP address
  within two seconds. All of it asks the operating system only and sends
  nothing.
- Releases are tagged by themselves: when CI passes on `main` with a new
  version in `Cargo.toml`, the tag and the release are made automatically.

## v0.1.2 — 2026-12-18

Clearer messages while setting up the first connection.

- When a client cannot connect, the home page says what to check: the
  server is not sharing (refused), it cannot be reached (wrong address,
  asleep, another network, or the Mac's Local Network permission), it does
  not answer (firewall), its name is unknown (use the IP), or encryption
  does not match.
- While the desktop asks for permission to share (the Wayland dialog), the
  home page shows "Waiting for permission" instead of "Waiting for
  clients".
- Accepting an unknown computer no longer starts sharing when the app was
  stopped.
- The close button of notices showed an empty box.

## v0.1.1 — 2026-12-18

Fixes from the first tests on real computers, and the Windows service.

- Windows service (`deskrust-remote-daemon.exe`, in the Windows `.zip`): runs
  the core as SYSTEM in the session at the screen, so the shared keyboard
  and mouse reach UAC prompts and the logon and lock screens, and
  Ctrl+Alt+Del works (from a Windows server, press Ctrl+Alt+Pause).
  Installed from an administrator terminal; it starts only on request
  unless installed with `--start-at-boot`. Not yet run on Windows.
- The app no longer starts sharing by itself when it opens. "Start the
  core when the app opens" is now off by default and uses its own setting
  (`gui/startOnOpen`); Deskflow's `gui/startCoreWithGui`, which was on by
  default and came along with imported settings, is ignored.
- macOS: the app declares why it needs the local network
  (`NSLocalNetworkUsageDescription`), so macOS 15 asks for the Local
  Network permission instead of failing with "Host is down".
- A newly opened window ignores clicks and keys for one second: on Wayland
  it could receive the end of a click meant for the window under it and
  press Start (or Trust) on its own.
- The macOS `.app` is ad-hoc signed as a whole, so macOS no longer has a
  reason to call it damaged. It is still not notarised: open it once, then
  press **Open Anyway** in System Settings → Privacy & Security.
- `docs/TESTING.md`: the manual test for a release on real computers.

## v0.1.0 — 2026-12-18

First public preview of DeskRust Remote, a Rust rewrite inspired by and
derived from Deskflow.

### What works

- The network protocol of Deskflow, Barrier, Input Leap and Synergy 1
  (versions 1.0 to 1.8), byte for byte.
- TLS 1.2 and 1.3 with certificate pinning, in pure Rust
  (`rustls` + `rustls-rustcrypto`).
- Server and client cores, tested against each other over TLS on Linux.
- Linux X11 backend (client and server), tested live.
- The window: modern adaptive interface (sidebar, icon rail or bottom
  tabs), light and dark themes, screen layout editor, settings, the
  computer's signature as a QR code, first-connection trust dialog, tray
  icon, English, Spanish, Portuguese, French and German.
- Imports Deskflow's settings on first start (copied, never moved).
- Clipboard: text, HTML and images (X11 PNG/BMP, Windows `CF_DIB`,
  macOS PNG).
- Keyboard layout sync: the server sends its layouts (`LSYN`) and clients
  warn about missing ones (X11 and Windows).
- Screensaver: the server reports its screensaver (X11, Windows) and
  clients start and stop theirs with it (X11, Windows, macOS).

### Not tested yet

- Linux Wayland (libei through the portals): tested against a fake
  compositor only.
- Windows (x64, ARM64) and macOS (Intel, Apple Silicon): they build and
  pass their unit tests, but have not been run on real machines.
- FreeBSD and the other BSDs: not built yet.
- Clipboard images, keyboard layout sync and the screensaver on real
  desktops: covered by unit and end-to-end tests only.

### Known gaps

- The Windows service (secure desktop, login screen, Ctrl+Alt+Del).
- The macOS app is not signed or notarised: after downloading, run
  `xattr -dr com.apple.quarantine "DeskRust Remote.app"` or open it with
  right-click → Open.
