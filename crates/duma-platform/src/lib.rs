//! Native OS layer. Everything here talks straight to the OS:
//! UI Automation, `SendInput` and the Win32 clipboard on Windows;
//! Accessibility (AX), `CGEvent` and `NSPasteboard` on macOS.
//!
//! Public API is identical on both platforms; `imp` holds the per-OS code.

#[cfg(feature = "audio")]
pub mod audio;
pub mod hotkeys;
mod insert;

#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod imp;

#[cfg(not(any(windows, target_os = "macos")))]
#[path = "unsupported.rs"]
mod imp;

use anyhow::{Context, Result};
use serde::Serialize;

pub use imp::{
    ClipboardSnapshot, FieldHandle, accessibility_trusted, request_accessibility,
    secure_input_active,
};
pub use insert::{InsertReport, PasteOutcome, capture_selection_via_clipboard, insert_text};

/// Stamped on every key event Duma injects, so its own Ctrl/Cmd+V can be told apart from the user's keys.
pub const INJECTED_MARKER: usize = 0x0D0A_D0A0;

/// The focused app and window, captured at the moment an action starts.
#[derive(Clone, Debug, Default, Serialize)]
pub struct AppContext {
    /// Display name of the foreground application.
    pub app_name: Option<String>,
    /// Executable path on Windows, bundle identifier on macOS.
    pub app_id: Option<String>,
    /// Process identifier of the foreground application.
    pub pid: Option<i32>,
    /// Title of the foreground window, when available.
    pub window_title: Option<String>,
    /// The target runs elevated and Duma does not, so Windows silently drops injected keys (UIPI).
    pub is_elevated: bool,
}

/// What a text field reported at one moment.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct FieldState {
    /// Full field text, when the OS exposes it.
    pub text: Option<String>,
    /// Selection as (start, length) in UTF-16 code units, when exposed.
    pub selection: Option<(usize, usize)>,
    /// Selected text, when exposed by the accessibility provider.
    pub selected_text: Option<String>,
}

/// Static facts about the focused field.
#[derive(Clone, Debug, Default, Serialize)]
pub struct FieldInfo {
    /// UI Automation control type or AX role.
    pub role: Option<String>,
    /// Whether the field or system protects keyboard input.
    pub is_secure: bool,
}

/// Everything known about where the user is typing.
#[derive(Debug, Default)]
pub struct Focus {
    /// Foreground application details.
    pub app: AppContext,
    /// Handle for reading or selecting text in the captured field.
    pub field: Option<FieldHandle>,
    /// Accessibility role and input protection.
    pub info: FieldInfo,
    /// Text and selection at capture time.
    pub state: FieldState,
}

/// Captures the focused app, window and text field.
pub fn focus() -> Focus {
    let mut focus = focus_without_text();
    if !focus.info.is_secure
        && let Some(field) = &focus.field
    {
        focus.state = field.read().unwrap_or_default();
    }
    focus
}

/// Captures identity and input protection without reading text or selection.
pub fn focus_without_text() -> Focus {
    imp::focus()
}

/// Physical modifier keys currently held (Ctrl, Alt/Option, Shift, Win/Cmd).
pub fn modifiers_down() -> bool {
    imp::modifiers_down()
}

/// Waits until no modifier is physically held, so injected shortcuts are not combined with them.
pub fn wait_modifiers_released(timeout: std::time::Duration) -> bool {
    let started = std::time::Instant::now();
    while modifiers_down() {
        if started.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    true
}

/// Sends the platform paste shortcut (Ctrl+V / Cmd+V).
///
/// # Errors
/// Returns an error if the platform cannot send the shortcut.
pub fn send_paste() -> anyhow::Result<()> {
    imp::send_shortcut('v')
}

/// Sends the platform copy shortcut (Ctrl+C / Cmd+C).
///
/// # Errors
/// Returns an error if the platform cannot send the shortcut.
pub fn send_copy() -> anyhow::Result<()> {
    imp::send_shortcut('c')
}

/// Changes every time anything writes the clipboard.
pub fn clipboard_sequence() -> u64 {
    imp::clipboard_sequence()
}

/// Reads the plain text currently on the clipboard, if available.
pub fn clipboard_text() -> Option<String> {
    imp::clipboard_text()
}

/// Replaces the clipboard contents with plain text.
///
/// # Errors
/// Returns an error if the previous contents cannot be saved or the write fails.
pub fn set_clipboard_text(text: &str) -> anyhow::Result<()> {
    let backup = save_clipboard()?;
    imp::set_clipboard_text(text, &backup)?;
    Ok(())
}

fn save_clipboard() -> Result<ClipboardSnapshot> {
    capture_clipboard(ClipboardSnapshot::capture)
}

fn capture_clipboard<T>(capture: impl FnOnce() -> Result<T>) -> Result<T> {
    capture().context("The clipboard could not be saved, so Duma left it untouched")
}

/// Runs the write after a successful clear and reports any failure to put the old contents back.
#[cfg(any(windows, target_os = "macos", test))]
fn replace_clipboard(
    clear: impl FnOnce() -> Result<()>,
    write: impl FnOnce() -> Result<()>,
    rollback: impl FnOnce() -> Result<()>,
) -> Result<()> {
    clear()?;
    if let Err(error) = write() {
        return match rollback() {
            Ok(()) => Err(error.context("The clipboard write failed. Previous contents restored")),
            Err(rollback_error) => Err(error.context(format!(
                "The clipboard write failed and previous contents could not be restored: {rollback_error:#}"
            ))),
        };
    }
    Ok(())
}

fn duration_ms(duration: std::time::Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Counts characters the way the field APIs do (UTF-16 code units on both platforms).
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Converts a UTF-16 offset into a byte offset in `s`, clamped to its length.
pub fn utf16_to_byte(s: &str, utf16_offset: usize) -> usize {
    let mut units = 0;
    for (byte, ch) in s.char_indices() {
        if units >= utf16_offset {
            return byte;
        }
        units += ch.len_utf16();
    }
    s.len()
}

#[cfg(test)]
mod tests {
    use super::{capture_clipboard, replace_clipboard, utf16_len, utf16_to_byte};

    #[test]
    fn clipboard_capture_error_says_the_clipboard_was_left_untouched() {
        let error = capture_clipboard::<()>(|| anyhow::bail!("clipboard locked")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "The clipboard could not be saved, so Duma left it untouched"
        );
        assert_eq!(error.root_cause().to_string(), "clipboard locked");
    }

    #[test]
    fn clipboard_write_failure_restores_previous_contents() {
        let clipboard = std::cell::Cell::new("previous");
        let error = replace_clipboard(
            || {
                clipboard.set("");
                Ok(())
            },
            || anyhow::bail!("write rejected"),
            || {
                clipboard.set("previous");
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(clipboard.get(), "previous");
        assert_eq!(error.root_cause().to_string(), "write rejected");
    }

    #[test]
    fn clipboard_clear_failure_leaves_previous_contents_alone() {
        let error = replace_clipboard(
            || anyhow::bail!("clear rejected"),
            || panic!("must not write if the clear failed"),
            || panic!("must not roll back when the clear failed"),
        )
        .unwrap_err();
        assert_eq!(error.to_string(), "clear rejected");
    }

    #[test]
    fn utf16_offsets() {
        let s = "a😀b";
        assert_eq!(utf16_len(s), 4);
        assert_eq!(utf16_to_byte(s, 0), 0);
        assert_eq!(utf16_to_byte(s, 1), 1);
        assert_eq!(utf16_to_byte(s, 3), 5);
        assert_eq!(utf16_to_byte(s, 99), s.len());
    }
}
