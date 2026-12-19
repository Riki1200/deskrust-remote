//! The IOBluetooth calls: the only unsafe code of this crate on macOS.
//! Everything here runs on dedicated threads: one per outgoing channel
//! ([`run_client`]), one for the server and all the channels it accepted
//! ([`run_server`]). The objects never leave their thread.

#![allow(unsafe_code)]

use crate::bridge::Pipes;
use crate::{Device, SERVICE_UUID_BYTES};
use deskrust_net::{BoxIo, Peer};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSNumber, NSString, ns_string};
use objc2_io_bluetooth::{
    BluetoothHCIPowerState, IOBluetoothDevice, IOBluetoothHostController, IOBluetoothRFCOMMChannel,
    IOBluetoothRFCOMMChannelDelegate, IOBluetoothSDPServiceRecord, IOBluetoothSDPUUID,
    IOBluetoothUserNotificationChannelDirection,
};
use std::cell::{Cell, RefCell};
use std::ffi::{c_int, c_void};
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Send what the app wrote; false once the channel or the app side has
/// closed (the channel is then closed too).
fn pump_once(
    channel: &IOBluetoothRFCOMMChannel,
    delegate: &Delegate,
    to_send: &std::sync::mpsc::Receiver<Vec<u8>>,
) -> bool {
    if delegate.ivars().closed.get() {
        log::info!("the Bluetooth channel closed");
        delegate.ivars().received.borrow_mut().take();
        return false;
    }
    loop {
        match to_send.try_recv() {
            Ok(bytes) => {
                if !write_all(channel, &bytes) {
                    break;
                }
            }
            Err(TryRecvError::Empty) => return true,
            Err(TryRecvError::Disconnected) => break,
        }
    }
    // SAFETY: closing an open channel.
    unsafe { channel.closeChannel() };
    delegate.ivars().received.borrow_mut().take();
    false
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
        if !pump_once(channel, delegate, to_send) {
            return;
        }
    }
}

// ---- The server ----

/// How often the server checks that Bluetooth is still on.
const POWER_CHECK: Duration = Duration::from_secs(2);
/// The RFCOMM channel asked for; IOBluetooth picks another when it is taken.
const PREFERRED_CHANNEL: u8 = 9;

/// Whether this Mac's Bluetooth is on.
pub(crate) fn powered() -> bool {
    autoreleasepool(|_| {
        // SAFETY: a class method and a getter, no arguments.
        unsafe { IOBluetoothHostController::defaultController() }
            .is_some_and(|c| unsafe { c.powerState() } == BluetoothHCIPowerState::ON)
    })
}

/// A channel a client opened, with what feeds it.
struct Live {
    channel: Retained<IOBluetoothRFCOMMChannel>,
    delegate: Retained<Delegate>,
    to_send: std::sync::mpsc::Receiver<Vec<u8>>,
}

struct AcceptorIvars {
    runtime: tokio::runtime::Handle,
    incoming: UnboundedSender<(BoxIo, Peer)>,
    live: RefCell<Vec<Live>>,
    /// The core no longer takes connections.
    app_gone: Cell<bool>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and Acceptor does
    // not implement Drop.
    #[unsafe(super(NSObject))]
    #[name = "DeskRustRemoteBluetoothAcceptor"]
    #[ivars = AcceptorIvars]
    struct Acceptor;

    impl Acceptor {
        /// The selector given to registerForChannelOpenNotifications.
        #[unsafe(method(channelOpened:channel:))]
        fn channel_opened(&self, _notification: *mut AnyObject, channel: *mut IOBluetoothRFCOMMChannel) {
            // SAFETY: IOBluetooth passes a live channel (or null);
            // retaining it keeps it alive while we use it.
            if let Some(channel) = unsafe { Retained::retain(channel) } {
                self.accept(channel);
            }
        }
    }

    unsafe impl NSObjectProtocol for Acceptor {}
);

