//! A private Windows desktop with one text field to dictate into.
//!
//! The clipboard, focus and keyboard hooks belong to a window station and its desktops, and Windows
//! refuses to inject keys from any desktop but the visible one. Nothing in here can reach the
//! windows or clipboard a person is using.

use std::os::windows::io::AsRawHandle;
use std::sync::mpsc;

use anyhow::{Context, Result, ensure};
use windows::Win32::Foundation::{
    HANDLE, HANDLE_FLAG_INHERIT, HWND, LPARAM, SetHandleInformation, WAIT_OBJECT_0, WPARAM,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows::Win32::System::StationsAndDesktops::{
    CreateDesktopW, CreateWindowStationW, DESKTOP_CONTROL_FLAGS, GetProcessWindowStation,
    GetUserObjectInformationW, SetProcessWindowStation, UOI_NAME,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetCurrentProcess, GetExitCodeProcess, INFINITE, PROCESS_CREATION_FLAGS,
    PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, WaitForSingleObject,
};
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, ES_AUTOHSCROLL, ES_UPPERCASE, GWL_STYLE, GetMessageW,
    GetWindowLongW, MSG, SendMessageW, SetWindowLongW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_GETTEXT,
    WM_PASTE, WM_SETTEXT, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::{PCWSTR, PWSTR, w};

const INSIDE: &str = "--inside";
/// Every access right to a window station or desktop that Duma and its web views may ask for.
const FULL_ACCESS: u32 = 0x000F_01FF;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn station_name(station: HANDLE) -> Result<String> {
    let mut name = [0u16; 128];
    let size = u32::try_from(size_of_val(&name))?;
    // SAFETY: name is writable for size bytes and station is a live window station.
    unsafe {
        GetUserObjectInformationW(
            station,
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            size,
            None,
        )
    }?;
    let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
    Ok(String::from_utf16(&name[..end])?)
}

/// Runs `check` on a private desktop by starting this program again there. Returns its exit code.
pub(crate) fn isolated(check: impl FnOnce() -> Result<()>) -> Result<u32> {
    if std::env::args().any(|arg| arg == INSIDE) {
        // SAFETY: This returns the current station without transferring ownership.
        let station = unsafe { GetProcessWindowStation() }?;
        let name = station_name(HANDLE(station.0))?;
        ensure!(name != "WinSta0", "refusing to run on the visible desktop");
        return check().map(|()| 0);
    }
    end_children_with_this_process()?;
    // Unnamed, because only administrators may choose a name. Runs that overlap share this station.
    // SAFETY: Default security and no name. The handle lives until this process exits.
    let station = unsafe { CreateWindowStationW(PCWSTR::null(), 0, FULL_ACCESS, None) }?;
    // SAFETY: station is the live handle from above.
    unsafe { SetProcessWindowStation(station) }?;
    let desktop = format!("duma-e2e-{}", std::process::id());
    // SAFETY: The name outlives the call. The handle lives until this process exits.
    unsafe {
        CreateDesktopW(
            PCWSTR(wide(&desktop).as_ptr()),
            PCWSTR::null(),
            None,
            DESKTOP_CONTROL_FLAGS(0),
            FULL_ACCESS,
            None,
        )
    }?;
    start_on(&format!("{}\\{desktop}", station_name(HANDLE(station.0))?))
}

/// Ctrl+C, a timeout or a crash must not leave the app running.
fn end_children_with_this_process() -> Result<()> {
    // SAFETY: Default security and no name. Leaking the handle ties the job to this process.
    let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }?;
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: limits is the structure this information class expects.
    unsafe {
        SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            u32::try_from(size_of_val(&limits))?,
        )
    }?;
    // SAFETY: This returns a pseudo-handle that does not need closing.
    let own = unsafe { GetCurrentProcess() };
    // SAFETY: Both handles are live.
    unsafe { AssignProcessToJobObject(job, own) }?;
    Ok(())
}

