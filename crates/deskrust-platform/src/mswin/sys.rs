//! Every call into Windows the backend makes, behind safe functions.
//!
//! Windows exposes input injection, hooks and the clipboard only through
//! its system API, so this is the one module of the workspace that uses
//! `unsafe`. Each block states why the call is sound; nothing outside this
//! file touches a raw pointer or a handle.

#![allow(unsafe_code)]

use crate::Rect;
use crate::win_keys::{Layout, Toggles, Typed, VK_CAPITAL, VK_NUMLOCK, VK_SCROLL, VK_SPACE};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::SC_SCREENSAVE;
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, CloseClipboard, EmptyClipboard, GetClipboardData,
    GetClipboardOwner, OpenClipboard, RegisterClipboardFormatW, RemoveClipboardFormatListener,
    SetClipboardData,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows_sys::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CREATEMENU, DESKTOP_CREATEWINDOW, DESKTOP_ENUMERATE, DESKTOP_HOOKCONTROL,
    DESKTOP_JOURNALPLAYBACK, DESKTOP_JOURNALRECORD, DESKTOP_READOBJECTS, DESKTOP_WRITEOBJECTS,
    DF_ALLOWOTHERACCOUNTHOOK, GetThreadDesktop, GetUserObjectInformationW, HDESK, OpenInputDesktop,
    SetThreadDesktop, UOI_NAME,
};
use windows_sys::Win32::System::Threading::{
    EVENT_MODIFY_STATE, GetCurrentThreadId, OpenEventW, SetEvent,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, GetKeyboardLayoutList, HKL, INPUT, INPUT_0, INPUT_KEYBOARD,
    INPUT_MOUSE, KEYBDINPUT, MAPVK_VK_TO_VSC, MAPVK_VSC_TO_VK, MOUSEINPUT, MapVirtualKeyExW,
    SendInput, ToUnicodeEx,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateCursor, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowThreadProcessId,
    HWND_TOPMOST, KBDLLHOOKSTRUCT, KillTimer, LLKHF_EXTENDED, LLKHF_INJECTED, LLKHF_UP,
    LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PostMessageW, PostThreadMessageW, RegisterClassW,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    SPI_GETMOUSE, SPI_GETMOUSESPEED, SPI_GETSCREENSAVERRUNNING, SPI_SETMOUSE, SPI_SETMOUSESPEED,
    SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursorPos, SetTimer,
    SetWindowPos, SetWindowsHookExW, SystemParametersInfoW, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_CLIPBOARDUPDATE, WM_DISPLAYCHANGE, WM_QUIT, WM_SYSCOMMAND,
    WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// NUL-terminated UTF-16 for the system's `PCWSTR` arguments.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Ask for real pixels: without this, Windows scales coordinates on
/// high-DPI monitors and the cursor lands in the wrong place.
pub(crate) fn set_dpi_aware() {
    // SAFETY: takes a constant; fails harmlessly when a manifest or an
    // earlier call already set the awareness.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// The whole desktop, all monitors.
pub(crate) fn virtual_screen() -> Rect {
    // SAFETY: plain value queries.
    unsafe {
        Rect {
            x: GetSystemMetrics(SM_XVIRTUALSCREEN),
            y: GetSystemMetrics(SM_YVIRTUALSCREEN),
            width: GetSystemMetrics(SM_CXVIRTUALSCREEN),
            height: GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// The user configured a left-handed mouse.
pub(crate) fn buttons_swapped() -> bool {
    // SAFETY: plain value query.
    unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 }
}

pub(crate) fn cursor_pos() -> Option<(i32, i32)> {
    follow_input_desktop_soon();
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: `p` is a valid, writable POINT for the duration of the call.
    let ok = unsafe { GetCursorPos(&raw mut p) } != 0;
    ok.then_some((p.x, p.y))
}

pub(crate) fn set_cursor_pos(x: i32, y: i32) -> bool {
    follow_input_desktop_soon();
    // SAFETY: plain values.
    unsafe { SetCursorPos(x, y) != 0 }
}

fn send(input: &INPUT) {
    follow_input_desktop_soon();
    // SAFETY: one initialised INPUT, with its exact size.
    unsafe { SendInput(1, input, size_of::<INPUT>() as i32) };
}

pub(crate) fn send_key(vk: u16, scan: u16, flags: u32) {
    send(&INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    });
}

pub(crate) fn send_mouse(flags: u32, dx: i32, dy: i32, data: u32) {
    send(&INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    });
}

/// Run `f` with pointer acceleration off, so a relative move of `n`
/// pixels moves the cursor `n` pixels (C++ `deskMouseRelativeMove`).
/// The settings are changed for this session only and put back.
pub(crate) fn without_acceleration(f: impl FnOnce()) {
    let mut accel = [0i32; 3];
    let mut speed = 0i32;
    // SAFETY: SPI_GETMOUSE writes three ints and SPI_GETMOUSESPEED one int
    // into the buffers given.
    let saved = unsafe {
        SystemParametersInfoW(SPI_GETMOUSE, 0, accel.as_mut_ptr().cast(), 0) != 0
            && SystemParametersInfoW(SPI_GETMOUSESPEED, 0, (&raw mut speed).cast(), 0) != 0
    };
    if saved {
        let mut flat = [0i32; 3];
        // SAFETY: SPI_SETMOUSE reads three ints; SPI_SETMOUSESPEED takes
        // the speed itself in the pointer argument, not a pointer to it.
        unsafe {
            SystemParametersInfoW(SPI_SETMOUSE, 0, flat.as_mut_ptr().cast(), 0);
            SystemParametersInfoW(SPI_SETMOUSESPEED, 0, 10usize as *mut c_void, 0);
        }
    }
    f();
    if saved {
        // SAFETY: as above, with the values read before.
        unsafe {
            SystemParametersInfoW(SPI_SETMOUSE, 0, accel.as_mut_ptr().cast(), 0);
            SystemParametersInfoW(SPI_SETMOUSESPEED, 0, speed as usize as *mut c_void, 0);
        }
    }
}

/// Language ids of the installed keyboard layouts (the low word of each
/// `HKL`).
pub(crate) fn keyboard_layout_langids() -> Vec<u16> {
    let mut hkls: [HKL; 64] = [std::ptr::null_mut(); 64];
    // SAFETY: the buffer holds 64 handles and we pass 64 as its size.
    let n = unsafe { GetKeyboardLayoutList(64, hkls.as_mut_ptr()) };
    let n = usize::try_from(n).unwrap_or(0).min(hkls.len());
    hkls[..n]
        .iter()
        .map(|&h| (h as usize & 0xFFFF) as u16)
        .collect()
}

/// Whether a screensaver is running now.
pub(crate) fn screensaver_running() -> bool {
    let mut running: i32 = 0;
    // SAFETY: SPI_GETSCREENSAVERRUNNING writes one BOOL to the pointer,
    // which points to a live local.
    let ok = unsafe {
        SystemParametersInfoW(SPI_GETSCREENSAVERRUNNING, 0, (&raw mut running).cast(), 0)
    };
    ok != 0 && running != 0
}

/// Caps, Num and Scroll Lock as the system sees them.
pub(crate) fn toggles() -> Toggles {
    // SAFETY: plain value queries.
    let on = |vk: u32| unsafe { GetKeyState(vk as i32) } & 1 != 0;
    Toggles {
        caps: on(VK_CAPITAL),
        num: on(VK_NUMLOCK),
        scroll: on(VK_SCROLL),
    }
}

/// A keyboard layout (`HKL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SystemLayout(usize);

impl SystemLayout {
    /// The layout of the window the user is typing in: Windows keeps one
    /// per thread.
    pub(crate) fn of_foreground() -> Self {
        // SAFETY: plain queries; a null window or thread id is allowed and
        // yields the layout of the calling thread.
        let hkl = unsafe {
            let window = GetForegroundWindow();
            let thread = if window.is_null() {
                0
            } else {
                GetWindowThreadProcessId(window, null_mut())
            };
            let hkl = GetKeyboardLayout(thread);
            if hkl.is_null() {
                GetKeyboardLayout(0)
            } else {
                hkl
            }
        };
        Self(hkl as usize)
    }

    fn hkl(self) -> HKL {
        self.0 as HKL
    }

    fn to_unicode(self, vk: u32, scan: u32, keys: &[u8; 256], flags: u32) -> Typed {
        let mut buf = [0u16; 8];
        // SAFETY: `keys` is the 256-byte state array the call reads, `buf`
        // is writable for the length given.
        let n = unsafe {
            ToUnicodeEx(
                vk,
                scan,
                keys.as_ptr(),
                buf.as_mut_ptr(),
                buf.len() as i32,
                flags,
                self.hkl(),
            )
        };
        Typed::from_to_unicode(n, &buf)
    }

    /// Translate a key press the way an application would: a dead key
    /// stays pending in this thread's keyboard state and combines with the
    /// next key. `menu`: Alt is down (bit 0 of `wFlags`).
    pub(crate) fn translate(self, vk: u32, scan: u32, keys: &[u8; 256], menu: bool) -> Typed {
        self.to_unicode(vk, scan, keys, u32::from(menu))
    }

    /// Drop a dead key left pending in this thread's keyboard state.
    pub(crate) fn flush_dead_keys(self) {
        let keys = [0u8; 256];
        for _ in 0..4 {
            if !matches!(self.to_unicode(VK_SPACE, 0x39, &keys, 0), Typed::Dead(_)) {
                break;
            }
        }
    }
}

impl Layout for SystemLayout {
    fn scan_to_vk(&self, scan: u32) -> u32 {
        // SAFETY: plain values.
        unsafe { MapVirtualKeyExW(scan, MAPVK_VSC_TO_VK, self.hkl()) }
    }

    fn vk_to_scan(&self, vk: u32) -> u32 {
        // SAFETY: plain values.
        unsafe { MapVirtualKeyExW(vk, MAPVK_VK_TO_VSC, self.hkl()) }
    }

    fn typed(&self, vk: u32, scan: u32, keys: &[u8; 256]) -> Typed {
        // Bit 2: leave the keyboard state alone (Windows 10 1607+), so
        // probing dead keys does not leave one pending.
        self.to_unicode(vk, scan, keys, 1 << 2)
    }
}

pub(crate) fn current_thread_id() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetCurrentThreadId() }
}

