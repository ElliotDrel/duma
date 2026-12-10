//! Windows: UI Automation for field text and selection, Win32 clipboard, `SendInput`.

use std::ffi::c_void;
use std::sync::OnceLock;
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use windows::Win32::Foundation::{CloseHandle, GetLastError, GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationElement, IUIAutomationTextPattern,
    IUIAutomationTextRange, IUIAutomationValuePattern, TextPatternRangeEndpoint_End,
    TextPatternRangeEndpoint_Start, TextUnit_Character, UIA_CONTROLTYPE_ID,
    UIA_ComboBoxControlTypeId, UIA_CustomControlTypeId, UIA_DocumentControlTypeId,
    UIA_EditControlTypeId, UIA_GroupControlTypeId, UIA_PaneControlTypeId, UIA_TextControlTypeId,
    UIA_TextPatternId, UIA_ValuePatternId, UIA_WindowControlTypeId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{AgileReference, BOOL, BSTR, Interface, PWSTR, w};

use crate::{AppContext, FieldInfo, FieldState, Focus};

/// UIA calls into a hung app block for up to 20 s by default.
const UIA_TIMEOUT_MS: u32 = 500;
/// Forcing delayed-rendered clipboard formats can take seconds (large Excel copies).
const CAPTURE_TIME_BUDGET: Duration = Duration::from_millis(250);
const CAPTURE_BYTE_BUDGET: usize = 64 * 1024 * 1024;

/// Pins the process-wide MTA so every thread that has not initialized COM is an implicit MTA member
/// and UIA objects can move between worker threads. Never call UIA from the UI (STA) thread.
fn ensure_com() -> Result<()> {
    static MTA: OnceLock<windows::core::Result<()>> = OnceLock::new();
    // SAFETY: This process-lifetime MTA reference is acquired once and never decremented.
    MTA.get_or_init(|| unsafe { CoIncrementMTAUsage() }.map(|_| ()))
        .clone()
        .context("initializing the COM multithreaded apartment")
}

fn automation() -> Result<IUIAutomation> {
    ensure_com()?;
    // SAFETY: ensure_com initialized COM. CUIAutomation8 implements IUIAutomation without aggregation.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)? };
    if let Ok(timeouts) = automation.cast::<IUIAutomation2>() {
        // SAFETY: This is a live UIA interface in the current apartment; timeout is in milliseconds.
        let _ = unsafe { timeouts.SetConnectionTimeout(UIA_TIMEOUT_MS) };
        // SAFETY: The same live interface accepts a transaction timeout in milliseconds.
        let _ = unsafe { timeouts.SetTransactionTimeout(UIA_TIMEOUT_MS) };
    }
    Ok(automation)
}

/// Windows UI Automation needs no separate Accessibility grant.
pub fn accessibility_trusted() -> bool {
    true
}

/// Windows UI Automation requires no permission prompt.
pub fn request_accessibility() {}

/// Windows has no secure-input mode equivalent; password fields are detected per element.
pub fn secure_input_active() -> bool {
    false
}

// ---------------------------------------------------------------------------------------------
// Focus and fields
// ---------------------------------------------------------------------------------------------

/// The focused UI Automation element, resolved in the apartment that uses it.
#[derive(Clone)]
pub struct FieldHandle {
    element: AgileReference<IUIAutomationElement>,
    automation: AgileReference<IUIAutomation>,
}

impl std::fmt::Debug for FieldHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FieldHandle(uia)")
    }
}

pub(crate) fn focus() -> Focus {
    let mut focus = Focus {
        app: app_context(),
        ..Default::default()
    };
    let automation = match automation() {
        Ok(automation) => automation,
        Err(error) => {
            log::warn!("focused field unavailable: {error:#}");
            return focus;
        }
    };
    // SAFETY: automation was initialized in this COM apartment.
    let Ok(element) = (unsafe { automation.GetFocusedElement() }) else {
        return focus;
    };
    let local = LocalField(element);
    focus.info = local.info();
    if !focus.info.is_secure {
        focus.state = local.read().unwrap_or_default();
    }
    if let (Ok(element), Ok(automation)) = (
        AgileReference::new(&local.0),
        AgileReference::new(&automation),
    ) {
        focus.field = Some(FieldHandle {
            element,
            automation,
        });
    }
    focus
}

