//! The macOS system calls: CoreGraphics events and displays, the event tap
//! and its run loop, and AppKit's pasteboard. This is the only macOS file
//! allowed `unsafe`; each block says why it is sound. The declarations come
//! from the `objc2-*` crates, generated from Apple's headers.
#![allow(unsafe_code)]

use crate::Rect;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeString,
};
use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, CGPoint, kCFRunLoopCommonModes};
use objc2_core_graphics::{
    CGAssociateMouseAndMouseCursorPosition, CGDirectDisplayID, CGDisplayBounds,
    CGDisplayHideCursor, CGDisplayShowCursor, CGEvent, CGEventField, CGEventFlags, CGEventSource,
    CGEventSourceStateID, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType, CGGetActiveDisplayList, CGMainDisplayID, CGMouseButton,
    CGPreflightPostEventAccess, CGRequestPostEventAccess, CGScrollEventUnit,
    CGWarpMouseCursorPosition,
};
use objc2_foundation::{NSData, NSString};
use std::ffi::c_void;
use std::ptr::NonNull;

fn to_rect(r: objc2_core_foundation::CGRect) -> Rect {
    Rect {
        x: r.origin.x.round() as i32,
        y: r.origin.y.round() as i32,
        width: r.size.width.round() as i32,
        height: r.size.height.round() as i32,
    }
}

/// The union of the active displays, in global coordinates (origin at the
/// top left of the main display, y down: the protocol's convention).
pub(crate) fn desktop_bounds() -> Rect {
    let mut ids: [CGDirectDisplayID; 32] = [0; 32];
    let mut count: u32 = 0;
    // SAFETY: both pointers are to live locals; the buffer holds 32 ids
    // and we pass 32 as its capacity.
    let err = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &raw mut count) };
    let ids = if err.0 == 0 && count > 0 {
        &ids[..(count as usize).min(32)]
    } else {
        return main_display_bounds();
    };
    let rects: Vec<Rect> = ids.iter().map(|&id| to_rect(CGDisplayBounds(id))).collect();
    let left = rects.iter().map(|r| r.x).min().unwrap_or(0);
    let top = rects.iter().map(|r| r.y).min().unwrap_or(0);
    let right = rects.iter().map(|r| r.x + r.width).max().unwrap_or(0);
    let bottom = rects.iter().map(|r| r.y + r.height).max().unwrap_or(0);
    Rect {
        x: left,
        y: top,
        width: right - left,
        height: bottom - top,
    }
}

/// Each active display in global coordinates, and whether it is the main
/// one (the menu bar's).
pub(crate) fn display_rects() -> Vec<(Rect, bool)> {
    let mut ids: [CGDirectDisplayID; 32] = [0; 32];
    let mut count: u32 = 0;
    // SAFETY: both pointers are to live locals; the buffer holds 32 ids
    // and we pass 32 as its capacity.
    let err = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &raw mut count) };
    if err.0 != 0 {
        return Vec::new();
    }
    let main = CGMainDisplayID();
    ids[..(count as usize).min(32)]
        .iter()
        .map(|&id| (to_rect(CGDisplayBounds(id)), id == main))
        .collect()
}

/// How many displays are on.
pub(crate) fn display_count() -> u16 {
    let mut ids: [CGDirectDisplayID; 32] = [0; 32];
    let mut count: u32 = 0;
    // SAFETY: both pointers are to live locals; the buffer holds 32 ids
    // and we pass 32 as its capacity.
    let err = unsafe { CGGetActiveDisplayList(32, ids.as_mut_ptr(), &raw mut count) };
    if err.0 == 0 {
        u16::try_from(count.min(32)).unwrap_or(0)
    } else {
        0
    }
}

pub(crate) fn main_display_bounds() -> Rect {
    to_rect(CGDisplayBounds(CGMainDisplayID()))
}

pub(crate) fn cursor_pos() -> (i32, i32) {
    let p = CGEvent::new(None).map_or(CGPoint { x: 0.0, y: 0.0 }, |e| CGEvent::location(Some(&e)));
    (p.x.round() as i32, p.y.round() as i32)
}

/// Modifier and lock flags as the system sees them now.
pub(crate) fn current_flags() -> u64 {
    CGEventSource::flags_state(CGEventSourceStateID::CombinedSessionState).0
}

/// Whether macOS lets this app post keyboard and mouse events (the
/// Accessibility permission). Without it, posted events are dropped
/// without any error.
pub(crate) fn can_post_events() -> bool {
    CGPreflightPostEventAccess()
}