/// End the message loop of `thread`.
pub(crate) fn quit_thread(thread: u32) {
    // SAFETY: plain values; fails harmlessly if the thread is gone.
    unsafe { PostThreadMessageW(thread, WM_QUIT, 0, 0) };
}

/// Messages the window passes to its handler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowEvent {
    /// Monitors were added, removed or resized.
    DisplayChange,
    /// Something was copied; `ours` when this window wrote it.
    ClipboardUpdate { ours: bool },
}

type WindowHandler = Box<dyn FnMut(WindowEvent)>;
type HookHandler = Box<dyn FnMut(HookEvent) -> bool>;

thread_local! {
    static WINDOW_HANDLER: RefCell<Option<WindowHandler>> = const { RefCell::new(None) };
    static HOOK_HANDLER: RefCell<Option<HookHandler>> = const { RefCell::new(None) };
    static HOOKS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Run a handler, dropping the event if the handler is already running
/// (the system can re-enter a window procedure) and containing panics,
/// which must not unwind into the system.
type HandlerSlot<E, R> = std::thread::LocalKey<RefCell<Option<Box<dyn FnMut(E) -> R>>>>;

fn dispatch<E, R>(slot: &'static HandlerSlot<E, R>, event: E) -> Option<R> {
    slot.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        let handler = guard.as_mut()?;
        match catch_unwind(AssertUnwindSafe(|| handler(event))) {
            Ok(r) => Some(r),
            Err(_) => {
                log::error!("windows backend: a handler panicked");
                None
            }
        }
    })
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let event = match msg {
        WM_DISPLAYCHANGE => Some(WindowEvent::DisplayChange),
        WM_CLIPBOARDUPDATE => Some(WindowEvent::ClipboardUpdate {
            // SAFETY: no arguments.
            ours: unsafe { GetClipboardOwner() } == hwnd,
        }),
        _ => None,
    };
    if let Some(event) = event {
        if dispatch(&WINDOW_HANDLER, event).is_some() {
            return 0;
        }
    }
    // SAFETY: passes on the arguments the system gave this procedure.
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