impl FieldHandle {
    /// Reads the field text and selection.
    ///
    /// # Errors
    /// Returns an error if the platform cannot read the captured field.
    pub fn read(&self) -> Result<FieldState> {
        LocalField(self.element.resolve()?).read()
    }

    /// Selects the exact text at the UTF-16 offset, or the match nearest that offset.
    ///
    /// # Errors
    /// Returns an error if the match is gone or the platform rejects the selection.
    pub fn select(&self, start: usize, expected: &str) -> Result<()> {
        LocalField(self.element.resolve()?).select(start, expected)
    }

    /// Whether this element still has keyboard focus.
    pub fn is_focused(&self) -> bool {
        let (Ok(automation), Ok(element)) = (self.automation.resolve(), self.element.resolve())
        else {
            return false;
        };
        // SAFETY: The agile reference resolved automation in this apartment.
        let Ok(focused) = (unsafe { automation.GetFocusedElement() }) else {
            return false;
        };
        // SAFETY: Both element interfaces and automation are valid in this apartment.
        unsafe { automation.CompareElements(&focused, &element) }.is_ok_and(BOOL::as_bool)
    }
}

/// Resolves COM calls on one apartment without sharing a raw interface between threads.
struct LocalField(IUIAutomationElement);

impl LocalField {
    fn info(&self) -> FieldInfo {
        // SAFETY: This element belongs to the current COM apartment.
        let role = unsafe { self.0.CurrentControlType() }
            .ok()
            .map(|t| control_type_name(t.0));
        FieldInfo {
            role,
            is_secure: self.is_password(),
        }
    }

    fn is_password(&self) -> bool {
        // SAFETY: This element belongs to the current COM apartment.
        unsafe { self.0.CurrentIsPassword() }.is_ok_and(BOOL::as_bool)
    }

    fn text_pattern(&self) -> Option<IUIAutomationTextPattern> {
        // SAFETY: The text pattern ID matches the requested COM interface on this element.
        unsafe {
            self.0
                .GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
        }
        .ok()
    }

    fn read(&self) -> Result<FieldState> {
        if self.is_password() {
            bail!("secure field");
        }
        if let Some(pattern) = self.text_pattern() {
            // SAFETY: The pattern came from this apartment's element and remains live.
            let document = unsafe { pattern.DocumentRange()? };
            // SAFETY: document is a live range; -1 requests the entire text.
            let text = unsafe { document.GetText(-1)? }.to_string();
            let mut state = FieldState {
                text: Some(text),
                ..Default::default()
            };
            // SAFETY: The pattern is a live interface in this COM apartment.
            if let Ok(ranges) = unsafe { pattern.GetSelection() } {
                // SAFETY: ranges is the live array returned by this apartment's pattern.
                if unsafe { ranges.Length() }.unwrap_or(0) > 0 {
                    // SAFETY: The array has at least one element.
                    let selection = unsafe { ranges.GetElement(0)? };
                    // SAFETY: selection is a live range; -1 requests the entire text.
                    let selected = unsafe { selection.GetText(-1)? }.to_string();
                    let start = prefix_len(&document, &selection)?;
                    state.selection = Some((start, crate::utf16_len(&selected)));
                    state.selected_text = Some(selected);
                }
            }
            return Ok(state);
        }
        // SAFETY: The value pattern ID matches the requested COM interface on this element.
        if let Ok(value) = unsafe {
            self.0
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        } {
            return Ok(FieldState {
                // SAFETY: The pattern is live in the apartment where it was obtained.
                text: Some(unsafe { value.CurrentValue()? }.to_string()),
                ..Default::default()
            });
        }
        Ok(FieldState::default())
    }

