# The DeskRust Remote interface

This document describes the window (`deskrust-remote`, crate
[`deskrust-gui`](../crates/deskrust-gui)): what each page is for, how the
layout adapts to the window, the design tokens and components, and how to
work on it (translations, screenshots).

The window is built with [egui](https://github.com/emilk/egui) 0.32 through
`eframe`. It draws everything itself, so it looks the same on Linux,
Windows and macOS.

## Pages

Navigation has six entries. **Screens** only appears in server mode.

### Home

![Home page in server mode](screenshots/home-server.png)

From top to bottom:

1. **Status card.** A coloured dot and the state (Ready to start, Connecting…,
   Waiting for clients, Connected), a detail line (computers connected,
   port, TLS version, server address, retry countdown) and the main action:
   **Start**, or **Stop** and **Restart** while the core runs.
2. **Mode.** Two cards: **Server** (share this keyboard and mouse) and
   **Client** (use another computer's). They are locked while the core runs.
3. **Mode card.**
   - Server: a row per connected computer (a small drawing of it, its
     name, system and resolution, how it is connected, latency and
     battery; clicking the row opens Activity), and **Configure
     screens…**. A client shows the same row for its server.
   - Client: the server address.
4. **This computer.** The computer name, the IP address other computers use
   to reach it, and its **signature**: the SHA-256 fingerprint of its TLS
   certificate as a QR code (`deskrust-remote:sha256:<hex>`), a short code
   (first and last groups) and a button that copies the full signature.

Errors and notices (core stopped, server refused this computer, missing
keyboard layouts) appear as dismissible banners above the cards.

### Screens

![Screen layout editor](screenshots/screens.png)

The server's layout, drawn as a desk seen from above:

- Each computer is a **monitor**: the lit display shows its initial, the
  colour tells its state (blue: this computer, green: connected, grey: not
  connected), and the name and state are written under the stand.
- **Lines between neighbours** show where the cursor crosses from one
  computer to the other. They are bright when both ends are online.
- **Empty places** have a dashed outline; hovering shows `+`. Click one,
  type a name in **New computer** and press **Add** to put a computer there.
- **Drag** a monitor to move it. A label follows the pointer and the place
  under it lights up; dropping swaps the two places.
- **Columns** and **Rows** resize the grid; computers that no longer fit move
  to free places.

Under the desk, the selected computer's card: name, aliases, modifier-key
remapping (a Mac with DeskRust Remote ignores it and decides Ctrl and
Command itself, see Settings), switch-from-corners and the half-duplex and X11 fixes. **Remove**
takes it out of the layout. **Hotkeys and options** holds the lines of the
server's `options` section, checked with the core's own parser before
saving; an external layout file can be used instead of the grid.

### Activity

![Activity page](screenshots/activity.png)

What is happening right now, from the statistics the core sends every half
second (and at least every two seconds while nothing changes):

- **Tiles**: computers connected, the screen the cursor is on, its
  position and, on a computer with several monitors, which one, the
  latency (round trip of the keep-alive, measured on the
  server), and data sent and received with the current rate and a
  sparkline. Five in a row when wide, three or two when narrow; a shorter
  last row fills the width.
- **A card per connected computer**, drawn:
  - **The two computers.** A laptop when the computer has a battery, a
    monitor otherwise; each screen has the shape of the real one and its
    system's colour and name. The computer the cursor is on glows and a
    pulsing dot shows where the cursor is. A computer with several
    monitors is one computer showing every monitor where it really sits,
    numbered, the main one with a menu bar and the one with the cursor
    outlined; it is drawn wider so the monitors are not tiny.
  - **The link** between them, with an icon for how they are connected:
    Wi-Fi, cable, Bluetooth (dotted), USB, VPN or the same computer. Dots
    move along it each way while there is traffic. The latency is above
    it, the lock and TLS version below.
  - **Facts** under each computer: system and version, desktop, screen
    size and monitors (one line per monitor with its size, the main one
    and the one with the cursor), battery (and whether it is charging),
    the network interface, the keyboard layout (and on a client how it
    types the server's keys) and the app version. Two columns when wide,
    stacked when narrow.
  - **Layouts differ**: when the client types with its own layout and the
    two layouts are not the same, an amber note names both and explains
    that each key types what the layout of the computer with the cursor
    says.
  - **Traffic**: two rings (sent and received) split into mouse, keys,
    clipboard and other; hovering shows the numbers. A graph with the last
    minute below them.
- **Map of the screens**: every screen of the layout drawn as a computer at
  its place in the grid, the cursor on the one it is in. Screens that are
  not connected get a dashed outline.

The system, desktop, battery, monitors and link of the **other** computer
come from DeskRust Remote on that computer (0.1.11 or later), which sends
them when the connection starts and every minute. With Deskflow or an
older version on the other side, the card says it does not say more about
itself and shows what the connection alone tells.

If no statistics arrive for six seconds, the page says the numbers are old.
Everything is cleared when the core stops.

### Settings

![Settings page](screenshots/settings.png)

Cards for **General** (language, start the core with the app, close to the
tray, log level and file), **Network and security** (port, interface,
protocol, TLS, ask before trusting, new certificate), **Server** and
**Client** options (side by side when there is room), and **Trusted
computers**, where each signature is shown by its short code and can be
forgotten. Saving restarts the core if it is running.

The **Client** card ends with **Keyboard of this computer**, settings that
belong to each computer and not to the server:

- **Type with this computer's keyboard layout** (on by default): each key
  of the server's keyboard types what the same key types here, with this
  computer's layout, dead keys and AltGr/Option characters (macOS,
  Windows, X11 and Wayland). It needs DeskRust Remote on the server, which
  says which system it runs; with Deskflow the server's characters are
  typed as before.
- **Use the server's keyboard layout**: Deskflow's layout switching, only
  available while the option above is off.

On a Mac it also has:

- **The server's Ctrl, Windows and Alt keys on this Mac**, one of:
  - **As this Mac's settings say** (the default): as in System Settings →
    Keyboard → Keyboard Shortcuts → Modifier Keys, read when the core
    starts. Unchanged there, it is how macOS takes any PC keyboard: Ctrl
    is Control, Windows is ⌘ Command, Alt is ⌥ Option, so Control+arrows
    switch desktops as on the Mac.
  - **By position, like a Mac keyboard**: Alt, next to the space bar, is
    ⌘ Command; Windows is ⌥ Option; Ctrl is Control.
  - **Ctrl works as Command**: Ctrl+C, Ctrl+V work as ⌘C, ⌘V; Windows is
    Control.

  The server's own modifier remapping is not used on a Mac: the Mac
  decides. None of this applies when the server is a Mac.

### Remote control

![Remote control page](screenshots/remote-control.png)

A bar with the other computer's address (`host` or `host:port`, the last
one used is offered again), **Connect** or **Disconnect**, and what is
happening ("Connecting to…", "Viewing *name*", or why it ended). Below,
the other screen fills the rest of the page, fitted without stretching;
when it has several monitors, each is outlined. The session goes on while
other pages are shown.

- Moving the pointer over the picture moves the other cursor; buttons and
  the wheel go there too.
- A click gives the picture the keyboard (an accent outline): typed text
  is sent as text, shortcuts and keys that type nothing (arrows, F keys,
  Enter, Tab, Escape) as keys, and modifiers are held there as here.
  Leaving the picture lets go of every key.
- Without a session, a card explains what the other computer needs.

On the computer being seen, every page starts with a red notice, "*name*
is seeing and controlling this computer", with **Stop**:

![Notice on the computer being seen](screenshots/remote-notice.png)

**Settings** has a **Remote control** card: **Let trusted computers see
and control this one** (off by default, needs TLS) and the port. On a Mac,
the home page's permission card then also asks for **Screen Recording**.

### Log

![Log page](screenshots/log.png)

What the core prints, newest at the bottom, with warnings in amber and
errors in red. **Copy** and **Clear** are in the card header. Lines never
contain file paths, so the log can be pasted into a bug report.

The log also reads itself:

- **What the log says**: known problems found in the warnings and errors
  (no route to the server, connection refused, server not trusted, missing
  macOS permission, Bluetooth off, another copy already running, …), each
  with how many times it happened, when it last did, and what to do.
- **Filters**: *Everything*, *Normal* (hides debug lines), *Problems* and
  *Errors*, with counts, and a search box.
- **Fold repeats**: a line that repeats, or two lines that alternate (like
  *connecting…* / *failed to connect*), is shown once with `×n`.

### Dialogs

![First-connection dialog](screenshots/trust.png)

- **Trust this server? / Trust this client?** appears the first time a
  computer connects. It shows the other computer's signature as a QR code
  and short code, with the full text under **Full signature**. **Trust**
  stays disabled for 1.5 seconds after the dialog opens, so a click meant
  for something else cannot accept a computer.
- **Unknown computer** (server): a computer that is not in the layout tried
  to connect; **Add** places it next to the others.

## Adaptive layout

The window picks a navigation style from its width:

| Width | Navigation | Content |
|---|---|---|
| 1000 points and more | sidebar with logo, labels, status pill and version | cards up to 860 points wide |
| 680 to 1000 | icon rail (labels as tooltips) | same |
| under 680 | top bar (logo, name, status) and bottom tabs | 14-point margins |

Inside a page, anything under 560 points wide (`theme::NARROW`) stacks:

- field rows put the label above the field;
- the status card puts its buttons under the text;
- the mode cards, the Server and Client settings, and the computer
  settings columns go one under the other;
- the signature moves under the computer name (below 620 points, as it
  needs room for the QR code).

![The home page in a narrow window](screenshots/narrow.png)

## Design tokens

Defined in [`theme.rs`](../crates/deskrust-gui/src/theme.rs). The window
follows the system's light or dark preference.

| Token | Dark | Light | Used for |
|---|---|---|---|
| `bg` | `#0D1015` | `#F5F7FB` | page background |
| `sidebar` | `#11151C` | `#EDF1F7` | navigation |
| `card` | `#171C25` | `#FFFFFF` | cards, dialogs |
| `raised` | `#1F2531` | `#F1F4FA` | buttons, chips, unselected choices |
| `field` | `#0E1218` | `#F7F9FC` | text fields, log, the Screens desk |
| `border` | `#262D3B` | `#DFE5EF` | outlines |
| `text` / `dim` | `#E8ECF3` / `#8B95A7` | `#111827` / `#646E80` | text, secondary text |
| `accent` | `#5B8CFF` | `#3B6FF5` | primary actions, selection, this computer |
| `success` | `#34D399` | `#059669` | connected |
| `warning` | `#FBBF24` | `#CA7806` | connecting, notices |
| `danger` | `#F87171` | `#DC2626` | stop, remove, errors |

- **Type:** [Inter](https://rsms.me/inter/) Regular and SemiBold, embedded
  (SIL OFL 1.1). Page titles 24, card titles 16.5, body 15, small 12.5
  points. egui's own fonts stay behind Inter for symbols and emoji.
- **Shape:** cards 16-point radius with a soft shadow; buttons 12; fields
  and checkboxes 6; pills fully rounded.
- **Spacing:** 10 points between items, 20 inside cards, 28 around the page.

## Components

All in `theme.rs`, used by every page:

| Function | What it draws |
|---|---|
| `card`, `card_title`, `overline` | a card, its title and subtitle, a small upper-case label |
| `primary_button`, `secondary_button`, `danger_button`, `icon_button` | buttons by importance |
| `choice_card` | a big selectable card (the mode) |
| `pill`, `chip`, `dot` | status pill, name chip, coloured dot |
| `banner` | a dismissible error or notice |
| `nav_item`, `rail_item`, `tab_item` | the three navigation styles |
| `field_row` | label and field, stacked when narrow |
| `sides` | content on the left that wraps, controls on the right |

The QR code is drawn by [`qr.rs`](../crates/deskrust-gui/src/qr.rs) with
plain rectangles (no image), from the `qrcode` crate's module matrix. The
Screens desk, monitors and links are drawn in
[`layout_editor.rs`](../crates/deskrust-gui/src/layout_editor.rs).

## Languages

English is the default. Translations are text files in
[`crates/deskrust-gui/locales/`](../crates/deskrust-gui/locales), built into
the program:

```text
> Trust this server?
< ¿Confiar en este servidor?
```

Every string the interface shows goes through `tr("English text")`. The test
`every_language_translates_every_string` reads the sources, collects every
`tr("…")` and fails if a language lacks one, so a new text cannot ship
untranslated. To add a language, copy a file, translate the `<` lines and
add a line to `LANGUAGES` in
[`i18n.rs`](../crates/deskrust-gui/src/i18n.rs).

## Screenshots

The window can photograph itself, which is how the images in this folder
were made:

```sh
deskrust-remote --settings /tmp/demo/deskrust-remote.conf --dry-run \
    --show screens --window-size 1040x900 \
    --screenshot screens.png --screenshot-delay 6
```

- `--dry-run` starts the core without capturing or injecting input.
- `--show main|activity|screens|remote|settings|log` opens a page.
- `--view <address>` opens Remote control and connects. A dry-run core
  with remote control on shows a made-up screen (two monitors with
  `DESKRUST_DRY_RUN_MONITORS=1512x982,1920x1080`).
- `--screenshot` saves a PNG after the delay and quits. In this mode the IP
  address is not shown, so screenshots can be published.
- `--screenshot-scroll <px>` scrolls the page down that far first, to
  photograph the lower part of a page taller than the screen.
- Use a demo settings file (as above), not your own: the computer names and
  signatures in it appear in the picture.

On Wayland a window that is hidden behind others may not be redrawn, and
the screenshot then never comes; keep it in front.
