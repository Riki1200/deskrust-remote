//! `deskrust-remote-core`: the process the GUI starts, in server or client mode.
//! Same command line, settings file, IPC socket and log format as the C++
//! core, so the current Qt GUI can drive it.

mod args;
mod logger;
mod remote;
mod screens;

use args::{Command, Mode};
use deskrust_client::{ClientOptions, Notifier, ScrollSettings, SessionConfig, run_client};
use deskrust_config::Settings;
use deskrust_ipc::{CoreEvent, Endpoint, IpcServer, ServerOptions, reply, version_id};
use deskrust_net::{ClientSecurity, Identity, ServerSecurity};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

/// C++ `ExitCodes.h`.
const EXIT_FAILED: u8 = 1;
const EXIT_ARGS: u8 = 3;
const EXIT_CONFIG: u8 = 4;
const EXIT_DUPLICATE: u8 = 5;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    let command = match args::parse(std::env::args_os().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            println!("{e}\n\n{}", args::HELP);
            return ExitCode::from(EXIT_ARGS);
        }
    };
    let (mode, settings_path, new_instance, dry_run) = match command {
        Command::Help => {
            print!("{}", args::HELP);
            return ExitCode::SUCCESS;
        }
        Command::Version => {
            let (major, minor) = (
                deskrust_protocol::hello::PROTOCOL_MAJOR,
                deskrust_protocol::hello::PROTOCOL_MINOR,
            );
            println!("deskrust-remote-core v{VERSION} (Rust), protocol v{major}.{minor}");
            return ExitCode::SUCCESS;
        }
        Command::Run {
            mode,
            settings,
            new_instance,
            dry_run,
        } => (mode, settings, new_instance, dry_run),
    };

    let settings = match &settings_path {
        Some(p) => Settings::load(p),
        None => Settings::load_default(),
    };
    let settings = match settings {
        Ok(s) => s,
        Err(e) => {
            eprintln!("cannot read the settings file: {e}");
            return ExitCode::from(EXIT_CONFIG);
        }
    };
    let level = settings
        .value("log/level")
        .map_or(log::LevelFilter::Info, |v| {
            logger::level_from_setting(&v.as_string())
        });
    let log_file = settings
        .value("log/toFile")
        .is_some_and(|v| v.as_bool())
        .then(|| {
            settings
                .value("log/file")
                .map(|v| std::path::PathBuf::from(v.as_string()))
        })
        .flatten();
    logger::init(level, log_file.as_deref());
    log::info!("deskrust-remote-core {VERSION} (Rust) starting in {mode:?} mode");
    if let Some(p) = settings.path() {
        log::debug!("settings file: {}", p.display());
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log::error!("cannot start the runtime: {e}");
            return ExitCode::from(EXIT_FAILED);
        }
    };
    let code = runtime.block_on(run(mode, settings, new_instance, dry_run));
    // Portal and EI threads end with the runtime.
    runtime.shutdown_timeout(Duration::from_secs(2));
    ExitCode::from(code)
}

async fn run(mode: Mode, settings: Settings, new_instance: bool, dry_run: bool) -> u8 {
    // The IPC socket doubles as the single-instance check (C++ uses a
    // shared memory segment).
    let ipc = match IpcServer::bind(
        Endpoint::core(),
        ServerOptions::new(version_id(VERSION, "rust")),
    )
    .await
    {
        Ok(pair) => Some(pair),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && !new_instance => {
            log::warn!("an instance of deskrust-remote-core is already running");
            return EXIT_DUPLICATE;
        }
        Err(e) => {
            log::error!("core ipc server failed to listen: {e}");
            None
        }
    };
    let (ipc, mut requests) = match ipc {
        Some((server, requests)) => (Some(Arc::new(server)), Some(requests)),
        None => (None, None),
    };
    let notify: Notifier = match &ipc {
        Some(server) => {
            let server = Arc::clone(server);
            Arc::new(move |event: CoreEvent| server.broadcast(&event.to_line()))
        }
        None => deskrust_client::no_notifier(),
    };

    let remote_host = Arc::new(remote::RemoteHost::default());
    let remote_task = tokio::spawn(remote::run(
        settings.clone(),
        dry_run,
        Arc::clone(&notify),
        Arc::clone(&remote_host),
    ));

    let stop_requested = {
        let ipc = ipc.clone();
        let remote_host = Arc::clone(&remote_host);
        async move {
            let Some(requests) = requests.as_mut() else {
                return std::future::pending().await;
            };
            while let Some(req) = requests.recv().await {
                if req.line.command == "stop" {
                    log::info!("stop requested by the GUI");
                    if let Some(ipc) = &ipc {
                        ipc.send_to(req.client, &reply::ok());
                    }
                    return;
                }
                if req.line.command == "stopRemote" {
                    log::info!("remote control: the GUI asked to stop the viewer");
                    remote_host.stop_viewing();
                    if let Some(ipc) = &ipc {
                        ipc.send_to(req.client, &reply::ok());
                    }
                    continue;
                }
                log::warn!("core ipc server got unknown command: {}", req.line.command);
            }
            std::future::pending::<()>().await;
        }
    };

    let work = async {
        match mode {
            Mode::Client => client_mode(&settings, dry_run, &notify).await,
            Mode::Server => server_mode(&settings, dry_run, &notify).await,
        }
    };

    let code = tokio::select! {
        code = work => code,
        () = stop_requested => 0,
        () = shutdown_signal() => {
            log::info!("terminating");
            0
        }
    };
    remote_task.abort();
    notify(CoreEvent::Bye);
    // Let the bye reach the GUI before the socket closes.
    tokio::time::sleep(Duration::from_millis(100)).await;
    code
}