    fn select(&self, start: usize, expected: &str) -> Result<()> {
        let pattern = self.text_pattern().context("field has no text pattern")?;
        // SAFETY: The pattern came from this apartment's element and remains live.
        let document = unsafe { pattern.DocumentRange()? };
        // SAFETY: document is a live range in this apartment.
        let range = unsafe { document.Clone()? };
        // SAFETY: Both arguments refer to the same live range and endpoints are valid.
        unsafe {
            range.MoveEndpointByRange(
                TextPatternRangeEndpoint_End,
                &range,
                TextPatternRangeEndpoint_Start,
            )?;
        };
        let offset = i32::try_from(start).context("text offset exceeds the UI Automation range")?;
        let length = i32::try_from(crate::utf16_len(expected))
            .context("text length exceeds the UI Automation range")?;
        // SAFETY: range is live and TextUnit_Character is a valid UIA unit.
        unsafe { range.Move(TextUnit_Character, offset)? };
        // SAFETY: range is live; the end endpoint and character unit are valid.
        unsafe {
            range.MoveEndpointByUnit(TextPatternRangeEndpoint_End, TextUnit_Character, length)?
        };
        // SAFETY: range is live; -1 requests all text in the range.
        if unsafe { range.GetText(-1)? } == expected {
            // SAFETY: range is valid and the text was checked just above.
            unsafe { range.Select()? };
            return Ok(());
        }

        let needle = BSTR::from(expected);
        let mut best: Option<(usize, IUIAutomationTextRange)> = None;
        // SAFETY: document is a live range in this apartment.
        let mut search = unsafe { document.Clone()? };
        for _ in 0..50 {
            // SAFETY: search is live, needle owns valid UTF-16, and the flags request a forward, case-sensitive search.
            let Ok(found) = (unsafe { search.FindText(&needle, false, false) }) else {
                break;
            };
            let distance = prefix_len(&document, &found)?.abs_diff(start);
            // SAFETY: document is a live range in this apartment.
            let rest = unsafe { document.Clone()? };
            // SAFETY: Both ranges are live, from the same element, and the endpoints are valid.
            unsafe {
                rest.MoveEndpointByRange(
                    TextPatternRangeEndpoint_Start,
                    &found,
                    TextPatternRangeEndpoint_End,
                )?;
            };
            if best.as_ref().is_none_or(|(d, _)| distance < *d) {
                best = Some((distance, found));
            }
            // SAFETY: rest is a live range and 1 bounds the amount of returned text.
            if unsafe { rest.GetText(1)? }.is_empty() {
                break;
            }
            search = rest;
        }
        let (_, found) = best.context("the text to replace is no longer in the field")?;
        // SAFETY: found is a live range returned by the exact-match search.
        unsafe { found.Select()? };
        Ok(())
    }
}

fn prefix_len(document: &IUIAutomationTextRange, range: &IUIAutomationTextRange) -> Result<usize> {
    // SAFETY: document is a live range in the current COM apartment.
    let prefix = unsafe { document.Clone()? };
    // SAFETY: Both ranges were obtained from the same element in this apartment.
    unsafe {
        prefix.MoveEndpointByRange(
            TextPatternRangeEndpoint_End,
            range,
            TextPatternRangeEndpoint_Start,
        )?;
    };
    // SAFETY: prefix is a live range and -1 requests all its text.
    Ok(crate::utf16_len(
        &unsafe { prefix.GetText(-1)? }.to_string(),
    ))
}

