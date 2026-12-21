//! End-to-end tests over 127.0.0.1: TCP framing, TLS, and fingerprint pinning
//! with the same rules as the C++ `SecureSocket`.

use deskrust_net::{
    ClientSecurity, Connection, FingerprintDb, Identity, Listener, NetError, Peer, ServerSecurity,
    connect, connect_over,
};
use deskrust_protocol::Message;
use deskrust_protocol::hello::{Hello, HelloBack, NetworkProtocol, PROTOCOL_MAJOR, PROTOCOL_MINOR};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);

/// A fresh, empty directory removed when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "deskrust-net-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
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

fn identity() -> Arc<Identity> {
    Arc::new(Identity::generate().unwrap().0)
}

fn trust(path: &Path, id: &Identity) {
    let mut db = FingerprintDb::load(path).unwrap();
    db.add(id.fingerprint());
    db.save(path).unwrap();
}

/// Bind, connect, and return (client result, server result).
async fn pair(
    server: ServerSecurity,
    client: ClientSecurity,
) -> (Result<Connection, NetError>, Result<Connection, NetError>) {
    let listener = Listener::bind("127.0.0.1:0", &server).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accept = tokio::spawn(async move {
        let incoming = listener.accept().await.unwrap();
        incoming.handshake(TIMEOUT).await
    });
    let client = connect(addr, "127.0.0.1", &client, TIMEOUT).await;
    let server = accept.await.unwrap();
    (client, server)
}

/// The real start of a session: server says Hello, client answers HelloBack,
/// then one message each way.
async fn talk(client: Connection, server: Connection) {
    let (mut c_rx, mut c_tx) = client.split();
    let (mut s_rx, mut s_tx) = server.split();

    let hello = Hello {
        protocol: NetworkProtocol::Synergy,
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
    };
    s_tx.send_frame(&hello.encode()).await.unwrap();
    let got = Hello::decode(&c_rx.next_frame().await.unwrap().unwrap()).unwrap();
    assert_eq!(got, hello);

    let back = HelloBack {
        protocol: NetworkProtocol::Synergy,
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
        name: "laptop".into(),
    };
    c_tx.send_frame(&back.encode()).await.unwrap();
    let got = HelloBack::decode(&s_rx.next_frame().await.unwrap().unwrap()).unwrap();
    assert_eq!(got, back);

    let enter = Message::Enter {
        x: 10,
        y: -5,
        seq: 7,
        mask: 0,
    };
    s_tx.send_message(&enter, PROTOCOL_MINOR).await.unwrap();
    assert_eq!(
        c_rx.next_message(PROTOCOL_MINOR).await.unwrap(),
        Some(enter)
    );

    c_tx.send_message(&Message::KeepAlive, PROTOCOL_MINOR)
        .await
        .unwrap();
    assert_eq!(
        s_rx.next_message(PROTOCOL_MINOR).await.unwrap(),
        Some(Message::KeepAlive)
    );

    // A clean close is reported as end of stream, not as an error.
    c_tx.shutdown().await.unwrap();
    assert_eq!(s_rx.next_frame().await.unwrap(), None);
}

#[tokio::test]
async fn plain_text_session() {
    let (client, server) = pair(ServerSecurity::PlainText, ClientSecurity::PlainText).await;
    let (client, server) = (client.unwrap(), server.unwrap());
    assert!(client.peer_fingerprint().is_none());
    talk(client, server).await;
}

#[tokio::test]
async fn large_frame_survives_tls() {
    let dir = TempDir::new();
    let (server_id, client_id) = (identity(), identity());
    trust(&dir.path("trusted-servers"), &server_id);
    let (client, server) = pair(
        ServerSecurity::Encrypted {
            identity: server_id,
        },
        ClientSecurity::Tls {
            identity: client_id,
            trusted_servers: dir.path("trusted-servers"),
        },
    )
    .await;
    let (mut c_rx, _c_tx) = client.unwrap().split();
    let (_s_rx, mut s_tx) = server.unwrap().split();
    // Bigger than a TLS record and than the reader's buffer.
    let big: Vec<u8> = (0..1_000_000u32).map(|i| (i % 251) as u8).collect();
    // Send and receive at the same time: a frame this big does not fit in
    // the socket buffers of macOS and Windows, so writing it first and
    // reading it afterwards would wait forever there.
    let (sent, got) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::join!(s_tx.send_frame(&big), c_rx.next_frame())
    })
    .await
    .expect("the frame did not arrive in time");
    sent.unwrap();
    assert_eq!(got.unwrap().unwrap(), big);
}

