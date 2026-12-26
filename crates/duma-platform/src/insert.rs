//! Cross-platform insertion and selection capture on top of the per-OS clipboard and input primitives.
//!
//! Rules carried over from Universal Spell Check and Coda:
//! - wait for the user's physical modifiers to be released before injecting a shortcut, and refuse if they never are;
//! - back up every clipboard format first and restore it after automatic pastes, but only if nothing newer was copied;
//! - restore only once the paste is seen in the field (or after a grace period when the field is unreadable).

use std::sync::Mutex;
use std::thread::sleep;

// Don't let a spell-check Copy overlap a previous result's paste/restore cycle.
static CLIPBOARD: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardAfter {
    Restore,
    Keep,
}
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use crate::native::{self, clipboard_sequence};
use crate::{ClipboardSnapshot, FieldState, Focus, save_clipboard};

// A nonactivating Mac panel can take keyboard focus without changing the
// frontmost app. Record only the latest transition, never the note or its text.
#[cfg(any(test, target_os = "macos"))]
#[derive(Default)]
pub(crate) struct FeedbackFocus {
    pub(crate) key: bool,
    changed_at: Option<Instant>,
}

#[cfg(any(test, target_os = "macos"))]
impl FeedbackFocus {
    fn observe(&mut self, event: FeedbackEvent, at: Instant) {
        self.key = match event {
            FeedbackEvent::Opened => true,
            FeedbackEvent::Focused(key) if key == self.key => return,
            FeedbackEvent::Focused(key) => key,
        };
        self.changed_at = Some(at);
    }

    pub(crate) fn check(&self, pressed_at: Instant, original_pid: Option<i32>) -> Result<()> {
        ensure!(
            !(self.key && original_pid.is_some())
                && self.changed_at.is_none_or(|at| at < pressed_at),
            "Feedback focus changed. Use Paste last."
        );
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn feedback_focus() -> std::sync::MutexGuard<'static, FeedbackFocus> {
    static FOCUS: Mutex<FeedbackFocus> = Mutex::new(FeedbackFocus {
        key: false,
        changed_at: None,
    });
    FOCUS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(any(test, target_os = "macos"))]
#[derive(Clone, Copy, Debug)]
pub enum FeedbackEvent {
    /// Switching notes can reuse the same window without a focus notification.
    Opened,
    /// Repeated key notifications must not interrupt dictation in the same note.
    Focused(bool),
}

#[cfg(target_os = "macos")]
impl FeedbackEvent {
    pub fn notify(self) {
        feedback_focus().observe(self, Instant::now());
    }
}

/// Time for the clipboard write to become visible to other processes.
const PUBLISH_SETTLE: Duration = Duration::from_millis(30);
/// Longest wait for the paste to appear in a readable field before restoring anyway.
const PASTE_CONFIRM_TIMEOUT: Duration = Duration::from_millis(1500);
/// Grace period when the field cannot be read, or reads as something other than the expected replacement.
const PASTE_GRACE: Duration = Duration::from_millis(400);
const COPY_TIMEOUT: Duration = Duration::from_millis(400);
const MODIFIER_TIMEOUT: Duration = Duration::from_secs(3);

/// The two shortcuts Duma injects. Each OS maps them to its own modifier and key code.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Shortcut {
    Paste,
    Copy,
}

/// What the field exposed after Duma sent the paste shortcut.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[non_exhaustive]
pub enum PasteOutcome {
    /// The field exposed the expected replacement at the original UTF-16 range.
    Confirmed,
    /// The exact replacement could not be verified within the confirmation window.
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
    pub observation: &'static str,
    /// Time spent waiting for another Duma clipboard operation to finish.
    pub clipboard_wait_ms: u64,
    /// Time spent waiting for modifier keys to be released.
    pub modifier_wait_ms: u64,
    /// Time spent saving the previous clipboard contents.
    pub backup_ms: u64,
    /// Time spent writing the text to the clipboard.
    pub clipboard_write_ms: u64,
    /// Time spent waiting for the clipboard write to be published.
    pub settle_ms: u64,
    /// Time spent checking the clipboard sequence and sending the paste shortcut.
    pub send_shortcut_ms: u64,
    /// Time spent on the clipboard restoration attempt; zero if the text was kept.
    pub restore_ms: u64,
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
    /// Time from before the clipboard lock to the start of successful native dispatch.
    pub paste_sent_ms: u64,
    /// Time from the start until the exact replacement was seen; unknown if unconfirmed.
    pub paste_observed_ms: Option<u64>,
    /// Time from the start through the clipboard restoration attempt.
    pub total_ms: u64,
}

