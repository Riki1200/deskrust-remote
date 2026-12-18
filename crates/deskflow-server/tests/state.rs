//! Screen switching and clipboard logic, without a network.

use deskflow_config::{ServerConfig, Settings};
use deskflow_ipc::{ConnectionState, CoreEvent};
use deskflow_platform::{Rect, ScreenEvent, ServerScreen, ServerScreenEvent, sides};
use deskflow_protocol::clipboard::{ClipboardData, Format};
use deskflow_protocol::message::{Message, ScreenInfo};
use deskflow_server::{ClientHandle, Notifier, Refusal, Server};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

#[derive(Debug, Clone, PartialEq, Eq)]
enum P {
    Enter(i32, i32),
    Leave,
    Warp(i32, i32),
    Sides(u32),
    SetClipboard(u8, String),
}

#[derive(Default)]
struct Shared {
    log: Vec<P>,
    clipboard: Option<ClipboardData>,
    locked: bool,
}

struct Primary(Arc<Mutex<Shared>>);

impl ServerScreen for Primary {
    fn shape(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }
    fn cursor_pos(&self) -> (i32, i32) {
        (960, 540)
    }
    fn enter(&mut self, x: i32, y: i32) {
        self.0.lock().unwrap().log.push(P::Enter(x, y));
    }
    fn leave(&mut self) -> bool {
        self.0.lock().unwrap().log.push(P::Leave);
        true
    }
    fn warp(&mut self, x: i32, y: i32) {
        self.0.lock().unwrap().log.push(P::Warp(x, y));
    }
    fn reconfigure(&mut self, sides: u32) {
        self.0.lock().unwrap().log.push(P::Sides(sides));
    }
    fn is_locked(&self) -> bool {
        self.0.lock().unwrap().locked
    }
    fn set_clipboard(&mut self, id: u8, data: &ClipboardData) {
        let text = String::from_utf8_lossy(&data.formats[&Format::Text]).into_owned();
        self.0.lock().unwrap().log.push(P::SetClipboard(id, text));
    }
    fn clipboard(&mut self, _id: u8) -> Option<ClipboardData> {
        self.0.lock().unwrap().clipboard.clone()
    }
}

struct Rig {
    server: Server<Primary>,
    primary: Arc<Mutex<Shared>>,
    events: Arc<Mutex<Vec<CoreEvent>>>,
    t: Instant,
}

const LAYOUT: &str = "\
section: links
    srv:
        right = laptop
    laptop:
        left = srv
end
";

fn settings(extra: &str) -> Settings {
    Settings::parse(&format!(
        "[computer_srv]\nname=srv\n[computer_laptop]\nname=laptop\n[computer_spare]\nname=spare\n{extra}"
    ))
}

