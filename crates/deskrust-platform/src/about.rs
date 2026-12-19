//! What this computer says about itself to the other DeskRust Remote:
//! system and version, desktop, monitors, battery, and for each connection
//! how it is attached (Wi-Fi, cable, Bluetooth...).
//!
//! Linux and the BSDs read files (`/etc/os-release`, `/proc/net`,
//! `/sys/class`); macOS asks its own tools (`ifconfig`, `networksetup`,
//! `pmset`) and CoreGraphics; Windows asks its API. Everything here is
//! slow enough (a few ms, more on macOS) to call off the async threads.

use deskrust_protocol::about::{About, Battery, Link, Monitor, System};
use std::net::IpAddr;

/// This computer, without a link (that belongs to a connection).
#[must_use]
pub fn this_computer() -> About {
    let screens = imp::screens();
    let monitors = match u16::try_from(screens.len()) {
        Ok(n) if n > 0 => n,
        _ => imp::monitors(),
    };
    About {
        name: String::new(),
        app: env!("CARGO_PKG_VERSION").to_owned(),
        system: System::this(),
        os: imp::os_name(),
        arch: std::env::consts::ARCH.to_owned(),
        desktop: imp::desktop(),
        link: Link::Unknown,
        interface: String::new(),
        battery: imp::battery(),
        monitors,
        width: 0,
        height: 0,
        screens,
        keyboard: imp::keyboard_layout(),
        typing: String::new(),
    }
}

/// The layout's name in an XKB keymap as text (`name[Group1]="…";`), as
/// the Wayland compositor hands it over.
#[must_use]
pub fn xkb_layout_name(keymap: &str) -> Option<String> {
    keymap.lines().find_map(|line| {
        let line = line.trim();
        let rest = line
            .strip_prefix("name[")
            .filter(|r| r.to_ascii_lowercase().starts_with("group1]"))?;
        let (_, value) = rest.split_once('=')?;
        let name = value.trim().trim_end_matches(';').trim().trim_matches('"');
        (!name.is_empty()).then(|| name.to_owned())
    })
}

/// How this computer reaches the other end of a connection whose local
/// address is `local`, and the interface's name.
#[must_use]
pub fn link_of(local: IpAddr) -> (Link, String) {
    let local = match local {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(local, IpAddr::V4),
        IpAddr::V4(_) => local,
    };
    if local.is_loopback() {
        return (Link::Loopback, String::new());
    }
    imp::link_of(local).unwrap_or_default()
}

/// The text parsers, kept apart from the system so every platform's are
/// tested on every platform.
#[allow(dead_code)]
mod parse {
    use super::{Battery, Link};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    /// `com.apple.keylayout.Spanish-ISO` as `Spanish ISO`.
    pub(super) fn mac_layout(id: &str) -> Option<String> {
        let id = id.trim();
        let name = id.rsplit('.').next().unwrap_or(id).replace(['-', '_'], " ");
        (!name.trim().is_empty()).then(|| name.trim().to_owned())
    }

