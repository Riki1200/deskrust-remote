//! Runs `deskrust-remote-core` and listens to it, as C++ `CoreProcess`: the
//! output becomes the log, the IPC socket gives the connection state.

use deskrust_ipc::{CoreEvent, Endpoint, IpcClient, Line, version_id};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Server,
    Client,
}

impl Mode {
    fn arg(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Client => "client",
        }
    }
}

/// What the core process tells the window.
#[derive(Debug)]
pub(crate) enum Event {
    Log(String),
    Core(CoreEvent),
    /// The process ended; `None` when killed by a signal.
    Exited {
        code: Option<i32>,
        requested: bool,
    },
}

/// Something to wake the window when an event is queued.
pub(crate) type Waker = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug)]
struct Running {
    child: Arc<Mutex<Child>>,
    stop_requested: Arc<std::sync::atomic::AtomicBool>,
    to_ipc: tokio::sync::mpsc::UnboundedSender<Line>,
}

pub(crate) struct CoreProcess {
    /// Pass `--dry-run` to the core (it then touches no input).
    pub(crate) dry_run: bool,
    runtime: tokio::runtime::Runtime,
    events: Sender<Event>,
    wake: Waker,
    running: Option<Running>,
}

impl std::fmt::Debug for CoreProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreProcess")
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

/// The core binary: next to this program, else on `PATH`.
pub(crate) fn core_binary() -> PathBuf {
    let name = format!("deskrust-remote-core{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join(&name)))
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from(name))
}

