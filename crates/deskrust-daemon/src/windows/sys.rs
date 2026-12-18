//! Every call into Windows the service makes, behind safe functions.
//!
//! The service control manager, tokens, sessions, processes, the registry
//! and `SendSAS` exist only as system calls, so this is the one module of
//! the crate that uses `unsafe`. Each block states why the call is sound;
//! nothing outside this file touches a raw pointer or a handle.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_CALL_NOT_IMPLEMENTED, ERROR_SERVICE_ALREADY_RUNNING,
    ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_NOT_ACTIVE, GetLastError, HANDLE,
    INVALID_HANDLE_VALUE, LocalFree, NO_ERROR, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::Authentication::Identity::SendSAS;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    DuplicateTokenEx, GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    SecurityIdentification, SetTokenInformation, TOKEN_ALL_ACCESS, TOKEN_ELEVATION, TOKEN_QUERY,
    TokenElevation, TokenPrimary, TokenSessionId,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_APPEND_DATA, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_ALWAYS, SYNCHRONIZE,
};
use windows_sys::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE,
    RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows_sys::Win32::System::Services::{
    ChangeServiceConfig2W, ChangeServiceConfigW, CloseServiceHandle, ControlService,
    CreateServiceW, DeleteService, OpenSCManagerW, OpenServiceW, QUERY_SERVICE_CONFIGW,
    QueryServiceConfigW, QueryServiceStatus, RegisterServiceCtrlHandlerExW, SC_HANDLE,
    SC_MANAGER_ALL_ACCESS, SC_MANAGER_CONNECT, SERVICE_ACCEPT_SESSIONCHANGE,
    SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS, SERVICE_AUTO_START,
    SERVICE_CONFIG_DESCRIPTION, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SESSIONCHANGE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_DEMAND_START, SERVICE_DESCRIPTIONW,
    SERVICE_ERROR_NORMAL, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW, StartServiceW,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateProcessAsUserW,
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOW, SetEvent, TerminateProcess, WaitForSingleObject,
};

/// NUL-terminated UTF-16 for the system's string arguments.
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt as _;
    p.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn last_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

/// The raw code of the last system error.
pub(crate) fn last_error_code() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetLastError() }
}

/// A kernel handle, closed when dropped.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: a handle this module opened and nothing else closes.
            unsafe { CloseHandle(self.0) };
        }
    }
}

// Who is running this.

/// Whether this process runs with administrator rights (elevated).
pub(crate) fn is_elevated() -> bool {
    let mut token: HANDLE = null_mut();
    // SAFETY: the pseudo handle of this process; `token` is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return false;
    }
    let token = Handle(token);
    let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut len = 0u32;
    // SAFETY: `elevation` is writable for the size given.
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            (&raw mut elevation).cast(),
            size_of::<TOKEN_ELEVATION>() as u32,
            &raw mut len,
        )
    };
    ok != 0 && elevation.TokenIsElevated != 0
}

// The service control manager.

/// A service control manager handle, closed when dropped.
struct Sc(SC_HANDLE);

impl Drop for Sc {
    fn drop(&mut self) {
        // SAFETY: a handle this module opened and nothing else closes.
        unsafe { CloseServiceHandle(self.0) };
    }
}

fn open_manager(access: u32) -> Result<Sc, std::io::Error> {
    // SAFETY: null machine and database mean this computer's active one.
    let h = unsafe { OpenSCManagerW(null(), null(), access) };
    if h.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Sc(h))
}

fn open_service(manager: &Sc, name: &str, access: u32) -> Result<Option<Sc>, std::io::Error> {
    let name = wide(name);
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let h = unsafe { OpenServiceW(manager.0, name.as_ptr(), access) };
    if h.is_null() {
        if last_error_code() == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(None);
        }
        return Err(std::io::Error::last_os_error());
    }
    Ok(Some(Sc(h)))
}