fn app_context() -> AppContext {
    // SAFETY: This is a read-only query for the foreground window.
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return AppContext::default();
    }
    let mut pid = 0u32;
    // SAFETY: pid is writable and the API handles a window that closed since the query.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&raw mut pid)) };
    let mut title = [0u16; 512];
    // SAFETY: title is a writable buffer whose capacity is passed by the binding.
    let len = unsafe { GetWindowTextW(hwnd, &mut title) };
    let exe = process_path(pid);
    let target_elevated = process_elevated(pid).unwrap_or(true);
    let self_elevated = process_elevated(std::process::id()).unwrap_or(false);
    AppContext {
        app_name: exe.as_deref().and_then(|p| {
            std::path::Path::new(p)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        }),
        app_id: exe,
        pid: i32::try_from(pid).ok(),
        window_title: Some(String::from_utf16_lossy(
            &title[..usize::try_from(len).unwrap_or(0)],
        )),
        is_elevated: target_elevated && !self_elevated,
    }
}

/// Whether a process runs elevated. `None` (access denied) usually means it does.
fn process_elevated(pid: u32) -> Option<bool> {
    let elevation_size = u32::try_from(std::mem::size_of::<TOKEN_ELEVATION>()).ok()?;
    let own = pid == std::process::id();
    let process = if own {
        // SAFETY: This query returns a pseudo-handle that does not need closing.
        unsafe { GetCurrentProcess() }
    } else {
        // SAFETY: Non-inheritable query-only handle; an invalid PID produces an error.
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?
    };
    let mut token = HANDLE::default();
    // SAFETY: process is valid and token is writable storage for the output handle.
    let opened = unsafe { OpenProcessToken(process, TOKEN_QUERY, &raw mut token) };
    if !own {
        // SAFETY: We own the real handle returned by OpenProcess and no longer need it.
        let _ = unsafe { CloseHandle(process) };
    }
    opened.ok()?;
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    // SAFETY: token has TOKEN_QUERY access; the buffer exactly fits TOKEN_ELEVATION.
    let result = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            Some(std::ptr::from_mut(&mut elevation).cast::<c_void>()),
            elevation_size,
            &raw mut size,
        )
    };
    // SAFETY: We own the query token and no longer need it.
    let _ = unsafe { CloseHandle(token) };
    result.ok()?;
    Some(elevation.TokenIsElevated != 0)
}

fn process_path(pid: u32) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = u32::try_from(buffer.len()).ok()?;
    // SAFETY: Non-inheritable query-only handle; an invalid PID produces an error.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    // SAFETY: The live handle has query access and size is the writable buffer capacity.
    let result = unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &raw mut size,
        )
    };
    // SAFETY: The handle was allocated by OpenProcess and is no longer needed.
    let _ = unsafe { CloseHandle(process) };
    result.ok()?;
    Some(String::from_utf16_lossy(
        &buffer[..usize::try_from(size).ok()?],
    ))
}

#[expect(
    non_upper_case_globals,
    reason = "Win32 names the UI Automation constants in mixed case"
)]
fn control_type_name(id: i32) -> String {
    let name = match UIA_CONTROLTYPE_ID(id) {
        UIA_EditControlTypeId => "Edit",
        UIA_DocumentControlTypeId => "Document",
        UIA_TextControlTypeId => "Text",
        UIA_ComboBoxControlTypeId => "ComboBox",
        UIA_PaneControlTypeId => "Pane",
        UIA_GroupControlTypeId => "Group",
        UIA_CustomControlTypeId => "Custom",
        UIA_WindowControlTypeId => "Window",
        _ => return format!("ControlType({id})"),
    };
    name.to_string()
}

// ---------------------------------------------------------------------------------------------
// Keyboard
// ---------------------------------------------------------------------------------------------

pub(crate) fn modifiers_down() -> bool {
    [VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN]
        .iter()
        .any(|vk| {
            // SAFETY: vk contains one of the valid modifier keys above.
            (unsafe { GetAsyncKeyState(i32::from(vk.0)) }) < 0
        })
}

fn key(vk: VIRTUAL_KEY, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: crate::INJECTED_MARKER,
            },
        },
    }
}

