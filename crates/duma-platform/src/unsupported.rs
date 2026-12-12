//! Stubs so the workspace builds on platforms Duma does not support yet (Linux).

use anyhow::{Result, bail};

use crate::{FieldState, Focus};

/// Stub field handle on unsupported systems.
#[derive(Clone, Debug)]
pub struct FieldHandle;

impl FieldHandle {
    /// Reads the field text and selection.
    ///
    /// # Errors
    /// Returns an error if the platform cannot read the captured field.
    pub fn read(&self) -> Result<FieldState> {
        bail!("unsupported platform")
    }
    /// Selects text at a UTF-16 offset.
    ///
    /// # Errors
    /// Returns an error if the match is gone or the platform rejects the selection.
    pub fn select(&self, _start: usize, _expected: &str) -> Result<()> {
        bail!("unsupported platform")
    }
    /// Whether the field still has keyboard focus.
    pub fn is_focused(&self) -> bool {
        false
    }
}

/// Stub clipboard snapshot on unsupported systems.
#[derive(Debug)]
pub struct ClipboardSnapshot;

impl ClipboardSnapshot {
    /// Saves the clipboard contents.
    ///
    /// # Errors
    /// Returns an error if the clipboard is inaccessible or cannot be copied safely.
    pub fn capture() -> Result<Self> {
        bail!("unsupported platform")
    }
    /// Number of saved clipboard formats.
    pub fn format_count(&self) -> usize {
        0
    }
    /// Writes the saved contents to the clipboard.
    ///
    /// # Errors
    /// Returns an error if the platform cannot publish the saved contents.
    pub fn restore(&self) -> Result<()> {
        bail!("unsupported platform")
    }

    pub(crate) fn restore_if_current(&self, _sequence: u64) -> Result<bool> {
        bail!("unsupported platform")
    }
}

/// Whether the platform has granted accessibility access.
pub fn accessibility_trusted() -> bool {
    false
}
/// Requests accessibility access where supported.
pub fn request_accessibility() {}
/// Whether system secure input is active.
pub fn secure_input_active() -> bool {
    false
}
pub(crate) fn focus() -> Focus {
    Focus::default()
}
pub(crate) fn modifiers_down() -> bool {
    false
}
pub(crate) fn send_shortcut(_letter: char) -> Result<()> {
    bail!("unsupported platform")
}
pub(crate) fn clipboard_sequence() -> u64 {
    0
}
pub(crate) fn clipboard_text() -> Option<String> {
    None
}
pub(crate) fn set_clipboard_text(_text: &str, _backup: &ClipboardSnapshot) -> Result<u64> {
    bail!("unsupported platform")
}
