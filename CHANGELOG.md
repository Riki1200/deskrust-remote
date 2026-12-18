# Changelog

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

### Not tested yet

- Linux Wayland (libei through the portals): tested against a fake
  compositor only.
- Windows (x64, ARM64) and macOS (Intel, Apple Silicon): they build and
  pass their unit tests, but have not been run on real machines.
- FreeBSD and the other BSDs: not built yet.

### Known gaps

- Images on the clipboard (text and HTML only).
- Keyboard layout sync, the screensaver, the Windows service.
- The macOS app is not signed or notarised: after downloading, run
  `xattr -dr com.apple.quarantine "DeskRust Remote.app"` or open it with
  right-click → Open.
