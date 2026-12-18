//! The Winsock and Bluetooth API calls: the only unsafe code of this crate
//! on Windows.

#![allow(unsafe_code)]

use crate::{Device, SERVICE_NAME, SERVICE_UUID_BYTES};
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows_sys::Win32::Devices::Bluetooth::{
    AF_BTH, BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, BTHPROTO_RFCOMM,
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice, NS_BTH,
    SOCKADDR_BTH,
};
use windows_sys::Win32::Networking::WinSock::{
    CSADDR_INFO, INVALID_SOCKET, RNRSERVICE_DELETE, RNRSERVICE_REGISTER, SD_BOTH, SOCK_STREAM,
    SOCKADDR, SOCKET, SOCKET_ADDRESS, SOCKET_ERROR, WSADATA, WSAGetLastError, WSAQUERYSETW,
    WSASetServiceW, WSAStartup, accept, bind, closesocket, connect as ws_connect, getsockname,
    listen as ws_listen, recv, send, shutdown, socket,
};
use windows_sys::core::GUID;

/// Any free RFCOMM channel (`BT_PORT_ANY`).
const BT_PORT_ANY: u32 = u32::MAX;
/// `ERROR_NO_MORE_ITEMS`: no paired device (or no radio).
const ERROR_NO_MORE_ITEMS: i32 = 259;

fn service_guid() -> GUID {
    GUID::from_u128(u128::from_be_bytes(SERVICE_UUID_BYTES))
}

fn last_error() -> io::Error {
    // SAFETY: reads the calling thread's last Winsock error.
    io::Error::from_raw_os_error(unsafe { WSAGetLastError() })
}

/// Winsock must be started once per process; std does it only for its own
/// sockets.
fn startup() -> io::Result<()> {
    static RESULT: OnceLock<i32> = OnceLock::new();
    let code = *RESULT.get_or_init(|| {
        let mut data = WSADATA::default();
        // SAFETY: `data` is a valid out-parameter.
        unsafe { WSAStartup(0x0202, &mut data) }
    });
    match code {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    }
}

fn sockaddr(address: u64, port: u32) -> SOCKADDR_BTH {
    SOCKADDR_BTH {
        addressFamily: AF_BTH,
        btAddr: address,
        serviceClassId: service_guid(),
        port,
    }
}

const SOCKADDR_LEN: i32 = size_of::<SOCKADDR_BTH>() as i32;

/// An RFCOMM socket, closed once.
#[derive(Debug)]
pub(crate) struct Socket(AtomicUsize);

impl Socket {
    fn new() -> io::Result<Self> {
        startup()?;
        // SAFETY: plain socket creation.
        let s = unsafe { socket(i32::from(AF_BTH), SOCK_STREAM, BTHPROTO_RFCOMM as i32) };
        if s == INVALID_SOCKET {
            return Err(last_error());
        }
        Ok(Self(AtomicUsize::new(s)))
    }

    fn raw(&self) -> SOCKET {
        self.0.load(Ordering::SeqCst)
    }

    pub(crate) fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let len = i32::try_from(buf.len()).unwrap_or(i32::MAX);
        // SAFETY: `buf` is valid for `len` bytes of writing.
        let n = unsafe { recv(self.raw(), buf.as_mut_ptr(), len, 0) };
        if n == SOCKET_ERROR {
            return Err(last_error());
        }
        Ok(usize::try_from(n).unwrap_or(0))
    }

    pub(crate) fn send_all(&self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            let len = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
            // SAFETY: `bytes` is valid for `len` bytes of reading.
            let n = unsafe { send(self.raw(), bytes.as_ptr(), len, 0) };
            if n == SOCKET_ERROR {
                return Err(last_error());
            }
            bytes = &bytes[usize::try_from(n).unwrap_or(0)..];
        }
        Ok(())
    }

    /// Stop both directions; a thread blocked in `recv` wakes up.
    pub(crate) fn shutdown(&self) {
        // SAFETY: shutting down our own socket.
        unsafe { shutdown(self.raw(), SD_BOTH) };
    }

    /// Close now, once; a thread blocked in `accept` wakes up.
    pub(crate) fn close(&self) {
        let s = self.0.swap(INVALID_SOCKET, Ordering::SeqCst);
        if s != INVALID_SOCKET {
            // SAFETY: closing our own socket, exactly once.
            unsafe { closesocket(s) };
        }
    }

    /// Wait for a client: its socket and device number.
    pub(crate) fn accept(&self) -> io::Result<(Socket, u64)> {
        let mut peer = SOCKADDR_BTH::default();
        let mut len = SOCKADDR_LEN;
        // SAFETY: `peer` and `len` describe a valid SOCKADDR_BTH buffer.
        let s = unsafe { accept(self.raw(), (&raw mut peer).cast::<SOCKADDR>(), &mut len) };
        if s == INVALID_SOCKET {
            return Err(last_error());
        }
        let address = peer.btAddr;
        Ok((Socket(AtomicUsize::new(s)), address))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        self.close();
    }
}