fn query_state(service: &Sc) -> Option<u32> {
    let mut status = SERVICE_STATUS::default();
    // SAFETY: `status` is a valid, writable SERVICE_STATUS.
    let ok = unsafe { QueryServiceStatus(service.0, &raw mut status) } != 0;
    ok.then_some(status.dwCurrentState)
}

/// Wait up to `limit` for the service to reach `state`.
fn wait_state(service: &Sc, state: u32, limit: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < limit {
        if query_state(service) == Some(state) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    query_state(service) == Some(state)
}

/// What [`service_info`] found.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ServiceInfo {
    pub(crate) running: bool,
    pub(crate) stopped: bool,
    pub(crate) at_boot: bool,
}

/// The service's state, or `None` if it is not installed.
///
/// # Errors
/// The service manager cannot be asked.
pub(crate) fn service_info(name: &str) -> Result<Option<ServiceInfo>, std::io::Error> {
    let manager = open_manager(SC_MANAGER_CONNECT)?;
    let Some(service) = open_service(&manager, name, SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG)?
    else {
        return Ok(None);
    };
    let state = query_state(&service);
    // QUERY_SERVICE_CONFIGW is followed by its strings: 8 KiB, aligned.
    let mut buf = vec![0u64; 1024];
    let mut needed = 0u32;
    // SAFETY: `buf` is writable for the byte size given and aligned for
    // QUERY_SERVICE_CONFIGW.
    let ok = unsafe {
        QueryServiceConfigW(
            service.0,
            buf.as_mut_ptr().cast::<QUERY_SERVICE_CONFIGW>(),
            (buf.len() * 8) as u32,
            &raw mut needed,
        )
    } != 0;
    let at_boot = ok && {
        // SAFETY: the call succeeded, so `buf` starts with an initialised
        // QUERY_SERVICE_CONFIGW.
        let config = unsafe { &*buf.as_ptr().cast::<QUERY_SERVICE_CONFIGW>() };
        config.dwStartType == SERVICE_AUTO_START
    };
    Ok(Some(ServiceInfo {
        running: state == Some(SERVICE_RUNNING),
        stopped: state == Some(SERVICE_STOPPED),
        at_boot,
    }))
}