impl CoreProcess {
    /// # Errors
    /// The async runtime cannot start.
    pub(crate) fn new(events: Sender<Event>, wake: Waker) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("deskrust-gui-io")
            .enable_all()
            .build()?;
        Ok(Self {
            dry_run: false,
            runtime,
            events,
            wake,
            running: None,
        })
    }

    pub(crate) fn runtime(&self) -> &tokio::runtime::Runtime {
        &self.runtime
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Start the core in `mode` with the settings file `settings`.
    ///
    /// # Errors
    /// The program cannot be started.
    pub(crate) fn start(&mut self, mode: Mode, settings: &Path) -> std::io::Result<()> {
        if self.running.is_some() {
            return Ok(());
        }
        let stray = self.runtime.block_on(stop_stray_core());
        if let Some(note) = stray {
            let _ = self.events.send(Event::Log(note));
        }
        let program = core_binary();
        let mut cmd = Command::new(&program);
        cmd.arg(mode.arg())
            .arg("--settings")
            .arg(settings)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if self.dry_run {
            cmd.arg("--dry-run");
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            // CREATE_NO_WINDOW: no console window for the core.
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", program.display())))?;
        // Program and mode only: paths name the user, and the log is often
        // copied into bug reports and screenshots.
        let _ = self.events.send(Event::Log(format!(
            "[gui] started {} {}",
            program.file_name().map_or_else(
                || program.display().to_string(),
                |n| n.to_string_lossy().into_owned()
            ),
            mode.arg(),
        )));

        if let Some(out) = child.stdout.take() {
            self.forward_lines(out);
        }
        if let Some(err) = child.stderr.take() {
            self.forward_lines(err);
        }
        let child = Arc::new(Mutex::new(child));
        let stop_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.watch_exit(Arc::clone(&child), Arc::clone(&stop_requested));
        let (to_ipc, from_gui) = tokio::sync::mpsc::unbounded_channel();
        self.runtime.spawn(talk_to_core(
            from_gui,
            self.events.clone(),
            Arc::clone(&self.wake),
            Arc::clone(&stop_requested),
        ));
        self.running = Some(Running {
            child,
            stop_requested,
            to_ipc,
        });
        Ok(())
    }

    fn forward_lines(&self, stream: impl Read + Send + 'static) {
        let events = self.events.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                if events.send(Event::Log(line)).is_err() {
                    break;
                }
                wake();
            }
        });
    }

    fn watch_exit(&self, child: Arc<Mutex<Child>>, requested: Arc<std::sync::atomic::AtomicBool>) {
        let events = self.events.clone();
        let wake = Arc::clone(&self.wake);
        std::thread::spawn(move || {
            loop {
                let status = match child.lock() {
                    Ok(mut c) => c.try_wait(),
                    Err(_) => break,
                };
                match status {
                    Ok(Some(status)) => {
                        let _ = events.send(Event::Exited {
                            code: status.code(),
                            requested: requested.load(std::sync::atomic::Ordering::SeqCst),
                        });
                        wake();
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(_) => break,
                }
            }
        });
    }

    /// Ask the core to stop over IPC, and kill it if it is still there
    /// after three seconds.
    pub(crate) fn stop(&mut self) {
        let Some(run) = self.running.take() else {
            return;
        };
        run.stop_requested
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = run.to_ipc.send(Line::new("stop"));
        std::thread::spawn(move || {
            for _ in 0..30 {
                std::thread::sleep(Duration::from_millis(100));
                match run.child.lock() {
                    Ok(mut c) => {
                        if !matches!(c.try_wait(), Ok(None)) {
                            return;
                        }
                    }
                    Err(_) => return,
                }
            }
            if let Ok(mut c) = run.child.lock() {
                let _ = c.kill();
            }
        });
    }

    /// Send a command to the running core.
    pub(crate) fn send(&self, line: Line) {
        if let Some(run) = &self.running {
            let _ = run.to_ipc.send(line);
        }
    }

    /// The window saw the process end: forget it.
    pub(crate) fn exited(&mut self) {
        self.running = None;
    }

    /// Stop and wait (up to three seconds) for the core to go away, for
    /// when the GUI quits.
    pub(crate) fn stop_and_wait(&mut self) {
        let Some(run) = self.running.take() else {
            return;
        };
        let child = Arc::clone(&run.child);
        self.running = Some(run);
        self.stop();
        for _ in 0..35 {
            let alive = child
                .lock()
                .is_ok_and(|mut c| matches!(c.try_wait(), Ok(None)));
            if !alive {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if let Ok(mut c) = child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// A core this window did not start may still be running: the app was
/// closed without stopping it, crashed, or was replaced by an update while
/// it ran. Our new core would see it and exit at once, and this window
/// would show the old one's state while the old one (perhaps without the
/// permissions a Mac gave the new version) kept the connection. Ask it to
/// stop and wait for it to go away. Returns a line for the log when there
/// was one.
async fn stop_stray_core() -> Option<String> {
    let version = version_id(env!("CARGO_PKG_VERSION"), "rust");
    let endpoint = Endpoint::core();
    let connect = || IpcClient::connect(&endpoint, &version, Duration::from_millis(700));
    let (mut client, _) = connect().await.ok()?;
    let _ = client.send(&Line::new("stop")).await;
    drop(client);
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if connect().await.is_err() {
            return Some(
                "[gui] stopped a DeskRust Remote core that was already running (left over \
                 from an earlier start or an older version)"
                    .into(),
            );
        }
    }
    Some(
        "[gui] WARNING: a DeskRust Remote core that was already running did not stop; \
         end it (on a Mac or Linux: pkill -f deskrust-remote-core) and press Start again"
            .into(),
    )
}

/// Connect to the core's IPC socket (it takes a moment to open), then
/// forward its events until it goes away.
async fn talk_to_core(
    mut from_gui: tokio::sync::mpsc::UnboundedReceiver<Line>,
    events: Sender<Event>,
    wake: Waker,
    stop_requested: Arc<std::sync::atomic::AtomicBool>,
) {
    let version = version_id(env!("CARGO_PKG_VERSION"), "rust");
    let endpoint = Endpoint::core();
    let mut client = None;
    for _ in 0..40 {
        if stop_requested.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        match IpcClient::connect(&endpoint, &version, Duration::from_secs(2)).await {
            Ok((c, _)) => {
                client = Some(c);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    let Some(mut client) = client else {
        let _ = events.send(Event::Log(
            "[gui] cannot reach the core over IPC; the status will not update".into(),
        ));
        wake();
        return;
    };
    loop {
        tokio::select! {
            line = client.recv() => match line {
                Ok(Some(line)) => {
                    if events.send(Event::Core(CoreEvent::from_line(&line))).is_err() {
                        return;
                    }
                    wake();
                }
                _ => return,
            },
            msg = from_gui.recv() => match msg {
                Some(line) => {
                    if client.send(&line).await.is_err() {
                        return;
                    }
                }
                None => return,
            },
        }
    }
}