#[tokio::test]
async fn mutual_tls_with_trusted_peers() {
    let dir = TempDir::new();
    let (server_id, client_id) = (identity(), identity());
    trust(&dir.path("trusted-servers"), &server_id);
    trust(&dir.path("trusted-clients"), &client_id);

    let (client, server) = pair(
        ServerSecurity::PeerAuth {
            identity: server_id.clone(),
            trusted_clients: dir.path("trusted-clients"),
        },
        ClientSecurity::Tls {
            identity: client_id.clone(),
            trusted_servers: dir.path("trusted-servers"),
        },
    )
    .await;
    let (client, server) = (client.unwrap(), server.unwrap());
    assert_eq!(client.peer_fingerprint(), Some(&server_id.fingerprint()));
    assert_eq!(server.peer_fingerprint(), Some(&client_id.fingerprint()));
    talk(client, server).await;
}

#[tokio::test]
async fn client_rejects_unknown_server_and_reports_its_fingerprint() {
    let dir = TempDir::new();
    let server_id = identity();
    // No trusted-servers file at all: first connection to a new server.
    let (client, _server) = pair(
        ServerSecurity::Encrypted {
            identity: server_id.clone(),
        },
        ClientSecurity::Tls {
            identity: identity(),
            trusted_servers: dir.path("trusted-servers"),
        },
    )
    .await;
    match client {
        Err(NetError::UntrustedPeer { fingerprint }) => {
            assert_eq!(fingerprint, server_id.fingerprint());
        }
        other => panic!("expected UntrustedPeer, got {other:?}"),
    }
}

#[tokio::test]
async fn client_rejects_server_not_in_list() {
    let dir = TempDir::new();
    trust(&dir.path("trusted-servers"), &identity()); // someone else
    let (client, _server) = pair(
        ServerSecurity::Encrypted {
            identity: identity(),
        },
        ClientSecurity::Tls {
            identity: identity(),
            trusted_servers: dir.path("trusted-servers"),
        },
    )
    .await;
    assert!(
        matches!(client, Err(NetError::UntrustedPeer { .. })),
        "{client:?}"
    );
}

#[tokio::test]
async fn server_rejects_unknown_client_and_reports_its_fingerprint() {
    let dir = TempDir::new();
    let (server_id, client_id) = (identity(), identity());
    trust(&dir.path("trusted-servers"), &server_id);
    trust(&dir.path("trusted-clients"), &identity()); // someone else

    let (_client, server) = pair(
        ServerSecurity::PeerAuth {
            identity: server_id,
            trusted_clients: dir.path("trusted-clients"),
        },
        ClientSecurity::Tls {
            identity: client_id.clone(),
            trusted_servers: dir.path("trusted-servers"),
        },
    )
    .await;
    match server {
        Err(NetError::UntrustedPeer { fingerprint }) => {
            assert_eq!(fingerprint, client_id.fingerprint());
        }
        other => panic!("expected UntrustedPeer, got {other:?}"),
    }
}

#[tokio::test]
async fn blank_trust_file_trusts_nobody_and_reports_the_fingerprint() {
    let dir = TempDir::new();
    std::fs::write(dir.path("trusted-servers"), "\n").unwrap();
    let (client, _server) = pair(
        ServerSecurity::Encrypted {
            identity: identity(),
        },
        ClientSecurity::Tls {
            identity: identity(),
            trusted_servers: dir.path("trusted-servers"),
        },
    )
    .await;
    assert!(
        matches!(client, Err(NetError::UntrustedPeer { .. })),
        "{client:?}"
    );
}

#[tokio::test]
async fn trust_file_without_a_valid_fingerprint_is_an_error() {
    let dir = TempDir::new();
    std::fs::write(dir.path("trusted-servers"), "# nothing here\n").unwrap();
    let (client, _server) = pair(
        ServerSecurity::Encrypted {
            identity: identity(),
        },
        ClientSecurity::Tls {
            identity: identity(),
            trusted_servers: dir.path("trusted-servers"),
        },
    )
    .await;
    assert!(
        matches!(client, Err(NetError::TrustStore { .. })),
        "{client:?}"
    );
}