/// Install the service, or update it if it exists. It runs as
/// LocalSystem; `at_boot` starts it with Windows, else it starts only on
/// request.
///
/// # Errors
/// The service manager refused (usually: not an administrator).
pub(crate) fn install_service(
    name: &str,
    display: &str,
    description: &str,
    command_line: &str,
    at_boot: bool,
) -> Result<(), std::io::Error> {
    let manager = open_manager(SC_MANAGER_ALL_ACCESS)?;
    let start = if at_boot {
        SERVICE_AUTO_START
    } else {
        SERVICE_DEMAND_START
    };
    let (name_w, display_w, command_w) = (wide(name), wide(display), wide(command_line));
    let service = match open_service(&manager, name, SERVICE_ALL_ACCESS)? {
        Some(service) => {
            // SAFETY: the strings are NUL-terminated and outlive the call;
            // nulls leave the other fields as they are.
            let ok = unsafe {
                ChangeServiceConfigW(
                    service.0,
                    SERVICE_WIN32_OWN_PROCESS,
                    start,
                    SERVICE_ERROR_NORMAL,
                    command_w.as_ptr(),
                    null(),
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    display_w.as_ptr(),
                )
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            service
        }
        None => {
            // SAFETY: as above; a null account means LocalSystem.
            let h = unsafe {
                CreateServiceW(
                    manager.0,
                    name_w.as_ptr(),
                    display_w.as_ptr(),
                    SERVICE_ALL_ACCESS,
                    SERVICE_WIN32_OWN_PROCESS,
                    start,
                    SERVICE_ERROR_NORMAL,
                    command_w.as_ptr(),
                    null(),
                    null_mut(),
                    null(),
                    null(),
                    null(),
                )
            };
            if h.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            Sc(h)
        }
    };
    let mut text = wide(description);
    let info = SERVICE_DESCRIPTIONW {
        lpDescription: text.as_mut_ptr(),
    };
    // SAFETY: `info` and the text it points to outlive the call. A
    // failure only leaves the description empty.
    unsafe {
        ChangeServiceConfig2W(
            service.0,
            SERVICE_CONFIG_DESCRIPTION,
            (&raw const info).cast(),
        )
    };
    Ok(())
}

/// Start the service and wait until it runs.
///
/// # Errors
/// It is not installed, or Windows refused to start it.
pub(crate) fn start_service(name: &str) -> Result<(), std::io::Error> {
    let manager = open_manager(SC_MANAGER_CONNECT)?;
    let service = open_service(&manager, name, SERVICE_ALL_ACCESS)?
        .ok_or_else(|| std::io::Error::from_raw_os_error(ERROR_SERVICE_DOES_NOT_EXIST as i32))?;
    // SAFETY: no arguments for the service.
    if unsafe { StartServiceW(service.0, 0, null()) } == 0
        && last_error_code() != ERROR_SERVICE_ALREADY_RUNNING
    {
        return Err(std::io::Error::last_os_error());
    }
    if !wait_state(&service, SERVICE_RUNNING, Duration::from_secs(15)) {
        return Err(std::io::Error::other(
            "the service did not report running in time",
        ));
    }
    Ok(())
}

/// Stop the service (if installed and running) and wait until it stops.
///
/// # Errors
/// Windows refused to stop it.
pub(crate) fn stop_service(name: &str) -> Result<(), std::io::Error> {
    let manager = open_manager(SC_MANAGER_CONNECT)?;
    let Some(service) = open_service(&manager, name, SERVICE_ALL_ACCESS)? else {
        return Ok(());
    };
    let mut status = SERVICE_STATUS::default();
    // SAFETY: `status` is a valid, writable SERVICE_STATUS.
    if unsafe { ControlService(service.0, SERVICE_CONTROL_STOP, &raw mut status) } == 0 {
        if last_error_code() == ERROR_SERVICE_NOT_ACTIVE {
            return Ok(());
        }
        return Err(std::io::Error::last_os_error());
    }
    if !wait_state(&service, SERVICE_STOPPED, Duration::from_secs(20)) {
        return Err(std::io::Error::other("the service did not stop in time"));
    }
    Ok(())
}

/// Remove the service (it must be stopped first to go at once).
///
/// # Errors
/// Windows refused.
pub(crate) fn delete_service(name: &str) -> Result<bool, std::io::Error> {
    let manager = open_manager(SC_MANAGER_ALL_ACCESS)?;
    let Some(service) = open_service(&manager, name, SERVICE_ALL_ACCESS)? else {
        return Ok(false);
    };
    // SAFETY: an open service handle with DELETE access.
    if unsafe { DeleteService(service.0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(true)
}

// The registry.

/// Allow services to send Ctrl+Alt+Del: `SoftwareSASGeneration` gets bit 1
/// (services) set, keeping bit 2 (ease of access apps) if it was on.
/// Returns whether it changed.
///
/// # Errors
/// The policy key cannot be opened or written (not an administrator).
pub(crate) fn allow_services_to_send_sas() -> Result<bool, std::io::Error> {
    let path = wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
    let value = wide("SoftwareSASGeneration");
    let mut key: HKEY = null_mut();
    // SAFETY: `path` is NUL-terminated; `key` is writable; the key is
    // closed below.
    let r = unsafe {
        RegCreateKeyExW(
            HKEY_LOCAL_MACHINE,
            path.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            null(),
            &raw mut key,
            null_mut(),
        )
    };
    if r != 0 {
        return Err(std::io::Error::from_raw_os_error(r as i32));
    }
    let mut current = 0u32;
    let mut kind = 0u32;
    let mut size = 4u32;
    // SAFETY: `current` is writable for the 4 bytes given.
    let read = unsafe {
        RegQueryValueExW(
            key,
            value.as_ptr(),
            null(),
            &raw mut kind,
            (&raw mut current).cast(),
            &raw mut size,
        )
    };
    if read != 0 || kind != REG_DWORD {
        current = 0;
    }
    let wanted = current | 1;
    let result = if wanted == current {
        Ok(false)
    } else {
        // SAFETY: `wanted` is 4 readable bytes.
        let w = unsafe {
            RegSetValueExW(
                key,
                value.as_ptr(),
                0,
                REG_DWORD,
                (&raw const wanted).cast(),
                4,
            )
        };
        if w == 0 {
            Ok(true)
        } else {
            Err(std::io::Error::from_raw_os_error(w as i32))
        }
    };
    // SAFETY: the key opened above.
    unsafe { RegCloseKey(key) };
    result
}

// Running as a service.

static BODY: OnceLock<fn(&Stop)> = OnceLock::new();
static SERVICE_NAME: OnceLock<Vec<u16>> = OnceLock::new();
static STATUS_HANDLE: AtomicUsize = AtomicUsize::new(0);
static STOP_EVENT: AtomicUsize = AtomicUsize::new(0);
static STOPPING: AtomicBool = AtomicBool::new(false);

fn report(state: u32, wait_hint_ms: u32) {
    let handle = STATUS_HANDLE.load(Ordering::Acquire) as SERVICE_STATUS_HANDLE;
    if handle.is_null() {
        return;
    }
    let accepted = if state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: NO_ERROR,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: wait_hint_ms,
    };
    // SAFETY: the handle the system gave this service; `status` is valid.
    unsafe { SetServiceStatus(handle, &raw const status) };
}

unsafe extern "system" fn control_handler(
    control: u32,
    _event: u32,
    _data: *mut c_void,
    _context: *mut c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING, 20_000);
            STOPPING.store(true, Ordering::Release);
            let event = STOP_EVENT.load(Ordering::Acquire) as HANDLE;
            if !event.is_null() {
                // SAFETY: the stop event created before the dispatcher
                // started; it lives for the whole process.
                unsafe { SetEvent(event) };
            }
            NO_ERROR
        }
        // Sessions are watched by polling; nothing to do here.
        SERVICE_CONTROL_INTERROGATE | SERVICE_CONTROL_SESSIONCHANGE => NO_ERROR,
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut windows_sys::core::PWSTR) {
    let Some(name) = SERVICE_NAME.get() else {
        return;
    };
    // SAFETY: `name` is NUL-terminated and static; the handler is a
    // `'static` function.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control_handler), null_mut()) };
    if handle.is_null() {
        return;
    }
    STATUS_HANDLE.store(handle as usize, Ordering::Release);
    report(SERVICE_START_PENDING, 5_000);
    report(SERVICE_RUNNING, 0);
    if let Some(body) = BODY.get() {
        // A panic must not unwind into the system.
        let _ = std::panic::catch_unwind(|| body(&Stop(())));
    }
    report(SERVICE_STOPPED, 0);
}

