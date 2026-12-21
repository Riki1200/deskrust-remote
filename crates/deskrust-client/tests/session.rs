//! The client session against a scripted server over loopback.

use deskrust_client::{SessionConfig, SessionEnd, no_notifier, run_session};
use deskrust_ipc::{ConnectionRefusal, ConnectionState, CoreEvent};
use deskrust_net::{
    ClientSecurity, Connection, FrameReader, FrameWriter, Listener, ServerSecurity, connect,
};
use deskrust_platform::{Recorded, RecordingScreen, ScreenEvent};
use deskrust_protocol::clipboard::{self, ClipboardData};
use deskrust_protocol::hello::{Hello, HelloBack, NetworkProtocol};
use deskrust_protocol::{Message, ScreenInfo, options};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const T: Duration = Duration::from_secs(5);

struct Server {
    rx: FrameReader,
    tx: FrameWriter,
    minor: u16,
}

impl Server {
    async fn recv(&mut self) -> Message {
        let f = tokio::time::timeout(T, self.rx.next_frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        Message::decode(&f, self.minor).unwrap()
    }
    async fn hello_back(&mut self) -> HelloBack {
        let f = tokio::time::timeout(T, self.rx.next_frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let back = HelloBack::decode(&f).unwrap();
        self.minor = back.minor;
        back
    }
    async fn send(&mut self, m: Message) {
        self.tx.send_message(&m, self.minor).await.unwrap();
    }
}

/// A connected (client connection, scripted server) pair; the server has
/// sent its hello. Call [`Server::hello_back`] once the client runs.
async fn setup(server_minor: u16) -> (Connection, Server) {
    let listener = Listener::bind("127.0.0.1:0", &ServerSecurity::PlainText)
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let accept =
        tokio::spawn(async move { listener.accept().await.unwrap().handshake(T).await.unwrap() });
    let client = connect(addr, "127.0.0.1", &ClientSecurity::PlainText, T)
        .await
        .unwrap();
    let (rx, mut tx) = accept.await.unwrap().split();
    let hello = Hello {
        protocol: NetworkProtocol::Synergy,
        major: 1,
        minor: server_minor,
    };
    tx.send_frame(&hello.encode()).await.unwrap();
    (
        client,
        Server {
            rx,
            tx,
            minor: server_minor,
        },
    )
}

async fn finish_handshake(server: &mut Server, opts: Vec<(u32, i32)>) -> ScreenInfo {
    server.send(Message::QueryInfo).await;
    let Message::Info(info) = server.recv().await else {
        panic!("expected DINF")
    };
    server.send(Message::InfoAck).await;
    server.send(Message::ResetOptions).await;
    server.send(Message::SetOptions(opts)).await;
    info
}

fn collecting_notifier() -> (deskrust_client::Notifier, Arc<Mutex<Vec<CoreEvent>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = Arc::clone(&seen);
    (Arc::new(move |e| s2.lock().unwrap().push(e)), seen)
}

#[tokio::test]
async fn full_session_against_scripted_server() {
    let (conn, mut server) = setup(8).await;
    let screen = RecordingScreen::new(1920, 1080);
    let log = screen.log();
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let (notify, seen) = collecting_notifier();

    let client = tokio::spawn(async move {
        let mut screen = screen;
        let config = SessionConfig::new("laptop");
        let end = run_session(conn, &mut screen, &mut events, &config, &notify).await;
        (end, screen)
    });
    let back = server.hello_back().await;
    assert_eq!(back.protocol, NetworkProtocol::Synergy);
    assert_eq!((back.major, back.minor), (1, 8));
    assert_eq!(back.name, "laptop");

    let info = finish_handshake(
        &mut server,
        vec![
            (options::HEARTBEAT, 1000),
            (
                options::MODIFIER_MAP_FOR_CONTROL,
                deskrust_protocol::keys::modifier_id::SUPER,
            ),
        ],
    )
    .await;
    assert_eq!((info.width, info.height), (1920, 1080));

    // Keep-alive is echoed.
    server.send(Message::KeepAlive).await;
    assert_eq!(server.recv().await, Message::KeepAlive);

    server
        .send(Message::Enter {
            x: 10,
            y: 20,
            seq: 7,
            mask: 0,
        })
        .await;
    // A burst of motion: only the last position must reach the screen.
    for i in 0..50 {
        server.send(Message::MouseMove { x: 100 + i, y: 200 }).await;
    }
    server
        .send(Message::KeyDown {
            key: 0xEFE3,
            mask: 0x0002,
            button: 37,
            language: "en".into(),
        })
        .await; // Control_L, mapped to Super_L (not on a Mac)
    server
        .send(Message::KeyUp {
            key: 0xEFE3,
            mask: 0x0002,
            button: 37,
        })
        .await;
    server
        .send(Message::MouseWheel {
            x_delta: 0,
            y_delta: 120,
        })
        .await;

    // Clipboard from the server, in chunks.
    let text = ClipboardData::text("hola desde el servidor");
    for m in clipboard::chunk(0, 7, &text.marshal()) {
        server.send(m).await;
    }

    // A local app takes the clipboard while the cursor is here: the client
    // announces it now and sends the data when the cursor leaves.
    server.send(Message::Noop).await; // let the client catch up
    tokio::time::sleep(Duration::from_millis(100)).await;
    events_tx.send(ScreenEvent::ClipboardGrabbed(0)).unwrap();
    assert_eq!(
        server.recv().await,
        Message::GrabClipboard { id: 0, seq: 7 }
    );

    server.send(Message::Leave).await;
    // The client owns clipboard 0: data follows (start, data, end).
    let mut assembler = clipboard::Assembler::new(1 << 20);
    let received = loop {
        let Message::Clipboard {
            id,
            seq,
            mark,
            data,
        } = server.recv().await
        else {
            panic!("expected DCLP")
        };
        assert_eq!((id, seq), (0, 7));
        if let clipboard::Progress::Finished { data, .. } = assembler.push(id, seq, mark, &data) {
            break ClipboardData::unmarshal(&data).0;
        }
    };
    // The recording screen still holds what the server sent: that is the
    // "local" clipboard it reports.
    assert_eq!(received, text);

    server.send(Message::Close).await;
    let (end, _screen) = client.await.unwrap();
    assert_eq!(end, SessionEnd::Closed);

    let log = log.lock().unwrap().clone();
    let moves: Vec<_> = log
        .iter()
        .filter(|r| matches!(r, Recorded::MouseMove(..)))
        .collect();
    // Enter positions the cursor, then the coalesced burst ends at 149.
    assert_eq!(moves.first(), Some(&&Recorded::MouseMove(10, 20)));
    assert_eq!(moves.last(), Some(&&Recorded::MouseMove(149, 200)));
    assert!(
        moves.len() < 51,
        "motion was not coalesced: {} moves",
        moves.len()
    );
    // The server maps Control to Super; a Mac ignores that and follows its
    // own Modifier Keys settings, which by default leave Control alone.
    let (key, mask) = if cfg!(target_os = "macos") {
        (0xEFE3, 0x0002)
    } else {
        (0xEFEB, 0x0010)
    };
    assert!(
        log.contains(&Recorded::KeyDown {
            key,
            mask,
            button: 37,
            language: "en".into()
        }),
        "{log:?}"
    );
    assert!(log.contains(&Recorded::MouseWheel(0, 120)));
    assert!(log.contains(&Recorded::SetClipboard(0, text.clone())));
    // A session starts typing the server's characters, until the server
    // says which system it runs (this scripted one never does).
    assert_eq!(log.first(), Some(&Recorded::PhysicalKeys(None)));
    assert_eq!(log.get(1), Some(&Recorded::ResetOptions));
    assert!(log.contains(&Recorded::Enable));
    assert_eq!(log.last(), Some(&Recorded::Disable));
    assert!(
        seen.lock()
            .unwrap()
            .contains(&CoreEvent::ConnectionState(ConnectionState::Connected))
    );
}

#[tokio::test]
async fn unknown_client_is_refused() {
    let (conn, mut server) = setup(8).await;
    let mut screen = RecordingScreen::new(800, 600);
    let (_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let client = tokio::spawn(async move {
        run_session(
            conn,
            &mut screen,
            &mut events,
            &SessionConfig::new("stranger"),
            &no_notifier(),
        )
        .await
    });
    server.hello_back().await;
    server.send(Message::UnknownClient).await;
    let end = client.await.unwrap();
    assert!(
        matches!(
            end,
            SessionEnd::Refused {
                reason: ConnectionRefusal::UnknownClient,
                ..
            }
        ),
        "{end:?}"
    );
}

#[tokio::test]
async fn older_server_gets_its_version() {
    // A 1.6 server (Barrier-era): the client answers 1.6 and the 1.6 key
    // layout (no language) is used.
    let (conn, mut server) = setup(6).await;
    let screen = RecordingScreen::new(800, 600);
    let log = screen.log();
    let (_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let client = tokio::spawn(async move {
        let mut screen = screen;
        run_session(
            conn,
            &mut screen,
            &mut events,
            &SessionConfig::new("old"),
            &no_notifier(),
        )
        .await
    });
    assert_eq!(server.hello_back().await.minor, 6);
    finish_handshake(&mut server, vec![]).await;
    server
        .send(Message::KeyDown {
            key: 0x61,
            mask: 0,
            button: 38,
            language: String::new(),
        })
        .await;
    server.send(Message::Close).await;
    assert_eq!(client.await.unwrap(), SessionEnd::Closed);
    assert!(log.lock().unwrap().contains(&Recorded::KeyDown {
        key: 0x61,
        mask: 0,
        button: 38,
        language: String::new()
    }));
}

#[tokio::test]
async fn silent_server_is_declared_dead() {
    let (conn, mut server) = setup(8).await;
    let mut screen = RecordingScreen::new(800, 600);
    let (_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let client = tokio::spawn(async move {
        run_session(
            conn,
            &mut screen,
            &mut events,
            &SessionConfig::new("x"),
            &no_notifier(),
        )
        .await
    });
    server.hello_back().await;
    // 100 ms heartbeat: dead after 3 missed keep-alives.
    finish_handshake(&mut server, vec![(options::HEARTBEAT, 100)]).await;
    let end = tokio::time::timeout(T, client).await.unwrap().unwrap();
    assert_eq!(end, SessionEnd::Failed("server is not responding".into()));
}

#[tokio::test]
async fn garbage_gets_ebad_and_disconnect() {
    let (conn, mut server) = setup(8).await;
    let mut screen = RecordingScreen::new(800, 600);
    let (_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    let client = tokio::spawn(async move {
        run_session(
            conn,
            &mut screen,
            &mut events,
            &SessionConfig::new("x"),
            &no_notifier(),
        )
        .await
    });
    server.hello_back().await;
    finish_handshake(&mut server, vec![]).await;
    server.tx.send_frame(b"DMMV\x00").await.unwrap(); // truncated
    assert_eq!(server.recv().await, Message::Bad);
    assert!(matches!(client.await.unwrap(), SessionEnd::Failed(_)));
}