    /// `PRETTY_NAME` from an os-release file.
    pub(super) fn os_release(text: &str) -> Option<String> {
        let mut name = None;
        let mut pretty = None;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim().trim_matches('"').trim_matches('\'').to_owned();
            match k.trim() {
                "PRETTY_NAME" => pretty = Some(v),
                "NAME" => name = Some(v),
                _ => {}
            }
        }
        pretty.or(name).filter(|s| !s.is_empty())
    }

    /// The interface whose subnet holds `ip`, from `/proc/net/route`.
    /// The default route is skipped: it says where packets go, not which
    /// interface owns the address.
    pub(super) fn route_v4(route: &str, ip: Ipv4Addr) -> Option<String> {
        let ip = u32::from_ne_bytes(ip.octets());
        let mut best: Option<(u32, &str)> = None;
        for line in route.lines().skip(1) {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 8 {
                continue;
            }
            let (Ok(dest), Ok(mask)) =
                (u32::from_str_radix(f[1], 16), u32::from_str_radix(f[7], 16))
            else {
                continue;
            };
            if mask == 0 || ip & mask != dest & mask {
                continue;
            }
            let len = mask.count_ones();
            if best.is_none_or(|(l, _)| len > l) {
                best = Some((len, f[0]));
            }
        }
        best.map(|(_, name)| name.to_owned())
    }

    /// The interface holding `ip`, from `/proc/net/if_inet6`.
    pub(super) fn if_inet6(text: &str, ip: Ipv6Addr) -> Option<String> {
        let want = ip.octets();
        text.lines().find_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            let hex = f.first()?;
            if hex.len() != 32 {
                return None;
            }
            let mut bytes = [0u8; 16];
            for (i, b) in bytes.iter_mut().enumerate() {
                *b = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
            }
            (bytes == want).then(|| f.last().map(|s| (*s).to_owned()))?
        })
    }

    /// What a Linux interface is, from its name and driver alone.
    pub(super) fn linux_kind(name: &str, wireless: bool, driver: &str, has_device: bool) -> Link {
        const USB: [&str; 6] = [
            "rndis_host",
            "cdc_ether",
            "cdc_ncm",
            "ipheth",
            "cdc_mbim",
            "qmi_wwan",
        ];
        const TUNNELS: [&str; 9] = [
            "tun",
            "tap",
            "wg",
            "tailscale",
            "ppp",
            "zt",
            "nordlynx",
            "proton",
            "utun",
        ];
        if name == "lo" {
            Link::Loopback
        } else if wireless {
            Link::WiFi
        } else if USB.contains(&driver) {
            Link::Usb
        } else if name.starts_with("bnep") {
            Link::Bluetooth
        } else if TUNNELS.iter().any(|t| name.starts_with(t)) {
            Link::Vpn
        } else if has_device {
            Link::Ethernet
        } else {
            Link::Unknown
        }
    }

    /// The interface holding `ip` in `ifconfig`'s output (macOS, BSD).
    pub(super) fn ifconfig(text: &str, ip: IpAddr) -> Option<String> {
        let mut current = "";
        for line in text.lines() {
            if !line.starts_with(char::is_whitespace) {
                current = line.split(':').next().unwrap_or("");
                continue;
            }
            let mut words = line.split_whitespace();
            let (Some("inet" | "inet6"), Some(addr)) = (words.next(), words.next()) else {
                continue;
            };
            let addr = addr.split('%').next().unwrap_or(addr);
            if addr.parse::<IpAddr>().ok() == Some(ip) && !current.is_empty() {
                return Some(current.to_owned());
            }
        }
        None
    }

    /// `networksetup -listallhardwareports`: the port name of a device.
    pub(super) fn hardware_port(text: &str, device: &str) -> Option<String> {
        let mut port = None;
        for line in text.lines() {
            if let Some(p) = line.strip_prefix("Hardware Port: ") {
                port = Some(p.trim());
            } else if line
                .strip_prefix("Device: ")
                .is_some_and(|d| d.trim() == device)
            {
                return port.map(str::to_owned);
            }
        }
        None
    }

    /// What a macOS interface is, from its BSD name and port name.
    pub(super) fn mac_kind(device: &str, port: &str) -> Link {
        let port = port.to_ascii_lowercase();
        if device.starts_with("lo") {
            Link::Loopback
        } else if port.contains("wi-fi") || port.contains("airport") {
            Link::WiFi
        } else if port.contains("bluetooth") {
            Link::Bluetooth
        } else if port.contains("iphone") || port.contains("ipad") || port.contains("usb") {
            Link::Usb
        } else if port.contains("ethernet") || port.contains("lan") || port.contains("thunderbolt")
        {
            Link::Ethernet
        } else if ["utun", "ipsec", "ppp", "tun", "wg"]
            .iter()
            .any(|t| device.starts_with(t))
        {
            Link::Vpn
        } else if device.starts_with("en") {
            Link::Ethernet
        } else {
            Link::Unknown
        }
    }

    /// `pmset -g batt`; `None` without an internal battery.
    pub(super) fn pmset(text: &str) -> Option<Battery> {
        let line = text.lines().find(|l| l.contains("InternalBattery"))?;
        let percent = line
            .split(|c: char| c.is_whitespace() || c == ';')
            .find_map(|w| w.strip_suffix('%'))
            .and_then(|p| p.parse::<u8>().ok())?;
        let plugged = text.lines().next().is_some_and(|l| l.contains("AC Power"));
        let charging = line.contains("; charging");
        Some(Battery {
            percent: percent.min(100),
            charging,
            plugged: plugged || charging,
        })
    }

    /// `macOS 26.1` from `SystemVersion.plist`.
    pub(super) fn mac_version(plist: &str) -> Option<String> {
        let after = plist.split("<key>ProductVersion</key>").nth(1)?;
        let start = after.find("<string>")? + "<string>".len();
        let end = after[start..].find("</string>")? + start;
        Some(format!("macOS {}", after[start..end].trim()))
    }

    /// What a Windows adapter is, from its `IF_TYPE` and name.
    pub(super) fn windows_kind(if_type: u32, name: &str) -> Link {
        let lower = name.to_ascii_lowercase();
        if lower.contains("bluetooth") {
            return Link::Bluetooth;
        }
        if ["vpn", "tailscale", "wireguard", "zerotier", "openvpn"]
            .iter()
            .any(|t| lower.contains(t))
        {
            return Link::Vpn;
        }
        match if_type {
            71 => Link::WiFi,
            6 => Link::Ethernet,
            24 => Link::Loopback,
            23 | 53 | 131 => Link::Vpn,
            243 | 244 => Link::Usb,
            _ => Link::Unknown,
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use super::{Battery, Link, parse};
    use std::fs;
    use std::net::IpAddr;
    use std::path::Path;

    pub(super) fn os_name() -> String {
        // The host's file first, when running in a Flatpak sandbox.
        [
            "/run/host/os-release",
            "/etc/os-release",
            "/usr/lib/os-release",
            "/var/run/os-release",
        ]
        .iter()
        .find_map(|p| {
            fs::read_to_string(p)
                .ok()
                .and_then(|t| parse::os_release(&t))
        })
        .unwrap_or_else(|| std::env::consts::OS.to_owned())
    }

    pub(super) fn desktop() -> String {
        let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        // `ubuntu:GNOME` → `GNOME`.
        let desk = desk.rsplit(':').next().unwrap_or("").to_owned();
        let session = match std::env::var("XDG_SESSION_TYPE").as_deref() {
            Ok("wayland") => "Wayland",
            Ok("x11") => "X11",
            _ if std::env::var_os("WAYLAND_DISPLAY").is_some() => "Wayland",
            _ if std::env::var_os("DISPLAY").is_some() => "X11",
            _ => "",
        };
        match (desk.is_empty(), session.is_empty()) {
            (false, false) => format!("{desk} · {session}"),
            (false, true) => desk,
            (true, false) => session.to_owned(),
            (true, true) => String::new(),
        }
    }

    pub(super) fn battery() -> Option<Battery> {
        let dir = fs::read_dir("/sys/class/power_supply").ok()?;
        let mut battery = None;
        let mut mains = false;
        for entry in dir.flatten() {
            let p = entry.path();
            let read = |f: &str| {
                fs::read_to_string(p.join(f))
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default()
            };
            match read("type").as_str() {
                "Mains" | "USB" => mains |= read("online") == "1",
                // `scope=Device` is a mouse's or a keyboard's battery.
                "Battery" if read("scope") != "Device" => {
                    let Ok(percent) = read("capacity").parse::<u8>() else {
                        continue;
                    };
                    let status = read("status");
                    battery.get_or_insert(Battery {
                        percent: percent.min(100),
                        charging: status == "Charging",
                        plugged: status == "Charging" || status == "Full",
                    });
                }
                _ => {}
            }
        }
        battery.map(|mut b| {
            b.plugged |= mains;
            b
        })
    }

    /// No positions without the display server; the Wayland server screen
    /// gives its own.
    pub(super) fn screens() -> Vec<super::Monitor> {
        Vec::new()
    }

    /// The Wayland server screen reads it from the compositor's keymap.
    pub(super) fn keyboard_layout() -> String {
        String::new()
    }

    pub(super) fn monitors() -> u16 {
        let Ok(dir) = fs::read_dir("/sys/class/drm") else {
            return 0;
        };
        let on = dir
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains('-'))
            .filter(|e| {
                fs::read_to_string(e.path().join("status")).is_ok_and(|s| s.trim() == "connected")
            })
            .count();
        u16::try_from(on).unwrap_or(0)
    }

    pub(super) fn link_of(ip: IpAddr) -> Option<(Link, String)> {
        let name = match ip {
            IpAddr::V4(v4) => parse::route_v4(&fs::read_to_string("/proc/net/route").ok()?, v4)?,
            IpAddr::V6(v6) => parse::if_inet6(&fs::read_to_string("/proc/net/if_inet6").ok()?, v6)?,
        };
        let base = Path::new("/sys/class/net").join(&name);
        let wireless = base.join("wireless").exists() || base.join("phy80211").exists();
        let driver = fs::read_link(base.join("device/driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default();
        let kind = parse::linux_kind(&name, wireless, &driver, base.join("device").exists());
        Some((kind, name))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{Battery, Link, parse};
    use std::net::IpAddr;
    use std::process::Command;

    fn run(program: &str, args: &[&str]) -> Option<String> {
        let out = Command::new(program).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub(super) fn os_name() -> String {
        std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
            .ok()
            .and_then(|p| parse::mac_version(&p))
            .unwrap_or_else(|| "macOS".to_owned())
    }

    pub(super) fn desktop() -> String {
        String::new()
    }

    pub(super) fn battery() -> Option<Battery> {
        parse::pmset(&run("/usr/bin/pmset", &["-g", "batt"])?)
    }

    pub(super) fn monitors() -> u16 {
        crate::macos::sys::display_count()
    }

    pub(super) fn keyboard_layout() -> String {
        run(
            "/usr/bin/defaults",
            &[
                "read",
                "com.apple.HIToolbox",
                "AppleCurrentKeyboardLayoutInputSourceID",
            ],
        )
        .and_then(|id| parse::mac_layout(&id))
        .unwrap_or_default()
    }

    pub(super) fn screens() -> Vec<super::Monitor> {
        crate::macos::sys::display_rects()
            .into_iter()
            .map(|(r, main)| super::Monitor {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
                main,
            })
            .collect()
    }

    pub(super) fn link_of(ip: IpAddr) -> Option<(Link, String)> {
        let device = parse::ifconfig(&run("/sbin/ifconfig", &[])?, ip)?;
        let port = run("/usr/sbin/networksetup", &["-listallhardwareports"])
            .and_then(|t| parse::hardware_port(&t, &device))
            .unwrap_or_default();
        let kind = parse::mac_kind(&device, &port);
        Some((kind, if port.is_empty() { device } else { port }))
    }
}

#[cfg(windows)]
mod imp {
    use super::{Battery, Link, parse};
    use crate::mswin::sys;
    use std::net::IpAddr;

    pub(super) fn os_name() -> String {
        sys::windows_name().unwrap_or_else(|| "Windows".to_owned())
    }

    pub(super) fn desktop() -> String {
        String::new()
    }

    pub(super) fn battery() -> Option<Battery> {
        sys::battery().map(|(percent, charging, plugged)| Battery {
            percent,
            charging,
            plugged: plugged || charging,
        })
    }

    pub(super) fn monitors() -> u16 {
        sys::monitor_count()
    }

    pub(super) fn keyboard_layout() -> String {
        sys::keyboard_layout_name().unwrap_or_default()
    }

    pub(super) fn screens() -> Vec<super::Monitor> {
        sys::monitor_rects()
            .into_iter()
            .map(|(r, main)| super::Monitor {
                x: r.x,
                y: r.y,
                width: r.width,
                height: r.height,
                main,
            })
            .collect()
    }

    pub(super) fn link_of(ip: IpAddr) -> Option<(Link, String)> {
        let a = sys::adapters()
            .into_iter()
            .find(|a| a.addresses.contains(&ip))?;
        Some((parse::windows_kind(a.if_type, &a.name), a.name))
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::{Battery, Link};
    use std::net::IpAddr;

    pub(super) fn os_name() -> String {
        std::env::consts::OS.to_owned()
    }
    pub(super) fn desktop() -> String {
        String::new()
    }
    pub(super) fn battery() -> Option<Battery> {
        None
    }
    pub(super) fn monitors() -> u16 {
        0
    }
    pub(super) fn screens() -> Vec<super::Monitor> {
        Vec::new()
    }
    pub(super) fn keyboard_layout() -> String {
        String::new()
    }
    pub(super) fn link_of(_: IpAddr) -> Option<(Link, String)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn layout_names() {
        let keymap = "xkb_symbols \"pc+latam+inet(evdev)\" {\n\tname[Group1]=\"Spanish (Latin American)\";\n\tkey <AE01> { [ 1, exclam ] };\n";
        assert_eq!(
            xkb_layout_name(keymap).as_deref(),
            Some("Spanish (Latin American)")
        );
        assert_eq!(xkb_layout_name("name[group1]=\"\";"), None);
        assert_eq!(xkb_layout_name("nothing"), None);
        assert_eq!(
            parse::mac_layout("com.apple.keylayout.Spanish-ISO\n").as_deref(),
            Some("Spanish ISO")
        );
        assert_eq!(
            parse::mac_layout("com.apple.keylayout.ABC").as_deref(),
            Some("ABC")
        );
        assert_eq!(parse::mac_layout("  "), None);
    }

    #[test]
    fn os_release_prefers_the_pretty_name() {
        let t = "NAME=\"Fedora Linux\"\nVERSION_ID=45\nPRETTY_NAME=\"Fedora Linux 45 (Workstation Edition)\"\n";
        assert_eq!(
            parse::os_release(t).as_deref(),
            Some("Fedora Linux 45 (Workstation Edition)")
        );
        assert_eq!(
            parse::os_release("NAME=FreeBSD").as_deref(),
            Some("FreeBSD")
        );
        assert_eq!(parse::os_release("nothing"), None);
    }

    #[test]
    fn the_route_with_the_longest_mask_wins() {
        // Values as the kernel prints them: the network-order bytes read
        // as a native integer.
        let hex = |o: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(o));
        let route = format!(
            "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\tWindow\tIRTT\n\
             wlp2s0\t{}\t{}\t0003\t0\t0\t600\t{}\t0\t0\t0\n\
             wlp2s0\t{}\t00000000\t0001\t0\t0\t600\t{}\t0\t0\t0\n\
             tun0\t{}\t00000000\t0001\t0\t0\t50\t{}\t0\t0\t0\n",
            hex([0, 0, 0, 0]),
            hex([192, 168, 100, 1]),
            hex([0, 0, 0, 0]),
            hex([192, 168, 100, 0]),
            hex([255, 255, 255, 0]),
            hex([10, 0, 0, 0]),
            hex([255, 0, 0, 0]),
        );
        assert_eq!(
            parse::route_v4(&route, Ipv4Addr::new(192, 168, 100, 121)).as_deref(),
            Some("wlp2s0")
        );
        assert_eq!(
            parse::route_v4(&route, Ipv4Addr::new(10, 1, 2, 3)).as_deref(),
            Some("tun0")
        );
        // Only the default route matches: no interface owns it.
        assert_eq!(parse::route_v4(&route, Ipv4Addr::new(8, 8, 8, 8)), None);
    }

    #[test]
    fn ipv6_interfaces_are_found() {
        let t = "fe800000000000001c2b3c4d5e6f7a8b 03 40 20 80   wlp2s0\n\
                 00000000000000000000000000000001 01 80 10 80       lo\n";
        let ip: Ipv6Addr = "fe80::1c2b:3c4d:5e6f:7a8b".parse().unwrap();
        assert_eq!(parse::if_inet6(t, ip).as_deref(), Some("wlp2s0"));
        assert_eq!(parse::if_inet6(t, "fe80::1".parse().unwrap()), None);
    }

    #[test]
    fn linux_interfaces_are_named() {
        assert_eq!(
            parse::linux_kind("wlp2s0", true, "iwlwifi", true),
            Link::WiFi
        );
        assert_eq!(
            parse::linux_kind("enp3s0", false, "r8169", true),
            Link::Ethernet
        );
        assert_eq!(
            parse::linux_kind("enp0s20f0u2", false, "rndis_host", true),
            Link::Usb
        );
        assert_eq!(
            parse::linux_kind("bnep0", false, "", false),
            Link::Bluetooth
        );
        assert_eq!(parse::linux_kind("tailscale0", false, "", false), Link::Vpn);
        assert_eq!(parse::linux_kind("virbr0", false, "", false), Link::Unknown);
    }

    #[test]
    fn mac_tools_are_read() {
        let ifconfig = "lo0: flags=8049<UP,LOOPBACK> mtu 16384\n\
                        \tinet 127.0.0.1 netmask 0xff000000\n\
                        en0: flags=8863<UP,BROADCAST> mtu 1500\n\
                        \tinet6 fe80::1c2b:3c4d:5e6f:7a8b%en0 prefixlen 64 secured scopeid 0x6\n\
                        \tinet 192.168.100.87 netmask 0xffffff00 broadcast 192.168.100.255\n";
        let ip = IpAddr::V4(Ipv4Addr::new(192, 168, 100, 87));
        assert_eq!(parse::ifconfig(ifconfig, ip).as_deref(), Some("en0"));
        let v6 = IpAddr::V6("fe80::1c2b:3c4d:5e6f:7a8b".parse().unwrap());
        assert_eq!(parse::ifconfig(ifconfig, v6).as_deref(), Some("en0"));

        let ports = "Hardware Port: Thunderbolt Bridge\nDevice: bridge0\nEthernet Address: x\n\n\
                     Hardware Port: Wi-Fi\nDevice: en0\nEthernet Address: y\n";
        assert_eq!(parse::hardware_port(ports, "en0").as_deref(), Some("Wi-Fi"));
        assert_eq!(parse::mac_kind("en0", "Wi-Fi"), Link::WiFi);
        assert_eq!(parse::mac_kind("en5", "iPhone USB"), Link::Usb);
        assert_eq!(
            parse::mac_kind("bridge0", "Thunderbolt Bridge"),
            Link::Ethernet
        );
        assert_eq!(parse::mac_kind("utun3", ""), Link::Vpn);

        let batt = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=123)\t85%; discharging; 4:12 remaining present: true\n";
        assert_eq!(
            parse::pmset(batt),
            Some(Battery {
                percent: 85,
                charging: false,
                plugged: false
            })
        );
        let ac = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n";
        assert_eq!(
            parse::pmset(ac).map(|b| (b.percent, b.plugged)),
            Some((100, true))
        );
        assert_eq!(parse::pmset("Now drawing from 'AC Power'\n"), None);

        let plist = "<dict>\n\t<key>ProductName</key>\n\t<string>macOS</string>\n\t<key>ProductVersion</key>\n\t<string>26.1</string>\n</dict>";
        assert_eq!(parse::mac_version(plist).as_deref(), Some("macOS 26.1"));
    }

    #[test]
    fn windows_adapters_are_named() {
        assert_eq!(parse::windows_kind(71, "Wi-Fi"), Link::WiFi);
        assert_eq!(parse::windows_kind(6, "Ethernet"), Link::Ethernet);
        assert_eq!(
            parse::windows_kind(6, "Bluetooth Network Connection"),
            Link::Bluetooth
        );
        assert_eq!(parse::windows_kind(53, "Tailscale"), Link::Vpn);
    }

    #[test]
    fn this_computer_is_described() {
        let a = this_computer();
        assert!(!a.os.is_empty());
        assert!(!a.arch.is_empty());
        assert_eq!(a.system, System::this());
        assert_eq!(link_of(IpAddr::V4(Ipv4Addr::LOCALHOST)).0, Link::Loopback);
    }
}