/// Asks the service to stop; see [`Stop::wait`].
#[derive(Debug)]
pub(crate) struct Stop(());

impl Stop {
    /// Wait up to `limit`; `true` once Windows asked the service to stop.
    pub(crate) fn wait(&self, limit: Duration) -> bool {
        if STOPPING.load(Ordering::Acquire) {
            return true;
        }
        let event = STOP_EVENT.load(Ordering::Acquire) as HANDLE;
        if event.is_null() {
            std::thread::sleep(limit);
        } else {
            let ms = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
            // SAFETY: the stop event lives for the whole process.
            unsafe { WaitForSingleObject(event, ms) };
        }
        STOPPING.load(Ordering::Acquire)
    }
}

/// Hand this process to the service control manager, which calls `body`
/// on its own thread and returns when the service has stopped.
///
/// # Errors
/// Not started by the service control manager (e.g. run from a terminal).
pub(crate) fn run_service(name: &str, body: fn(&Stop)) -> Result<(), String> {
    // A manual-reset event that stays set once the service must stop.
    // SAFETY: default security, no name.
    let event = unsafe { CreateEventW(null(), 1, 0, null()) };
    if event.is_null() {
        return Err(last_error("cannot create the stop event"));
    }
    STOP_EVENT.store(event as usize, Ordering::Release);
    let _ = BODY.set(body);
    let name = SERVICE_NAME.get_or_init(|| wide(name));
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_ptr().cast_mut(),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the table ends with a null entry and, with the name it
    // points to, outlives the call (which returns when the service stops).
    if unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } == 0 {
        return Err(last_error(
            "this command is run by Windows to start the service, not from a terminal",
        ));
    }
    Ok(())
}

