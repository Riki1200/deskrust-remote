//! Inject a few events with the X11 screen and print what the X server
//! reports. For a throwaway display only: it moves the pointer.
fn main() {
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    {
        use deskrust_platform::ClientScreen as _;
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut s = deskrust_platform::x11::X11Screen::open(tx).expect("open");
        println!("shape {:?} cursor {:?}", s.shape(), s.cursor_pos());
        for (x, y) in [(100, 200), (300, 300)] {
            s.mouse_move(x, y);
            for ms in [10, 100, 500, 1000] {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                println!("after move to {x},{y} +{ms}ms: {:?}", s.cursor_pos());
            }
        }
        s.mouse_relative_move(10, 10);
        std::thread::sleep(std::time::Duration::from_millis(500));
        println!("after relative: {:?}", s.cursor_pos());
    }
}
