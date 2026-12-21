# Testing DeskRust Remote on real computers

The automated tests (CI) check the protocol, TLS, configuration and the
logic of every backend, but they cannot move a real mouse. This guide is the
manual test for a release: two or three computers on the same network, one
sharing its keyboard and mouse with the others.

Copy the checklists into a note for each release and tick them as you go.
Everything that fails gets a short report (see [Reporting](#reporting-a-problem)).

## Contents

1. [The computers](#1-the-computers)
2. [Install](#2-install)
3. [Connect two computers](#3-connect-two-computers)
4. [Checklists](#4-checklists)
5. [Test plan by pair](#5-test-plan-by-pair)
6. [Known limitations](#6-known-limitations-not-bugs)
7. [When the client cannot connect](#when-the-client-cannot-connect)
8. [When the router keeps the computers apart](#when-the-router-keeps-the-computers-apart)
9. [Reporting a problem](#reporting-a-problem)

## 1. The computers

| Name in this guide | Computer | Release file |
|---|---|---|
| **Fedora** | PC with Fedora (Wayland, x86_64) | `deskrust-remote-<version>-1.x86_64.rpm` |
| **Windows** | Laptop with Windows 10/11 (x64) | `deskrust-remote-<version>-x86_64-pc-windows-msvc.zip` |
| **Mac** | MacBook Pro M1 Max (Apple Silicon) | `deskrust-remote-<version>-aarch64-apple-darwin.app.zip` |

All files are on the [releases page](https://github.com/Riki1200/deskrust-remote/releases).

Before starting:

- [ ] All computers are on the same network (same Wi-Fi or cable), not a
      guest network that isolates devices.
- [ ] Each computer has a different name (the "Computer name" field in
      **Settings**; it starts as the system's host name).
- [ ] Optional: check the download against `SHA256SUMS.txt`
      (`sha256sum FILE` on Linux, `shasum -a 256 FILE` on macOS,
      `Get-FileHash FILE` in Windows PowerShell).

## 2. Install

### Fedora

```sh
sudo dnf install ./deskrust-remote-<version>-1.x86_64.rpm
echo $XDG_SESSION_TYPE    # "wayland" or "x11": write it in the reports
```

Open **DeskRust Remote** from Activities, or run `deskrust-remote` in a
terminal (the terminal shows extra messages if something fails).

On Wayland the desktop asks for permission the first time:

- as a **client**: a "Remote desktop" / "Allow remote interaction" dialog.
  Allow it.
- as a **server**: an "Input capture" dialog. Allow it.

If no dialog appears and the Log page shows a portal error, also write down
the output of `rpm -q xdg-desktop-portal xdg-desktop-portal-gnome gnome-shell`.

Fedora Workstation's firewall lets other computers reach port 24800 by
default. If the other computers cannot connect to Fedora, check with
`sudo firewall-cmd --list-all`.

To uninstall: `sudo dnf remove deskrust-remote`.

### Windows

1. Right-click the `.zip` → **Extract All** (do not run it from inside the zip).
2. Open `deskrust-remote.exe`. The app is not signed yet, so SmartScreen
   may say "Windows protected your PC": **More info → Run anyway**.
3. The first time it runs as a server, Windows Firewall asks for access:
   allow it on **Private networks**.

`deskrust-remote-core.exe` must stay in the same folder as
`deskrust-remote.exe`.

### Mac

1. Unzip the `.app.zip` and move **DeskRust Remote.app** to Applications.
2. The app is not signed with an Apple Developer ID yet, so macOS says it
   cannot check it ("unidentified developer" / "Apple could not verify…").
   The first time:
   1. Double-click the app and close the warning with **Done** (not
      "Move to Trash").
   2. Open **System Settings → Privacy & Security**, scroll down to
      Security: next to "DeskRust Remote was blocked…" press
      **Open Anyway** and confirm with your password or Touch ID.
   3. Open the app again and press **Open Anyway** in the last dialog.

   On macOS 14 and older, right-click the app → **Open** → **Open** also
   works. Or, in Terminal (removes the download mark; same effect):

   ```sh
   xattr -dr com.apple.quarantine "/Applications/DeskRust Remote.app"
   ```

3. In **System Settings → Privacy & Security**, turn on DeskRust Remote in:
   - **Accessibility** (needed as client and as server);
   - **Input Monitoring** (needed as server).

   - **Local Network** (macOS 15 and newer; needed as client and as
     server). Without it, connecting fails with "Host is down" or "No route
     to host" even though the other computer is on.

   Quit the app and open it again after changing these. If it still says the
   permission is missing, add `deskrust-remote-core` too: in the permission
   list press **+**, open the app with right-click → Show Package Contents,
   and pick `Contents/MacOS/deskrust-remote-core`.

   **After installing a new version**, select DeskRust Remote in
   **Accessibility** (and Input Monitoring), remove it with **−** and add it
   again. The app is not signed with an Apple certificate, so macOS sees
   each version as a different app: the switch stays on, but the permission
   no longer works, and the server's mouse moves nothing on the Mac without
   any error.

   The app shows a **"macOS needs your permission"** card on its home page
   while a permission is missing, with **Ask macOS** and **Open settings**
   buttons. It goes away by itself once the permission is given.

   **To keep the permissions across updates**, sign every release with the
   same certificate. A self-signed one is enough for this (it does not stop
   the "unknown developer" warning; only a paid Apple ID does). Once, on
   Fedora or the Mac, from the repository:

   ```sh
   packaging/macos/make-signing-certificate.sh ~/deskrust-signing
   ```

   It creates the certificate, its key and a random password in that folder
   (never overwriting anything) and prints the next step: two repository
   secrets on GitHub, **Settings → Secrets and variables → Actions**:
   `MACOS_SIGNING_P12` with the contents of `signing.p12.b64`, and
   `MACOS_SIGNING_PASSWORD` with the contents of `password.txt`. With the
   `gh` command:

   ```sh
   gh secret set MACOS_SIGNING_P12      < ~/deskrust-signing/signing.p12.b64
   gh secret set MACOS_SIGNING_PASSWORD < ~/deskrust-signing/password.txt
   ```

   Keep that folder private and safe, out of the repository: a new
   certificate means giving the permissions once more. From then on, CI
   checks the certificate on every push, and a release whose signing fails
   stops instead of shipping unsigned. Give the permissions once to the
   first signed version (remove the old entry first:
   `tccutil reset Accessibility io.github.riki1200.deskrust-remote`);
   later versions keep them.

### Where the files are

| | Settings and certificates |
|---|---|
| Fedora | `~/.config/deskrust-remote/` |
| Windows | `%APPDATA%\deskrust-remote\` |
| Mac | `~/Library/Application Support/deskrust-remote/` |

The `tls/` folder inside holds this computer's certificate and the lists of
trusted computers (`trusted-servers`, `trusted-clients`). To repeat the
first-connection test, move those two files somewhere else (do not just
delete them, you may want them back).

## 3. Connect two computers

The **server** is the computer whose keyboard and mouse you use. The
**client** is the computer it controls.

On the server:

1. **Home → Mode → Server.**
2. **Screens:** drag the client's computer into the cell next to the server
   on the side where it physically sits (left, right, above, below). Use the
   client's exact computer name. If you skip this, the server asks "…tried to
   connect, but it is not in the screen layout. Add it?" when the client
   connects.
3. **Start.** Home shows "Waiting for clients", the IP address of this
   computer and its signature (QR code and short code).

On the client:

1. **Home → Mode → Client.**
2. **Server address:** the IP address shown on the server's Home page.
3. **Start.**

The first time, both sides ask whether to trust the other:

- the client shows "Trust this server?" with the server's signature;
- the server shows "Trust this client?" with the client's signature.

Compare the code with the one on the other computer's Home page (or scan
the QR code with a phone) before pressing **Trust**.

When it works, the client's Home page says **Connected** and "Encrypted
with TLS 1.3", and the server lists the client under "Computers connected".

## 4. Checklists

Each check has an ID (C1, K3…) to use in reports. "S" is the server, "C" the
client.

### C — Connection and trust

- [ ] **C1** The client connects and both sides show the trust prompt the
      first time.
- [ ] **C2** The signature (short code and QR) shown in the prompt matches
      the other computer's Home page.
- [ ] **C3** "Do not trust" on either side: the connection is refused and
      nothing is saved.
- [ ] **C4** After "Trust", stopping and starting again connects with **no**
      prompt.
- [ ] **C5** Home shows "Encrypted with TLS 1.3" on both sides.
- [ ] **C6** A client name that is not in the screen layout makes the server
      ask to add it.
- [ ] **C7** Server stopped while the client runs: the client shows
      "Retrying in … seconds" and reconnects alone when the server starts
      again.
- [ ] **C8** Client network cut for 30 s (Wi-Fi off), then back: it
      reconnects and the mouse works again.
- [ ] **C9** Client computer goes to sleep and wakes up: it reconnects.

### M — Mouse

- [ ] **M1** Moving the cursor past the configured edge of S makes it appear
      on C, at the same height (or position along the edge).
- [ ] **M2** Moving back returns to S. The other edges of S do **not** jump.
- [ ] **M3** While on C, the cursor on S is hidden and does not move or
      click anything on S.
- [ ] **M4** Left, right and middle click on C.
- [ ] **M5** Double and triple click (select a word, select a line).
- [ ] **M6** Drag and drop on C (move a file, select text by dragging).
- [ ] **M7** Vertical scroll: the direction is the same as on S.
- [ ] **M8** Horizontal scroll (touchpad sideways or Shift+wheel): the
      direction is the same as on S.
- [ ] **M9** The cursor reaches all four corners of C, and the edges of every
      monitor if C has several.
- [ ] **M10** Screens with scaling (Windows at 125 %/150 %, the Mac's Retina
      screen): the cursor lands where expected, not shifted or doubled.
- [ ] **M11** Back/forward mouse buttons, if your mouse has them.

### K — Keyboard

Test in a text editor on C, with the keyboard layout you normally use.

- [ ] **K1** Letters, numbers and symbols, including ñ, ç, @, #, € and the
      symbols that need AltGr or Option.
- [ ] **K2** Accents with dead keys: á é í ó ú, à, ü, â.
- [ ] **K3** Shift, Caps Lock on and off.
- [ ] **K4** Copy/paste/undo/select all shortcuts in an app on C (note which
      key on S works as Ctrl or ⌘ on C).
- [ ] **K5** Alt+Tab / ⌘+Tab switches apps **on C**, not on S.
- [ ] **K6** Arrows, Home/End, Page Up/Down, Insert, Delete, Backspace, Esc,
      Tab, Enter.
- [ ] **K7** F1–F12; the numeric keypad with Num Lock on and off.
- [ ] **K8** Holding a key repeats it on C and stops when released (no key
      stays stuck).
- [ ] **K9** Pressing a key while crossing the edge does not leave it stuck
      on either computer.
- [ ] **K10** The Super / Windows / ⌘ key.
- [ ] **K11** (any C, with a DeskRust S) Give S and C **different**
      layouts. With **Type with this computer's keyboard layout** on
      (Settings → Keyboard of this computer, on C; the Log says "keyboard:
      typing with this computer's keyboard layout"), each key types what
      it types on C's own keyboard. Turned off, C types S's characters.
      Activity shows each computer's layout, and an amber note when they
      differ.
- [ ] **K12** (Mac as C) Settings → Keyboard of this computer, the three
      choices for the server's Ctrl, Windows and Alt keys:
      **As this Mac's settings say**: Ctrl+←/→ switches desktops,
      Windows+Space opens Spotlight, Windows+C copies; with Modifier Keys
      changed in the Mac's System Settings (restart the core), they follow.
      **By position**: Alt+C copies, Alt+Space opens Spotlight.
      **Ctrl works as Command**: Ctrl+C copies. Nothing on S's Screens page
      changes this.
- [ ] **K14** (Mac as C) Arrows, Home/End, Page Up/Down and F keys work in
      shortcuts: Control+↑ opens Mission Control, ⌘+← goes to the start
      of the line, ⌥+⌘+Space opens a Finder search window.
- [ ] **K13** (Mac as C) Hold Ctrl (or ⌘) on S's keyboard, press C, let both
      go, then type on the **Mac's own keyboard**: no Command or Shift
      stays pressed (letters type letters, not shortcuts).

### M — Monitors

- [ ] **M1** (C with two monitors) Activity on S draws C as one computer
      with both monitors where they really sit, numbered; the facts list
      each monitor's size and which is the main one.
- [ ] **M2** Move the cursor from one of C's monitors to the other: the
      lit monitor, the "cursor on" tile and the live map say which monitor
      it is on (for example "monitor 2/2").

### P — Clipboard

- [ ] **P1** Copy text on S, paste on C.
- [ ] **P2** Copy text on C, paste on S.
- [ ] **P3** Text with accents, ñ and emoji arrives intact.
- [ ] **P4** Formatted text (copied from a web page) keeps the formatting in
      an app that accepts it (LibreOffice, Word, Pages).
- [ ] **P5** An image (a screenshot or an image copied from the browser)
      copied on S pastes on C, and the other way round.
- [ ] **P6** A large copy (a long document, a big screenshot) arrives and
      nothing freezes.

### L — Keyboard layouts and screensaver

- [ ] **L1** With a layout on S that C does not have installed, C's Home
      shows "Keyboard layouts missing on this computer". With the same
      layouts, it shows nothing.
- [ ] **L2** When S's screensaver starts, C's starts too; moving the mouse
      on S ends both.

### B — Bluetooth (when the network fails)

Pair S and C first, in each system's Bluetooth settings. Check that
Bluetooth is on in both. A Mac can be S or C; as S it is new in 0.1.11
(see B9).

- [ ] **B1** On C, turning on **If the network fails, connect over
      Bluetooth** lists the paired computers, S among them. With Bluetooth
      off, the list says so instead.
- [ ] **B2** On S, turn on **Also accept computers over Bluetooth** and press
      Start: the Log has "accepting clients over Bluetooth" and no warning.
- [ ] **B3** With the network working, C connects over the network: the
      status does **not** say "over Bluetooth".
- [ ] **B4** Make the network fail (on C type a wrong server address, or
      turn Wi-Fi off on C): C connects over Bluetooth within about 20 s, the
      status says "over Bluetooth" and "Encrypted with TLSv1.3".
- [ ] **B5** Over Bluetooth, the mouse and keyboard work (M1–M3, K1–K3) and
      copying text works (P1, P2).
- [ ] **B6** Give the network back (correct the address and press Start
      again, or turn Wi-Fi on): within about 10 s C moves to the network and
      "over Bluetooth" disappears, without pressing anything.
- [ ] **B7** Turning Bluetooth off on S while C uses it: C notices within
      10 s and keeps retrying; turning it back on reconnects.
- [ ] **B8** With the switch off on C (the default), nothing uses Bluetooth:
      the Log never mentions it.
- [ ] **B9** With the **Mac as S**: turn on **Also accept computers over
      Bluetooth** and press Start. macOS may ask to allow Bluetooth for
      DeskRust Remote: allow it. The Log says "accepting clients over
      Bluetooth". Then repeat B4–B7 with Fedora or Windows as C.

### A — Activity and the other computer

Both computers on 0.1.11 or later.

- [ ] **A1** Activity shows the connection as two computers: a laptop for
      a computer with a battery, a monitor otherwise, each screen with the
      shape of the real one and its system's name.
- [ ] **A2** The link between them shows how they are connected: Wi-Fi,
      cable or Bluetooth matches reality (try both on the Mac).
- [ ] **A3** The facts under each computer are right: system and version,
      desktop, resolution, number of monitors, battery and charging.
- [ ] **A4** Moving the mouse into the other computer moves the dot on its
      screen, and the dots along the link move with the traffic.
- [ ] **A5** Home (server) lists each connected computer with its system,
      resolution, link and latency; clicking a row opens Activity.

### R — Remote control

Both computers on 0.1.17 or later, trusting each other (connected once).
"Host" is the computer being seen, "viewer" the one looking.

- [ ] **R1** On the host, Settings → Remote control is off at first; turn
      it on, Save. The log says "remote control is on … (port 24802)".
- [ ] **R2** Mac host: the home page asks for **Screen Recording**; allow
      it in System Settings, quit and reopen the app. The row turns green.
- [ ] **R3** On the viewer, Remote control → type the host's address →
      Connect. Within a few seconds the host's screen shows, every monitor
      outlined; the status says "Viewing *host name*".
- [ ] **R4** On the host, every page shows "*viewer* is seeing and
      controlling this computer" with Stop.
- [ ] **R5** Moving over the picture moves the host's pointer to the same
      place, on each monitor; clicks, right clicks, drags and the wheel
      work. On a Retina Mac the pointer lands where it is shown.
- [ ] **R6** Click the picture, then type in a text editor on the host:
      letters, accents (dead keys on the viewer), Enter, Backspace, arrows,
      Tab. Shortcuts: Ctrl+C / Ctrl+V (⌘C / ⌘V from a Mac), Ctrl+A.
- [ ] **R7** Moving the pointer away and using the viewer's own keyboard
      leaves no key held on the host (no stuck Shift or Ctrl).
- [ ] **R8** A video or a moving window on the host updates smoothly on
      the LAN; over a weak Wi-Fi it gets slower but does not fall behind.
- [ ] **R9** Stop on the host ends it: the viewer says "Stopped on the
      other computer". Disconnect on the viewer clears the host's notice.
- [ ] **R10** A computer that is not trusted cannot connect (the host's log
      says it was refused); with remote control off, nothing listens on
      24802.

### U — The window

Check this on each computer.

- [ ] **U1** The app follows the system's light/dark theme.
- [ ] **U2** Settings → Language: each language changes the whole window
      (English, Español, Português, Français, Deutsch).
- [ ] **U3** Making the window narrow switches to the icon rail and then to
      the bottom tabs; nothing is cut off or overlaps.
- [ ] **U4** The tray / menu bar icon opens the window and can quit the app.
- [ ] **U5** Closing and opening the app keeps all the settings.
- [ ] **U6** Text is sharp on HiDPI / Retina screens.
- [ ] **U7** The Log page shows what the core does and **Copy** copies it.
- [ ] **U8** Opening the app does **not** start sharing: it shows "Ready to
      start" until you press Start (unless "Start the core when the app
      opens" is on in Settings).

### W — Windows service

Only on the Windows laptop, as a **client** first (pair 1), then as a
server (pair 2). Set everything up and trust the other computer in the app,
press **Stop**, then open PowerShell **as administrator** in the unzipped
folder:

```powershell
.\deskrust-remote-daemon.exe install
.\deskrust-remote-daemon.exe status
```

- [ ] **W1** `install` ends with "The service is installed … and running";
      `status` says running, "starts on request".
- [ ] **W2** The other computer controls Windows as before (M1, K1, P1).
- [ ] **W3** Open something that asks for administrator rights (e.g. right-
      click PowerShell → Run as administrator): the UAC prompt can be
      clicked and typed into from the server.
- [ ] **W4** With the cursor on Windows, press Ctrl+Alt+Del on the server
      keyboard (on a Windows server, Ctrl+Alt+Pause instead: Windows keeps
      its own Ctrl+Alt+Del): Windows shows its Ctrl+Alt+Del screen.
- [ ] **W5** Lock Windows (Win+L) and log in again using the server's
      keyboard and mouse only.
- [ ] **W6** Restart Windows: the service does **not** start by itself.
      `install --start-at-boot` and restart again: now the logon screen can
      be used from the server before anyone logs in.
- [ ] **W7** Change a setting in the app, run `sync`: the service uses it.
- [ ] **W8** `uninstall`: the service is gone (`status`), the app works
      normally again.

If something fails, add `C:\Program Files\DeskRust Remote\config\daemon.log`
and `core.log` to the report.

## 5. Test plan by pair

Do the pairs in this order: each one adds one new thing.

| # | Server | Client | Checks | What it proves first |
|---|---|---|---|---|
| 1 | Fedora | Windows | C, M, K, P, L, U | Wayland capture; Windows input |
| 2 | Windows | Fedora | C, M, K, P, L | Windows capture; Wayland input |
| 3 | Fedora | Mac | C, M, K, P, L, U | macOS input, Accessibility |
| 4 | Mac | Fedora | C, M, K, P | macOS capture, Input Monitoring |
| 5 | Windows | Mac | C1, M1–M3, K1, K4, P1, P5 | Windows ↔ macOS without Linux |
| 6 | Fedora | Windows + Mac | M1, M2, P1 | Three screens: Windows on one side, Mac on the other |

Remote control (checklist R), the viewer first: Fedora sees the Mac, then
Fedora sees Windows. Fedora cannot be seen yet (Wayland).

For pair 6, in **Screens** put Windows on one side of Fedora and the Mac on
the other, and check the cursor crosses Fedora → Windows → back → Mac
without getting stuck.

Optional, if you have the original Deskflow, Barrier or Input Leap installed
somewhere: use it as the server with DeskRust Remote as the client (and the
other way round), and repeat C1, M1, K1 and P1. This checks the protocol is
really compatible.

## 6. Known limitations (not bugs)

These are known to be missing in this version. There is no need to report
them:

- **Windows without the service:** the mouse and keyboard do not reach UAC
  prompts, the logon or lock screens, and Ctrl+Alt+Del is not sent; that is
  what the service is for (checklist W).
- **Windows service:** the app does not show the service's status or log
  (read `config\core.log`), new computers cannot be trusted while it runs
  (trust them in the app, then `sync`), and Remote Desktop sessions are not
  followed.
- **Mac as server:**
  - it does not tell the clients when its screensaver starts (L2);
  - it does not send its keyboard layouts (L1);
  - dead keys typed on the Mac may not arrive as accents on the client.
- **Mac:** images on the clipboard work as PNG only; an app that copies only
  TIFF does not send its image.
- **Remote control:** a Wayland desktop (Fedora GNOME, KDE) cannot be
  seen yet, only look at others; the Mac's picture is at one pixel per
  point (not Retina-sharp); the host's own UAC prompts and logon screen
  are not shown on Windows.
- **Not signed:** Windows SmartScreen and macOS Gatekeeper warn the first
  time (see [Install](#2-install)).

## When the client cannot connect

The client's home page shows a yellow notice with what to check. The usual
cases on one home network:

- **"No route to host" / "Host is down"** (cannot reach the server): the
  client's computer got no answer at all from that address on the local
  network. Firewalls do not cause this; one of these does:
  1. The address is wrong or old. Read it on the **server's** home page
     just before connecting (addresses change after a restart).
  2. The server is asleep. Laptops and Macs leave the network when the lid
     is closed or they sleep.
  3. The router keeps Wi-Fi devices apart ("AP isolation", "client
     isolation", "wireless isolation", or a guest network). Test from each
     computer: `ping <other computer's address>`. If both reach the router
     but not each other, turn that option off in the router, put both on
     the main network (not the guest one), or connect one by cable.
  4. On a Mac, the Local Network permission is off (Privacy & Security →
     Local Network).
- **"Connection refused"**: the server computer answered but is not
  sharing: press Start there, and use the same port on both.
- **No answer (timed out)**: the server's firewall drops the connection.
  On Windows, set the network to **Private** and allow DeskRust Remote
  when asked; on Fedora, `sudo firewall-cmd --list-all` must allow port
  24800 (Fedora Workstation does by default).

On Linux, `ip neigh show <address>` shows `FAILED` or `INCOMPLETE` when
nothing answers at that address on the local network.

Before testing the network, check that the server is listening. On Linux
`ss -ltn | grep 2480` must show `0.0.0.0:24800` (or the port you set). It
only listens after Start and after you allow sharing in the desktop's
dialog.

## When the router keeps the computers apart

**How to tell.** Run these on the client while the server is sharing:

```sh
ping -c 3 <router address>      # e.g. 192.168.100.1
ping -c 3 <server address>
```

If the router answers and the server does not, and on the server
`sudo tcpdump -ni <wifi interface> arp or icmp` shows nothing from the
client, the router is dropping traffic between its Wi-Fi devices. No app
can get through that on the local network. Ways around it, best first:

1. **Turn the isolation off** in the router's page (often
   `http://192.168.1.1` or `http://192.168.100.1`, the password is on its
   label): under Wi-Fi / WLAN / Advanced look for "AP isolation",
   "client isolation", "SSID isolation" or "Isolate". Use the main network
   on both computers, not the guest one, and the same band (2.4 GHz or
   5 GHz) if the router has one name per band.
2. **Connect one computer to the router by cable.** Isolation is usually
   only between Wi-Fi devices.
3. **Connect the two computers with one cable**, no router involved. A
   MacBook without an Ethernet port needs a USB-C or Thunderbolt to
   Ethernet adapter. On Fedora, in Settings → Network → the wired
   connection → IPv4, choose **Link-Local Only**; the Mac does the same by
   itself when nothing hands it an address. Both get a `169.254.x.x`
   address: connect to the server's.
4. **The server's own Wi-Fi hotspot.** On Fedora: Settings → Wi-Fi → ⋮ →
   Turn On Wi-Fi Hotspot, and join it from the client. Fedora is then
   `10.42.0.1`. Fedora puts a hotspot in the firewall zone `nm-shared`,
   which turns away new connections; open the port there with
   `sudo firewall-cmd --zone=nm-shared --add-port=24800/tcp` (it lasts until
   the next restart).
5. **A phone's hotspot.** It often works, but some phones keep their
   clients apart too: test with `ping` first.
6. **A private overlay network** (WireGuard, Tailscale, ZeroTier): the
   computers reach each other through it even when the router keeps them
   apart, at the cost of more delay when it has to relay over the
   internet. That software is not part of DeskRust Remote.

DeskRust Remote follows a change of network by itself: the home page shows
the new address within two seconds, a client reconnects within about a
second, and a server keeps listening on every network without a restart.

## Reporting a problem

For each failure, write down:

```text
Version:        0.1.17
Server:         Fedora 45, Wayland  (OS, version, Wayland/X11)
Client:         Windows 11 x64
Check:          K2
What I did:     typed ´ then a on the Fedora keyboard, in Notepad
What I expected: á
What happened:  ´a
Log:            (Log page → Copy, from both computers)
```

The Log page contains IP addresses and computer names. Remove them before
posting the report anywhere public.
