//! Play a user on a throwaway X display: push the pointer through the right
//! edge, move, type "hi", click, and come back through the left edge.
fn main() {
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        use std::time::Duration;
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::{self, ConnectionExt as _};
        use x11rb::protocol::xtest::ConnectionExt as _;
        let (c, n) = x11rb::rust_connection::RustConnection::connect(None).expect("display");
        let root = c.setup().roots[n].root;
        let width = c.setup().roots[n].width_in_pixels;
        let step = |kind: u8, detail: u8, x: i16, y: i16| {
            let r = if kind == xproto::MOTION_NOTIFY_EVENT && detail == 0 {
                root
            } else {
                x11rb::NONE
            };
            c.xtest_fake_input(kind, detail, 0, r, x, y, 0).unwrap();
            c.flush().unwrap();
            std::thread::sleep(Duration::from_millis(60));
        };
        let m = c
            .get_keyboard_mapping(
                c.setup().min_keycode,
                c.setup().max_keycode - c.setup().min_keycode + 1,
            )
            .unwrap()
            .reply()
            .unwrap();
        let per = usize::from(m.keysyms_per_keycode);
        let code = |sym: u32| {
            u8::try_from(m.keysyms.chunks(per).position(|s| s[0] == sym).unwrap()).unwrap()
                + c.setup().min_keycode
        };
        step(xproto::MOTION_NOTIFY_EVENT, 0, 600, 300);
        step(
            xproto::MOTION_NOTIFY_EVENT,
            0,
            i16::try_from(width).unwrap() - 1,
            300,
        );
        std::thread::sleep(Duration::from_millis(300));
        step(xproto::MOTION_NOTIFY_EVENT, 1, 40, 10);
        for sym in [0x68, 0x69] {
            step(xproto::KEY_PRESS_EVENT, code(sym), 0, 0);
            step(xproto::KEY_RELEASE_EVENT, code(sym), 0, 0);
        }
        step(xproto::BUTTON_PRESS_EVENT, 1, 0, 0);
        step(xproto::BUTTON_RELEASE_EVENT, 1, 0, 0);
        step(xproto::MOTION_NOTIFY_EVENT, 1, -400, 0);
        std::thread::sleep(Duration::from_millis(300));
        let p = c.query_pointer(root).unwrap().reply().unwrap();
        println!("pointer back on the server at {},{}", p.root_x, p.root_y);
    }
}