#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) else {
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}

#[cfg(not(unix))]
async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}

/// The client's Bluetooth fallback, when it is on and has a server.
fn bluetooth_fallback(settings: &Settings) -> Option<Arc<dyn deskrust_net::Dialer>> {
    let bt = settings.bluetooth();
    if !bt.enabled {
        return None;
    }
    if !deskrust_bluetooth::supported() {
        log::warn!("Bluetooth is not supported on this system");
        return None;
    }
    if bt.server.trim().is_empty() {
        log::warn!("Bluetooth is on but no server is chosen for it");
        return None;
    }
    match deskrust_bluetooth::BluetoothDialer::new(&bt.server, &bt.server_name) {
        Ok(dialer) => {
            log::info!("if the network fails: Bluetooth to {}", dialer.address());
            Some(Arc::new(dialer))
        }
        Err(e) => {
            log::warn!("{e}");
            None
        }
    }
}

/// How often the server checks Bluetooth while it accepts clients over it,
/// or retries while it cannot.
const BLUETOOTH_CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// Keeps the Bluetooth service going while it lives: stops it when dropped.
struct BluetoothServer(tokio::task::JoinHandle<()>);

impl Drop for BluetoothServer {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Server: accept clients over Bluetooth too, when it is on. Bluetooth is
/// followed as it changes: turned off, back on, or the system's Bluetooth
/// service restarted. A failure is only a warning: the network keeps
/// working.
fn bluetooth_server(
    settings: &Settings,
) -> (
    Option<BluetoothServer>,
    Option<deskrust_server::ExtraIncoming>,
) {
    if !settings.bluetooth().enabled {
        return (None, None);
    }
    if !deskrust_bluetooth::supported() {
        log::warn!("Bluetooth is not supported on this system");
        return (None, None);
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let task = tokio::spawn(keep_serving_bluetooth(tx));
    (Some(BluetoothServer(task)), Some(rx))
}

async fn keep_serving_bluetooth(
    tx: tokio::sync::mpsc::UnboundedSender<(deskrust_net::BoxIo, deskrust_net::Peer)>,
) {
    let mut serving: Option<deskrust_bluetooth::Serving> = None;
    // The last problem logged, so a lasting one is logged once.
    let mut problem: Option<String> = None;
    loop {
        let result = match &serving {
            Some(s) => s.check().await,
            None => match deskrust_bluetooth::serve(tx.clone()).await {
                Ok(s) => {
                    if problem.take().is_some() {
                        log::info!("Bluetooth is back: accepting clients over it again");
                    }
                    serving = Some(s);
                    Ok(())
                }
                Err(e) => Err(e),
            },
        };
        if let Err(e) = result {
            if serving.take().is_some() {
                log::warn!("stopped accepting clients over Bluetooth: {e}");
            }
            let text = e.to_string();
            if problem.as_deref() != Some(text.as_str()) {
                log::warn!(
                    "not accepting clients over Bluetooth: {text}; trying again when it changes"
                );
                problem = Some(text);
            }
        }
        if tx.is_closed() {
            return;
        }
        tokio::time::sleep(BLUETOOTH_CHECK_EVERY).await;
    }
}

async fn client_mode(settings: &Settings, dry_run: bool, notify: &Notifier) -> u8 {
    let core = settings.core();
    let client = settings.client();
    let sec = settings.security();
    if client.remote_host.trim().is_empty() {
        log::error!("no server address: set it in the GUI (client/remoteHost)");
        return EXIT_CONFIG;
    }

    let security = if sec.tls_enabled {
        match Identity::load_or_generate(&sec.certificate) {
            Ok(identity) => {
                log::info!("local fingerprint: {}", identity.fingerprint().to_hex(true));
                ClientSecurity::Tls {
                    identity: Arc::new(identity),
                    trusted_servers: sec.trusted_servers,
                }
            }
            Err(e) => {
                log::error!("cannot load or create {}: {e}", sec.certificate.display());
                return EXIT_CONFIG;
            }
        }
    } else {
        log::warn!("TLS is disabled: input and clipboard travel unencrypted");
        ClientSecurity::PlainText
    };

    let options = ClientOptions {
        server: client.remote_host.clone(),
        port: core.port,
        security,
        session: SessionConfig {
            name: settings.computer_name(),
            scroll: ScrollSettings {
                invert_x: client.invert_x_scroll,
                invert_y: client.invert_y_scroll,
                x_scale: client.x_scroll_scale,
                y_scale: client.y_scroll_scale,
            },
            hello_timeout: Duration::from_secs(30),
            keyboard: deskrust_client::KeyboardSettings {
                own_layout: client.own_keyboard_layout,
                // This Mac's own Modifier Keys settings, read now: a change
                // there applies from the next start.
                mac: deskrust_client::MacModifiers::from_setting(
                    &client.mac_modifiers,
                    &deskrust_platform::mac_modifier_settings(),
                ),
            },
        },
        dynamic_retry: client.dynamic_connection_retry,
        connect_timeout: Duration::from_secs(15),
        fallback: bluetooth_fallback(settings),
        network_probe: deskrust_client::NETWORK_PROBE_EVERY,
    };
    log::info!("computer name: {}", options.session.name);

    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    if !dry_run && screens::asks_permission() {
        notify(CoreEvent::WaitingForPermission);
    }
    let mut screen = match screens::open_client_screen(settings, events_tx, dry_run).await {
        Ok(screen) => screen,
        Err(e) => {
            log::error!("{e}");
            return EXIT_FAILED;
        }
    };
    run_client(&options, screen.as_mut(), &mut events, notify).await;
    0
}

async fn server_mode(settings: &Settings, dry_run: bool, notify: &Notifier) -> u8 {
    let core = settings.core();
    let server = settings.server();
    let sec = settings.security();
    let Some(path) = settings.server_config_file() else {
        log::error!("no configuration path provided");
        return EXIT_CONFIG;
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => {
            log::error!("cannot open configuration \"{}\": {e}", path.display());
            return EXIT_CONFIG;
        }
    };
    let config = match deskrust_config::ServerConfig::parse(&text, settings) {
        Ok(c) => c,
        Err(e) => {
            log::error!("{}: {e}", path.display());
            return EXIT_CONFIG;
        }
    };
    for warning in &config.warnings {
        log::warn!("{warning}");
    }
    let name = settings.computer_name();
    if !config.is_screen(&name) {
        log::error!("this computer, \"{name}\", is not in the server layout; add it in the GUI");
        return EXIT_CONFIG;
    }

    let security = if sec.tls_enabled {
        match Identity::load_or_generate(&sec.certificate) {
            Ok(identity) => {
                let identity = Arc::new(identity);
                log::info!("local fingerprint: {}", identity.fingerprint().to_hex(true));
                if sec.check_peer_fingerprints {
                    ServerSecurity::PeerAuth {
                        identity,
                        trusted_clients: sec.trusted_clients,
                    }
                } else {
                    ServerSecurity::Encrypted { identity }
                }
            }
            Err(e) => {
                log::error!("cannot load or create {}: {e}", sec.certificate.display());
                return EXIT_CONFIG;
            }
        }
    } else {
        log::warn!("TLS is disabled: input and clipboard travel unencrypted");
        ServerSecurity::PlainText
    };
    let ip: std::net::IpAddr = if core.interface.trim().is_empty() {
        std::net::Ipv4Addr::UNSPECIFIED.into()
    } else if let Ok(ip) = core.interface.trim().parse() {
        ip
    } else {
        log::error!("invalid interface address \"{}\"", core.interface);
        return EXIT_CONFIG;
    };
    let options = deskrust_server::ServerOptions {
        address: (ip, core.port).into(),
        security,
        protocol: server.protocol,
        handshake_timeout: Duration::from_secs(30),
    };

    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    if !dry_run && screens::asks_permission() {
        notify(CoreEvent::WaitingForPermission);
    }
    let screen = match screens::open_server_screen(tx, dry_run).await {
        Ok(s) => s,
        Err(e) => {
            log::error!("{e}");
            return EXIT_FAILED;
        }
    };
    log::info!("computer name: {name}");
    let notify: deskrust_server::Notifier = Arc::clone(notify);
    let (_bluetooth, extra) = bluetooth_server(settings);
    match deskrust_server::run_server_with(config, &name, screen, rx, options, extra, notify).await
    {
        Ok(()) => 0,
        Err(e) => {
            log::error!("server failed: {e}");
            EXIT_FAILED
        }
    }
}