/// Asks macOS for the Accessibility permission: it lists the app in
/// System Settings and shows its own prompt. Returns whether it is given.
pub(crate) fn request_post_events() -> bool {
    CGRequestPostEventAccess()
}

pub(crate) fn warp(x: i32, y: i32) {
    let _ = CGWarpMouseCursorPosition(CGPoint {
        x: f64::from(x),
        y: f64::from(y),
    });
}

/// `false` freezes the cursor while mouse deltas keep arriving (capture).
pub(crate) fn associate_mouse(connected: bool) {
    let _ = CGAssociateMouseAndMouseCursorPosition(connected);
}

pub(crate) fn show_cursor(show: bool) {
    let display = CGMainDisplayID();
    let _ = if show {
        CGDisplayShowCursor(display)
    } else {
        CGDisplayHideCursor(display)
    };
}

/// Post a key event. `text`, when given, is what the key types (UTF-16),
/// whatever the layout says.
pub(crate) fn post_key(code: u16, down: bool, flags: u64, text: Option<&[u16]>) {
    let Some(ev) = CGEvent::new_keyboard_event(None, code, down) else {
        return;
    };
    CGEvent::set_flags(Some(&ev), CGEventFlags(flags));
    // A modifier key is a "flags changed" event on a real keyboard, not a
    // key press: shortcuts that wait for the modifier rely on it.
    if crate::mac_keys::flag_of_modifier_key(code).is_some() {
        CGEvent::set_type(Some(&ev), CGEventType::FlagsChanged);
    }
    if let Some(units) = text {
        // SAFETY: `units` is a live slice and we pass its exact length.
        unsafe {
            CGEvent::keyboard_set_unicode_string(Some(&ev), units.len() as _, units.as_ptr());
        }
    }
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MouseKind {
    Down,
    Up,
    Moved,
    Dragged,
}

/// Post a mouse event for `button` (0 left, 1 right, 2+ others).
pub(crate) fn post_mouse(
    kind: MouseKind,
    x: f64,
    y: f64,
    button: u32,
    click_state: i64,
    delta: Option<(i64, i64)>,
) {
    let ty = match (kind, button) {
        (MouseKind::Down, 0) => CGEventType::LeftMouseDown,
        (MouseKind::Up, 0) => CGEventType::LeftMouseUp,
        (MouseKind::Dragged, 0) => CGEventType::LeftMouseDragged,
        (MouseKind::Down, 1) => CGEventType::RightMouseDown,
        (MouseKind::Up, 1) => CGEventType::RightMouseUp,
        (MouseKind::Dragged, 1) => CGEventType::RightMouseDragged,
        (MouseKind::Down, _) => CGEventType::OtherMouseDown,
        (MouseKind::Up, _) => CGEventType::OtherMouseUp,
        (MouseKind::Dragged, _) => CGEventType::OtherMouseDragged,
        (MouseKind::Moved, _) => CGEventType::MouseMoved,
    };
    let Some(ev) = CGEvent::new_mouse_event(None, ty, CGPoint { x, y }, CGMouseButton(button))
    else {
        return;
    };
    if click_state > 0 {
        CGEvent::set_integer_value_field(
            Some(&ev),
            CGEventField::MouseEventClickState,
            click_state,
        );
    }
    if let Some((dx, dy)) = delta {
        CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventDeltaX, dx);
        CGEvent::set_integer_value_field(Some(&ev), CGEventField::MouseEventDeltaY, dy);
    }
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
}

/// Scroll by whole lines; positive is up and left.
pub(crate) fn post_scroll(lines_y: i32, lines_x: i32) {
    if let Some(ev) =
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Line, 2, lines_y, lines_x, 0)
    {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&ev));
    }
}

// ---- the event tap (server side) ----

/// What the tap saw.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum TapEvent {
    /// `button`: 0 left, 1 right, 2+ others; `down`: `None` for motion.
    Mouse {
        x: f64,
        y: f64,
        dx: i64,
        dy: i64,
        button: u32,
        down: Option<bool>,
    },
    Key {
        code: u16,
        down: bool,
        repeat: bool,
        flags: u64,
        /// What the key typed, as the system translated it.
        text: String,
    },
    /// A modifier key changed; `flags` is the state after the change.
    Flags { code: u16, flags: u64 },
    /// Lines; positive is up and left.
    Scroll { dy: i64, dx: i64 },
}

/// Called for each event; `true` swallows it.
pub(crate) type TapHandler = Box<dyn FnMut(TapEvent) -> bool + Send>;

struct TapContext {
    handler: TapHandler,
    port: Option<CFRetained<CFMachPort>>,
}