/// The backend's window: hidden, except while input is captured, when a
/// 1×1 topmost window under the cursor hides it (its class cursor is
/// blank). It also receives display and clipboard notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Window(usize);

const CLASS_NAME: &str = "DeskrustRemoteScreen";

impl Window {
    /// Ask Windows to start the screensaver (if one is configured), as the
    /// system menu's command does.
    pub(crate) fn start_screensaver(self) {
        // SAFETY: posting a message to our own live window; the call does
        // not touch memory we own.
        unsafe { PostMessageW(self.hwnd(), WM_SYSCOMMAND, SC_SCREENSAVE as usize, 0) };
    }

    fn hwnd(self) -> HWND {
        self.0 as HWND
    }

    /// For sharing the current window across threads (it changes when the
    /// backend moves to another desktop).
    pub(crate) fn to_raw(self) -> usize {
        self.0
    }

    pub(crate) fn from_raw(raw: usize) -> Self {
        Self(raw)
    }

    /// Create the window on the calling thread, which must then run
    /// [`run_message_loop`]. `handler` runs on that thread.
    pub(crate) fn create(handler: impl FnMut(WindowEvent) + 'static) -> Result<Self, String> {
        // A 32×32 monochrome cursor: AND mask all ones, XOR mask all
        // zeros, so every pixel shows the screen behind it.
        let and_plane = [0xffu8; 128];
        let xor_plane = [0u8; 128];
        let class = wide(CLASS_NAME);
        let title = wide("deskrust-remote");
        // SAFETY: the planes and strings outlive the calls that read them;
        // the class registration copies what it needs. Registering a class
        // that already exists (a second screen in this process) fails
        // harmlessly and the existing class is used.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(null());
            let cursor = CreateCursor(
                instance,
                0,
                0,
                32,
                32,
                and_plane.as_ptr().cast(),
                xor_plane.as_ptr().cast(),
            );
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(window_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: null_mut(),
                hCursor: cursor,
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&raw const wc);
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                instance,
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(format!(
                "cannot create the backend window: {}",
                std::io::Error::last_os_error()
            ));
        }
        WINDOW_HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(handler)));
        // SAFETY: `hwnd` is the window just created on this thread.
        if unsafe { AddClipboardFormatListener(hwnd) } == 0 {
            log::warn!(
                "cannot watch the clipboard: {}",
                std::io::Error::last_os_error()
            );
        }
        Ok(Self(hwnd as usize))
    }

    /// Show the window under the cursor at (`x`, `y`). Works from any
    /// thread; the window's thread must be running its message loop.
    pub(crate) fn show_at(self, x: i32, y: i32) {
        // SAFETY: plain values and a window handle that is valid until
        // `destroy`; a stale handle makes the call fail, nothing more.
        unsafe {
            SetWindowPos(
                self.hwnd(),
                HWND_TOPMOST,
                x,
                y,
                1,
                1,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub(crate) fn hide(self) {
        // SAFETY: as in `show_at`.
        unsafe {
            SetWindowPos(
                self.hwnd(),
                null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_HIDEWINDOW,
            );
        }
    }

    /// Tear down on the window's own thread, after its message loop.
    pub(crate) fn destroy(self) {
        uninstall_hooks();
        WINDOW_HANDLER.with(|h| h.borrow_mut().take());
        // SAFETY: the window belongs to this thread and is not used after.
        unsafe {
            RemoveClipboardFormatListener(self.hwnd());
            DestroyWindow(self.hwnd());
        }
    }
}

/// Why [`run_message_loop`] returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoopEnd {
    /// [`quit_thread`] was called.
    Quit,
    /// Input now goes to another desktop (a UAC prompt, the logon or lock
    /// screen, or back): the thread must drop its window and hooks and
    /// move there, see [`follow_input_desktop`].
    DesktopChanged,
}

/// How often the window thread checks which desktop receives input.
const DESKTOP_CHECK_MS: u32 = 250;

/// Dispatch this thread's messages until [`quit_thread`] or until input
/// moves to another desktop this process can open.
pub(crate) fn run_message_loop() -> LoopEnd {
    // SAFETY: a thread timer (no window, no callback): it posts WM_TIMER
    // to this thread's queue and is killed below.
    let timer = unsafe { SetTimer(null_mut(), 0, DESKTOP_CHECK_MS, None) };
    let mut msg = MSG::default();
    let end = loop {
        // SAFETY: `msg` is a valid, writable MSG.
        let r = unsafe { GetMessageW(&raw mut msg, null_mut(), 0, 0) };
        if r == 0 || r == -1 {
            break LoopEnd::Quit;
        }
        if timer != 0 && msg.message == WM_TIMER && msg.hwnd.is_null() && msg.wParam == timer {
            if input_desktop_name().is_some_and(|n| Some(n) != thread_desktop_name()) {
                break LoopEnd::DesktopChanged;
            }
            continue;
        }
        // SAFETY: `msg` was filled in by GetMessageW.
        unsafe {
            TranslateMessage(&raw const msg);
            DispatchMessageW(&raw const msg);
        }
    };
    if timer != 0 {
        // SAFETY: the thread timer created above.
        unsafe { KillTimer(null_mut(), timer) };
    }
    end
}

// Desktops. Input goes to one desktop at a time: the user's ("Default"),
// or the secure desktop ("Winlogon") of UAC prompts, the logon screen and
// Ctrl+Alt+Del. SendInput, hooks and windows only work on the desktop of
// their thread, so threads move to wherever input goes. Only a process
// running as SYSTEM (started by the service) can open the secure desktop;
// in a normal process OpenInputDesktop fails there and nothing moves.

/// Rights to inject input, hook it and create windows on a desktop
/// (what `GENERIC_WRITE` gives, plus reading its name).
const DESKTOP_RIGHTS: u32 = DESKTOP_CREATEWINDOW
    | DESKTOP_CREATEMENU
    | DESKTOP_HOOKCONTROL
    | DESKTOP_JOURNALRECORD
    | DESKTOP_JOURNALPLAYBACK
    | DESKTOP_WRITEOBJECTS
    | DESKTOP_READOBJECTS
    | DESKTOP_ENUMERATE;

/// How often an injecting thread checks the input desktop.
const FOLLOW_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

thread_local! {
    /// The desktop handle this thread opened and moved to, if any.
    static OPENED_DESKTOP: Cell<usize> = const { Cell::new(0) };
    static LAST_FOLLOW: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

fn desktop_name(desk: HDESK) -> Option<String> {
    let mut buf = [0u16; 256];
    let mut needed = 0u32;
    // SAFETY: `buf` is writable for the byte length given; `desk` is a
    // desktop handle that stays open during the call.
    let ok = unsafe {
        GetUserObjectInformationW(
            desk as HANDLE,
            UOI_NAME,
            buf.as_mut_ptr().cast(),
            size_of_val(&buf) as u32,
            &raw mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

fn open_input_desktop() -> Option<HDESK> {
    // SAFETY: plain values; the handle is closed by the callers.
    let desk = unsafe { OpenInputDesktop(DF_ALLOWOTHERACCOUNTHOOK, 0, DESKTOP_RIGHTS) };
    (!desk.is_null()).then_some(desk)
}

/// The name of the desktop that receives input, if this process may
/// open it.
fn input_desktop_name() -> Option<String> {
    let desk = open_input_desktop()?;
    let name = desktop_name(desk);
    // SAFETY: the handle opened above, not assigned to any thread.
    unsafe { CloseDesktop(desk) };
    name
}

fn thread_desktop_name() -> Option<String> {
    // SAFETY: plain value; the returned handle is not closed (the system
    // owns it).
    let desk = unsafe { GetThreadDesktop(GetCurrentThreadId()) };
    if desk.is_null() {
        return None;
    }
    desktop_name(desk)
}

/// Move the calling thread to the desktop that receives input, if that
/// changed and this process may open it. Returns the new desktop's name.
/// Fails (and returns `None`) while the thread owns windows or hooks.
pub(crate) fn follow_input_desktop() -> Option<String> {
    let desk = open_input_desktop()?;
    let name = desktop_name(desk);
    if name.is_none() || name == thread_desktop_name() {
        // SAFETY: the handle opened above, not assigned to any thread.
        unsafe { CloseDesktop(desk) };
        return None;
    }
    // SAFETY: a desktop handle opened above with the rights threads need.
    if unsafe { SetThreadDesktop(desk) } == 0 {
        log::debug!(
            "cannot move to the {} desktop: {}",
            name.as_deref().unwrap_or("?"),
            std::io::Error::last_os_error()
        );
        // SAFETY: as above; the thread did not take it.
        unsafe { CloseDesktop(desk) };
        return None;
    }
    let previous = OPENED_DESKTOP.with(|d| d.replace(desk as usize));
    if previous != 0 {
        // SAFETY: the handle this thread opened before; no thread uses it
        // since the switch above.
        unsafe { CloseDesktop(previous as HDESK) };
    }
    log::info!(
        "input now goes to the {} desktop",
        name.as_deref().unwrap_or("?")
    );
    name
}

/// [`follow_input_desktop`] at most every [`FOLLOW_INTERVAL`] per thread:
/// cheap enough to run before every injected event.
fn follow_input_desktop_soon() {
    let now = std::time::Instant::now();
    let due = LAST_FOLLOW.with(|last| match last.get() {
        Some(t) if now.duration_since(t) < FOLLOW_INTERVAL => false,
        _ => {
            last.set(Some(now));
            true
        }
    });
    if due {
        follow_input_desktop();
    }
}

/// Name of the event the service (`deskrust-remote-daemon`) waits on to
/// send Ctrl+Alt+Del with `SendSAS`. Must match the daemon's constant.
const SAS_EVENT_NAME: &str = "Global\\DeskRustRemoteSendSAS";

/// Ask the service to send Ctrl+Alt+Del: Windows ignores an injected
/// Ctrl+Alt+Del, only `SendSAS` from a service works. `false` when the
/// service is not running (or this process may not signal it).
pub(crate) fn request_secure_attention() -> bool {
    let name = wide(SAS_EVENT_NAME);
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
    if event.is_null() {
        return false;
    }
    // SAFETY: the event handle opened above, closed right after.
    unsafe {
        let ok = SetEvent(event) != 0;
        CloseHandle(event);
        ok
    }
}

/// Input seen by the low-level hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookEvent {
    Key {
        vk: u32,
        scan: u32,
        extended: bool,
        up: bool,
        injected: bool,
    },
    Mouse {
        /// `WM_MOUSEMOVE`, `WM_LBUTTONDOWN`...
        msg: u32,
        x: i32,
        y: i32,
        /// `mouseData`: wheel delta or X button in the high word.
        data: u32,
        injected: bool,
    },
}

unsafe extern "system" fn keyboard_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_KEYBOARD_LL with a non-negative code, `l` points
        // to a KBDLLHOOKSTRUCT valid for the duration of this call.
        let info = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        let event = HookEvent::Key {
            vk: info.vkCode,
            scan: info.scanCode,
            extended: info.flags & LLKHF_EXTENDED != 0,
            up: info.flags & LLKHF_UP != 0,
            injected: info.flags & LLKHF_INJECTED != 0,
        };
        if dispatch(&HOOK_HANDLER, event) == Some(true) {
            return 1;
        }
    }
    // SAFETY: passes on the arguments the system gave this hook.
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

unsafe extern "system" fn mouse_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_MOUSE_LL with a non-negative code, `l` points to
        // an MSLLHOOKSTRUCT valid for the duration of this call.
        let info = unsafe { &*(l as *const MSLLHOOKSTRUCT) };
        let event = HookEvent::Mouse {
            msg: w as u32,
            x: info.pt.x,
            y: info.pt.y,
            data: info.mouseData,
            injected: info.flags & LLMHF_INJECTED != 0,
        };
        if dispatch(&HOOK_HANDLER, event) == Some(true) {
            return 1;
        }
    }
    // SAFETY: passes on the arguments the system gave this hook.
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}

/// Install the low-level keyboard and mouse hooks on the calling thread,
/// which must run [`run_message_loop`]: the system calls the hooks from
/// it. `handler` returns `true` to swallow the event.
///
/// # Errors
/// The system refused a hook.
pub(crate) fn install_hooks(
    handler: impl FnMut(HookEvent) -> bool + 'static,
) -> Result<(), String> {
    HOOK_HANDLER.with(|h| *h.borrow_mut() = Some(Box::new(handler)));
    // SAFETY: the hook procedures are `extern "system"` functions with the
    // HOOKPROC signature; a null module is allowed for low-level hooks.
    let (mouse, keyboard) = unsafe {
        let instance = GetModuleHandleW(null());
        (
            SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), instance, 0),
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook), instance, 0),
        )
    };
    HOOKS.with(|h| {
        let mut h = h.borrow_mut();
        for hook in [mouse, keyboard] {
            if !hook.is_null() {
                h.push(hook as usize);
            }
        }
    });
    if mouse.is_null() || keyboard.is_null() {
        let err = std::io::Error::last_os_error();
        uninstall_hooks();
        return Err(format!("cannot install the input hooks: {err}"));
    }
    Ok(())
}