impl Acceptor {
    fn new(
        runtime: tokio::runtime::Handle,
        incoming: UnboundedSender<(BoxIo, Peer)>,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(AcceptorIvars {
            runtime,
            incoming,
            live: RefCell::new(Vec::new()),
            app_gone: Cell::new(false),
        });
        // SAFETY: NSObject's designated initializer on a fresh allocation.
        unsafe { msg_send![super(this), init] }
    }

    /// Give a new channel its delegate at once, inside the notification,
    /// so the client's first bytes (its TLS hello) find it.
    fn accept(&self, channel: Retained<IOBluetoothRFCOMMChannel>) {
        // SAFETY: getters on a live channel and its device.
        let address = unsafe { channel.getDevice() }
            .and_then(|d| unsafe { d.addressString() })
            .and_then(|a| crate::normalize_address(&a.to_string()))
            .unwrap_or_else(|| "bluetooth".to_owned());
        let ivars = self.ivars();
        let _entered = ivars.runtime.enter();
        let (io, pipes) = crate::bridge::bridge();
        let delegate = Delegate::new(pipes.received);
        let target: &AnyObject = &delegate;
        // SAFETY: the delegate is kept in `live` for as long as the channel.
        let status = unsafe { channel.setDelegate(Some(target)) };
        if status != 0 {
            log::warn!("Bluetooth connection from {address}: cannot take it ({status:#x})");
            // SAFETY: closing a channel we will not use.
            unsafe { channel.closeChannel() };
            return;
        }
        log::info!("Bluetooth connection from {address}");
        ivars.live.borrow_mut().push(Live {
            channel,
            delegate,
            to_send: pipes.to_send,
        });
        if ivars.incoming.send((io, Peer::Bluetooth(address))).is_err() {
            ivars.app_gone.set(true);
        }
    }
}

/// A typed SDP data element: `{DataElementType, DataElementSize, DataElementValue}`.
fn typed(kind: u8, size: u8, value: u32) -> Retained<NSDictionary<NSString, AnyObject>> {
    let (kind, size, value) = (
        NSNumber::new_u8(kind),
        NSNumber::new_u8(size),
        NSNumber::new_u32(value),
    );
    let (kind, size, value): (&AnyObject, &AnyObject, &AnyObject) = (&kind, &size, &value);
    NSDictionary::from_slices(
        &[
            ns_string!("DataElementType"),
            ns_string!("DataElementSize"),
            ns_string!("DataElementValue"),
        ],
        &[kind, size, value],
    )
}

fn list(items: &[&AnyObject]) -> Retained<NSArray<AnyObject>> {
    NSArray::from_slice(items)
}

/// The service record, in IOBluetooth's dictionary format: our service
/// UUID (and Serial Port), L2CAP + RFCOMM on a channel, public browsing,
/// and a name.
fn service_dictionary() -> Retained<NSDictionary<NSString, AnyObject>> {
    let ours = NSData::with_bytes(&SERVICE_UUID_BYTES);
    let serial_port = NSData::with_bytes(&[0x11, 0x01]);
    let l2cap = NSData::with_bytes(&[0x01, 0x00]);
    let rfcomm = NSData::with_bytes(&[0x00, 0x03]);
    let public_browse = NSData::with_bytes(&[0x10, 0x02]);
    // Type 1 is an unsigned integer; sizes are in bytes.
    let channel = typed(1, 1, u32::from(PREFERRED_CHANNEL));
    let (english, utf8, base) = (
        typed(1, 2, 0x656e),
        typed(1, 2, 0x006a),
        typed(1, 2, 0x0100),
    );
    let name = NSString::from_str(crate::SERVICE_NAME);

    let classes = list(&[&ours, &serial_port]);
    let l2cap_part = list(&[&l2cap]);
    let rfcomm_part = list(&[&rfcomm, &channel]);
    let protocols = list(&[&l2cap_part, &rfcomm_part]);
    let browse = list(&[&public_browse]);
    let languages = list(&[&english, &utf8, &base]);
    let values: [&AnyObject; 5] = [&classes, &protocols, &browse, &languages, &name];
    NSDictionary::from_slices(
        &[
            ns_string!("0001 - ServiceClassIDList"),
            ns_string!("0004 - ProtocolDescriptorList"),
            ns_string!("0005 - BrowseGroupList*"),
            ns_string!("0006 - LanguageBaseAttributeIDList*"),
            ns_string!("0100 - ServiceName*"),
        ],
        &values,
    )
}

