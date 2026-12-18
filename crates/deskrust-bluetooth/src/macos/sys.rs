//! The IOBluetooth calls: the only unsafe code of this crate on macOS.
//! Everything here runs on one dedicated thread per channel (see
//! [`run_client`]); the objects never leave it.

#![allow(unsafe_code)]

use crate::bridge::Pipes;
use crate::{Device, SERVICE_UUID_BYTES};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
use objc2_foundation::{NSArray, NSString};
use objc2_io_bluetooth::{
    IOBluetoothDevice, IOBluetoothRFCOMMChannel, IOBluetoothRFCOMMChannelDelegate,
    IOBluetoothSDPUUID,
};
use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};
use std::io;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// How long each turn of the run loop lasts: the most a write waits.
const SLICE_SECONDS: f64 = 0.005;
/// Time for the SDP query (finding the service's channel).
const SDP_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Ivars {
    /// Where received bytes go; dropped when the channel closes.
    received: RefCell<Option<UnboundedSender<Vec<u8>>>>,
    closed: Cell<bool>,
    /// The SDP query's result, once it completes.
    sdp_status: Cell<Option<c_int>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Delegate does
    // not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "DeskRustRemoteBluetoothDelegate"]
    #[ivars = Ivars]
    struct Delegate;

    impl Delegate {
        /// IOBluetoothDevice's informal callback for `performSDPQuery:uuids:`.
        #[unsafe(method(sdpQueryComplete:status:))]
        fn sdp_query_complete(&self, _device: *mut AnyObject, status: c_int) {
            self.ivars().sdp_status.set(Some(status));
        }
    }

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl IOBluetoothRFCOMMChannelDelegate for Delegate {
        #[unsafe(method(rfcommChannelData:data:length:))]
        unsafe fn rfcomm_channel_data(
            &self,
            _channel: Option<&IOBluetoothRFCOMMChannel>,
            data: *mut c_void,
            length: usize,
        ) {
            if data.is_null() || length == 0 {
                return;
            }
            // SAFETY: IOBluetooth passes `length` readable bytes at `data`,
            // valid for the duration of this call; they are copied here.
            let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), length) }.to_vec();
            if let Some(tx) = self.ivars().received.borrow().as_ref() {
                let _ = tx.send(bytes);
            }
        }

        #[unsafe(method(rfcommChannelClosed:))]
        unsafe fn rfcomm_channel_closed(&self, _channel: Option<&IOBluetoothRFCOMMChannel>) {
            self.ivars().closed.set(true);
            self.ivars().received.borrow_mut().take();
        }
    }
);

impl Delegate {
    fn new(received: UnboundedSender<Vec<u8>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(Ivars {
            received: RefCell::new(Some(received)),
            ..Ivars::default()
        });
        // SAFETY: NSObject's designated initializer on a fresh allocation.
        unsafe { msg_send![super(this), init] }
    }
}

fn error(kind: io::ErrorKind, text: impl Into<String>) -> io::Error {
    io::Error::new(kind, text.into())
}

/// An IOReturn as text: the codes are kern_return_t values in hex.
fn failed(what: &str, status: c_int) -> io::Error {
    error(
        io::ErrorKind::Other,
        format!("{what} (IOReturn {:#010x})", status.cast_unsigned()),
    )
}

/// One turn of this thread's run loop, where IOBluetooth delivers
/// callbacks.
fn run_slice(seconds: f64) {
    // SAFETY: reading a constant exported by CoreFoundation.
    let mode = unsafe { kCFRunLoopDefaultMode };
    CFRunLoop::run_in_mode(mode, seconds, false);
}

pub(crate) fn paired_devices() -> io::Result<Vec<Device>> {
    autoreleasepool(|_| {
        // SAFETY: a class method with no arguments.
        let Some(list) = (unsafe { IOBluetoothDevice::pairedDevices() }) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for i in 0..list.count() {
            let Ok(device) = list.objectAtIndex(i).downcast::<IOBluetoothDevice>() else {
                continue;
            };
            // SAFETY: plain getters on a live device object.
            let (address, name, connected) = unsafe {
                (
                    device.addressString(),
                    device.nameOrAddress(),
                    device.isConnected(),
                )
            };
            let Some(address) = address.and_then(|a| crate::normalize_address(&a.to_string()))
            else {
                continue;
            };
            out.push(Device {
                name: name.map_or_else(|| address.clone(), |n| n.to_string()),
                address,
                connected,
            });
        }
        Ok(out)
    })
}

/// Open a channel to the server at `address` and pump it until either side
/// closes. Runs on its own thread: says on `opened` whether it got there.
pub(crate) fn run_client(
    address: &str,
    pipes: Pipes,
    opened: tokio::sync::oneshot::Sender<io::Result<()>>,
) {
    let Pipes { received, to_send } = pipes;
    match autoreleasepool(|_| open(address, received)) {
        Err(e) => {
            let _ = opened.send(Err(e));
        }
        Ok((channel, delegate)) => {
            let _ = opened.send(Ok(()));
            pump(&channel, &delegate, &to_send);
        }
    }
}

