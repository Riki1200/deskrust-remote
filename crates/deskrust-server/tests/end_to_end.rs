//! The Rust server and the Rust client over 127.0.0.1, with mutual TLS.

use deskrust_client::{ClientOptions, ScrollSettings, SessionConfig, run_client};
use deskrust_config::{ServerConfig, Settings};
use deskrust_ipc::CoreEvent;
use deskrust_net::{BoxIo, DialFuture, Dialer, Peer};
use deskrust_net::{ClientSecurity, FingerprintDb, Identity, ServerSecurity};
use deskrust_platform::{
    Recorded, RecordingScreen, Rect, ScreenEvent, ServerScreen, ServerScreenEvent,
};
use deskrust_protocol::clipboard::{ClipboardData, Format};
use deskrust_protocol::hello::NetworkProtocol;
use deskrust_server::{Notifier, ServerOptions, run_server, run_server_with};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        Self::named("main")
    }
    fn named(tag: &str) -> Self {
        let p =
            std::env::temp_dir().join(format!("deskrust-server-e2e-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn trust(path: &Path, id: &Identity) {
    let mut db = FingerprintDb::load(path).unwrap();
    db.add(id.fingerprint());
    db.save(path).unwrap();
}

#[derive(Default)]
struct PrimaryState {
    clipboard: Option<ClipboardData>,
    received: Vec<ClipboardData>,
    left: bool,
}

struct Primary(Arc<Mutex<PrimaryState>>);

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
    fn enter(&mut self, _x: i32, _y: i32) {
        self.0.lock().unwrap().left = false;
    }
    fn leave(&mut self) -> bool {
        self.0.lock().unwrap().left = true;
        true
    }
    fn warp(&mut self, _x: i32, _y: i32) {}
    fn set_clipboard(&mut self, _id: u8, data: &ClipboardData) {
        self.0.lock().unwrap().received.push(data.clone());
    }
    fn clipboard(&mut self, _id: u8) -> Option<ClipboardData> {
        self.0.lock().unwrap().clipboard.clone()
    }
    fn languages(&self) -> Vec<String> {
        vec!["en".into(), "de".into()]
    }
}

async fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_and_client_share_input_and_clipboard() {
    let dir = TempDir::new();
    let server_id = Arc::new(Identity::generate().unwrap().0);
    let client_id = Arc::new(Identity::generate().unwrap().0);
    trust(&dir.path("trusted-servers"), &server_id);
    trust(&dir.path("trusted-clients"), &client_id);

    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let settings = Settings::parse("[computer_srv]\nname=srv\n[computer_laptop]\nname=laptop\n");
    let config = ServerConfig::parse(
        "section: links\n    srv:\n        right = laptop\n    laptop:\n        left = srv\nend\n",
        &settings,
    )
    .unwrap();

    let primary = Arc::new(Mutex::new(PrimaryState::default()));
    let server_events = Arc::new(Mutex::new(Vec::new()));
    let notify: Notifier = {
        let e = Arc::clone(&server_events);
        Arc::new(move |ev| e.lock().unwrap().push(ev))
    };
    let (input, input_rx) = tokio::sync::mpsc::unbounded_channel();
    let server = tokio::spawn(run_server(
        config,
        "srv",
        Primary(Arc::clone(&primary)),
        input_rx,
        ServerOptions {
            address: ([127, 0, 0, 1], port).into(),
            security: ServerSecurity::PeerAuth {
                identity: Arc::clone(&server_id),
                trusted_clients: dir.path("trusted-clients"),
            },
            protocol: NetworkProtocol::Barrier,
            handshake_timeout: Duration::from_secs(10),
        },
        notify,
    ));

    // The client lacks the server's German layout.
    let mut screen = RecordingScreen::new(1280, 720).with_languages(&["en"]);
    let log = screen.log();
    let options = ClientOptions {
        server: format!("127.0.0.1:{port}"),
        port,
        security: ClientSecurity::Tls {
            identity: client_id,
            trusted_servers: dir.path("trusted-servers"),
        },
        session: SessionConfig {
            name: "laptop".into(),
            scroll: ScrollSettings::default(),
            hello_timeout: Duration::from_secs(10),
            keyboard: deskrust_client::KeyboardSettings::default(),
        },
        dynamic_retry: false,
        connect_timeout: Duration::from_secs(5),
        fallback: None,
        network_probe: deskrust_client::NETWORK_PROBE_EVERY,
    };
    let (client_events, mut client_events_rx) = tokio::sync::mpsc::unbounded_channel();
    let client_notes: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
    let client_notify: Notifier = {
        let notes = Arc::clone(&client_notes);
        Arc::new(move |e| notes.lock().unwrap().push(e))
    };
    let client = tokio::spawn(async move {
        run_client(&options, &mut screen, &mut client_events_rx, &client_notify).await;
    });

    wait_for("the client to join", || {
        server_events
            .lock()
            .unwrap()
            .contains(&CoreEvent::ConnectedClients(vec!["laptop".into()]))
    })
    .await;
    // Two DeskRust Remotes tell each other about their computers.
    let has_about = |events: &[CoreEvent], width: i32| {
        events.iter().any(|e| match e {
            CoreEvent::Stats(s) => s.peers.iter().any(|p| {
                p.link == deskrust_protocol::about::Link::Loopback
                    && p.about.as_ref().is_some_and(|a| {
                        a.system == deskrust_protocol::about::System::this()
                            && !a.os.is_empty()
                            && a.width == width
                    })
            }),
            _ => false,
        })
    };
    wait_for("the server to know about the client", || {
        has_about(&server_events.lock().unwrap(), 1280)
    })
    .await;
    wait_for("the client to know about the server", || {
        has_about(&client_notes.lock().unwrap(), 1920)
    })
    .await;
    // Knowing the server's system, the client types its physical keys
    // with its own layout.
    let origin =
        deskrust_platform::phys_keys::KeyOrigin::of(deskrust_protocol::about::System::this());
    wait_for("the client to type with its own layout", || {
        log.lock()
            .unwrap()
            .contains(&Recorded::PhysicalKeys(origin))
    })
    .await;
    wait_for("the client to warn about the missing layout", || {
        client_notes
            .lock()
            .unwrap()
            .contains(&CoreEvent::MissingKeyboardLayouts("de".into()))
    })
    .await;

    // Something copied on the server, then the cursor crosses the right edge.
    primary.lock().unwrap().clipboard = Some(ClipboardData::text("hola desde el servidor"));
    input
        .send(ServerScreenEvent::Screen(ScreenEvent::ClipboardGrabbed(0)))
        .unwrap();
    input
        .send(ServerScreenEvent::MotionPrimary { x: 1919, y: 540 })
        .unwrap();
    input
        .send(ServerScreenEvent::MotionSecondary { dx: 25, dy: 10 })
        .unwrap();
    input
        .send(ServerScreenEvent::KeyDown {
            key: 'h' as u32,
            mask: 0,
            button: 43,
            language: String::new(),
        })
        .unwrap();
    input
        .send(ServerScreenEvent::KeyUp {
            key: 'h' as u32,
            mask: 0,
            button: 43,
        })
        .unwrap();
    input.send(ServerScreenEvent::ButtonDown(1)).unwrap();
    input.send(ServerScreenEvent::ButtonUp(1)).unwrap();

    wait_for("the input on the client", || {
        log.lock().unwrap().contains(&Recorded::MouseUp(1))
    })
    .await;
    {
        let log = log.lock().unwrap();
        let pos = |want: &Recorded| {
            log.iter()
                .position(|r| r == want)
                .unwrap_or_else(|| panic!("no {want:?} in {log:?}"))
        };
        let enter = log
            .iter()
            .position(|r| matches!(r, Recorded::Enter { .. }))
            .unwrap();
        assert!(pos(&Recorded::MouseMove(0, 360)) < enter);
        assert!(enter < pos(&Recorded::MouseMove(25, 370)));
        assert!(log.iter().any(|r| matches!(
            r,
            Recorded::KeyDown {
                key: 0x68,
                button: 43,
                ..
            }
        )));
        assert!(
            log.iter()
                .any(|r| matches!(r, Recorded::KeyUp { key: 0x68, .. }))
        );
        assert!(pos(&Recorded::MouseDown(1)) < pos(&Recorded::MouseUp(1)));
        let clip = log
            .iter()
            .find_map(|r| match r {
                Recorded::SetClipboard(0, d) => Some(d.clone()),
                _ => None,
            })
            .expect("clipboard reached the client");
        assert_eq!(
            clip.formats[&Format::Text],
            "hola desde el servidor".as_bytes()
        );
    }

    // The laptop copies; its clipboard comes back when the cursor leaves.
    // (RecordingScreen reports what set_local_clipboard stored.)
    client_events
        .send(ScreenEvent::ClipboardGrabbed(0))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    input
        .send(ServerScreenEvent::MotionSecondary { dx: -2000, dy: 0 })
        .unwrap();
    wait_for("the cursor to come back", || !primary.lock().unwrap().left).await;
    wait_for("the laptop clipboard on the server", || {
        !primary.lock().unwrap().received.is_empty()
    })
    .await;

    // Keepalives flow: still connected after more than three periods.
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert!(!server.is_finished());
    assert!(!client.is_finished());
    assert!(log.lock().unwrap().contains(&Recorded::Leave));
    let events = server_events.lock().unwrap();
    assert!(
        !events.contains(&CoreEvent::ConnectedClients(Vec::new())),
        "the client dropped: {events:?}"
    );
    drop(events);
    server.abort();
    client.abort();
}

/// Stands in for Bluetooth: each dial makes an in-memory pipe and hands the
/// far end to the server.
#[derive(Debug)]
struct PipeDialer(tokio::sync::mpsc::UnboundedSender<(BoxIo, Peer)>);

impl Dialer for PipeDialer {
    fn describe(&self) -> String {
        "the test pipe".into()
    }
    fn dial(&self) -> DialFuture<'_> {
        Box::pin(async move {
            let (near, far) = tokio::io::duplex(64 * 1024);
            self.0
                .send((Box::new(far), Peer::Bluetooth("CL:IE:NT".into())))
                .map_err(|_| std::io::Error::other("server gone"))?;
            let near: BoxIo = Box::new(near);
            Ok((near, Peer::Bluetooth("SE:RV:ER".into())))
        })
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The network fails, so the client joins over the fallback; once the
/// network reaches the server again, the client moves back to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fallback_when_the_network_fails_and_back_when_it_returns() {
    let dir = TempDir::named("fallback");
    let server_id = Arc::new(Identity::generate().unwrap().0);
    let client_id = Arc::new(Identity::generate().unwrap().0);
    trust(&dir.path("trusted-servers"), &server_id);
    trust(&dir.path("trusted-clients"), &client_id);

    let server_port = free_port();
    // The client dials this port; nothing listens there until the
    // "network comes back".
    let network_port = free_port();
    let settings = Settings::parse("[computer_srv]\nname=srv\n[computer_laptop]\nname=laptop\n");
    let config = ServerConfig::parse(
        "section: links\n    srv:\n        right = laptop\n    laptop:\n        left = srv\nend\n",
        &settings,
    )
    .unwrap();
    let server_events = Arc::new(Mutex::new(Vec::new()));
    let notify: Notifier = {
        let e = Arc::clone(&server_events);
        Arc::new(move |ev| e.lock().unwrap().push(ev))
    };
    let (_input, input_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pipes, pipes_rx) = tokio::sync::mpsc::unbounded_channel();
    let server = tokio::spawn(run_server_with(
        config,
        "srv",
        Primary(Arc::new(Mutex::new(PrimaryState::default()))),
        input_rx,
        ServerOptions {
            address: ([127, 0, 0, 1], server_port).into(),
            security: ServerSecurity::PeerAuth {
                identity: Arc::clone(&server_id),
                trusted_clients: dir.path("trusted-clients"),
            },
            protocol: NetworkProtocol::Barrier,
            handshake_timeout: Duration::from_secs(10),
        },
        Some(pipes_rx),
        notify,
    ));

    let mut screen = RecordingScreen::new(1280, 720);
    let options = ClientOptions {
        server: format!("127.0.0.1:{network_port}"),
        port: network_port,
        security: ClientSecurity::Tls {
            identity: client_id,
            trusted_servers: dir.path("trusted-servers"),
        },
        session: SessionConfig {
            name: "laptop".into(),
            scroll: ScrollSettings::default(),
            hello_timeout: Duration::from_secs(10),
            keyboard: deskrust_client::KeyboardSettings::default(),
        },
        dynamic_retry: false,
        connect_timeout: Duration::from_secs(5),
        fallback: Some(Arc::new(PipeDialer(pipes))),
        network_probe: Duration::from_millis(200),
    };
    let (_client_events, mut client_events_rx) = tokio::sync::mpsc::unbounded_channel();
    let client_notes: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
    let client_notify: Notifier = {
        let notes = Arc::clone(&client_notes);
        Arc::new(move |e| notes.lock().unwrap().push(e))
    };
    let client = tokio::spawn(async move {
        run_client(&options, &mut screen, &mut client_events_rx, &client_notify).await;
    });

    let transport = |t| CoreEvent::Transport(t);
    wait_for("the client to join over the fallback", || {
        client_notes
            .lock()
            .unwrap()
            .contains(&transport(deskrust_ipc::Transport::Bluetooth))
            && server_events
                .lock()
                .unwrap()
                .contains(&CoreEvent::ConnectedClients(vec!["laptop".into()]))
    })
    .await;
    assert!(
        client_notes
            .lock()
            .unwrap()
            .contains(&CoreEvent::SecureSocket("TLSv1.3".into())),
        "the fallback is encrypted too"
    );

    // The network comes back: forward network_port to the server.
    let forward = tokio::net::TcpListener::bind(("127.0.0.1", network_port))
        .await
        .unwrap();
    let proxy = tokio::spawn(async move {
        loop {
            let (mut inbound, _) = forward.accept().await.unwrap();
            tokio::spawn(async move {
                if let Ok(mut outbound) =
                    tokio::net::TcpStream::connect(("127.0.0.1", server_port)).await
                {
                    let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                }
            });
        }
    });
    wait_for("the client to move back to the network", || {
        client_notes
            .lock()
            .unwrap()
            .contains(&transport(deskrust_ipc::Transport::Network))
    })
    .await;
    wait_for("the server to have the client again", || {
        let events = server_events.lock().unwrap();
        let joins = events
            .iter()
            .filter(|e| **e == CoreEvent::ConnectedClients(vec!["laptop".into()]))
            .count();
        joins >= 2 && events.last() == Some(&CoreEvent::ConnectedClients(vec!["laptop".into()]))
    })
    .await;

    client.abort();
    proxy.abort();
    server.abort();
}

/// A network that swallows packets (a router keeping Wi-Fi devices apart)
/// gives no error, only silence. The fallback must not wait for the
/// network's timeout: it starts after the network's short head start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_network_falls_back_at_once() {
    let dir = TempDir::named("silent");
    let server_id = Arc::new(Identity::generate().unwrap().0);
    let client_id = Arc::new(Identity::generate().unwrap().0);
    trust(&dir.path("trusted-servers"), &server_id);
    trust(&dir.path("trusted-clients"), &client_id);

    let server_port = free_port();
    // Accepts TCP and then says nothing, ever.
    let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let silent_port = silent.local_addr().unwrap().port();
    let hold = tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let (s, _) = silent.accept().await.unwrap();
            held.push(s);
        }
    });
    let settings = Settings::parse("[computer_srv]\nname=srv\n[computer_laptop]\nname=laptop\n");
    let config = ServerConfig::parse(
        "section: links\n    srv:\n        right = laptop\n    laptop:\n        left = srv\nend\n",
        &settings,
    )
    .unwrap();
    let server_events = Arc::new(Mutex::new(Vec::new()));
    let notify: Notifier = {
        let e = Arc::clone(&server_events);
        Arc::new(move |ev| e.lock().unwrap().push(ev))
    };
    let (_input, input_rx) = tokio::sync::mpsc::unbounded_channel();
    let (pipes, pipes_rx) = tokio::sync::mpsc::unbounded_channel();
    let server = tokio::spawn(run_server_with(
        config,
        "srv",
        Primary(Arc::new(Mutex::new(PrimaryState::default()))),
        input_rx,
        ServerOptions {
            address: ([127, 0, 0, 1], server_port).into(),
            security: ServerSecurity::PeerAuth {
                identity: Arc::clone(&server_id),
                trusted_clients: dir.path("trusted-clients"),
            },
            protocol: NetworkProtocol::Barrier,
            handshake_timeout: Duration::from_secs(10),
        },
        Some(pipes_rx),
        notify,
    ));

    let mut screen = RecordingScreen::new(1280, 720);
    let options = ClientOptions {
        server: format!("127.0.0.1:{silent_port}"),
        port: silent_port,
        security: ClientSecurity::Tls {
            identity: client_id,
            trusted_servers: dir.path("trusted-servers"),
        },
        session: SessionConfig {
            name: "laptop".into(),
            scroll: ScrollSettings::default(),
            hello_timeout: Duration::from_secs(10),
            keyboard: deskrust_client::KeyboardSettings::default(),
        },
        dynamic_retry: false,
        // Without the race the client would sit here for 30 seconds.
        connect_timeout: Duration::from_secs(30),
        fallback: Some(Arc::new(PipeDialer(pipes))),
        network_probe: Duration::from_secs(60),
    };
    let (_client_events, mut client_events_rx) = tokio::sync::mpsc::unbounded_channel();
    let client_notes: Arc<Mutex<Vec<CoreEvent>>> = Arc::default();
    let client_notify: Notifier = {
        let notes = Arc::clone(&client_notes);
        Arc::new(move |e| notes.lock().unwrap().push(e))
    };
    let started = Instant::now();
    let client = tokio::spawn(async move {
        run_client(&options, &mut screen, &mut client_events_rx, &client_notify).await;
    });
    wait_for("the client to join over the fallback", || {
        client_notes
            .lock()
            .unwrap()
            .contains(&CoreEvent::Transport(deskrust_ipc::Transport::Bluetooth))
    })
    .await;
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(5),
        "the fallback took {took:?}, as if it waited for the network's timeout"
    );

    client.abort();
    hold.abort();
    server.abort();
}