fn key_text(ev: &CGEvent) -> String {
    let mut buf = [0u16; 8];
    // `UniCharCount` is a C `unsigned long`.
    let mut len: std::ffi::c_ulong = 0;
    // SAFETY: `buf` and `len` are live locals and the capacity passed is
    // the buffer's length.
    unsafe {
        CGEvent::keyboard_get_unicode_string(
            Some(ev),
            buf.len() as _,
            &raw mut len,
            buf.as_mut_ptr(),
        );
    }
    String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())])
}

fn convert(ty: CGEventType, ev: &CGEvent) -> Option<TapEvent> {
    let field = |f: CGEventField| CGEvent::integer_value_field(Some(ev), f);
    let mouse = |button: u32, down: Option<bool>| {
        let p = CGEvent::location(Some(ev));
        TapEvent::Mouse {
            x: p.x,
            y: p.y,
            dx: field(CGEventField::MouseEventDeltaX),
            dy: field(CGEventField::MouseEventDeltaY),
            button,
            down,
        }
    };
    let other = || u32::try_from(field(CGEventField::MouseEventButtonNumber)).unwrap_or(2);
    Some(match ty {
        CGEventType::MouseMoved
        | CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => mouse(0, None),
        CGEventType::LeftMouseDown => mouse(0, Some(true)),
        CGEventType::LeftMouseUp => mouse(0, Some(false)),
        CGEventType::RightMouseDown => mouse(1, Some(true)),
        CGEventType::RightMouseUp => mouse(1, Some(false)),
        CGEventType::OtherMouseDown => mouse(other(), Some(true)),
        CGEventType::OtherMouseUp => mouse(other(), Some(false)),
        CGEventType::KeyDown | CGEventType::KeyUp => TapEvent::Key {
            code: u16::try_from(field(CGEventField::KeyboardEventKeycode)).unwrap_or(0),
            down: ty == CGEventType::KeyDown,
            repeat: field(CGEventField::KeyboardEventAutorepeat) != 0,
            flags: CGEvent::flags(Some(ev)).0,
            text: key_text(ev),
        },
        CGEventType::FlagsChanged => TapEvent::Flags {
            code: u16::try_from(field(CGEventField::KeyboardEventKeycode)).unwrap_or(0),
            flags: CGEvent::flags(Some(ev)).0,
        },
        CGEventType::ScrollWheel => TapEvent::Scroll {
            dy: field(CGEventField::ScrollWheelEventDeltaAxis1),
            dx: field(CGEventField::ScrollWheelEventDeltaAxis2),
        },
        _ => return None,
    })
}

unsafe extern "C-unwind" fn tap_callback(
    _proxy: CGEventTapProxy,
    ty: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `user_info` is the `TapContext` leaked in `spawn_tap`, which
    // outlives the tap (freed only after the run loop stops), and the tap
    // only calls back on that run loop's thread, so this is the only
    // reference.
    let ctx = unsafe { &mut *user_info.cast::<TapContext>() };
    if ty == CGEventType::TapDisabledByTimeout || ty == CGEventType::TapDisabledByUserInput {
        if let Some(port) = &ctx.port {
            CGEvent::tap_enable(port, true);
        }
        return event.as_ptr();
    }
    // SAFETY: the system passes a valid event for the duration of the call.
    let ev = unsafe { event.as_ref() };
    let Some(te) = convert(ty, ev) else {
        return event.as_ptr();
    };
    let swallow = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (ctx.handler)(te)))
        .unwrap_or(false);
    if swallow {
        std::ptr::null_mut()
    } else {
        event.as_ptr()
    }
}

/// The tap thread's run loop, to stop it from another thread.
pub(crate) struct Tap {
    run_loop: CFRetained<CFRunLoop>,
}

// SAFETY: the run loop is only used to call `CFRunLoopStop`, which Apple
// documents as safe to call from any thread.
unsafe impl Send for Tap {}

impl std::fmt::Debug for Tap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tap").finish_non_exhaustive()
    }
}

impl Tap {
    pub(crate) fn stop(&self) {
        self.run_loop.stop();
    }
}

fn mask_of(types: &[CGEventType]) -> u64 {
    types.iter().fold(0, |m, t| m | (1u64 << t.0))
}