/// Sends Ctrl+<letter> as one atomic `SendInput` batch. Elevated targets drop it silently (UIPI);
/// check `AppContext::is_elevated` first.
pub(crate) fn send_shortcut(letter: char) -> Result<()> {
    let vk = VIRTUAL_KEY(u16::try_from(u32::from(letter.to_ascii_uppercase()))?);
    let inputs = [
        key(VK_CONTROL, KEYBD_EVENT_FLAGS(0)),
        key(vk, KEYBD_EVENT_FLAGS(0)),
        key(vk, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let stride = i32::try_from(std::mem::size_of::<INPUT>())?;
    // SAFETY: inputs contains initialized INPUT_KEYBOARD entries and the stride matches INPUT.
    let sent = unsafe { SendInput(&inputs, stride) };
    if usize::try_from(sent)? != inputs.len() {
        bail!("SendInput delivered {sent} of {} events", inputs.len());
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------------------------

/// Formats whose ownership contract cannot safely be reproduced from copied bytes.
fn is_handle_format(format: u32) -> bool {
    matches!(format, 2 | 3 | 9 | 14 | 0x80 | 0x82 | 0x83 | 0x8E)
        || (0x200..=0x2FF).contains(&format)
}

// Use a window owned by this thread for writes. OpenClipboard(NULL) makes EmptyClipboard
// leave the clipboard without an owner, which can make SetClipboardData fail.
struct ClipboardWindow(HWND);

impl ClipboardWindow {
    fn new() -> Result<Self> {
        // SAFETY: STATIC is a built-in class, and the message-only window belongs to this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )?
        };
        Ok(Self(hwnd))
    }
}

impl Drop for ClipboardWindow {
    fn drop(&mut self) {
        // SAFETY: The window was created on this thread and is owned solely by this guard.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct ClipboardGuard;

impl ClipboardGuard {
    fn open(owner: Option<&ClipboardWindow>) -> Result<Self> {
        for _ in 0..20 {
            // SAFETY: owner, when supplied, borrows a live window on this thread.
            if unsafe { OpenClipboard(owner.map(|window| window.0)) }.is_ok() {
                return Ok(Self);
            }
            sleep(Duration::from_millis(10));
        }
        bail!("clipboard is locked by another app")
    }
}

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: This guard owns the successful OpenClipboard call on this thread.
        let _ = unsafe { CloseClipboard() };
    }
}

/// Every byte-based clipboard format the user had.
pub struct ClipboardSnapshot {
    formats: Vec<(u32, Vec<u8>)>,
    sequence: u64,
}

impl std::fmt::Debug for ClipboardSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipboardSnapshot")
            .field("format_count", &self.format_count())
            .field("sequence", &self.sequence)
            .finish_non_exhaustive()
    }
}

impl ClipboardSnapshot {
    /// Has a time and size budget; over budget it fails so the caller can leave the clipboard alone.
    ///
    /// # Errors
    /// Returns an error if the clipboard is inaccessible or cannot be copied safely.
    pub fn capture() -> Result<Self> {
        let _guard = ClipboardGuard::open(None)?;
        let started = Instant::now();
        let mut total = 0usize;
        let mut formats = Vec::new();
        let mut needs_dib = false;
        let mut format = 0;
        loop {
            if started.elapsed() > CAPTURE_TIME_BUDGET || total > CAPTURE_BYTE_BUDGET {
                bail!(
                    "clipboard too large to back up ({total} bytes in {} formats)",
                    formats.len()
                );
            }
            // SAFETY: The clipboard is open and format is zero or the previous entry.
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                // SAFETY: This reads the caller's last error immediately after enumeration.
                unsafe { GetLastError() }
                    .ok()
                    .context("enumerating clipboard formats")?;
                break;
            }
            if is_handle_format(format) {
                if matches!(format, 2 | 9) {
                    // Windows can synthesize CF_BITMAP and CF_PALETTE from CF_DIB/CF_DIBV5.
                    needs_dib = true;
                    continue;
                }
                bail!("clipboard format {format} cannot be backed up safely");
            }
            // SAFETY: The clipboard is open and format was returned by EnumClipboardFormats.
            let handle = unsafe { GetClipboardData(format) }.context("reading clipboard data")?;
            // SAFETY: Handle formats were excluded and the clipboard stays open during the read.
            let bytes = unsafe { global_bytes(handle, CAPTURE_BYTE_BUDGET - total) }
                .ok_or_else(|| anyhow!("clipboard format {format} could not be backed up"))?;
            if started.elapsed() > CAPTURE_TIME_BUDGET {
                bail!("clipboard took too long to back up");
            }
            total += bytes.len();
            formats.push((format, bytes));
        }
        if needs_dib && !formats.iter().any(|(format, _)| matches!(format, 8 | 17)) {
            bail!("clipboard bitmap or palette has no device-independent backup");
        }
        Ok(Self {
            formats,
            sequence: clipboard_sequence(),
        })
    }

    /// Number of saved clipboard formats.
    pub fn format_count(&self) -> usize {
        self.formats.len()
    }

    /// Writes the saved contents to the clipboard.
    ///
    /// # Errors
    /// Returns an error if the platform cannot publish the saved contents.
    pub fn restore(&self) -> Result<()> {
        self.restore_inner(None)?;
        Ok(())
    }

    pub(crate) fn restore_if_current(&self, sequence: u64) -> Result<bool> {
        self.restore_inner(Some(sequence))
    }

    fn restore_inner(&self, sequence: Option<u64>) -> Result<bool> {
        let prepared = self.prepare()?;
        let owner = ClipboardWindow::new()?;
        let _guard = ClipboardGuard::open(Some(&owner))?;
        if sequence.is_some_and(|expected| clipboard_sequence() != expected) {
            return Ok(false);
        }
        empty_clipboard()?;
        publish_formats(prepared)?;
        Ok(true)
    }

    fn prepare(&self) -> Result<Vec<(u32, ClipboardMemory)>> {
        self.formats
            .iter()
            .map(|(format, bytes)| Ok((*format, ClipboardMemory::new(bytes)?)))
            .collect()
    }
}