/// Connect to the server at `address` (a 48-bit number). Windows looks the
/// channel up by service UUID in the server's SDP record.
pub(crate) fn connect(address: u64) -> io::Result<Socket> {
    let s = Socket::new()?;
    let target = sockaddr(address, 0);
    // SAFETY: `target` is a valid SOCKADDR_BTH of SOCKADDR_LEN bytes.
    let r = unsafe {
        ws_connect(
            s.raw(),
            (&raw const target).cast::<SOCKADDR>(),
            SOCKADDR_LEN,
        )
    };
    if r == SOCKET_ERROR {
        return Err(last_error());
    }
    Ok(s)
}

/// The published SDP record; dropping it withdraws the service.
pub(crate) struct Registration {
    local: Box<SOCKADDR_BTH>,
}

impl Registration {
    fn set(&mut self, operation: i32) -> io::Result<()> {
        let mut guid = service_guid();
        let mut name: Vec<u16> = SERVICE_NAME.encode_utf16().chain([0]).collect();
        let mut addr = CSADDR_INFO {
            LocalAddr: SOCKET_ADDRESS {
                lpSockaddr: (&raw mut *self.local).cast::<SOCKADDR>(),
                iSockaddrLength: SOCKADDR_LEN,
            },
            RemoteAddr: SOCKET_ADDRESS {
                lpSockaddr: std::ptr::null_mut(),
                iSockaddrLength: 0,
            },
            iSocketType: SOCK_STREAM,
            iProtocol: BTHPROTO_RFCOMM as i32,
        };
        let query = WSAQUERYSETW {
            dwSize: size_of::<WSAQUERYSETW>() as u32,
            lpszServiceInstanceName: name.as_mut_ptr(),
            lpServiceClassId: &mut guid,
            dwNameSpace: NS_BTH,
            dwNumberOfCsAddrs: 1,
            lpcsaBuffer: &mut addr,
            ..WSAQUERYSETW::default()
        };
        // SAFETY: every pointer in `query` points at locals that outlive
        // the call.
        let r = unsafe { WSASetServiceW(&query, operation, 0) };
        if r == SOCKET_ERROR {
            return Err(last_error());
        }
        Ok(())
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Err(e) = self.set(RNRSERVICE_DELETE) {
            log::debug!("withdrawing the Bluetooth service: {e}");
        }
    }
}

/// Listen on a free RFCOMM channel and publish it under our UUID.
pub(crate) fn listen() -> io::Result<(Socket, Registration)> {
    let s = Socket::new()?;
    let any = sockaddr(0, BT_PORT_ANY);
    // SAFETY: `any` is a valid SOCKADDR_BTH of SOCKADDR_LEN bytes.
    if unsafe { bind(s.raw(), (&raw const any).cast::<SOCKADDR>(), SOCKADDR_LEN) } == SOCKET_ERROR {
        return Err(last_error());
    }
    // SAFETY: listening on our bound socket.
    if unsafe { ws_listen(s.raw(), 4) } == SOCKET_ERROR {
        return Err(last_error());
    }
    let mut local = Box::new(SOCKADDR_BTH::default());
    let mut len = SOCKADDR_LEN;
    // SAFETY: `local` and `len` describe a valid SOCKADDR_BTH buffer.
    if unsafe { getsockname(s.raw(), (&raw mut *local).cast::<SOCKADDR>(), &mut len) }
        == SOCKET_ERROR
    {
        return Err(last_error());
    }
    let port = local.port;
    log::debug!("Bluetooth server on RFCOMM channel {port}");
    let mut registration = Registration { local };
    registration.set(RNRSERVICE_REGISTER)?;
    Ok((s, registration))
}

pub(crate) fn paired_devices() -> io::Result<Vec<Device>> {
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: 1,
        fReturnRemembered: 1,
        fReturnUnknown: 0,
        fReturnConnected: 1,
        fIssueInquiry: 0,
        cTimeoutMultiplier: 0,
        hRadio: std::ptr::null_mut(),
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..BLUETOOTH_DEVICE_INFO::default()
    };
    // SAFETY: valid parameter and result structures with their sizes set.
    let find = unsafe { BluetoothFindFirstDevice(&params, &mut info) };
    if find.is_null() {
        let e = io::Error::last_os_error();
        return if e.raw_os_error() == Some(ERROR_NO_MORE_ITEMS) {
            Ok(Vec::new())
        } else {
            Err(io::Error::new(
                e.kind(),
                format!("Bluetooth is not available: {e}"),
            ))
        };
    }
    let mut out = Vec::new();
    loop {
        // SAFETY: Address is a union of the same 8 bytes.
        let number = unsafe { info.Address.Anonymous.ullLong } & 0xFFFF_FFFF_FFFF;
        let address = crate::address_text(number);
        let end = info
            .szName
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(info.szName.len());
        let name = String::from_utf16_lossy(&info.szName[..end]);
        out.push(Device {
            name: if name.is_empty() {
                address.clone()
            } else {
                name
            },
            address,
            connected: info.fConnected != 0,
        });
        info = BLUETOOTH_DEVICE_INFO {
            dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
            ..BLUETOOTH_DEVICE_INFO::default()
        };
        // SAFETY: `find` is the open search; `info` has its size set.
        if unsafe { BluetoothFindNextDevice(find, &mut info) } == 0 {
            break;
        }
    }
    // SAFETY: closing the search we opened.
    unsafe { BluetoothFindDeviceClose(find) };
    Ok(out)
}