// Ctrl+Alt+Del.

/// The event the core signals to ask for Ctrl+Alt+Del.
#[derive(Debug)]
pub(crate) struct SasEvent(usize);

impl SasEvent {
    /// Create the event, signalable only by SYSTEM (the core the service
    /// starts), so an ordinary program cannot press Ctrl+Alt+Del.
    ///
    /// # Errors
    /// The system refused to create it.
    pub(crate) fn create(name: &str) -> Result<Self, String> {
        // Protected DACL: generic all for LocalSystem, nobody else.
        let sddl = wide("D:P(A;;GA;;;SY)");
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: `sddl` is NUL-terminated; `sd` is writable and freed below.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &raw mut sd,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_error("cannot build the event's security"));
        }
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let name = wide(name);
        // SAFETY: `attributes` and `name` outlive the call; auto-reset.
        let event = unsafe { CreateEventW(&raw const attributes, 0, 0, name.as_ptr()) };
        let existed = last_error_code() == ERROR_ALREADY_EXISTS;
        // SAFETY: the descriptor allocated above, no longer used.
        unsafe { LocalFree(sd) };
        if event.is_null() {
            return Err(last_error("cannot create the Ctrl+Alt+Del event"));
        }
        if existed {
            log::warn!("the Ctrl+Alt+Del event already existed: another service instance?");
        }
        Ok(Self(event as usize))
    }

    /// Wait up to `limit`; `true` if the core asked for Ctrl+Alt+Del.
    pub(crate) fn wait(&self, limit: Duration) -> bool {
        let ms = u32::try_from(limit.as_millis()).unwrap_or(u32::MAX);
        // SAFETY: the event handle this value owns.
        unsafe { WaitForSingleObject(self.0 as HANDLE, ms) == WAIT_OBJECT_0 }
    }
}

