//! The libei backend against a fake compositor (reis' EIS side) on a
//! socket pair: device setup, keymap, and what gets injected.
#![cfg(all(unix, not(target_os = "macos"), feature = "wayland"))]

use deskflow_platform::ei::EiScreen;
use deskflow_platform::{ClientScreen, Rect};
use reis::calloop::{EisRequestSource, EisRequestSourceEvent};
use reis::eis;
use reis::enumflags2::BitFlags;
use reis::request::{DeviceCapability, EisRequest};
use std::io::Write as _;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A US keymap as text from the system XKB data, or `None` if not installed.
fn compile_us_keymap() -> Option<String> {
    std::path::Path::new("/usr/share/X11/xkb/symbols/us")
        .exists()
        .then(|| deskflow_platform::xkb::compile_layout_text("us"))
}

#[derive(Debug, Clone, PartialEq)]
enum Got {
    Abs(f32, f32),
    Rel(f32, f32),
    Button(u32, bool),
    Key(u32, bool),
    Scroll(i32, i32),
}

fn fake_compositor(
    sock: UnixStream,
    keymap: String,
    log: Arc<Mutex<Vec<Got>>>,
    stop: Arc<AtomicBool>,
) {
    let mut event_loop = calloop::EventLoop::<()>::try_new().unwrap();
    let ctx = eis::Context::new(sock).unwrap();
    let mut seats = Vec::new();
    let mut devices = Vec::new();
    let keymap_file = {
        let path = std::env::temp_dir().join(format!("deskflow-ei-keymap-{}", std::process::id()));
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(keymap.as_bytes()).unwrap();
        drop(f);
        let f = std::fs::File::open(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        f
    };
    let keymap_len = u32::try_from(keymap.len()).unwrap();
    event_loop
        .handle()
        .insert_source(EisRequestSource::new(ctx, 1), move |event, conn, ()| {
            let event = match event {
                Ok(e) => e,
                Err(_) => return Ok(calloop::PostAction::Remove),
            };
            match event {
                EisRequestSourceEvent::Connected => {
                    seats.push(conn.add_seat(
                        Some("seat0"),
                        DeviceCapability::Pointer
                            | DeviceCapability::PointerAbsolute
                            | DeviceCapability::Keyboard
                            | DeviceCapability::Scroll
                            | DeviceCapability::Button,
                    ));
                }
                EisRequestSourceEvent::Request(EisRequest::Bind(bind)) => {
                    if devices.is_empty() {
                        let kb = bind.seat.add_device(
                            Some("keyboard"),
                            eis::device::DeviceType::Virtual,
                            BitFlags::from(DeviceCapability::Keyboard),
                            |d| {
                                d.interface::<eis::Keyboard>().unwrap().keymap(
                                    eis::keyboard::KeymapType::Xkb,
                                    keymap_len,
                                    keymap_file.as_fd(),
                                );
                            },
                        );
                        kb.resumed();
                        let abs = bind.seat.add_device(
                            Some("pointer"),
                            eis::device::DeviceType::Virtual,
                            DeviceCapability::PointerAbsolute
                                | DeviceCapability::Pointer
                                | DeviceCapability::Button
                                | DeviceCapability::Scroll,
                            |d| d.device().region(0, 0, 1920, 1080, 1.0),
                        );
                        abs.resumed();
                        devices.push(kb);
                        devices.push(abs);
                    }
                }
                EisRequestSourceEvent::Request(req) => {
                    let got = match req {
                        EisRequest::PointerMotionAbsolute(m) => {
                            Some(Got::Abs(m.dx_absolute, m.dy_absolute))
                        }
                        EisRequest::PointerMotion(m) => Some(Got::Rel(m.dx, m.dy)),
                        EisRequest::Button(b) => Some(Got::Button(
                            b.button,
                            b.state == eis::button::ButtonState::Press,
                        )),
                        EisRequest::KeyboardKey(k) => {
                            Some(Got::Key(k.key, k.state == eis::keyboard::KeyState::Press))
                        }
                        EisRequest::ScrollDiscrete(s) => {
                            Some(Got::Scroll(s.discrete_dx, s.discrete_dy))
                        }
                        _ => None,
                    };
                    if let Some(g) = got {
                        log.lock().unwrap().push(g);
                    }
                }
            }
            let _ = conn.flush();
            Ok(calloop::PostAction::Continue)
        })
        .unwrap();
    while !stop.load(Ordering::Relaxed) {
        event_loop
            .dispatch(Duration::from_millis(20), &mut ())
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn injects_through_libei() {
    let Some(keymap) = compile_us_keymap() else {
        return;
    };
    let (client_sock, server_sock) = UnixStream::pair().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let server = {
        let (log, stop) = (Arc::clone(&log), Arc::clone(&stop));
        std::thread::spawn(move || fake_compositor(server_sock, keymap, log, stop))
    };

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut screen = EiScreen::from_socket(client_sock, tx).await.unwrap();
    assert!(
        screen.wait_ready(Duration::from_secs(5)).await,
        "devices never became ready"
    );
    assert_eq!(
        screen.shape(),
        Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080
        }
    );

    screen.mouse_move(100, 200); // before enter: remembered only
    screen.enter(0);
    screen.mouse_move(300, 400);
    screen.mouse_relative_move(5, -5);
    screen.mouse_down(1);
    screen.mouse_up(1);
    screen.mouse_wheel(0, 120);
    screen.key_down(u32::from('A'), 0x0001, 38, "");
    screen.key_up(u32::from('A'), 0x0001, 38);
    screen.key_down(u32::from('@'), 0x0001, 11, "");
    screen.leave(); // releases the held '2' key
    tokio::time::sleep(Duration::from_millis(300)).await;

    stop.store(true, Ordering::Relaxed);
    drop(screen);
    server.join().unwrap();

    let got = log.lock().unwrap().clone();
    let expected = vec![
        Got::Abs(100.0, 200.0), // enter warps to the remembered position
        Got::Abs(300.0, 400.0),
        Got::Rel(5.0, -5.0),
        Got::Button(0x110, true),
        Got::Button(0x110, false),
        Got::Scroll(0, -120), // libei's direction is the opposite
        // 'A': Shift (42) around A (30)
        Got::Key(42, true),
        Got::Key(30, true),
        Got::Key(42, false),
        Got::Key(30, false),
        // '@': Shift around 2 (3), then the release on leave
        Got::Key(42, true),
        Got::Key(3, true),
        Got::Key(42, false),
        Got::Key(3, false),
    ];
    assert_eq!(got, expected);
}
