//! Cross-platform insertion and selection capture on top of the per-OS clipboard and input primitives.
//!
//! Rules carried over from Universal Spell Check and Coda:
//! - wait for the user's physical modifiers to be released before injecting a shortcut, and refuse if they never are;
//! - back up every clipboard format first and restore it on every path, but only if nothing newer was copied;
//! - restore only once the paste is seen in the field (or after a grace period when the field is unreadable).

use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use serde::Serialize;

use crate::{
    ClipboardSnapshot, FieldHandle, clipboard_sequence, clipboard_text, imp, save_clipboard,
    send_copy, send_paste,
};

/// Time for the clipboard write to become visible to other processes.
const PUBLISH_SETTLE: Duration = Duration::from_millis(30);
/// Longest wait for the paste to appear in a readable field before restoring anyway.
const PASTE_CONFIRM_TIMEOUT: Duration = Duration::from_millis(1500);
/// Grace period when the field cannot be read.
const PASTE_GRACE: Duration = Duration::from_millis(400);
const COPY_TIMEOUT: Duration = Duration::from_millis(400);
const MODIFIER_TIMEOUT: Duration = Duration::from_secs(3);

/// What the field exposed after Duma sent the paste shortcut.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum PasteOutcome {
    /// The field's text changed. This signal cannot establish what caused the change
    /// or whether the intended text was inserted.
    Confirmed,
    /// The field was unreadable or no text change was observed within the confirmation window.
    #[default]
    Unverified,
}

/// Timing, clipboard restoration and field observations from a paste attempt.
#[derive(Clone, Debug, Default, Serialize)]
pub struct InsertReport {
    /// Insertion method used.
    pub method: &'static str,
    /// Whether the field's text was observed to change.
    pub paste_outcome: PasteOutcome,
    /// Time spent waiting for modifier keys to be released.
    pub modifier_wait_ms: u64,
    /// Number of clipboard formats saved before the paste.
    pub clipboard_formats_backed_up: usize,
    /// Legacy field. A failed backup now returns an error from the insertion.
    pub clipboard_backup_error: Option<String>,
    /// Whether the previous clipboard contents were restored.
    pub restored_clipboard: bool,
    /// Reason the previous contents could not be restored, if restoration failed.
    pub restore_error: Option<String>,
    /// Something else wrote the clipboard during the paste window, so the backup was not restored.
    pub clipboard_changed_by_other: bool,
    /// Time from the start until the shortcut was sent.
    pub paste_sent_ms: u64,
    /// When the field was first seen containing the change, if it could be read.
    pub paste_observed_ms: Option<u64>,
    /// Time from the start through the clipboard restoration attempt.
    pub total_ms: u64,
}

fn restore_clipboard(backup: &ClipboardSnapshot, ours: u64, report: &mut InsertReport) {
    match backup.restore_if_current(ours) {
        Ok(true) => report.restored_clipboard = true,
        Ok(false) => report.clipboard_changed_by_other = true,
        Err(error) => report.restore_error = Some(error.to_string()),
    }
}

fn wait_modifiers(report_ms: &mut u64) -> Result<()> {
    let started = Instant::now();
    let released = crate::wait_modifiers_released(MODIFIER_TIMEOUT);
    *report_ms = crate::duration_ms(started.elapsed());
    if !released {
        bail!("a modifier key is still held; not pasting so it cannot trigger another shortcut");
    }
    Ok(())
}

/// Pastes `text` into the focused field and restores the user's clipboard.
/// Any observed change to readable field text counts as confirmation. This signal
/// cannot verify the content or distinguish a paste from an unrelated edit.
///
/// # Errors
/// Returns an error if modifiers stay held, the clipboard cannot be saved or written,
/// or the paste shortcut cannot be sent.
pub fn insert_text(text: &str, field: Option<&FieldHandle>) -> Result<InsertReport> {
    let started = Instant::now();
    let mut report = InsertReport {
        method: "clipboard_paste",
        ..Default::default()
    };
    wait_modifiers(&mut report.modifier_wait_ms)?;

    let before = field.and_then(|f| f.read().ok()).and_then(|s| s.text);
    let backup = save_clipboard()?;
    report.clipboard_formats_backed_up = backup.format_count();

    let ours = imp::set_clipboard_text(text, &backup)?;
    sleep(PUBLISH_SETTLE);
    if let Err(error) = send_paste() {
        restore_clipboard(&backup, ours, &mut report);
        return match report.restore_error {
            Some(restore_error) => Err(error.context(format!(
                "The paste failed and the clipboard could not be restored: {restore_error}"
            ))),
            None => Err(error),
        };
    }
    report.paste_sent_ms = crate::duration_ms(started.elapsed());

    match (field, before) {
        (Some(field), Some(before)) => {
            let deadline = Instant::now() + PASTE_CONFIRM_TIMEOUT;
            while Instant::now() < deadline {
                sleep(Duration::from_millis(15));
                if field
                    .read()
                    .ok()
                    .and_then(|s| s.text)
                    .is_some_and(|now| now != before)
                    && Instant::now() < deadline
                {
                    report.paste_outcome = PasteOutcome::Confirmed;
                    report.paste_observed_ms = Some(crate::duration_ms(started.elapsed()));
                    // Some apps read the clipboard more than once; give them a moment.
                    sleep(Duration::from_millis(60));
                    break;
                }
            }
        }
        _ => sleep(PASTE_GRACE),
    }

    restore_clipboard(&backup, ours, &mut report);
    report.total_ms = crate::duration_ms(started.elapsed());
    Ok(report)
}

/// Reads the selection by sending Ctrl/Cmd+C, for fields that do not expose text to accessibility APIs.
/// Returns `None` when nothing was copied. Restores the saved clipboard while the copied data is still current.
/// Do not use in terminals (Ctrl+C interrupts) or editors that copy the whole line when nothing is selected.
///
/// # Errors
/// Returns an error if modifiers stay held, the clipboard cannot be saved or restored,
/// or the copy shortcut cannot be sent.
pub fn capture_selection_via_clipboard() -> Result<Option<String>> {
    let mut wait_ms = 0;
    wait_modifiers(&mut wait_ms)?;
    let backup = save_clipboard()?;
    let before = clipboard_sequence();
    if let Err(error) = send_copy() {
        // A shortcut that failed part way may still have copied, so put the clipboard back.
        let sequence = clipboard_sequence();
        if sequence != before {
            backup.restore_if_current(sequence)?;
        }
        return Err(error);
    }
    let started = Instant::now();
    let mut copied = None;
    let mut copied_sequence = None;
    while started.elapsed() < COPY_TIMEOUT {
        if clipboard_sequence() != before {
            sleep(Duration::from_millis(10));
            copied = clipboard_text();
            // An app that renders its copy lazily advances the sequence again when the text is
            // read, so the number that identifies the copied data is the one after the read.
            copied_sequence = Some(clipboard_sequence());
            break;
        }
        sleep(Duration::from_millis(5));
    }
    if let Some(sequence) = copied_sequence {
        backup.restore_if_current(sequence)?;
    }
    Ok(copied.filter(|t| !t.is_empty()))
}