/// Only reached steps are present, including the one that returned an error.
pub type ClipboardTimings = std::collections::BTreeMap<&'static str, u64>;

fn measure<T>(steps: &mut ClipboardTimings, name: &'static str, work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = work();
    steps.insert(name, crate::duration_ms(start.elapsed()));
    result
}

fn restore_clipboard(backup: &ClipboardSnapshot, ours: u64, report: &mut InsertReport) {
    match backup.restore_if_current(ours) {
        Ok(true) => report.restored_clipboard = true,
        Ok(false) => report.clipboard_changed_by_other = true,
        Err(error) => report.restore_error = Some(error.to_string()),
    }
}

fn wait_modifiers() -> Result<()> {
    let started = Instant::now();
    while native::modifiers_down() {
        if started.elapsed() > MODIFIER_TIMEOUT {
            bail!(
                "a modifier key is still held; not pasting so it cannot trigger another shortcut"
            );
        }
        sleep(Duration::from_millis(5));
    }
    Ok(())
}

// Chromium can report an empty value or a single NBSP for an entire document.
// Still watch for a change in real empty fields, but don't stall on placeholders.
fn confirm_window(before: &str) -> Duration {
    if before.trim().is_empty() {
        PASTE_GRACE
    } else {
        PASTE_CONFIRM_TIMEOUT
    }
}

// Editors that reformat a paste never match exactly, so a changed or unreadable field
// only gets the grace period. An unchanged one may still be waiting for the paste.
fn watch_paste(
    sent: Instant,
    before: Option<&str>,
    expected: &str,
    mut read: impl FnMut() -> Result<FieldState>,
) -> (PasteOutcome, &'static str) {
    let deadline = sent + confirm_window(before.unwrap_or_default());
    let mut observation = "timeout";
    while Instant::now() < deadline {
        sleep(Duration::from_millis(15));
        let state = read();
        if Instant::now() >= deadline {
            return (PasteOutcome::Unverified, "timeout");
        }
        match state {
            Ok(after) if after.text.as_deref() == Some(expected) => {
                return (PasteOutcome::Confirmed, "exact_replacement");
            }
            Ok(after) if after.text.as_deref() != before => observation = "other_change",
            Err(_) => observation = "read_failed",
            _ => continue,
        }
        if sent.elapsed() >= PASTE_GRACE {
            break;
        }
    }
    (PasteOutcome::Unverified, observation)
}

fn same_selection(saved: &FieldState, current: &FieldState) -> bool {
    saved
        .selection
        .is_none_or(|range| current.selection == Some(range))
        && saved
            .selected_text
            .as_ref()
            .is_none_or(|text| current.selected_text.as_ref() == Some(text))
}

// Some editors briefly renumber a selection. A retry must reproduce the exact
// original range and text in the same element. Never retry the actual paste.
fn checked_selection(
    saved: &FieldState,
    mut read: impl FnMut() -> Result<FieldState>,
) -> Result<FieldState> {
    let mut current = read()?;
    if !same_selection(saved, &current)
        && saved.selected_text == current.selected_text
        && matches!((saved.selection, current.selection),
            (Some((a, n)), Some((b, m))) if n == m && a.abs_diff(b) == 1)
    {
        sleep(Duration::from_millis(25));
        current = read()?;
    }
    ensure!(
        same_selection(saved, &current),
        "selection_changed: {:?} -> {:?}, selected_text_changed={}",
        saved.selection,
        current.selection,
        saved.selected_text != current.selected_text
    );
    Ok(current)
}

impl Focus {
    /// Only copy selected text if it still belongs to the captured source.
    fn check_target(&self) -> Result<Option<FieldState>> {
        let field = self.field.as_ref().context("no_original_field")?;
        if let Some(error) = &self.read_error {
            bail!("initial_read_failed: {error}");
        }
        let check = || -> Result<()> {
            ensure!(field.is_focused()?, "focused_element_changed");
            Ok(())
        };
        if self.state.selection.is_none() && self.state.selected_text.is_none() {
            check()?;
            return Ok(None);
        }
        checked_selection(&self.state, || {
            check()?;
            field.read().context("selection_read_failed")
        })
        .map(Some)
    }
}

