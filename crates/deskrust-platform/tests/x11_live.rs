//! Drives a real X server. Runs only with `DESKFLOW_TEST_X11_DISPLAY` set
//! (never on the desktop in use: it injects input):
//!
//! ```sh
//! dbus-run-session -- mutter --headless --virtual-monitor 1280x720 &
//! DESKFLOW_TEST_X11_DISPLAY=:1 cargo test -p deskrust-platform --test x11_live
//! ```
#![cfg(all(unix, not(target_os = "macos"), feature = "x11"))]

use deskrust_platform::x11::X11Screen;
use deskrust_platform::{ClientScreen, ScreenEvent};
use deskrust_protocol::clipboard::{ClipboardData, Format};
use std::time::{Duration, Instant};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, PropMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

fn display() -> Option<String> {
    std::env::var("DESKFLOW_TEST_X11_DISPLAY").ok()
}

/// Events seen by a window covering the screen.
fn collect(conn: &RustConnection, until: Duration) -> Vec<Event> {
    let mut out = Vec::new();
    let end = Instant::now() + until;
    while Instant::now() < end {
        conn.flush().unwrap();
        while let Some(e) = conn.poll_for_event().unwrap() {
            out.push(e);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    out
}

fn atom(conn: &RustConnection, name: &str) -> u32 {
    conn.intern_atom(false, name.as_bytes())
        .unwrap()
        .reply()
        .unwrap()
        .atom
}

#[test]
fn input_and_clipboard_on_a_real_server() {
    let Some(display) = display() else {
        eprintln!("DESKFLOW_TEST_X11_DISPLAY not set: skipped");
        return;
    };
    let (conn, screen_no) = RustConnection::connect(Some(&display)).unwrap();
    let screen = &conn.setup().roots[screen_no];
    let (root, w, h) = (screen.root, screen.width_in_pixels, screen.height_in_pixels);
    let win = conn.generate_id().unwrap();
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        w,
        h,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().override_redirect(1).event_mask(
            EventMask::KEY_PRESS
                | EventMask::KEY_RELEASE
                | EventMask::BUTTON_PRESS
                | EventMask::BUTTON_RELEASE
                | EventMask::POINTER_MOTION
                | EventMask::PROPERTY_CHANGE,
        ),
    )
    .unwrap();
    conn.map_window(win).unwrap();
    conn.flush().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    conn.set_input_focus(InputFocus::POINTER_ROOT, win, x11rb::CURRENT_TIME)
        .unwrap();
    conn.flush().unwrap();

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    // X11Screen::open reads DISPLAY.
    assert_eq!(
        std::env::var("DISPLAY").ok().as_deref(),
        Some(display.as_str()),
        "run with DISPLAY={display} as well"
    );
    let mut screen = X11Screen::open(tx).unwrap();
    assert_eq!(screen.shape().width, i32::from(w));
    collect(&conn, Duration::from_millis(200));

    // Pointer.
    screen.enter(0);
    screen.mouse_move(100, 200);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(screen.cursor_pos(), (100, 200));
    screen.mouse_relative_move(5, -10);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(screen.cursor_pos(), (105, 190));
    screen.mouse_down(1);
    screen.mouse_up(1);
    screen.mouse_wheel(0, 120);
    screen.mouse_wheel(0, 60); // half a notch: nothing yet
    screen.mouse_wheel(0, 60); // now one
    screen.mouse_wheel(-120, 0);
    let events = collect(&conn, Duration::from_millis(400));
    let buttons: Vec<(u8, bool)> = events
        .iter()
        .filter_map(|e| match e {
            Event::ButtonPress(b) => Some((b.detail, true)),
            Event::ButtonRelease(b) => Some((b.detail, false)),
            _ => None,
        })
        .collect();
    assert_eq!(
        buttons,
        [
            (1, true),
            (1, false),
            (4, true),
            (4, false),
            (4, true),
            (4, false),
            (7, true),
            (7, false)
        ]
    );

    // Keys: 'a', then 'A' (Shift added and lifted), keycodes from the map.
    let mapping = conn
        .get_keyboard_mapping(
            conn.setup().min_keycode,
            conn.setup().max_keycode - conn.setup().min_keycode + 1,
        )
        .unwrap()
        .reply()
        .unwrap();
    let per = usize::from(mapping.keysyms_per_keycode);
    let code_of = |sym: u32| {
        mapping
            .keysyms
            .chunks(per)
            .position(|s| s[0] == sym)
            .map(|i| u8::try_from(i).unwrap() + conn.setup().min_keycode)
            .unwrap()
    };
    let (a, shift) = (code_of(0x61), code_of(0xffe1));
    screen.key_down(u32::from('a'), 0, 38, "");
    screen.key_up(u32::from('a'), 0, 38);
    screen.key_down(u32::from('A'), 1, 38, "");
    screen.key_up(u32::from('A'), 1, 38);
    let events = collect(&conn, Duration::from_millis(400));
    let keys: Vec<(u8, bool)> = events
        .iter()
        .filter_map(|e| match e {
            Event::KeyPress(k) => Some((k.detail, true)),
            Event::KeyRelease(k) => Some((k.detail, false)),
            _ => None,
        })
        .collect();
    assert_eq!(
        keys,
        [
            (a, true),
            (a, false),
            (shift, true),
            (a, true),
            (shift, false),
            (a, false)
        ],
        "a={a} shift={shift}"
    );

    // Server clipboard -> local app.
    let clipboard = atom(&conn, "CLIPBOARD");
    let utf8 = atom(&conn, "UTF8_STRING");
    let prop = atom(&conn, "TEST_PASTE");
    screen.set_clipboard(0, &ClipboardData::text("hola desde deskrust ñ"));
    std::thread::sleep(Duration::from_millis(100));
    conn.convert_selection(win, clipboard, utf8, prop, x11rb::CURRENT_TIME)
        .unwrap();
    let pasted = collect(&conn, Duration::from_millis(400))
        .into_iter()
        .find_map(|e| match e {
            Event::SelectionNotify(n) if n.property == prop => Some(
                conn.get_property(true, win, prop, AtomEnum::ANY, 0, 1 << 20)
                    .unwrap()
                    .reply()
                    .unwrap()
                    .value,
            ),
            _ => None,
        })
        .expect("no SelectionNotify");
    assert_eq!(String::from_utf8(pasted).unwrap(), "hola desde deskrust ñ");

    // Local app copies -> the screen reads it and reports the grab.
    conn.set_selection_owner(win, clipboard, x11rb::CURRENT_TIME)
        .unwrap();
    conn.flush().unwrap();
    let end = Instant::now() + Duration::from_secs(3);
    let mut grabbed = false;
    while Instant::now() < end && !grabbed {
        for e in collect(&conn, Duration::from_millis(20)) {
            if let Event::SelectionRequest(r) = e {
                let html = atom(&conn, "text/html");
                let ok = if r.target == utf8 {
                    conn.change_property8(
                        PropMode::REPLACE,
                        r.requestor,
                        r.property,
                        utf8,
                        "copiado local".as_bytes(),
                    )
                    .unwrap();
                    true
                } else if r.target == html {
                    conn.change_property8(
                        PropMode::REPLACE,
                        r.requestor,
                        r.property,
                        html,
                        b"<b>copiado</b>",
                    )
                    .unwrap();
                    true
                } else {
                    false
                };
                let reply = x11rb::protocol::xproto::SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: r.time,
                    requestor: r.requestor,
                    selection: r.selection,
                    target: r.target,
                    property: if ok { r.property } else { x11rb::NONE },
                };
                conn.send_event(false, r.requestor, EventMask::NO_EVENT, reply)
                    .unwrap();
            }
        }
        while let Ok(e) = rx.try_recv() {
            if e == ScreenEvent::ClipboardGrabbed(0) {
                grabbed = true;
            }
        }
    }
    assert!(grabbed, "no ClipboardGrabbed");
    let local = screen.clipboard(0).unwrap();
    assert_eq!(
        local.formats.get(&Format::Text).unwrap(),
        "copiado local".as_bytes()
    );
    assert_eq!(local.formats.get(&Format::Html).unwrap(), b"<b>copiado</b>");
}
