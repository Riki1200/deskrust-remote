//! Server and client over a real local socket.
#![cfg(unix)]

use deskrust_ipc::{
    ClientError, ConnectionState, CoreEvent, Endpoint, Handshake, IpcClient, IpcServer, Line,
    ServerOptions, reply,
};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const VERSION: &str = "1.2.3+abcdef0";
const T: Duration = Duration::from_secs(5);

struct TempDir(PathBuf);
impl TempDir {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        // macOS's $TMPDIR is long and socket paths must fit in 104 bytes.
        let base = if cfg!(target_os = "macos") {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        let p = base.join(format!(
            "dr-ipc-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn endpoint(&self) -> Endpoint {
        Endpoint::Path(self.0.join("deskrust-remote-core"))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn recv(client: &mut IpcClient) -> Line {
    tokio::time::timeout(T, client.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn hello_requests_and_replies() {
    let dir = TempDir::new();
    let (server, mut requests) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    let (mut client, hs) = IpcClient::connect(&dir.endpoint(), VERSION, T)
        .await
        .unwrap();
    assert_eq!(
        hs,
        Handshake::Accepted {
            server_version: VERSION.into()
        }
    );

    client.send(&Line::new("noop")).await.unwrap();
    assert_eq!(recv(&mut client).await, reply::ok());

    client
        .send(&Line::with_args("configFile", "/a=b/c.conf"))
        .await
        .unwrap();
    let req = tokio::time::timeout(T, requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(req.line, Line::with_args("configFile", "/a=b/c.conf"));
    assert!(server.send_to(req.client, &reply::ok()));
    assert_eq!(recv(&mut client).await, reply::ok());
}

#[tokio::test]
async fn broadcasts_before_any_gui_are_replayed_after_hello() {
    let dir = TempDir::new();
    let (server, _requests) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    server.broadcast(&CoreEvent::ConnectionState(ConnectionState::Listening).to_line());
    server.broadcast(&CoreEvent::PeerFingerprint("AB".into()).to_line());

    let (mut client, _) = IpcClient::connect(&dir.endpoint(), VERSION, T)
        .await
        .unwrap();
    assert_eq!(
        CoreEvent::from_line(&recv(&mut client).await),
        CoreEvent::ConnectionState(ConnectionState::Listening)
    );
    assert_eq!(
        CoreEvent::from_line(&recv(&mut client).await),
        CoreEvent::PeerFingerprint("AB".into())
    );

    // Now live: straight through, nothing queued.
    server.broadcast(&CoreEvent::Bye.to_line());
    assert_eq!(
        CoreEvent::from_line(&recv(&mut client).await),
        CoreEvent::Bye
    );
    assert_eq!(server.client_count(), 1);
}

#[tokio::test]
async fn pending_queue_is_bounded() {
    let dir = TempDir::new();
    let mut options = ServerOptions::new(VERSION);
    options.max_pending = 3;
    let (server, _r) = IpcServer::bind(dir.endpoint(), options).await.unwrap();
    for i in 0..10 {
        server.broadcast(&CoreEvent::PeerFingerprint(format!("{i:02X}")).to_line());
    }
    let (mut client, _) = IpcClient::connect(&dir.endpoint(), VERSION, T)
        .await
        .unwrap();
    for i in 7..10 {
        assert_eq!(
            CoreEvent::from_line(&recv(&mut client).await),
            CoreEvent::PeerFingerprint(format!("{i:02X}"))
        );
    }
}

#[tokio::test]
async fn pending_states_keep_only_the_latest() {
    let dir = TempDir::new();
    let (server, _r) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    for _ in 0..50 {
        server.broadcast(&CoreEvent::ConnectionState(ConnectionState::Connecting).to_line());
        server.broadcast(&CoreEvent::PeerFingerprint("AB".into()).to_line());
        server.broadcast(&CoreEvent::ConnectionState(ConnectionState::Disconnected).to_line());
        server.broadcast(&CoreEvent::RetryIn(1).to_line());
    }
    server.broadcast(&CoreEvent::ConnectionState(ConnectionState::Connected).to_line());
    let (mut client, _) = IpcClient::connect(&dir.endpoint(), VERSION, T)
        .await
        .unwrap();
    let mut got = Vec::new();
    while let Ok(Ok(Some(line))) =
        tokio::time::timeout(Duration::from_millis(300), client.recv()).await
    {
        got.push(CoreEvent::from_line(&line));
    }
    let fingerprints = got
        .iter()
        .filter(|e| matches!(e, CoreEvent::PeerFingerprint(_)))
        .count();
    assert_eq!(fingerprints, 50, "events are all kept");
    assert_eq!(
        got.len(),
        52,
        "one connectionState and one retryIn: {got:?}"
    );
    assert_eq!(
        got.last(),
        Some(&CoreEvent::ConnectionState(ConnectionState::Connected))
    );
}

#[tokio::test]
async fn version_mismatch_still_connects() {
    let dir = TempDir::new();
    let (server, _r) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    let (mut client, hs) = IpcClient::connect(&dir.endpoint(), "9.9.9+0000000", T)
        .await
        .unwrap();
    assert_eq!(
        hs,
        Handshake::VersionMismatch {
            server_version: VERSION.into()
        }
    );
    server.broadcast(&Line::new("bye"));
    assert_eq!(recv(&mut client).await, Line::new("bye"));
}

#[tokio::test]
async fn hello_without_version_is_rejected() {
    let dir = TempDir::new();
    let (_server, _r) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    let err = IpcClient::connect(&dir.endpoint(), "", T)
        .await
        .unwrap_err();
    assert!(
        matches!(err, ClientError::Rejected(ref d) if d == "missing version"),
        "{err:?}"
    );
}

#[tokio::test]
async fn command_before_hello_is_refused() {
    let dir = TempDir::new();
    let (_server, mut requests) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    let Endpoint::Path(path) = dir.endpoint() else {
        unreachable!()
    };
    let mut raw = tokio::net::UnixStream::connect(&path).await.unwrap();
    raw.write_all(b"stop\n").await.unwrap();
    let mut out = String::new();
    tokio::time::timeout(T, raw.read_to_string(&mut out))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(out, "error=hello expected\n");
    assert!(requests.try_recv().is_err());
}

#[tokio::test]
async fn split_writes_are_reassembled() {
    // The C++ server dropped a line that arrived in two reads.
    let dir = TempDir::new();
    let (_server, mut requests) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    let Endpoint::Path(path) = dir.endpoint() else {
        unreachable!()
    };
    let mut raw = tokio::net::UnixStream::connect(&path).await.unwrap();
    raw.write_all(format!("hello={VERSION}\nst").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    raw.write_all(b"op\n").await.unwrap();
    let req = tokio::time::timeout(T, requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(req.line, Line::new("stop"));
}

#[tokio::test]
async fn socket_is_private_unless_world_access() {
    let dir = TempDir::new();
    let Endpoint::Path(path) = dir.endpoint() else {
        unreachable!()
    };
    {
        let (_server, _r) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
            .await
            .unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // Dropping the server removed its socket.
    assert!(!path.exists());
    let mut options = ServerOptions::new(VERSION);
    options.world_access = true;
    let (_server, _r) = IpcServer::bind(dir.endpoint(), options).await.unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o777);
    // No staging directory left behind.
    assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1);
}

#[tokio::test]
async fn live_server_is_not_replaced_but_stale_socket_is() {
    let dir = TempDir::new();
    let (first, _r) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
    let err = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);

    // A crashed core leaves its socket file behind.
    let Endpoint::Path(path) = dir.endpoint() else {
        unreachable!()
    };
    std::mem::forget(first);
    let stale = std::os::unix::net::UnixListener::bind(dir.0.join("tmp")).unwrap();
    drop(stale);
    std::fs::remove_file(&path).unwrap();
    std::fs::rename(dir.0.join("tmp"), &path).unwrap();
    let (_second, _r) = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap();
}

#[tokio::test]
async fn regular_file_in_the_way_is_not_deleted() {
    let dir = TempDir::new();
    let Endpoint::Path(path) = dir.endpoint() else {
        unreachable!()
    };
    std::fs::write(&path, "important").unwrap();
    let err = IpcServer::bind(dir.endpoint(), ServerOptions::new(VERSION))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "important");
}

#[tokio::test]
async fn retry_waits_for_a_late_server() {
    let dir = TempDir::new();
    let endpoint = dir.endpoint();
    let late = endpoint.clone();
    let server = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        IpcServer::bind(late, ServerOptions::new(VERSION))
            .await
            .unwrap()
    });
    let (_client, hs) =
        IpcClient::connect_with_retry(&endpoint, VERSION, 10, Duration::from_millis(100))
            .await
            .unwrap();
    assert!(matches!(hs, Handshake::Accepted { .. }));
    drop(server.await.unwrap());
}
