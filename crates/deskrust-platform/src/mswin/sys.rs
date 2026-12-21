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
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_BUFFER_OVERFLOW, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::SC_SCREENSAVE;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    IP_ADAPTER_ADDRESSES_LH,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6,
};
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
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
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
    SM_CMONITORS, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_SWAPBUTTON, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SPI_GETMOUSE, SPI_GETMOUSESPEED, SPI_GETSCREENSAVERRUNNING, SPI_SETMOUSE,
    SPI_SETMOUSESPEED, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SetCursorPos, SetTimer, SetWindowPos, SetWindowsHookExW, SystemParametersInfoW,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_CLIPBOARDUPDATE,
    WM_DISPLAYCHANGE, WM_QUIT, WM_SYSCOMMAND, WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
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

// ---- About this computer (shown to the other DeskRust Remote) ----

/// Windows' name, edition and version from the registry, like
/// `Windows 11 Pro 24H2`.
pub(crate) fn windows_name() -> Option<String> {
    let key = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let read = |value: &str| -> Option<String> {
        let value = wide(value);
        let mut buf = [0u16; 256];
        let mut size = u32::try_from(std::mem::size_of_val(&buf)).unwrap_or(0);
        // SAFETY: the key and value names are NUL-terminated and live; the
        // buffer is a live local and `size` is its length in bytes, which
        // Windows does not write past. RRF_RT_REG_SZ ends the text with NUL.
        let err = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        if err != 0 {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    };
    let mut name = read("ProductName")?;
    let build: u32 = read("CurrentBuildNumber")
        .and_then(|b| b.trim().parse().ok())
        .unwrap_or(0);
    // Windows 11 still says "Windows 10" here; its builds start at 22000.
    if build >= 22000 {
        name = name.replacen("Windows 10", "Windows 11", 1);
    }
    if let Some(v) = read("DisplayVersion").filter(|v| !v.is_empty()) {
        name.push(' ');
        name.push_str(&v);
    }
    Some(name)
}

/// Battery percent, charging, on mains power; `None` without a battery.
pub(crate) fn battery() -> Option<(u8, bool, bool)> {
    let mut s = SYSTEM_POWER_STATUS::default();
    // SAFETY: a live local the call fills in.
    if unsafe { GetSystemPowerStatus(&raw mut s) } == 0 {
        return None;
    }
    // 128: no system battery; 255: unknown.
    if s.BatteryFlag == 128 || s.BatteryFlag == 255 || s.BatteryLifePercent > 100 {
        return None;
    }
    Some((
        s.BatteryLifePercent,
        s.BatteryFlag & 8 != 0,
        s.ACLineStatus == 1,
    ))
}

/// How many monitors are on.
/// Each monitor in virtual-screen coordinates, and whether it is the
/// primary one.
pub(crate) fn monitor_rects() -> Vec<(Rect, bool)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows_sys::core::BOOL;
    const PRIMARY: u32 = 1; // MONITORINFOF_PRIMARY

    unsafe extern "system" fn each(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        // SAFETY: `data` is the address of the Vec below, alive for the
        // whole EnumDisplayMonitors call, which calls us on its thread.
        let list = unsafe { &mut *(data as *mut Vec<(Rect, bool)>) };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            rcWork: RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            dwFlags: 0,
        };
        // SAFETY: `info` is a live MONITORINFO with its size set.
        if unsafe { GetMonitorInfoW(monitor, &raw mut info) } != 0 && list.len() < 32 {
            let r = info.rcMonitor;
            list.push((
                Rect {
                    x: r.left,
                    y: r.top,
                    width: r.right - r.left,
                    height: r.bottom - r.top,
                },
                info.dwFlags & PRIMARY != 0,
            ));
        }
        1
    }

    let mut list: Vec<(Rect, bool)> = Vec::new();
    // SAFETY: no DC and no clip: every monitor; the callback only touches
    // `list` through the pointer we pass, which outlives the call.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(each),
            &raw mut list as LPARAM,
        );
    }
    list
}

