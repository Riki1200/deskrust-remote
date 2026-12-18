//! The X11 server screen on a real X server. Runs only with
//! `DESKFLOW_TEST_X11_DISPLAY` set (and `DISPLAY` equal to it); never on
//! the desktop in use, since it grabs input.
#![cfg(all(unix, not(target_os = "macos"), feature = "x11"))]

use deskrust_platform::x11::X11Screen;
use deskrust_platform::{ServerScreen, ServerScreenEvent};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{self, ConnectionExt as _};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;

fn events(rx: &mut UnboundedReceiver<ServerScreenEvent>, wait: Duration) -> Vec<ServerScreenEvent> {
    let end = Instant::now() + wait;
    let mut out = Vec::new();
    while Instant::now() < end {
        while let Ok(e) = rx.try_recv() {
            out.push(e);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    out
}

#[test]
fn capture_on_a_real_server() {
    let Ok(display) = std::env::var("DESKFLOW_TEST_X11_DISPLAY") else {
        eprintln!("DESKFLOW_TEST_X11_DISPLAY not set: skipped");
        return;
    };
    // The "user": another X client typing and moving through XTEST.
    let (user, screen_no) = RustConnection::connect(Some(&display)).unwrap();
    let root = user.setup().roots[screen_no].root;
    let fake = |kind: u8, detail: u8, x: i16, y: i16| {
        let r = if kind == xproto::MOTION_NOTIFY_EVENT && detail == 0 {
            root
        } else {
            x11rb::NONE
        };
        user.xtest_fake_input(kind, detail, 0, r, x, y, 0).unwrap();
        user.flush().unwrap();
    };
    let mapping = user
        .get_keyboard_mapping(
            user.setup().min_keycode,
            user.setup().max_keycode - user.setup().min_keycode + 1,
        )
        .unwrap()
        .reply()
        .unwrap();
    let per = usize::from(mapping.keysyms_per_keycode);
    let code_of = |sym: u32| {
        let i = mapping
            .keysyms
            .chunks(per)
            .position(|s| s[0] == sym)
            .unwrap();
        u8::try_from(i).unwrap() + user.setup().min_keycode
    };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut screen = X11Screen::open_server(tx).unwrap();
    let shape = ServerScreen::shape(&screen);
    events(&mut rx, Duration::from_millis(200));

    // On the server's own screen: absolute positions, up to the edge.
    fake(xproto::MOTION_NOTIFY_EVENT, 0, 300, 200);
    std::thread::sleep(Duration::from_millis(100));
    fake(
        xproto::MOTION_NOTIFY_EVENT,
        0,
        i16::try_from(shape.width - 1).unwrap(),
        200,
    );
    let got = events(&mut rx, Duration::from_millis(300));
    assert!(
        got.contains(&ServerScreenEvent::MotionPrimary { x: 300, y: 200 }),
        "{got:?}"
    );
    assert!(
        got.contains(&ServerScreenEvent::MotionPrimary {
            x: shape.width - 1,
            y: 200
        }),
        "{got:?}"
    );

    // Away: grabbed, relative motion, keys, buttons, wheel.
    assert!(screen.leave());
    events(&mut rx, Duration::from_millis(200));
    fake(xproto::MOTION_NOTIFY_EVENT, 1, 10, -4);
    fake(xproto::MOTION_NOTIFY_EVENT, 1, 5, 0);
    let a = code_of(0x61);
    let shift = code_of(0xffe1);
    fake(xproto::KEY_PRESS_EVENT, a, 0, 0);
    fake(xproto::KEY_RELEASE_EVENT, a, 0, 0);
    fake(xproto::KEY_PRESS_EVENT, shift, 0, 0);
    fake(xproto::KEY_PRESS_EVENT, a, 0, 0);
    fake(xproto::KEY_RELEASE_EVENT, a, 0, 0);
    fake(xproto::KEY_RELEASE_EVENT, shift, 0, 0);
    fake(xproto::BUTTON_PRESS_EVENT, 1, 0, 0);
    fake(xproto::BUTTON_RELEASE_EVENT, 1, 0, 0);
    fake(xproto::BUTTON_PRESS_EVENT, 4, 0, 0);
    fake(xproto::BUTTON_RELEASE_EVENT, 4, 0, 0);
    let got = events(&mut rx, Duration::from_millis(400));
    let moves: Vec<_> = got
        .iter()
        .filter_map(|e| match e {
            ServerScreenEvent::MotionSecondary { dx, dy } => Some((*dx, *dy)),
            _ => None,
        })
        .collect();
    assert_eq!(moves, [(10, -4), (5, 0)], "{got:?}");
    let keys: Vec<_> = got
        .iter()
        .filter_map(|e| match e {
            ServerScreenEvent::KeyDown {
                key, mask, button, ..
            } => Some(("down", *key, *mask, *button)),
            ServerScreenEvent::KeyUp { key, mask, button } => Some(("up", *key, *mask, *button)),
            _ => None,
        })
        .collect();
    let (b_a, b_shift) = (u16::from(a), u16::from(shift));
    use deskrust_protocol::keys::{KEY_SHIFT_L, MOD_SHIFT};
    assert_eq!(
        keys,
        [
            ("down", u32::from('a'), 0, b_a),
            ("up", u32::from('a'), 0, b_a),
            ("down", KEY_SHIFT_L, 0, b_shift),
            ("down", u32::from('A'), MOD_SHIFT, b_a),
            ("up", u32::from('A'), MOD_SHIFT, b_a),
            ("up", KEY_SHIFT_L, MOD_SHIFT, b_shift),
        ]
    );
    assert!(got.contains(&ServerScreenEvent::ButtonDown(1)));
    assert!(got.contains(&ServerScreenEvent::ButtonUp(1)));
    assert!(got.contains(&ServerScreenEvent::Wheel {
        x_delta: 0,
        y_delta: 120
    }));
    // While captured, nothing is reported as on-screen motion.
    assert!(
        !got.iter()
            .any(|e| matches!(e, ServerScreenEvent::MotionPrimary { .. }))
    );

    // Back: released, and the pointer is where the server says.
    screen.enter(100, 120);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(ServerScreen::cursor_pos(&screen), (100, 120));
    fake(xproto::MOTION_NOTIFY_EVENT, 0, 150, 160);
    let got = events(&mut rx, Duration::from_millis(300));
    assert!(
        got.contains(&ServerScreenEvent::MotionPrimary { x: 150, y: 160 }),
        "{got:?}"
    );
    // Another app can grab again: ours is gone.
    let grab = user
        .grab_pointer(
            false,
            root,
            xproto::EventMask::BUTTON_PRESS,
            xproto::GrabMode::ASYNC,
            xproto::GrabMode::ASYNC,
            x11rb::NONE,
            x11rb::NONE,
            x11rb::CURRENT_TIME,
        )
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(grab.status, xproto::GrabStatus::SUCCESS);
    user.ungrab_pointer(x11rb::CURRENT_TIME).unwrap();
    user.flush().unwrap();
}