fn rig_with(layout: &str, extra: &str) -> Rig {
    let config = ServerConfig::parse(layout, &settings(extra)).unwrap();
    let primary = Arc::new(Mutex::new(Shared::default()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let e = Arc::clone(&events);
    let notify: Notifier = Arc::new(move |ev| e.lock().unwrap().push(ev));
    let server = Server::new(config, "SRV", Primary(Arc::clone(&primary)), notify);
    Rig {
        server,
        primary,
        events,
        t: Instant::now(),
    }
}

fn rig() -> Rig {
    rig_with(LAYOUT, "")
}

impl Rig {
    fn connect(&mut self, name: &str) -> UnboundedReceiver<Message> {
        let (tx, rx) = unbounded_channel();
        let info = ScreenInfo {
            x: 0,
            y: 0,
            width: 1280,
            height: 720,
            mouse_x: 640,
            mouse_y: 360,
        };
        self.server
            .add_client(name, ClientHandle { tx, info })
            .unwrap();
        rx
    }
    fn ev(&mut self, e: ServerScreenEvent) {
        self.server.on_event(e, self.t);
    }
    fn primary_log(&self) -> Vec<P> {
        std::mem::take(&mut self.primary.lock().unwrap().log)
    }
}

fn drain(rx: &mut UnboundedReceiver<Message>) -> Vec<Message> {
    let mut out = Vec::new();
    while let Ok(m) = rx.try_recv() {
        out.push(m);
    }
    out
}

#[test]
fn edge_switches_to_the_client_and_back() {
    let mut r = rig();
    assert_eq!(r.server.primary_name(), "srv");
    let mut laptop = r.connect("Laptop");
    assert_eq!(drain(&mut laptop)[0], Message::ResetOptions);
    assert!(r.primary_log().contains(&P::Sides(sides::RIGHT)));
    assert!(
        r.events
            .lock()
            .unwrap()
            .contains(&CoreEvent::ConnectionState(ConnectionState::Connected))
    );

    r.ev(ServerScreenEvent::MotionPrimary { x: 1000, y: 540 });
    assert_eq!(r.server.active(), "srv");
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 540 });
    assert_eq!(r.server.active(), "laptop");
    assert_eq!(r.primary_log(), [P::Leave]);
    assert_eq!(
        drain(&mut laptop),
        [Message::Enter {
            x: 0,
            y: 360,
            seq: 1,
            mask: 0
        }]
    );

    // Moves are relative while away; the edge is clamped.
    r.ev(ServerScreenEvent::MotionSecondary { dx: 10, dy: -5 });
    r.ev(ServerScreenEvent::MotionSecondary { dx: 0, dy: -1000 });
    assert_eq!(
        drain(&mut laptop),
        [
            Message::MouseMove { x: 10, y: 355 },
            Message::MouseMove { x: 10, y: 0 }
        ]
    );

    // Keys and buttons go to the client.
    r.ev(ServerScreenEvent::KeyDown {
        key: 'a' as u32,
        mask: 0,
        button: 38,
        language: String::new(),
    });
    r.ev(ServerScreenEvent::KeyUp {
        key: 'a' as u32,
        mask: 0,
        button: 38,
    });
    r.ev(ServerScreenEvent::ButtonDown(1));
    r.ev(ServerScreenEvent::Wheel {
        x_delta: 0,
        y_delta: 120,
    });
    let got = drain(&mut laptop);
    assert!(matches!(
        got[0],
        Message::KeyDown {
            key: 0x61,
            button: 38,
            ..
        }
    ));
    assert!(matches!(got[1], Message::KeyUp { key: 0x61, .. }));
    assert_eq!(got[2], Message::MouseDown { button: 1 });
    assert_eq!(
        got[3],
        Message::MouseWheel {
            x_delta: 0,
            y_delta: 120
        }
    );

    // Back through the left edge.
    r.ev(ServerScreenEvent::MotionSecondary { dx: -20, dy: 0 });
    assert_eq!(r.server.active(), "srv");
    assert_eq!(drain(&mut laptop), [Message::Leave]);
    let log = r.primary_log();
    assert!(matches!(log[..], [P::Enter(1910, 0)]), "{log:?}");
}

#[test]
fn unknown_and_duplicate_clients_are_refused() {
    let mut r = rig();
    let _laptop = r.connect("laptop");
    let (tx, _rx) = unbounded_channel();
    let info = ScreenInfo::default();
    assert_eq!(
        r.server.add_client(
            "intruder",
            ClientHandle {
                tx: tx.clone(),
                info
            }
        ),
        Err(Refusal::UnknownClient)
    );
    assert!(
        r.events
            .lock()
            .unwrap()
            .contains(&CoreEvent::UnrecognisedClient("intruder".into()))
    );
    assert_eq!(
        r.server.add_client(
            "LAPTOP",
            ClientHandle {
                tx: tx.clone(),
                info
            }
        ),
        Err(Refusal::AlreadyConnected)
    );
    assert_eq!(
        r.server.add_client("srv", ClientHandle { tx, info }),
        Err(Refusal::AlreadyConnected)
    );
}

#[test]
fn unconnected_neighbor_is_skipped_and_ring_does_not_hang() {
    // srv → spare → laptop, spare not connected; spare ↔ ghost ring.
    let layout = "\
section: links
    srv:
        right = spare
        left = spare
    spare:
        right = laptop
        left = spare
    laptop:
        left = srv
end
";
    let mut r = rig_with(layout, "");
    let mut laptop = r.connect("laptop");
    drain(&mut laptop);
    r.ev(ServerScreenEvent::MotionPrimary { x: 0, y: 540 });
    assert_eq!(
        r.server.active(),
        "srv",
        "left leads only around an unconnected ring"
    );
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 540 });
    assert_eq!(r.server.active(), "laptop");
}

