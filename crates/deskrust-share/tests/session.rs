//! A host and a viewer over 127.0.0.1 with TLS: pictures arrive, input
//! reaches the host, strangers stay out, and stopping on the host ends it.

use deskrust_net::{ClientSecurity, FingerprintDb, Identity, Listener, ServerSecurity, connect};
use deskrust_share::demo::DemoScreen;
use deskrust_share::host::{Ended, HostOptions, serve};
use deskrust_share::proto::ToHost;
use deskrust_share::tiles::Canvas;
use deskrust_share::viewer::{ViewerEvent, ViewerHandle, ViewerOptions, spawn};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "deskrust-share-test-{}-{}",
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

/// Wait for an event the test wants, applying pictures on the way.
fn wait_for(
    view: &ViewerHandle,
    canvas: &mut Option<Canvas>,
    mut done: impl FnMut(&ViewerEvent, &Option<Canvas>) -> bool,
) -> ViewerEvent {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let e = view.events.recv_timeout(left).expect("event in time");
        match &e {
            ViewerEvent::Screen { width, height, .. } => {
                *canvas = Some(Canvas::new(*width, *height))
            }
            ViewerEvent::Patches(p) => {
                let c = canvas.as_mut().expect("screen before pictures");
                for patch in p {
                    c.paste(patch);
                }
            }
            _ => {}
        }
        if done(&e, canvas) {
            return e;
        }
    }
}

fn pixel(c: &Canvas, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * c.width + x) * 4) as usize;
    c.rgba[i..i + 4].try_into().unwrap()
}

#[test]
fn a_trusted_viewer_sees_and_controls_then_the_host_stops() {
    let dir = TempDir::new();
    let (host_id, viewer_id) = (identity(), identity());
    trust(&dir.path("host-trusted-clients"), &viewer_id);
    trust(&dir.path("viewer-trusted-servers"), &host_id);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let listener = runtime
        .block_on(Listener::bind(
            "127.0.0.1:0",
            &ServerSecurity::PeerAuthAny {
                identity: host_id.clone(),
                trusted: vec![
                    dir.path("host-trusted-clients"),
                    dir.path("host-trusted-servers"),
                ],
            },
        ))
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    let screen = DemoScreen::new(200, 120);
    let state = screen.state();
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let host = runtime.spawn(async move {
        let conn = listener
            .accept()
            .await
            .unwrap()
            .handshake(TIMEOUT)
            .await
            .unwrap();
        let mut input = screen.clone();
        let options = HostOptions {
            name: "host-pc".into(),
            ..HostOptions::default()
        };
        serve(
            conn,
            Box::new(screen),
            &mut input,
            stop_rx,
            &options,
            &|_| {},
        )
        .await
    });

    let view = spawn(
        ViewerOptions {
            address: "127.0.0.1".into(),
            port,
            security: ClientSecurity::TlsAny {
                identity: viewer_id.clone(),
                trusted: vec![
                    dir.path("viewer-trusted-clients"),
                    dir.path("viewer-trusted-servers"),
                ],
            },
            name: "viewer-pc".into(),
            timeout: TIMEOUT,
        },
        Box::new(|| {}),
    );
    let mut canvas = None;
    let hello = wait_for(&view, &mut canvas, |e, _| {
        matches!(e, ViewerEvent::Connected { .. })
    });
    assert_eq!(
        hello,
        ViewerEvent::Connected {
            name: "host-pc".into()
        }
    );

    // A whole picture arrives: the gradient's corner is no longer black.
    wait_for(&view, &mut canvas, |e, c| {
        matches!(e, ViewerEvent::Patches(_))
            && c.as_ref().is_some_and(|c| pixel(c, 199, 119)[3] == 255)
    });
    let c = canvas.as_ref().unwrap();
    assert_eq!((c.width, c.height), (200, 120));
    let corner = pixel(c, 100, 5);
    assert!(
        corner[2] > 90 && corner[0] < 80,
        "gradient corner {corner:?}"
    );

    // Input reaches the host, and the cursor comes back.
    view.send(ToHost::MouseMove { x: 50, y: 60 });
    view.send(ToHost::Button {
        button: 1,
        down: true,
    });
    view.send(ToHost::Button {
        button: 1,
        down: false,
    });
    view.send(ToHost::Key {
        id: 0x61,
        mask: 0,
        button: 38,
        down: true,
    });
    wait_for(&view, &mut canvas, |e, _| {
        *e == ViewerEvent::Cursor { x: 50, y: 60 }
    });
    let deadline = Instant::now() + TIMEOUT;
    while state.lock().unwrap().events.len() < 4 {
        assert!(Instant::now() < deadline, "input did not arrive");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        state.lock().unwrap().events[1],
        ToHost::Button {
            button: 1,
            down: true
        }
    );

    // Stopped on the host: the viewer is told why.
    stop_tx.send(true).unwrap();
    let closed = wait_for(&view, &mut canvas, |e, _| {
        matches!(e, ViewerEvent::Closed(_))
    });
    assert_eq!(
        closed,
        ViewerEvent::Closed("Stopped on the other computer".into())
    );
    assert_eq!(runtime.block_on(host).unwrap(), Ok(Ended::Stopped));
}

#[test]
fn a_stranger_cannot_connect() {
    let dir = TempDir::new();
    let host_id = identity();
    let stranger = identity();
    trust(&dir.path("viewer-trusted-servers"), &host_id);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = Listener::bind(
            "127.0.0.1:0",
            &ServerSecurity::PeerAuthAny {
                identity: host_id.clone(),
                trusted: vec![dir.path("host-trusted-clients")],
            },
        )
        .await
        .unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept = async { listener.accept().await.unwrap().handshake(TIMEOUT).await };
        let security = ClientSecurity::TlsAny {
            identity: stranger,
            trusted: vec![dir.path("viewer-trusted-servers")],
        };
        let dial = connect(("127.0.0.1", port), "127.0.0.1", &security, TIMEOUT);
        let (host, _viewer) = tokio::join!(accept, dial);
        assert!(host.is_err(), "the host let a stranger in");
    });
}