impl Drop for SasEvent {
    fn drop(&mut self) {
        // SAFETY: the event handle this value owns.
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

/// Press Ctrl+Alt+Del for the session at the screen. Works from a service
/// once `SoftwareSASGeneration` allows it.
pub(crate) fn send_sas() {
    // SAFETY: plain value; FALSE means "as a service".
    unsafe { SendSAS(0) };
}

// Sessions and the core process.

/// The session attached to the physical screen and keyboard, if any.
pub(crate) fn console_session() -> Option<u32> {
    // SAFETY: no arguments.
    let id = unsafe { WTSGetActiveConsoleSessionId() };
    (id != u32::MAX).then_some(id)
}

/// The core process the service started.
#[derive(Debug)]
pub(crate) struct Child {
    process: usize,
    pub(crate) pid: u32,
    pub(crate) session: u32,
    pub(crate) started: Instant,
}

impl Child {
    /// The exit code once the process has ended.
    pub(crate) fn exit_code(&self) -> Option<u32> {
        let process = self.process as HANDLE;
        // SAFETY: the process handle this value owns; zero timeout.
        if unsafe { WaitForSingleObject(process, 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: `code` is writable.
        unsafe { GetExitCodeProcess(process, &raw mut code) };
        Some(code)
    }

    /// End the process and wait a little for it to go.
    pub(crate) fn kill(&self) {
        let process = self.process as HANDLE;
        // SAFETY: the process handle this value owns.
        unsafe {
            TerminateProcess(process, 1);
            WaitForSingleObject(process, 5_000);
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        // SAFETY: the process handle this value owns.
        unsafe { CloseHandle(self.process as HANDLE) };
    }
}

/// Start `command_line` (whose program is `program`) as SYSTEM in
/// `session`, on the session's interactive desktop, with its output
/// appended to `log`.
///
/// # Errors
/// A token, the log file or the process could not be created.
pub(crate) fn spawn_in_session(
    session: u32,
    program: &Path,
    command_line: &str,
    directory: &Path,
    log: &Path,
) -> Result<Child, String> {
    let mut own: HANDLE = null_mut();
    // SAFETY: the pseudo handle of this process; `own` is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &raw mut own) } == 0 {
        return Err(last_error("cannot open the service's token"));
    }
    let own = Handle(own);
    let mut token: HANDLE = null_mut();
    // SAFETY: a primary copy of the service's (SYSTEM) token.
    let ok = unsafe {
        DuplicateTokenEx(
            own.0,
            TOKEN_ALL_ACCESS,
            null(),
            SecurityIdentification,
            TokenPrimary,
            &raw mut token,
        )
    };
    if ok == 0 {
        return Err(last_error("cannot copy the service's token"));
    }
    let token = Handle(token);
    // SAFETY: `session` is 4 readable bytes; SYSTEM may move a token to
    // another session.
    let ok = unsafe {
        SetTokenInformation(
            token.0,
            TokenSessionId,
            (&raw const session).cast(),
            size_of::<u32>() as u32,
        )
    };
    if ok == 0 {
        return Err(last_error("cannot move the token to the user's session"));
    }

    let inherit = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: null_mut(),
        bInheritHandle: 1,
    };
    let log_w = wide_path(log);
    // SAFETY: `log_w` and `inherit` outlive the call.
    let log_file = Handle(unsafe {
        CreateFileW(
            log_w.as_ptr(),
            FILE_APPEND_DATA | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &raw const inherit,
            OPEN_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    });
    if log_file.0 == INVALID_HANDLE_VALUE {
        return Err(last_error("cannot open the core's log"));
    }

    let mut environment: *mut c_void = null_mut();
    // SAFETY: `environment` is writable and destroyed below.
    if unsafe { CreateEnvironmentBlock(&raw mut environment, token.0, 0) } == 0 {
        environment = null_mut();
    }

    let mut desktop = wide(r"winsta0\default");
    let program_w = wide_path(program);
    let mut command_w = wide(command_line);
    let directory_w = wide_path(directory);
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        lpDesktop: desktop.as_mut_ptr(),
        dwFlags: STARTF_USESTDHANDLES,
        hStdOutput: log_file.0,
        hStdError: log_file.0,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    let flags = CREATE_NO_WINDOW
        | if environment.is_null() {
            0
        } else {
            CREATE_UNICODE_ENVIRONMENT
        };
    // SAFETY: every buffer outlives the call; the command line buffer is
    // writable as CreateProcess requires; only the log handle is
    // inheritable in this process.
    let ok = unsafe {
        CreateProcessAsUserW(
            token.0,
            program_w.as_ptr(),
            command_w.as_mut_ptr(),
            null(),
            null(),
            1,
            flags,
            environment,
            directory_w.as_ptr(),
            &raw const startup,
            &raw mut info,
        )
    };
    let error = (ok == 0).then(|| last_error("cannot start the core"));
    if !environment.is_null() {
        // SAFETY: the block created above, not used after.
        unsafe { DestroyEnvironmentBlock(environment) };
    }
    if let Some(e) = error {
        return Err(e);
    }
    drop(Handle(info.hThread));
    Ok(Child {
        process: info.hProcess as usize,
        pid: info.dwProcessId,
        session,
        started: Instant::now(),
    })
}
