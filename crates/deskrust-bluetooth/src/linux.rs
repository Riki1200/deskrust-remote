//! Linux: BlueZ over D-Bus, with zbus (pure Rust).
//!
//! We never open Bluetooth sockets ourselves. We register a profile for
//! [`SERVICE_UUID`] with BlueZ's `ProfileManager1`; as a server, BlueZ
//! publishes the SDP record and listens; as a client, `Device1.ConnectProfile`
//! makes it find the record and connect. Either way BlueZ calls our
//! `Profile1.NewConnection` with the connected socket.

use crate::{Device, SERVICE_NAME, SERVICE_UUID};
use deskrust_net::{BoxIo, Peer};
use std::collections::HashMap;
use std::io;
use std::os::fd::OwnedFd;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

const BLUEZ: &str = "org.bluez";
const PROFILE_PATH: &str = "/org/deskrust/remote/bluetooth";
/// Time for BlueZ to find the service and connect.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// Our `org.bluez.Profile1`: BlueZ hands each connection here.
struct Profile {
    connections: mpsc::UnboundedSender<(OwnedFd, String)>,
}

#[zbus::interface(name = "org.bluez.Profile1")]
impl Profile {
    fn release(&self) {
        log::debug!("BlueZ released the Bluetooth profile");
    }

    fn new_connection(
        &self,
        device: ObjectPath<'_>,
        fd: zbus::zvariant::OwnedFd,
        _properties: HashMap<String, OwnedValue>,
    ) {
        let _ = self
            .connections
            .send((fd.into(), address_of(device.as_str())));
    }

    fn request_disconnection(&self, device: ObjectPath<'_>) {
        log::debug!("BlueZ asks to disconnect {}", address_of(device.as_str()));
    }
}

/// `/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF` → `AA:BB:CC:DD:EE:FF`.
fn address_of(path: &str) -> String {
    path.rsplit('/')
        .next()
        .and_then(|last| last.strip_prefix("dev_"))
        .map_or_else(|| path.to_owned(), |a| a.replace('_', ":"))
}

/// A zbus error as the user should read it.
fn error(e: zbus::Error) -> io::Error {
    let text = e.to_string();
    let (kind, message) = if text.contains("ServiceUnknown") || text.contains("NameHasNoOwner") {
        (
            io::ErrorKind::NotFound,
            "Bluetooth is not available: the bluetooth service is not running".to_owned(),
        )
    } else if text.contains("NotReady") {
        (io::ErrorKind::NotConnected, "Bluetooth is off".to_owned())
    } else if text.contains("AccessDenied") {
        (
            io::ErrorKind::PermissionDenied,
            format!("Bluetooth access denied: {text}"),
        )
    } else {
        (io::ErrorKind::Other, format!("Bluetooth: {text}"))
    };
    io::Error::new(kind, message)
}

/// Register our profile in `role` ("client" or "server") on a new
/// connection to the system bus. BlueZ drops the registration when that
/// connection closes.
async fn register(
    role: &str,
) -> io::Result<(zbus::Connection, mpsc::UnboundedReceiver<(OwnedFd, String)>)> {
    let conn = zbus::Connection::system().await.map_err(error)?;
    let (connections, rx) = mpsc::unbounded_channel();
    conn.object_server()
        .at(PROFILE_PATH, Profile { connections })
        .await
        .map_err(error)?;
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("Name", Value::from(SERVICE_NAME));
    options.insert("Role", Value::from(role));
    // Paired computers only; no extra "allow?" prompt for each connection.
    options.insert("RequireAuthentication", Value::from(true));
    options.insert("RequireAuthorization", Value::from(false));
    options.insert("AutoConnect", Value::from(false));
    let path = ObjectPath::try_from(PROFILE_PATH).map_err(|e| error(e.into()))?;
    conn.call_method(
        Some(BLUEZ),
        "/org/bluez",
        Some("org.bluez.ProfileManager1"),
        "RegisterProfile",
        &(path, SERVICE_UUID, options),
    )
    .await
    .map_err(error)?;
    Ok((conn, rx))
}

/// A connected RFCOMM socket as an async stream.
fn stream(fd: OwnedFd, keep: zbus::Connection) -> io::Result<BoxIo> {
    // Any stream socket reads and writes the same way; std's UnixStream is
    // only the wrapper that lets Tokio poll it.
    let socket = std::os::unix::net::UnixStream::from(fd);
    socket.set_nonblocking(true)?;
    Ok(Box::new(Held {
        io: tokio::net::UnixStream::from_std(socket)?,
        _registration: keep,
    }))
}

/// A stream that keeps the profile registered while it lives.
struct Held {
    io: tokio::net::UnixStream,
    _registration: zbus::Connection,
}

impl AsyncRead for Held {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_read(cx, buf)
    }
}