/// Publish the service and wait for clients, moving the data of every
/// channel they open, until `stop` is set, the core goes away or
/// Bluetooth is turned off. Says on `ready` whether the service is up;
/// sets `ended` when it is over.
pub(crate) fn run_server(
    incoming: UnboundedSender<(BoxIo, Peer)>,
    runtime: tokio::runtime::Handle,
    ready: tokio::sync::oneshot::Sender<io::Result<()>>,
    stop: &Arc<AtomicBool>,
    ended: &Arc<AtomicBool>,
) {
    let setup = autoreleasepool(|_| -> io::Result<_> {
        if !powered() {
            return Err(error(io::ErrorKind::NotConnected, "Bluetooth is off"));
        }
        let dict = service_dictionary();
        // SAFETY: an NSDictionary<NSString, AnyObject> is an NSDictionary
        // of objects.
        let dict: Retained<NSDictionary> = unsafe { Retained::cast_unchecked(dict) };
        // SAFETY: a dictionary in the format the method documents.
        let record = unsafe {
            IOBluetoothSDPServiceRecord::publishedServiceRecordWithDictionary(Some(&dict))
        }
        .ok_or_else(|| error(io::ErrorKind::Other, "cannot publish the Bluetooth service"))?;
        let mut id: u8 = 0;
        // SAFETY: `id` is a valid place for the channel number.
        let status = unsafe { record.getRFCOMMChannelID(&mut id) };
        if status != 0 {
            // SAFETY: removing the record we just published.
            unsafe { record.removeServiceRecord() };
            return Err(failed(
                "the published service has no RFCOMM channel",
                status,
            ));
        }
        let acceptor = Acceptor::new(runtime, incoming);
        let target: &AnyObject = &acceptor;
        // SAFETY: the acceptor answers channelOpened:channel: and lives
        // until the notification is unregistered below.
        let notification = unsafe {
            IOBluetoothRFCOMMChannel::registerForChannelOpenNotifications_selector_withChannelID_direction(
                Some(target),
                Some(sel!(channelOpened:channel:)),
                id,
                IOBluetoothUserNotificationChannelDirection::Incoming,
            )
        };
        let Some(notification) = notification else {
            // SAFETY: removing the record we just published.
            unsafe { record.removeServiceRecord() };
            return Err(error(
                io::ErrorKind::Other,
                "cannot wait for Bluetooth clients",
            ));
        };
        log::info!("accepting clients over Bluetooth on RFCOMM channel {id}");
        Ok((record, acceptor, notification))
    });
    let (record, acceptor, notification) = match setup {
        Ok(v) => v,
        Err(e) => {
            ended.store(true, Ordering::SeqCst);
            let _ = ready.send(Err(e));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    let mut checked = Instant::now();
    while !stop.load(Ordering::SeqCst) && !acceptor.ivars().app_gone.get() {
        autoreleasepool(|_| run_slice(SLICE_SECONDS));
        acceptor
            .ivars()
            .live
            .borrow_mut()
            .retain(|l| pump_once(&l.channel, &l.delegate, &l.to_send));
        if checked.elapsed() >= POWER_CHECK {
            checked = Instant::now();
            if !powered() {
                log::info!("Bluetooth was turned off: no more clients over it");
                break;
            }
        }
    }
    autoreleasepool(|_| {
        // SAFETY: unregistering our notification and removing our record,
        // both still valid; closing channels we hold.
        unsafe {
            notification.unregister();
            record.removeServiceRecord();
        }
        for l in acceptor.ivars().live.borrow_mut().drain(..) {
            // SAFETY: as above.
            unsafe { l.channel.closeChannel() };
            l.delegate.ivars().received.borrow_mut().take();
        }
    });
    ended.store(true, Ordering::SeqCst);
}
