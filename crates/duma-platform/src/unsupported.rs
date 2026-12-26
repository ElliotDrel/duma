//! Stubs so the workspace builds on platforms Duma does not support yet (Linux).

use anyhow::{Result, bail};

use crate::insert::Shortcut;
use crate::{FieldState, Focus};

#[derive(Clone, Debug)]
pub struct FieldHandle;

impl FieldHandle {
    pub fn read(&self) -> Result<FieldState> {
        bail!("unsupported platform")
    }
    pub fn is_focused(&self) -> Result<bool> {
        bail!("unsupported platform")
    }
}

#[derive(Debug)]
pub(crate) struct ClipboardSnapshot;

impl ClipboardSnapshot {
    pub(crate) fn capture() -> Result<Self> {
        bail!("unsupported platform")
    }
    pub(crate) fn format_count(&self) -> usize {
        0
    }
    pub(crate) fn restore_if_current(&self, _sequence: u64) -> Result<bool> {
        bail!("unsupported platform")
    }
}

pub fn accessibility_trusted() -> bool {
    false
}
pub fn request_accessibility() {}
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