fn uninstall_hooks() {
    for hook in HOOKS.with(|h| std::mem::take(&mut *h.borrow_mut())) {
        // SAFETY: a hook this thread installed and has not removed yet.
        unsafe { UnhookWindowsHookEx(hook as *mut c_void) };
    }
    HOOK_HANDLER.with(|h| h.borrow_mut().take());
}

/// The clipboard, open for this window until dropped.
struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open(owner: Window) -> Option<Self> {
        // Another application may hold it for a moment.
        for _ in 0..10 {
            // SAFETY: a window handle (or a stale one, which fails).
            if unsafe { OpenClipboard(owner.hwnd()) } != 0 {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        None
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: the clipboard was opened by this guard.
        unsafe { CloseClipboard() };
    }
}

fn html_format() -> u32 {
    let name = wide("HTML Format");
    // SAFETY: NUL-terminated string that outlives the call.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

/// The bytes of one clipboard format; the clipboard must be open.
fn read_format(_open: &OpenClipboardGuard, format: u32) -> Option<Vec<u8>> {
    // SAFETY: the clipboard is open (the guard proves it). The handle it
    // returns stays owned by the clipboard; it is locked, copied from
    // within its reported size, and unlocked before the clipboard closes.
    unsafe {
        let handle = GetClipboardData(format);
        if handle.is_null() {
            return None;
        }
        let size = GlobalSize(handle);
        let ptr = GlobalLock(handle).cast::<u8>();
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr, size).to_vec();
        GlobalUnlock(handle);
        Some(bytes)
    }
}

/// Put `bytes` on the open clipboard as `format`.
fn write_format(_open: &OpenClipboardGuard, format: u32, bytes: &[u8]) -> bool {
    // SAFETY: the memory is allocated with the size written to it; on
    // success the clipboard owns it, on failure it is freed here.
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1));
        if handle.is_null() {
            return false;
        }
        let ptr = GlobalLock(handle).cast::<u8>();
        if ptr.is_null() {
            GlobalFree(handle);
            return false;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(handle);
        if SetClipboardData(format, handle).is_null() {
            GlobalFree(handle);
            return false;
        }
        true
    }
}