fn start_on(desktop: &str) -> Result<u32> {
    let output = HANDLE(std::io::stdout().as_raw_handle());
    let errors = HANDLE(std::io::stderr().as_raw_handle());
    for handle in [output, errors] {
        // SAFETY: The standard handles stay open for the life of this process.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT) }?;
    }
    let mut desktop = wide(desktop);
    let startup = STARTUPINFOW {
        cb: u32::try_from(size_of::<STARTUPINFOW>())?,
        lpDesktop: PWSTR(desktop.as_mut_ptr()),
        dwFlags: STARTF_USESTDHANDLES,
        hStdOutput: output,
        hStdError: errors,
        ..Default::default()
    };
    let exe = std::env::current_exe()?;
    let mut command = format!("\"{}\" {INSIDE}", exe.display());
    for arg in std::env::args().skip(1) {
        command = format!("{command} \"{arg}\"");
    }
    let mut command = wide(&command);
    let mut child = PROCESS_INFORMATION::default();
    // SAFETY: Every pointer refers to a local that outlives the call, and command is writable.
    unsafe {
        CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            true,
            PROCESS_CREATION_FLAGS(0),
            None,
            PCWSTR::null(),
            &raw const startup,
            &raw mut child,
        )
    }
    .context("starting the check on its own desktop")?;
    // SAFETY: The process handle is ours and stays open.
    let waited = unsafe { WaitForSingleObject(child.hProcess, INFINITE) };
    ensure!(waited == WAIT_OBJECT_0, "lost the check's process");
    let mut code = 1;
    // SAFETY: The process has exited and code is writable.
    unsafe { GetExitCodeProcess(child.hProcess, &raw mut code) }?;
    Ok(code)
}

/// A native text field in its own window, readable through UI Automation like any other app's.
#[derive(Clone, Copy)]
pub(crate) struct Field(pub isize);

impl Field {
    pub(crate) fn open() -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let style =
                WS_OVERLAPPEDWINDOW | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL.cast_unsigned());
            // SAFETY: EDIT is a built-in class and the window belongs to this thread.
            let window = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    w!("Duma e2e"),
                    style,
                    0,
                    0,
                    600,
                    200,
                    None,
                    None,
                    None,
                    None,
                )
            };
            let _ = tx.send(window.map(|window| window.0.expose_provenance().cast_signed()));
            let mut message = MSG::default();
            // SAFETY: message is writable and this thread owns the window it serves.
            while unsafe { GetMessageW(&raw mut message, None, 0, 0) }.as_bool() {
                // SAFETY: GetMessageW filled in message.
                unsafe { DispatchMessageW(&raw const message) };
            }
        });
        Ok(Self(rx.recv()??))
    }

    fn window(self) -> HWND {
        HWND(std::ptr::with_exposed_provenance_mut(
            self.0.cast_unsigned(),
        ))
    }

    fn send(self, message: u32, first: usize, second: isize) {
        // SAFETY: The window lives as long as this process, and callers pass live buffers.
        unsafe {
            SendMessageW(
                self.window(),
                message,
                Some(WPARAM(first)),
                Some(LPARAM(second)),
            )
        };
    }

    /// Replaces the text and selects `length` UTF-16 units at `start`.
    pub(crate) fn set(self, text: &str, (start, length): (usize, usize)) {
        let text = wide(text);
        self.send(
            WM_SETTEXT,
            0,
            text.as_ptr().expose_provenance().cast_signed(),
        );
        self.send(EM_SETSEL, start, (start + length).cast_signed());
    }

    pub(crate) fn text(self) -> String {
        let mut text = [0u16; 1024];
        let buffer = text.as_mut_ptr().expose_provenance().cast_signed();
        self.send(WM_GETTEXT, text.len(), buffer);
        let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
        String::from_utf16_lossy(&text[..end])
    }

    pub(crate) fn paste(self) {
        self.send(WM_PASTE, 0, 0);
    }

    /// Makes the field change whatever is pasted into it, as an app that garbles text would.
    pub(crate) fn garble(self, on: bool) {
        // SAFETY: The window is live and GWL_STYLE is a readable slot.
        let style = unsafe { GetWindowLongW(self.window(), GWL_STYLE) };
        let style = if on {
            style | ES_UPPERCASE
        } else {
            style & !ES_UPPERCASE
        };
        // SAFETY: Edit controls support changing this style after creation.
        unsafe { SetWindowLongW(self.window(), GWL_STYLE, style) };
    }
}