fn expected_replacement(state: &FieldState, text: &str) -> Option<String> {
    let before = state.text.as_deref()?;
    let (start, length) = state.selection?;
    let end = start.checked_add(length)?;
    let left = crate::utf16_to_byte(before, start);
    let right = crate::utf16_to_byte(before, end);
    // Chromium may report offsets in a document but expose only a placeholder.
    if crate::utf16_len(&before[..left]) != start
        || crate::utf16_len(&before[left..right]) != length
    {
        return None;
    }
    let mut expected = before.to_owned();
    expected.replace_range(left..right, text);
    (expected != before).then_some(expected)
}

/// Send once and only confirm an exact replacement of the last observed selection.
pub fn insert_text(
    text: &str,
    target: &Focus,
    after: ClipboardAfter,
    pressed_at: Instant,
    steps: &mut ClipboardTimings,
) -> Result<InsertReport> {
    deliver(text, target, after, None, pressed_at, steps)
}

/// Revalidate the captured handle both before taking the clipboard and
/// after all potentially slow waits and writes. Never retry the shortcut.
pub fn replace_selection(
    text: &str,
    target: &Focus,
    source: &str,
    pressed_at: Instant,
    steps: &mut ClipboardTimings,
) -> Result<InsertReport> {
    deliver(
        text,
        target,
        ClipboardAfter::Restore,
        Some(source),
        pressed_at,
        steps,
    )
}

fn deliver(
    text: &str,
    target: &Focus,
    after: ClipboardAfter,
    source: Option<&str>,
    pressed_at: Instant,
    steps: &mut ClipboardTimings,
) -> Result<InsertReport> {
    let started = Instant::now();
    let _guard = lock_clipboard();
    let clipboard_wait_ms = crate::duration_ms(started.elapsed());
    steps.insert("clipboard_wait_ms", clipboard_wait_ms);
    measure(steps, "modifier_wait_ms", wait_modifiers)?;
    let mut report = InsertReport {
        method: "clipboard_paste",
        clipboard_wait_ms,
        modifier_wait_ms: steps["modifier_wait_ms"],
        ..Default::default()
    };

    if let Some(source) = source {
        target.check_replacement(source)?;
    }
    #[cfg(target_os = "macos")]
    feedback_focus().check(pressed_at, source.and(target.app.pid))?;
    let field = target.field.as_ref();
    let backup = measure(steps, "backup_ms", save_clipboard)?;
    report.backup_ms = steps["backup_ms"];
    report.clipboard_formats_backed_up = backup.format_count();

    let ours = measure(steps, "clipboard_write_ms", || {
        #[cfg(target_os = "macos")]
        {
            let rtf = source.and(target.formatting.result.as_deref());
            if rtf.is_some() {
                report.method = "attributed_rtf";
            }
            native::set_clipboard_payload(text, &backup, rtf)
        }
        #[cfg(not(target_os = "macos"))]
        native::set_clipboard_text(text, &backup)
    })?;
    report.clipboard_write_ms = steps["clipboard_write_ms"];
    measure(steps, "settle_ms", || sleep(PUBLISH_SETTLE));
    report.settle_ms = steps["settle_ms"];
    let dispatch = || {
        let wait = Instant::now();
        let ready = wait_modifiers();
        report.modifier_wait_ms += crate::duration_ms(wait.elapsed());
        ready?;
        if let Some(source) = source {
            target.check_replacement(source)?;
        }
        ensure!(!native::modifiers_down(), "modifier pressed during paste");
        ensure!(
            clipboard_sequence() == ours,
            "Clipboard changed. Use Paste last to recover the text."
        );
        let dispatched_at = Instant::now();
        #[cfg(target_os = "macos")]
        native::send_shortcut(Shortcut::Paste, source.map(|_| target), pressed_at)?;
        #[cfg(not(target_os = "macos"))]
        {
            let _ = pressed_at;
            native::send_shortcut(Shortcut::Paste)?;
        }
        Ok(dispatched_at)
    };
    let sent = measure(steps, "send_shortcut_ms", dispatch).map_err(|error: anyhow::Error| {
        measure(steps, "restore_ms", || restore_clipboard(&backup, ours, &mut report));
        let message = if report.restore_error.is_some() {
            "The paste failed and the clipboard could not be restored.".to_owned()
        } else { error.to_string() };
        anyhow::anyhow!("before_send: {error:#}, clipboard_restored={}, changed_by_other={}, restore_error={:?}",
            report.restored_clipboard, report.clipboard_changed_by_other, report.restore_error)
            .context(message)
    })?;
    report.send_shortcut_ms = steps["send_shortcut_ms"];
    report.paste_sent_ms = crate::duration_ms(sent.duration_since(started));

    let before = &target.state;
    if let (Some(field), Some(expected)) = (field, expected_replacement(before, text)) {
        (report.paste_outcome, report.observation) =
            watch_paste(sent, before.text.as_deref(), &expected, || field.read());
        if report.paste_outcome == PasteOutcome::Confirmed {
            report.paste_observed_ms = Some(crate::duration_ms(started.elapsed()));
            sleep(Duration::from_millis(60));
        }
    } else {
        report.observation = "no_comparable_range";
        sleep(PASTE_GRACE);
    }

    if after == ClipboardAfter::Restore {
        let step = Instant::now();
        restore_clipboard(&backup, ours, &mut report);
        report.restore_ms = crate::duration_ms(step.elapsed());
    }
    report.total_ms = crate::duration_ms(started.elapsed());
    Ok(report)
}