/// The keyboard layout's name as Windows shows it ("Latin American"),
/// from its id and the registry.
pub(crate) fn keyboard_layout_name() -> Option<String> {
    use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutNameW;
    let mut id = [0u16; 9]; // KL_NAMELENGTH
    // SAFETY: the buffer holds KL_NAMELENGTH characters, as required.
    if unsafe { GetKeyboardLayoutNameW(id.as_mut_ptr()) } == 0 {
        return None;
    }
    let id = String::from_utf16_lossy(&id[..id.iter().position(|&c| c == 0).unwrap_or(8)]);
    let key: Vec<u16> = format!("SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\{id}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let value: Vec<u16> = "Layout Text".encode_utf16().chain(Some(0)).collect();
    let mut buf = [0u16; 128];
    let mut size = u32::try_from(std::mem::size_of_val(&buf)).unwrap_or(0);
    // SAFETY: key and value are NUL-terminated; `buf` holds `size` bytes,
    // which the call updates to what it wrote.
    let err = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    if err != 0 {
        return Some(id);
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let name = String::from_utf16_lossy(&buf[..len]);
    Some(if name.trim().is_empty() { id } else { name })
}

pub(crate) fn monitor_count() -> u16 {
    // SAFETY: a plain value query.
    u16::try_from(unsafe { GetSystemMetrics(SM_CMONITORS) }).unwrap_or(0)
}

/// A network adapter and its addresses.
#[derive(Debug)]
pub(crate) struct Adapter {
    /// What the user sees: `Wi-Fi`, `Ethernet 2`.
    pub(crate) name: String,
    /// `IF_TYPE_*`: 6 Ethernet, 71 Wi-Fi, 24 loopback, 131 tunnel.
    pub(crate) if_type: u32,
    pub(crate) addresses: Vec<IpAddr>,
}

/// Read a NUL-terminated UTF-16 string Windows owns.
fn read_pwstr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: Windows gives a NUL-terminated string; we stop at the NUL
    // and never read more than 512 units.
    while len < 512 && unsafe { *p.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the `len` units before the NUL were just read one by one.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
}

fn sockaddr_ip(sa: *const SOCKADDR) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    // SAFETY: Windows points it at a SOCKADDR_IN or a SOCKADDR_IN6, as its
    // family says, inside the adapter buffer that is still alive.
    unsafe {
        match (*sa).sa_family {
            AF_INET => {
                let v4 = &*sa.cast::<SOCKADDR_IN>();
                Some(IpAddr::V4(Ipv4Addr::from(
                    v4.sin_addr.S_un.S_addr.to_ne_bytes(),
                )))
            }
            AF_INET6 => {
                let v6 = &*sa.cast::<SOCKADDR_IN6>();
                Some(IpAddr::V6(Ipv6Addr::from(v6.sin6_addr.u.Byte)))
            }
            _ => None,
        }
    }
}

/// The network adapters with their unicast addresses.
pub(crate) fn adapters() -> Vec<Adapter> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    let mut size: u32 = 16 * 1024;
    for _ in 0..3 {
        // u64s so the structures Windows writes are 8-aligned.
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: `buf` is at least `size` bytes, 8-aligned and alive
        // during the call; Windows writes at most `size` bytes, or sets
        // `size` to what it needs and returns ERROR_BUFFER_OVERFLOW.
        let err = unsafe {
            GetAdaptersAddresses(u32::from(AF_UNSPEC), flags, null(), first, &raw mut size)
        };
        if err == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if err != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut p = first.cast_const();
        while !p.is_null() {
            // SAFETY: Windows built this list inside `buf`, which is still
            // alive; each `Next` is null or points into it.
            let a = unsafe { &*p };
            let mut addresses = Vec::new();
            let mut u = a.FirstUnicastAddress.cast_const();
            while !u.is_null() {
                // SAFETY: as above, the address list is inside `buf`.
                let ua = unsafe { &*u };
                if let Some(ip) = sockaddr_ip(ua.Address.lpSockaddr) {
                    addresses.push(ip);
                }
                u = ua.Next.cast_const();
            }
            out.push(Adapter {
                name: read_pwstr(a.FriendlyName),
                if_type: a.IfType,
                addresses,
            });
            p = a.Next.cast_const();
        }
        drop(buf);
        return out;
    }
    Vec::new()
}

/// The pixels of `area` of the desktop (all monitors), BGRA rows without
/// padding, read with GDI from the screen as the user sees it.
pub(crate) fn capture_screen(area: Rect) -> Result<Vec<u8>, String> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, ReleaseDC, SRCCOPY,
        SelectObject,
    };
    let (w, h) = (area.width, area.height);
    if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
        return Err(format!("the desktop has an odd size, {w}x{h}"));
    }
    // SAFETY: every handle is checked before use and released on every
    // path; the DIB section's memory (`bits`) is w*h*4 bytes, top-down
    // (negative height), and is read only while the bitmap exists.
    unsafe {
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err("cannot open the screen".into());
        }
        let mem = CreateCompatibleDC(screen);
        if mem.is_null() {
            ReleaseDC(null_mut(), screen);
            return Err("cannot create a drawing context".into());
        }
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w;
        info.bmiHeader.biHeight = -h;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = null_mut();
        let bitmap = CreateDIBSection(
            mem,
            &raw const info,
            DIB_RGB_COLORS,
            &raw mut bits,
            null_mut(),
            0,
        );
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(mem);
            ReleaseDC(null_mut(), screen);
            return Err("not enough memory for a picture of the screen".into());
        }
        let old = SelectObject(mem, bitmap);
        let copied = BitBlt(
            mem,
            0,
            0,
            w,
            h,
            screen,
            area.x,
            area.y,
            SRCCOPY | CAPTUREBLT,
        );
        let len = w as usize * h as usize * 4;
        let pixels =
            (copied != 0).then(|| std::slice::from_raw_parts(bits.cast::<u8>(), len).to_vec());
        SelectObject(mem, old);
        DeleteObject(bitmap);
        DeleteDC(mem);
        ReleaseDC(null_mut(), screen);
        pixels.ok_or_else(|| {
            "cannot copy the screen (a secure desktop, such as UAC, may be showing)".into()
        })
    }
}