#[tokio::test]
async fn plain_client_cannot_talk_to_tls_server() {
    let listener = Listener::bind(
        "127.0.0.1:0",
        &ServerSecurity::Encrypted {
            identity: identity(),
        },
    )
    .await
    .unwrap();
    let addr = listener.local_addr().unwrap();
    let client = connect(addr, "127.0.0.1", &ClientSecurity::PlainText, TIMEOUT).await;
    let (_rx, mut tx) = client.unwrap().split();
    let _ = tx.send_frame(b"hello").await;
    // The bytes are never accepted as a session: the handshake fails, at the
    // latest when the handshake timeout runs out (as in the C++ server).
    let incoming = listener.accept().await.unwrap();
    assert!(
        incoming
            .handshake(Duration::from_millis(300))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn silent_peer_hits_handshake_timeout() {
    let server_id = identity();
    let listener = Listener::bind(
        "127.0.0.1:0",
        &ServerSecurity::Encrypted {
            identity: server_id,
        },
    )
    .await
    .unwrap();
    let addr = listener.local_addr().unwrap();
    // Opens TCP and never says anything.
    let _idle = tokio::net::TcpStream::connect(addr).await.unwrap();
    let incoming = listener.accept().await.unwrap();
    let result = incoming.handshake(Duration::from_millis(200)).await;
    assert!(matches!(result, Err(NetError::Timeout)), "{result:?}");
}

/// A Bluetooth channel is just another byte stream: TLS, both fingerprint
/// checks and framing run over it unchanged. Here an in-memory pipe stands
/// in for the radio.
#[tokio::test]
async fn tls_and_trust_over_any_stream() {
    let dir = TempDir::new();
    let server_id = identity();
    let client_id = identity();
    trust(&dir.path("trusted-servers"), &server_id);
    trust(&dir.path("trusted-clients"), &client_id);

    let listener = Listener::bind(
        "127.0.0.1:0",
        &ServerSecurity::PeerAuth {
            identity: server_id.clone(),
            trusted_clients: dir.path("trusted-clients"),
        },
    )
    .await
    .unwrap();
    let (near, far) = tokio::io::duplex(64 * 1024);
    let client_peer = Peer::Bluetooth("00:11:22:33:44:55".into());
    let incoming =
        listener.incoming_from(Box::new(far), Peer::Bluetooth("66:77:88:99:AA:BB".into()));
    assert!(incoming.peer().is_bluetooth());
    let accept = tokio::spawn(incoming.handshake(TIMEOUT));
    let client = connect_over(
        Box::new(near),
        client_peer.clone(),
        "server",
        &ClientSecurity::Tls {
            identity: client_id.clone(),
            trusted_servers: dir.path("trusted-servers"),
        },
        TIMEOUT,
    )
    .await
    .unwrap();
    let server = accept.await.unwrap().unwrap();

    assert_eq!(client.peer(), &client_peer);
    assert_eq!(client.socket_addrs(), None, "no addresses to watch");
    assert_eq!(client.tls_version(), Some("TLSv1.3"));
    assert_eq!(client.peer_fingerprint(), Some(&server_id.fingerprint()));
    assert_eq!(server.peer_fingerprint(), Some(&client_id.fingerprint()));
    talk(client, server).await;
}

#[tokio::test]
async fn either_list_is_enough_and_strangers_stay_out() {
    let dir = TempDir::new();
    let (host_id, viewer_id) = (identity(), identity());
    // The host knows the viewer as a server, the viewer knows the host as
    // a client: each is in one of the other's lists.
    trust(&dir.path("host-trusted-servers"), &viewer_id);
    trust(&dir.path("viewer-trusted-clients"), &host_id);
    let lists = |prefix: &str| {
        vec![
            dir.path(&format!("{prefix}-trusted-clients")),
            dir.path(&format!("{prefix}-trusted-servers")),
        ]
    };
    let (viewer, host) = pair(
        ServerSecurity::PeerAuthAny {
            identity: host_id.clone(),
            trusted: lists("host"),
        },
        ClientSecurity::TlsAny {
            identity: viewer_id.clone(),
            trusted: lists("viewer"),
        },
    )
    .await;
    let (viewer, host) = (viewer.unwrap(), host.unwrap());
    assert_eq!(viewer.peer_fingerprint(), Some(&host_id.fingerprint()));
    assert_eq!(host.peer_fingerprint(), Some(&viewer_id.fingerprint()));
    talk(viewer, host).await;

    let stranger = identity();
    let (_viewer, host) = pair(
        ServerSecurity::PeerAuthAny {
            identity: host_id.clone(),
            trusted: lists("host"),
        },
        ClientSecurity::TlsAny {
            identity: stranger.clone(),
            trusted: lists("viewer"),
        },
    )
    .await;
    match host {
        Err(NetError::UntrustedPeer { fingerprint }) => {
            assert_eq!(fingerprint, stranger.fingerprint());
        }
        other => panic!("expected UntrustedPeer, got {other:?}"),
    }
}
