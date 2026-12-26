//! Stubs so the workspace builds on platforms Duma does not support yet (Linux).

use anyhow::{Result, bail};

use crate::insert::Shortcut;
use crate::{FieldState, Focus};

/// Stub field handle on unsupported systems.
#[derive(Clone, Debug)]
pub struct FieldHandle;

impl FieldHandle {
    pub fn same_field(&self, _other: &Self) -> Result<bool> {
        bail!("unsupported platform")
    }

    /// Reads the field text and selection.
    pub fn read(&self) -> Result<FieldState> {
        bail!("unsupported platform")
    }
    /// Whether the field still has keyboard focus.
    pub fn is_focused(&self) -> Result<bool> {
        bail!("unsupported platform")
    }
}

/// Stub clipboard snapshot on unsupported systems.
#[derive(Debug)]
pub(crate) struct ClipboardSnapshot;

impl ClipboardSnapshot {
    /// Saves the clipboard contents.
    pub(crate) fn capture() -> Result<Self> {
        bail!("unsupported platform")
    }
    /// Number of saved clipboard formats.
    pub(crate) fn format_count(&self) -> usize {
        0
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
/// Captures identity and input protection without reading text or selection.
pub fn focus() -> Focus {
    Focus::default()
}
pub(crate) fn modifiers_down() -> bool {
    false
}
pub(crate) fn send_shortcut(_shortcut: Shortcut) -> Result<()> {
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
