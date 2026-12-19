//! Notice when the network under a connection changes: Wi-Fi to another
//! network, a cable plugged in, a hotspot, a new address from DHCP.
//!
//! TCP alone notices this only when keep-alives stop arriving, seconds
//! later, and not at all when a better path appears. Here we ask the
//! operating system two things, with the standard library only and without
//! sending any packet:
//!
//! - Is the connection's local address still one of ours? Binding a UDP
//!   socket to it fails once the address is gone.
//! - Would the system still reach the peer from that address? "Connecting"
//!   a UDP socket only picks a route; it sends nothing.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::Duration;

/// How often [`path_lost`] looks.
pub const CHECK_EVERY: Duration = Duration::from_secs(1);

/// Whether `ip` is still assigned to this computer.
#[must_use]
pub fn is_local_address(ip: IpAddr) -> bool {
    UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok()
}

/// The local address the system would use to reach `dest`, or `None` when
/// it has no route there. Sends nothing.
#[must_use]
pub fn route_source(dest: IpAddr) -> Option<IpAddr> {
    let any: IpAddr = match dest {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    let socket = UdpSocket::bind(SocketAddr::new(any, 0)).ok()?;
    // The discard port: nothing is sent, only a route is chosen.
    socket.connect(SocketAddr::new(dest, 9)).ok()?;
    let ip = socket.local_addr().ok()?.ip();
    (!ip.is_unspecified()).then_some(ip)
}

/// Addresses we cannot check this way, so we never call them lost:
/// loopback, and IPv6 link-local, which needs an interface to bind.
fn unchecked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// Undo the IPv4-in-IPv6 form a dual-stack socket reports.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// Whether a connection from `local` to `peer` can still be the one the
/// system would use.
#[must_use]
pub fn still_on_path(local: IpAddr, peer: IpAddr) -> bool {
    let (local, peer) = (canonical(local), canonical(peer));
    if unchecked(local) || unchecked(peer) {
        return true;
    }
    is_local_address(local) && route_source(peer) == Some(local)
}

/// Whether `local` is still ours (loopback and link-local always are).
fn address_kept(local: IpAddr) -> bool {
    let local = canonical(local);
    unchecked(local) || is_local_address(local)
}

/// What [`path_lost`] watches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Watch {
    /// Only that our address still exists. For the server: a client may
    /// reach it on an address the system would not pick to answer from.
    Address,
    /// Also that the system would still reach the peer from our address,
    /// so a client moves to a better network (a cable, a hotspot) at once.
    /// When that is not true from the start (two links to one network),
    /// only the address is watched, or we would reconnect forever.
    Route,
}

/// Completes when the path from `local` to `peer` is lost; never, for a
/// connection that is not over TCP (Bluetooth) or whose addresses are
/// unknown.
pub async fn path_lost(addrs: Option<(SocketAddr, SocketAddr)>, watch: Watch) {
    let Some((local, peer)) = addrs else {
        return std::future::pending().await;
    };
    let (local, peer) = (local.ip(), peer.ip());
    let route = watch == Watch::Route && still_on_path(local, peer);
    let mut tick = tokio::time::interval(CHECK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let kept = if route {
            still_on_path(local, peer)
        } else {
            address_kept(local)
        };
        if !kept {
            return;
        }
    }
}

/// How often [`route_changed`] looks.
pub const ROUTE_CHECK_EVERY: Duration = Duration::from_millis(250);

/// Completes when the address this computer would use to reach `peer`
/// changes: a Wi-Fi joined, a cable plugged in, an address given. A
/// client waiting to retry tries again at once instead of waiting.
pub async fn route_changed(peer: IpAddr) {
    let start = route_source(peer);
    let mut tick = tokio::time::interval(ROUTE_CHECK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tick.tick().await;
        if route_source(peer) != start {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_is_never_lost() {
        let lo: IpAddr = Ipv4Addr::LOCALHOST.into();
        assert!(still_on_path(lo, lo));
        assert!(still_on_path(
            Ipv6Addr::LOCALHOST.into(),
            Ipv6Addr::LOCALHOST.into()
        ));
        let mapped: IpAddr = Ipv4Addr::LOCALHOST.to_ipv6_mapped().into();
        assert!(still_on_path(mapped, mapped));
    }

    #[test]
    fn an_address_we_do_not_have_is_lost() {
        // TEST-NET-2: never assigned to a real computer.
        let gone: IpAddr = Ipv4Addr::new(198, 51, 100, 77).into();
        assert!(!is_local_address(gone));
        assert!(!still_on_path(gone, Ipv4Addr::new(198, 51, 100, 1).into()));
    }

    #[test]
    fn our_own_route_is_kept() {
        // Whatever this machine uses to reach the outside, if anything,
        // is one of its addresses, and a connection from it is on path.
        let dest: IpAddr = Ipv4Addr::new(192, 0, 2, 1).into();
        if let Some(src) = route_source(dest) {
            assert!(is_local_address(src));
            assert!(still_on_path(src, dest));
        }
    }

    #[test]
    fn link_local_is_not_checked() {
        let ll: IpAddr = "fe80::1".parse().unwrap();
        assert!(still_on_path(ll, "fe80::2".parse().unwrap()));
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_address_ends_the_watch() {
        let local = SocketAddr::new(Ipv4Addr::new(198, 51, 100, 77).into(), 5000);
        let peer = SocketAddr::new(Ipv4Addr::new(198, 51, 100, 1).into(), 24800);
        for watch in [Watch::Address, Watch::Route] {
            tokio::time::timeout(
                Duration::from_secs(5),
                path_lost(Some((local, peer)), watch),
            )
            .await
            .expect("the watch should end");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_live_loopback_connection_is_kept() {
        let local = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 5000);
        let peer = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 24800);
        for watch in [Watch::Address, Watch::Route] {
            assert!(
                tokio::time::timeout(
                    Duration::from_secs(5),
                    path_lost(Some((local, peer)), watch)
                )
                .await
                .is_err()
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_unknown_address_is_watched_forever() {
        assert!(
            tokio::time::timeout(Duration::from_secs(5), path_lost(None, Watch::Route))
                .await
                .is_err()
        );
    }
}