pub(crate) fn lock_clipboard() -> std::sync::MutexGuard<'static, ()> {
    CLIPBOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Default, Serialize)]
pub struct CopyTrace {
    pub sent: bool,
    pub backup_formats: usize,
    /// Only fixed categories. Custom names can contain private data.
    pub backup_types: std::collections::BTreeSet<&'static str>,
    pub copied_types: std::collections::BTreeSet<&'static str>,
    pub plain_text: Option<bool>,
    pub restored: bool,
    pub changed_by_other: bool,
}

#[cfg(any(test, not(windows)))]
fn stable_copy(before: u64, observed: u64, current: u64) -> bool {
    observed == before.wrapping_add(1) && observed == current
}

/// Reads the selection by sending Ctrl/Cmd+C, for fields that do not expose text to accessibility APIs.
/// Returns `None` when nothing was copied. Restores the saved clipboard while the copied data is still current.
/// Do not use in terminals (Ctrl+C interrupts) or editors that copy the whole line when nothing is selected.
pub fn capture_selection_via_clipboard(
    target: &Focus,
    trace: &mut CopyTrace,
    steps: &mut ClipboardTimings,
) -> Result<Option<String>> {
    #[cfg(target_os = "macos")]
    let copying_at = Instant::now();
    let _guard = measure(steps, "clipboard_wait_ms", lock_clipboard);
    measure(steps, "modifier_wait_ms", wait_modifiers)?;
    #[cfg(not(windows))]
    let before = clipboard_sequence();
    let backup = measure(steps, "backup_ms", save_clipboard)?;
    // Rendering delayed formats under OpenClipboard can advance the sequence.
    #[cfg(windows)]
    let before = backup.sequence;
    trace.backup_formats = backup.format_count();
    #[cfg(any(windows, target_os = "macos"))]
    {
        trace.backup_types = backup.format_types();
    }
    let changed = "The selection changed. Select the text again.";
    ensure!(
        target.state.selection.is_some_and(|(_, len)| len > 0),
        changed
    );
    target.check_target().context(changed)?;
    if native::modifiers_down() {
        measure(steps, "modifier_recheck_ms", wait_modifiers)?;
        target.check_target().context(changed)?;
        ensure!(!native::modifiers_down(), "modifier pressed during Copy");
    }
    ensure!(
        clipboard_sequence() == before,
        "Clipboard changed before Copy."
    );
    let sent = measure(steps, "send_shortcut_ms", || {
        #[cfg(target_os = "macos")]
        let sent = native::send_shortcut(Shortcut::Copy, Some(target), copying_at);
        #[cfg(not(target_os = "macos"))]
        let sent = native::send_shortcut(Shortcut::Copy);
        sent
    });
    // A partial shortcut can dispatch Copy even when key release fails.
    // Wait for and restore the owned result before reporting the failure.
    trace.sent = sent.is_ok();
    let started = Instant::now();
    while started.elapsed() < COPY_TIMEOUT {
        let observed = clipboard_sequence();
        if observed != before {
            sleep(Duration::from_millis(10));
            steps.insert(
                "copy_observed_wait_ms",
                crate::duration_ms(started.elapsed()),
            );
            #[cfg(windows)]
            let result = measure(steps, "read_ms", || {
                native::read_copy(target.app.pid, before, trace)
            })?;
            #[cfg(not(windows))]
            let result = measure(steps, "read_ms", || {
                #[cfg(target_os = "macos")]
                {
                    trace.copied_types = native::clipboard_types();
                }
                let text = native::clipboard_text();
                stable_copy(before, observed, clipboard_sequence()).then_some((text, observed))
            });
            let Some((copied, generation)) = result else {
                trace.changed_by_other = true;
                bail!("Clipboard changed during Copy.");
            };
            trace.plain_text = Some(copied.is_some());
            trace.restored = measure(steps, "restore_ms", || {
                backup.restore_if_current(generation)
            })?;
            trace.changed_by_other = !trace.restored;
            ensure!(trace.restored, "Clipboard changed before restoration.");
            sent?;
            target.check_target().context(changed)?;
            if let Some(ref text) = copied {
                ensure!(
                    target
                        .state
                        .selection
                        .is_some_and(|(_, n)| n == crate::utf16_len(text)),
                    "Copy length did not match the selected range."
                );
            }
            return Ok(copied.filter(|t| !t.is_empty()));
        }
        sleep(Duration::from_millis(5));
    }
    steps.insert("copy_timeout_ms", crate::duration_ms(started.elapsed()));
    sent?;
    bail!("Copy timed out.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_feedback_only_accepts_pastes_started_in_the_same_editor() {
        use FeedbackEvent::{Focused, Opened};
        let mut panel = FeedbackFocus::default();
        let app = Instant::now();
        let tick = Duration::from_micros(1);
        let opened = app + tick;
        let note = opened + tick;
        let switched = note + tick;
        let closed = switched + tick + tick;
        // Ordinary cursor moves never notify the feedback panel.
        panel.observe(Focused(false), opened);
        panel.check(app, None).unwrap();
        panel.check(app, Some(42)).unwrap();

        panel.observe(Opened, opened);
        assert!(panel.check(app, None).is_err());
        assert!(panel.check(opened, None).is_err());
        panel.observe(Focused(true), note);
        panel.check(note, None).unwrap();
        assert!(panel.check(note, Some(42)).is_err());

        panel.observe(Opened, switched);
        assert!(panel.check(note, None).is_err());
        panel.observe(Focused(false), closed);
        assert!(panel.check(switched + tick, None).is_err());
        panel.check(closed + tick, None).unwrap();
        panel.observe(Focused(true), closed + tick + tick);
        assert!(panel.check(closed + tick, None).is_err());
    }

    #[test]
    fn mac_copy_must_own_one_stable_generation() {
        assert!(stable_copy(4, 5, 5));
        assert!(!stable_copy(4, 6, 6));
        assert!(!stable_copy(4, 5, 6));
        assert!(!stable_copy(4, 4, 4));
    }

    #[test]
    fn only_an_exact_return_to_the_original_selection_recovers_drift() {
        let saved = FieldState {
            selection: Some((11798, 192)),
            ..FieldState::default()
        };
        let shifted = FieldState {
            selection: Some((11797, 192)),
            ..saved.clone()
        };
        let mut reads = [shifted.clone(), saved.clone()].into_iter();
        assert_eq!(
            checked_selection(&saved, || Ok(reads.next().unwrap())).unwrap(),
            saved
        );
        assert!(checked_selection(&saved, || Ok(shifted.clone())).is_err());
        let mut reads = [Some(shifted), None].into_iter();
        let error =
            checked_selection(&saved, || reads.next().unwrap().context("lost_focus")).unwrap_err();
        assert_eq!(error.to_string(), "lost_focus");
    }

    #[test]
    fn exact_replacement_uses_utf16_and_rejects_partial_or_opaque_ranges() {
        let mut state = FieldState {
            text: Some("🎧 helo!".into()),
            selection: Some((3, 4)),
            ..FieldState::default()
        };
        assert_eq!(
            expected_replacement(&state, "hello").as_deref(),
            Some("🎧 hello!")
        );
        assert_eq!(expected_replacement(&state, "helo"), None);
        state.selection = Some((3, 0));
        assert_eq!(
            expected_replacement(&state, "x").as_deref(),
            Some("🎧 xhelo!")
        );
        for range in [None, Some((1, 0)), Some((100, 1)), Some((usize::MAX, 1))] {
            state.selection = range;
            assert_eq!(expected_replacement(&state, "x"), None);
        }
    }

    #[test]
    fn placeholder_values_use_the_short_confirmation_window() {
        assert_eq!(confirm_window(""), PASTE_GRACE);
        assert_eq!(confirm_window("\u{a0}"), PASTE_GRACE);
        assert_eq!(confirm_window("text"), PASTE_CONFIRM_TIMEOUT);
    }

    fn field(text: &str) -> FieldState {
        FieldState {
            text: Some(text.into()),
            ..FieldState::default()
        }
    }

    fn timed_watch(
        mut read: impl FnMut(Duration) -> Result<FieldState>,
    ) -> (PasteOutcome, &'static str, Duration) {
        let started = Instant::now();
        let (outcome, observation) =
            watch_paste(started, Some("helo"), "hello", || read(started.elapsed()));
        (outcome, observation, started.elapsed())
    }

    #[test]
    fn a_changed_or_unreadable_field_is_only_watched_for_the_grace_period() {
        for (read, expected) in [
            (Ok(field("helo, typed")), "other_change"),
            (Err(anyhow::anyhow!("gone")), "read_failed"),
        ] {
            let (outcome, observation, waited) = timed_watch(|_| match &read {
                Ok(state) => Ok(state.clone()),
                Err(error) => bail!("{error}"),
            });
            assert_eq!((outcome, observation), (PasteOutcome::Unverified, expected));
            assert!(waited >= PASTE_GRACE && waited < PASTE_CONFIRM_TIMEOUT);
        }
    }

    #[test]
    fn an_exact_match_during_the_grace_period_still_confirms() {
        let (outcome, observation, _) = timed_watch(|elapsed| {
            Ok(field(if elapsed < PASTE_GRACE / 2 {
                "other"
            } else {
                "hello"
            }))
        });
        assert_eq!(
            (outcome, observation),
            (PasteOutcome::Confirmed, "exact_replacement")
        );
    }

    #[test]
    fn dispatch_time_counts_against_the_confirmation_deadline() {
        let sent = Instant::now()
            .checked_sub(PASTE_GRACE)
            .expect("past dispatch");
        let result = watch_paste(sent, Some(""), "hello", || Ok(field("hello")));
        assert_eq!(result, (PasteOutcome::Unverified, "timeout"));
    }

    #[test]
    fn a_late_exact_read_is_not_a_confirmation() {
        let (outcome, reason) = watch_paste(Instant::now(), Some(""), "hello", || {
            sleep(PASTE_GRACE);
            Ok(field("hello"))
        });
        assert_eq!((outcome, reason), (PasteOutcome::Unverified, "timeout"));
    }

    #[test]
    fn failed_backup_preserves_only_reached_steps() {
        let mut steps = ClipboardTimings::new();
        let result: Result<()> = measure(&mut steps, "backup_ms", || bail!("busy"));
        assert!(result.is_err());
        assert!(steps.contains_key("backup_ms"));
        assert!(!steps.contains_key("send_shortcut_ms"));
    }

    #[test]
    fn an_unchanged_field_keeps_the_full_window() {
        // An early failed read must not shorten the wait once the field reads unchanged again.
        let (outcome, _, waited) = timed_watch(|elapsed| {
            ensure!(elapsed > PASTE_GRACE / 4, "busy");
            Ok(field("helo"))
        });
        assert_eq!(outcome, PasteOutcome::Unverified);
        assert!(waited >= PASTE_CONFIRM_TIMEOUT);
    }

    #[test]
    fn moved_collapsed_or_replaced_selections_are_no_longer_targets() {
        let saved = FieldState {
            selection: Some((74, 4)),
            selected_text: Some("helo".into()),
            ..FieldState::default()
        };
        let mut current = saved.clone();
        assert!(same_selection(&saved, &current));
        for range in [Some((74, 0)), Some((75, 4)), None] {
            current.selection = range;
            assert!(!same_selection(&saved, &current));
        }
        current.selection = saved.selection;
        current.selected_text = Some("else".into());
        assert!(!same_selection(&saved, &current));
    }
}
