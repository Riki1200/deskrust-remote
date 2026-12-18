//! Drive the libei screen against a real GNOME compositor, through mutter's
//! own RemoteDesktop D-Bus API (no portal dialog), and watch the result from
//! an X window on that compositor's Xwayland.
//!
//! For a throwaway headless mutter only: it moves the pointer and types.
//! Needs DBUS_SESSION_BUS_ADDRESS of that mutter, and DISPLAY/XAUTHORITY of
//! its Xwayland.
#[cfg(all(unix, not(target_os = "macos"), feature = "wayland", feature = "x11"))]
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    use ashpd::zbus;
    use ashpd::zvariant::{OwnedFd, OwnedObjectPath, Value};
    use deskflow_platform::ClientScreen as _;
    use deskflow_platform::ei::EiScreen;
    use std::collections::HashMap;
    use std::time::Duration;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{ConnectionExt as _, CreateWindowAux, EventMask, WindowClass};

    // An X window over the whole screen, to see where the pointer goes.
    let (x, screen_no) = x11rb::rust_connection::RustConnection::connect(None)?;
    let screen = &x.setup().roots[screen_no];
    let win = x.generate_id()?;
    x.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        win,
        screen.root,
        0,
        0,
        screen.width_in_pixels,
        screen.height_in_pixels,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().override_redirect(1).event_mask(
            EventMask::POINTER_MOTION | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE,
        ),
    )?;
    x.map_window(win)?;
    x.flush()?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    let bus = zbus::Connection::session().await?;
    let rd = zbus::Proxy::new(
        &bus,
        "org.gnome.Mutter.RemoteDesktop",
        "/org/gnome/Mutter/RemoteDesktop",
        "org.gnome.Mutter.RemoteDesktop",
    )
    .await?;
    let path: OwnedObjectPath = rd.call("CreateSession", &()).await?;
    println!("session {path}");
    let session = zbus::Proxy::new(
        &bus,
        "org.gnome.Mutter.RemoteDesktop",
        path,
        "org.gnome.Mutter.RemoteDesktop.Session",
    )
    .await?;
    let mut options: HashMap<&str, Value<'_>> = HashMap::new();
    options.insert("device-types", Value::U32(3));
    let fd: OwnedFd = session.call("ConnectToEIS", &(options,)).await?;
    session.call::<_, _, ()>("Start", &()).await?;
    let fd: std::os::fd::OwnedFd = fd.into();
    let socket = std::os::unix::net::UnixStream::from(fd);

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ei = EiScreen::from_socket(socket, tx).await?;
    let ready = ei.wait_ready(Duration::from_secs(5)).await;
    println!("ei ready: {ready}, shape {:?}", ei.shape());

    ei.enter(0);
    for (px, py) in [(100, 200), (900, 600)] {
        ei.mouse_move(px, py);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    ei.mouse_down(1);
    ei.mouse_up(1);
    tokio::time::sleep(Duration::from_millis(300)).await;

    x.flush()?;
    let mut seen = Vec::new();
    while let Some(e) = x.poll_for_event()? {
        match e {
            Event::MotionNotify(m) => seen.push(format!("motion {},{}", m.root_x, m.root_y)),
            Event::ButtonPress(b) => seen.push(format!("press {}", b.detail)),
            Event::ButtonRelease(b) => seen.push(format!("release {}", b.detail)),
            _ => {}
        }
    }
    seen.dedup();
    println!("X saw: {seen:?}");
    let _ = session.call::<_, _, ()>("Stop", &()).await;
    Ok(())
}

#[cfg(not(all(unix, not(target_os = "macos"), feature = "wayland", feature = "x11")))]
fn main() {}