fn open(
    address: &str,
    received: UnboundedSender<Vec<u8>>,
) -> io::Result<(Retained<IOBluetoothRFCOMMChannel>, Retained<Delegate>)> {
    let text = NSString::from_str(&address.replace(':', "-").to_lowercase());
    // SAFETY: a class method taking a valid string.
    let device =
        unsafe { IOBluetoothDevice::deviceWithAddressString(Some(&text)) }.ok_or_else(|| {
            error(
                io::ErrorKind::NotFound,
                format!("no Bluetooth device {address}"),
            )
        })?;
    // SAFETY: a getter on a live device.
    if !unsafe { device.isPaired() } {
        return Err(error(
            io::ErrorKind::NotFound,
            format!("{address} is not paired with this Mac"),
        ));
    }
    let delegate = Delegate::new(received);
    let channel_id = find_channel(&device, &delegate)?;
    let target: &AnyObject = &delegate;
    let mut channel = None;
    // SAFETY: `channel` receives the new channel; `delegate` outlives it
    // (both live until `pump` returns).
    let status = unsafe {
        device.openRFCOMMChannelSync_withChannelID_delegate(
            Some(&mut channel),
            channel_id,
            Some(target),
        )
    };
    if status != 0 {
        return Err(failed("cannot open the Bluetooth channel", status));
    }
    let channel =
        channel.ok_or_else(|| error(io::ErrorKind::Other, "IOBluetooth returned no channel"))?;
    log::info!("Bluetooth channel {channel_id} open to {address}");
    Ok((channel, delegate))
}

/// Ask the server's SDP for our service and return its RFCOMM channel.
fn find_channel(device: &IOBluetoothDevice, delegate: &Delegate) -> io::Result<u8> {
    // SAFETY: 16 valid bytes.
    let uuid =
        unsafe { IOBluetoothSDPUUID::uuidWithBytes_length(SERVICE_UUID_BYTES.as_ptr().cast(), 16) }
            .ok_or_else(|| error(io::ErrorKind::Other, "cannot make the service UUID"))?;
    let typed = NSArray::from_retained_slice(std::slice::from_ref(&uuid));
    // SAFETY: an NSArray of IOBluetoothSDPUUID is an NSArray of objects.
    let uuids: Retained<NSArray> = unsafe { Retained::cast_unchecked(typed) };
    delegate.ivars().sdp_status.set(None);
    let target: &AnyObject = delegate;
    // SAFETY: the delegate answers sdpQueryComplete:status: and lives until
    // the query is done or we give up below.
    let started = unsafe { device.performSDPQuery_uuids(Some(target), Some(&uuids)) };
    if started == 0 {
        let deadline = Instant::now() + SDP_TIMEOUT;
        while delegate.ivars().sdp_status.get().is_none() && Instant::now() < deadline {
            run_slice(0.1);
        }
        match delegate.ivars().sdp_status.get() {
            Some(0) => {}
            Some(status) => log::warn!("Bluetooth service search failed: {status:#x}"),
            None => log::warn!("Bluetooth service search timed out"),
        }
    } else {
        log::warn!("cannot start the Bluetooth service search: {started:#x}");
    }
    // SAFETY: a lookup in the device's (just refreshed) records.
    let record = unsafe { device.getServiceRecordForUUID(Some(&uuid)) }.ok_or_else(|| {
        error(
            io::ErrorKind::NotFound,
            "the other computer does not offer DeskRust Remote over Bluetooth: \
             press Start there, with Bluetooth on",
        )
    })?;
    let mut id: u8 = 0;
    // SAFETY: `id` is a valid place for the channel number.
    let status = unsafe { record.getRFCOMMChannelID(&mut id) };
    if status != 0 {
        return Err(failed("the service has no RFCOMM channel", status));
    }
    Ok(id)
}

fn write_all(channel: &IOBluetoothRFCOMMChannel, bytes: &[u8]) -> bool {
    // SAFETY: a getter on an open channel.
    let mtu = usize::from(unsafe { channel.getMTU() }).max(1);
    for chunk in bytes.chunks(mtu) {
        let Ok(len) = u16::try_from(chunk.len()) else {
            return false;
        };
        // SAFETY: `chunk` is valid for `len` bytes; writeSync copies them
        // before returning and does not write through the pointer.
        let status = unsafe { channel.writeSync_length(chunk.as_ptr().cast_mut().cast(), len) };
        if status != 0 {
            log::warn!("Bluetooth write failed: {status:#x}");
            return false;
        }
    }
    true
}

/// Run the loop in short turns, sending whatever the app wrote in between,
/// until the channel or the app side closes.
fn pump(
    channel: &IOBluetoothRFCOMMChannel,
    delegate: &Delegate,
    to_send: &std::sync::mpsc::Receiver<Vec<u8>>,
) {
    loop {
        autoreleasepool(|_| run_slice(SLICE_SECONDS));
        if delegate.ivars().closed.get() {
            log::info!("the Bluetooth channel closed");
            break;
        }
        loop {
            match to_send.try_recv() {
                Ok(bytes) => {
                    if !write_all(channel, &bytes) {
                        // SAFETY: closing an open channel.
                        unsafe { channel.closeChannel() };
                        delegate.ivars().received.borrow_mut().take();
                        return;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // SAFETY: closing an open channel.
                    unsafe { channel.closeChannel() };
                    delegate.ivars().received.borrow_mut().take();
                    return;
                }
            }
        }
    }
    delegate.ivars().received.borrow_mut().take();
}