/// Start an event tap on its own thread. Fails without the Accessibility
/// (Input Monitoring) permission.
pub(crate) fn spawn_tap(handler: TapHandler) -> Result<Tap, String> {
    let (tx, rx) = std::sync::mpsc::channel::<Result<Tap, String>>();
    std::thread::Builder::new()
        .name("deskrust-mac-tap".into())
        .spawn(move || {
            let ctx = Box::into_raw(Box::new(TapContext {
                handler,
                port: None,
            }));
            let mask = mask_of(&[
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGEventType::RightMouseDown,
                CGEventType::RightMouseUp,
                CGEventType::MouseMoved,
                CGEventType::LeftMouseDragged,
                CGEventType::RightMouseDragged,
                CGEventType::KeyDown,
                CGEventType::KeyUp,
                CGEventType::FlagsChanged,
                CGEventType::ScrollWheel,
                CGEventType::OtherMouseDown,
                CGEventType::OtherMouseUp,
                CGEventType::OtherMouseDragged,
            ]);
            // SAFETY: the callback has the signature CoreGraphics expects;
            // `ctx` stays valid until after the tap is invalidated below.
            let port = unsafe {
                CGEvent::tap_create(
                    CGEventTapLocation::HIDEventTap,
                    CGEventTapPlacement::HeadInsertEventTap,
                    CGEventTapOptions::Default,
                    mask,
                    Some(tap_callback),
                    ctx.cast(),
                )
            };
            let Some(port) = port else {
                // SAFETY: the tap was not created, so nothing else holds `ctx`.
                drop(unsafe { Box::from_raw(ctx) });
                let _ = tx.send(Err(
                    "macOS refused to watch the keyboard and mouse: allow DeskRust Remote in \
                     System Settings > Privacy & Security > Accessibility and Input Monitoring"
                        .into(),
                ));
                return;
            };
            // SAFETY: the run loop has not started, so the callback cannot
            // be running and this is the only access to `ctx`.
            unsafe { (*ctx).port = Some(port.clone()) };
            let Some(run_loop) = CFRunLoop::current() else {
                let _ = tx.send(Err("no run loop for the event tap".into()));
                return;
            };
            let source = CFMachPort::new_run_loop_source(None, Some(&port), 0);
            // SAFETY: reading an immutable CoreFoundation constant.
            let modes = unsafe { kCFRunLoopCommonModes };
            run_loop.add_source(source.as_deref(), modes);
            CGEvent::tap_enable(&port, true);
            let _ = tx.send(Ok(Tap {
                run_loop: run_loop.clone(),
            }));
            CFRunLoop::run();
            CGEvent::tap_enable(&port, false);
            port.invalidate();
            // SAFETY: the run loop stopped and the port is invalidated, so
            // the callback can no longer run: `ctx` is ours again.
            drop(unsafe { Box::from_raw(ctx) });
        })
        .map_err(|e| e.to_string())?;
    rx.recv()
        .map_err(|_| "the event tap thread ended".to_string())?
}

// ---- the pasteboard ----

pub(crate) fn pasteboard_change_count() -> isize {
    objc2::rc::autoreleasepool(|_| NSPasteboard::generalPasteboard().changeCount())
}

/// What the general pasteboard holds, in the formats we exchange.
#[derive(Debug, Default)]
pub(crate) struct Pasteboard {
    pub(crate) text: Option<String>,
    pub(crate) html: Option<String>,
    pub(crate) png: Option<Vec<u8>>,
}

/// Read the general pasteboard.
pub(crate) fn pasteboard_read() -> Pasteboard {
    objc2::rc::autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        // SAFETY: reading AppKit's immutable type-name constants.
        let (text_type, html_type, png_type) = unsafe {
            (
                NSPasteboardTypeString,
                NSPasteboardTypeHTML,
                NSPasteboardTypePNG,
            )
        };
        Pasteboard {
            text: pb.stringForType(text_type).map(|s| s.to_string()),
            html: pb.stringForType(html_type).map(|s| s.to_string()),
            png: pb.dataForType(png_type).map(|d| d.to_vec()),
        }
    })
}

/// Replace the general pasteboard; returns its new change count.
pub(crate) fn pasteboard_write(contents: &Pasteboard) -> isize {
    objc2::rc::autoreleasepool(|_| {
        let pb = NSPasteboard::generalPasteboard();
        // SAFETY: reading AppKit's immutable type-name constants.
        let (text_type, html_type, png_type) = unsafe {
            (
                NSPasteboardTypeString,
                NSPasteboardTypeHTML,
                NSPasteboardTypePNG,
            )
        };
        pb.clearContents();
        if let Some(t) = &contents.text {
            pb.setString_forType(&NSString::from_str(t), text_type);
        }
        if let Some(h) = &contents.html {
            pb.setString_forType(&NSString::from_str(h), html_type);
        }
        if let Some(png) = &contents.png {
            pb.setData_forType(Some(&NSData::with_bytes(png)), png_type);
        }
        pb.changeCount()
    })
}