fn empty_clipboard() -> Result<()> {
    // SAFETY: All callers hold the open write clipboard guard.
    unsafe { EmptyClipboard() }.context("clearing the clipboard")
}

fn publish_formats(formats: Vec<(u32, ClipboardMemory)>) -> Result<()> {
    let mut failed = 0;
    for (format, memory) in formats {
        if memory.publish(format).is_err() {
            failed += 1;
        }
    }
    if failed > 0 {
        bail!("{failed} clipboard formats could not be restored");
    }
    Ok(())
}

/// The handle must be a clipboard HGLOBAL and the clipboard must stay open for the read.
unsafe fn global_bytes(handle: HANDLE, limit: usize) -> Option<Vec<u8>> {
    let global = HGLOBAL(handle.0);
    // SAFETY: The caller guarantees a live HGLOBAL while the clipboard is open.
    let size = unsafe { GlobalSize(global) };
    if size > limit || size > isize::MAX.unsigned_abs() {
        return None;
    }
    // SAFETY: global is the same live HGLOBAL and the clipboard still owns it.
    let pointer = unsafe { GlobalLock(global) };
    if pointer.is_null() {
        return None;
    }
    // SAFETY: The locked allocation is readable for size bytes and size fits isize.
    let bytes = unsafe { std::slice::from_raw_parts(pointer.cast::<u8>(), size) }.to_vec();
    // SAFETY: This balances the successful lock after copying the bytes.
    let _ = unsafe { GlobalUnlock(global) };
    Some(bytes)
}

struct ClipboardMemory(HGLOBAL);