impl AsyncWrite for Held {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

async fn objects(conn: &zbus::Connection) -> io::Result<Objects> {
    let reply = conn
        .call_method(
            Some(BLUEZ),
            "/",
            Some("org.freedesktop.DBus.ObjectManager"),
            "GetManagedObjects",
            &(),
        )
        .await
        .map_err(error)?;
    reply.body().deserialize().map_err(error)
}

fn text(props: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(|v| v.downcast_ref::<&str>().ok())
        .map(str::to_owned)
}

fn flag(props: &HashMap<String, OwnedValue>, key: &str) -> bool {
    props
        .get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(false)
}

/// Fail unless some adapter is present and on.
fn check_powered(objects: &Objects) -> io::Result<()> {
    let adapters: Vec<_> = objects
        .values()
        .filter_map(|ifaces| ifaces.get("org.bluez.Adapter1"))
        .collect();
    if adapters.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "this computer has no Bluetooth adapter",
        ));
    }
    if !adapters.iter().any(|a| flag(a, "Powered")) {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "Bluetooth is off",
        ));
    }
    Ok(())
}

pub(crate) async fn paired_devices() -> io::Result<Vec<Device>> {
    let conn = zbus::Connection::system().await.map_err(error)?;
    let objects = objects(&conn).await?;
    check_powered(&objects)?;
    Ok(objects
        .values()
        .filter_map(|ifaces| ifaces.get("org.bluez.Device1"))
        .filter(|d| flag(d, "Paired") || flag(d, "Bonded"))
        .filter_map(|d| {
            let address = crate::normalize_address(&text(d, "Address")?)?;
            let name = text(d, "Alias")
                .or_else(|| text(d, "Name"))
                .unwrap_or_else(|| address.clone());
            Some(Device {
                address,
                name,
                connected: flag(d, "Connected"),
            })
        })
        .collect())
}

pub(crate) async fn dial(address: &str) -> io::Result<BoxIo> {
    let (conn, mut connections) = register("client").await?;
    let objects = objects(&conn).await?;
    check_powered(&objects)?;
    let device = objects
        .iter()
        .find(|(_, ifaces)| {
            ifaces
                .get("org.bluez.Device1")
                .and_then(|d| text(d, "Address"))
                .and_then(|a| crate::normalize_address(&a))
                .is_some_and(|a| a == address)
        })
        .map(|(path, _)| path.clone())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{address} is not paired with this computer"),
            )
        })?;
    let proxy = zbus::Proxy::new(&conn, BLUEZ, device, "org.bluez.Device1")
        .await
        .map_err(error)?;
    let connect = async {
        let _: () = proxy
            .call("ConnectProfile", &(SERVICE_UUID,))
            .await
            .map_err(error)?;
        connections
            .recv()
            .await
            .ok_or_else(|| io::Error::other("BlueZ closed the profile"))
    };
    let (fd, _) = tokio::time::timeout(CONNECT_TIMEOUT, connect)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Bluetooth connection timed out"))??;
    stream(fd, conn)
}

pub(crate) struct Serving {
    task: tokio::task::JoinHandle<()>,
    conn: zbus::Connection,
    /// The Bluetooth service's bus name when we registered; a new one
    /// means it restarted and forgot the profile.
    owner: String,
}

/// The unique bus name of the Bluetooth service now.
async fn bluez_owner(conn: &zbus::Connection) -> io::Result<String> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &(BLUEZ,),
        )
        .await
        .map_err(error)?;
    reply.body().deserialize::<String>().map_err(error)
}

impl Serving {
    pub(crate) async fn check(&self) -> io::Result<()> {
        if self.task.is_finished() {
            return Err(io::Error::other("the Bluetooth service stopped"));
        }
        if bluez_owner(&self.conn).await? != self.owner {
            return Err(io::Error::other("the bluetooth service restarted"));
        }
        check_powered(&objects(&self.conn).await?)
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        // Ending the task closes the D-Bus connection, and BlueZ then
        // withdraws the service.
        self.task.abort();
    }
}

pub(crate) async fn serve(incoming: mpsc::UnboundedSender<(BoxIo, Peer)>) -> io::Result<Serving> {
    let (conn, mut connections) = register("server").await?;
    check_powered(&objects(&conn).await?)?;
    let owner = bluez_owner(&conn).await?;
    log::info!("accepting clients over Bluetooth");
    let held = conn.clone();
    let task = tokio::spawn(async move {
        while let Some((fd, address)) = connections.recv().await {
            log::info!("Bluetooth connection from {address}");
            match stream(fd, conn.clone()) {
                Ok(io) => {
                    if incoming.send((io, Peer::Bluetooth(address))).is_err() {
                        break;
                    }
                }
                Err(e) => log::warn!("Bluetooth connection from {address}: {e}"),
            }
        }
    });
    Ok(Serving {
        task,
        conn: held,
        owner,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_from_object_paths() {
        assert_eq!(
            address_of("/org/bluez/hci0/dev_AA_BB_CC_DD_EE_FF"),
            "AA:BB:CC:DD:EE:FF"
        );
        assert_eq!(address_of("/org/bluez/hci0"), "/org/bluez/hci0");
    }
}