#[test]
fn switch_delay_waits_then_switches() {
    let mut r = rig_with(
        LAYOUT,
        "[server]\nenableSwitchDelay=true\nswitchDelay=250\n",
    );
    let mut laptop = r.connect("laptop");
    drain(&mut laptop);
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 100 });
    assert_eq!(r.server.active(), "srv");
    let due = r.server.deadline().expect("a pending switch");
    assert!(due >= r.t + Duration::from_millis(250));
    r.server.on_timer(r.t + Duration::from_millis(100));
    assert_eq!(r.server.active(), "srv");
    r.server.on_timer(due);
    assert_eq!(r.server.active(), "laptop");
    assert!(matches!(drain(&mut laptop)[0], Message::Enter { x: 0, .. }));

    // Leaving the edge before the delay cancels it.
    let mut r = rig_with(
        LAYOUT,
        "[server]\nenableSwitchDelay=true\nswitchDelay=250\n",
    );
    let _laptop = r.connect("laptop");
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 100 });
    r.ev(ServerScreenEvent::MotionPrimary { x: 1500, y: 100 });
    assert_eq!(r.server.deadline(), None);
}

#[test]
fn locks_keep_the_cursor_home() {
    let layout = format!(
        "{LAYOUT}section: options\n    keystroke(ScrollLock) = lockCursorToScreen(toggle)\nend\n"
    );
    let mut r = rig_with(&layout, "");
    let mut laptop = r.connect("laptop");
    drain(&mut laptop);

    // A local lock (a drag in progress).
    r.primary.lock().unwrap().locked = true;
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 100 });
    assert_eq!(r.server.active(), "srv");
    r.primary.lock().unwrap().locked = false;

    // The hotkey: never forwarded, toggles the lock.
    let scroll_lock = deskflow_protocol::keys::KEY_SCROLL_LOCK;
    r.ev(ServerScreenEvent::MotionPrimary { x: 1000, y: 100 });
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 100 });
    assert_eq!(r.server.active(), "laptop");
    drain(&mut laptop);
    r.ev(ServerScreenEvent::KeyDown {
        key: scroll_lock,
        mask: 0,
        button: 78,
        language: String::new(),
    });
    r.ev(ServerScreenEvent::KeyUp {
        key: scroll_lock,
        mask: 0,
        button: 78,
    });
    assert_eq!(drain(&mut laptop), []);
    r.ev(ServerScreenEvent::MotionSecondary { dx: -2000, dy: 0 });
    assert_eq!(r.server.active(), "laptop", "locked to the laptop");
}

#[test]
fn clipboard_follows_the_cursor() {
    let mut r = rig();
    let mut laptop = r.connect("laptop");
    drain(&mut laptop);

    // A local copy on the server reaches the laptop when the cursor goes there.
    r.primary.lock().unwrap().clipboard = Some(ClipboardData::text("from server"));
    r.ev(ServerScreenEvent::Screen(ScreenEvent::ClipboardGrabbed(0)));
    assert_eq!(
        drain(&mut laptop),
        [Message::GrabClipboard { id: 0, seq: 0 }]
    );
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 540 });
    let got = drain(&mut laptop);
    assert!(matches!(got[0], Message::Enter { .. }));
    let payload: Vec<u8> = got[1..]
        .iter()
        .filter_map(|m| match m {
            Message::Clipboard { mark: 2, data, .. } => Some(data.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(payload, ClipboardData::text("from server").marshal());

    // The laptop copies, then sends the data when the cursor leaves.
    r.server.client_grab_clipboard("laptop", 0, 1);
    r.ev(ServerScreenEvent::MotionSecondary { dx: -2000, dy: 0 });
    assert_eq!(r.server.active(), "srv");
    r.primary_log();
    r.server
        .client_clipboard("laptop", 0, 1, ClipboardData::text("from laptop"));
    assert_eq!(r.primary_log(), [P::SetClipboard(0, "from laptop".into())]);

    // An old sequence number is ignored.
    r.server
        .client_clipboard("laptop", 0, 0, ClipboardData::text("stale"));
    assert_eq!(r.primary_log(), []);
}

#[test]
fn client_dropping_while_active_returns_the_cursor() {
    let mut r = rig();
    let laptop = r.connect("laptop");
    r.ev(ServerScreenEvent::MotionPrimary { x: 1919, y: 540 });
    assert_eq!(r.server.active(), "laptop");
    r.primary_log();
    drop(laptop);
    r.server.remove_client("laptop");
    assert_eq!(r.server.active(), "srv");
    let log = r.primary_log();
    assert_eq!(log[0], P::Enter(960, 540));
    assert!(log.contains(&P::Sides(sides::RIGHT)));
    assert!(
        r.events
            .lock()
            .unwrap()
            .contains(&CoreEvent::ConnectionState(ConnectionState::Listening))
    );
}