impl ClipboardMemory {
    fn new(bytes: &[u8]) -> Result<Self> {
        // SAFETY: The allocation size is nonzero and the handle is owned by ClipboardMemory.
        let memory =
            Self(unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len().max(1))? });
        // SAFETY: The handle came from GlobalAlloc with GMEM_MOVEABLE and still belongs to memory.
        let pointer = unsafe { GlobalLock(memory.0) };
        if pointer.is_null() {
            bail!("GlobalLock failed");
        }
        // SAFETY: The new allocation has room for bytes, and cannot overlap the input slice.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer.cast::<u8>(), bytes.len()) };
        // SAFETY: This balances the successful GlobalLock before the memory is published.
        let _ = unsafe { GlobalUnlock(memory.0) };
        Ok(memory)
    }

    fn publish(self, format: u32) -> Result<()> {
        // SAFETY: The clipboard is open and owned by this thread's window. The unlocked movable
        // allocation is ours and is transferred to the system only on success.
        unsafe { SetClipboardData(format, Some(HANDLE(self.0.0))) }.context("SetClipboardData")?;
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for ClipboardMemory {
    fn drop(&mut self) {
        // SAFETY: This handle still belongs to us because SetClipboardData did not take ownership.
        let _ = unsafe { GlobalFree(Some(self.0)) };
    }
}

pub(crate) fn clipboard_sequence() -> u64 {
    // SAFETY: This query takes no arguments and does not access caller memory.
    u64::from(unsafe { GetClipboardSequenceNumber() })
}

pub(crate) fn clipboard_text() -> Option<String> {
    let _guard = ClipboardGuard::open(None).ok()?;
    // SAFETY: The guard keeps the clipboard open and CF_UNICODETEXT uses an HGLOBAL.
    let handle = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT.0)) }.ok()?;
    // SAFETY: handle is the CF_UNICODETEXT HGLOBAL and the open guard is still held.
    let bytes = unsafe { global_bytes(handle, usize::MAX) }?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

/// Writes Duma's temporary text, marked so Win+V history, cloud clipboard and clipboard managers skip it.
pub(crate) fn set_clipboard_text(text: &str, backup: &ClipboardSnapshot) -> Result<u64> {
    let mut bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    bytes.extend_from_slice(&[0, 0]);
    let text = ClipboardMemory::new(&bytes)?;
    let rollback = backup.prepare()?;
    let owner = ClipboardWindow::new()?;
    let _guard = ClipboardGuard::open(Some(&owner))?;
    if clipboard_sequence() != backup.sequence {
        bail!("The clipboard changed after it was saved, so nothing was pasted");
    }
    crate::replace_clipboard(
        empty_clipboard,
        || {
            text.publish(u32::from(CF_UNICODETEXT.0))?;
            let zero = 0u32.to_le_bytes();
            for name in [
                w!("ExcludeClipboardContentFromMonitorProcessing"),
                w!("CanIncludeInClipboardHistory"),
                w!("CanUploadToCloudClipboard"),
            ] {
                // SAFETY: Each name is a static, nul-terminated UTF-16 string.
                let format = unsafe { RegisterClipboardFormatW(name) };
                if format != 0
                    && let Ok(memory) = ClipboardMemory::new(&zero)
                {
                    let _ = memory.publish(format);
                }
            }
            Ok(())
        },
        || publish_formats(rollback),
    )?;
    Ok(clipboard_sequence())
}

#[cfg(test)]
mod tests {
    use super::{ClipboardSnapshot, clipboard_text};

    /// Touches the real clipboard (and restores it); run with `cargo test -- --ignored`.
    #[test]
    #[ignore = "uses the real system clipboard"]
    fn clipboard_round_trip_restores_previous_text() {
        let original = ClipboardSnapshot::capture().unwrap();
        crate::set_clipboard_text("before").unwrap();
        let snapshot = ClipboardSnapshot::capture().unwrap();
        crate::set_clipboard_text("during").unwrap();
        assert_eq!(clipboard_text().as_deref(), Some("during"));
        snapshot.restore().unwrap();
        assert_eq!(clipboard_text().as_deref(), Some("before"));
        original.restore().unwrap();
    }
}