/// What the clipboard holds in the formats the protocol carries.
#[derive(Debug, Default)]
pub(crate) struct ClipboardContents {
    /// `CF_UNICODETEXT`, as UTF-16 units.
    pub(crate) text: Option<Vec<u16>>,
    /// `HTML Format` (CF_HTML), as bytes.
    pub(crate) html: Option<Vec<u8>>,
    /// `CF_DIB`: the protocol's bitmap format as is.
    pub(crate) dib: Option<Vec<u8>>,
}

/// The clipboard's text and HTML, `None` if it cannot be opened.
pub(crate) fn read_clipboard(owner: Window) -> Option<ClipboardContents> {
    let open = OpenClipboardGuard::open(owner)?;
    let text = read_format(&open, u32::from(CF_UNICODETEXT)).map(|b| {
        b.chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect()
    });
    let html = read_format(&open, html_format());
    let dib = read_format(&open, u32::from(CF_DIB));
    Some(ClipboardContents { text, html, dib })
}

/// Replace the clipboard; `owner` becomes its owner.
pub(crate) fn write_clipboard(
    owner: Window,
    text: Option<&[u16]>,
    html: Option<&[u8]>,
    dib: Option<&[u8]>,
) -> bool {
    let Some(open) = OpenClipboardGuard::open(owner) else {
        return false;
    };
    // SAFETY: the clipboard is open.
    if unsafe { EmptyClipboard() } == 0 {
        return false;
    }
    let mut ok = true;
    if let Some(text) = text {
        let bytes: Vec<u8> = text.iter().flat_map(|u| u.to_le_bytes()).collect();
        ok &= write_format(&open, u32::from(CF_UNICODETEXT), &bytes);
    }
    if let Some(html) = html {
        let mut bytes = html.to_vec();
        bytes.push(0);
        ok &= write_format(&open, html_format(), &bytes);
    }
    if let Some(dib) = dib {
        ok &= write_format(&open, u32::from(CF_DIB), dib);
    }
    ok
}
