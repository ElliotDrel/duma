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

use crate::native::{self, clipboard_sequence, clipboard_text};
use crate::{ClipboardSnapshot, FieldState, Focus, save_clipboard};

/// Time for the clipboard write to become visible to other processes. On a Mac another
/// process can read the new contents as soon as `writeObjects` returns.
const PUBLISH_SETTLE: Duration =
    Duration::from_millis(if cfg!(target_os = "macos") { 0 } else { 30 });
/// Interval between field reads while waiting for a paste. A Mac AX read of a short field
/// takes about 0.05 ms.
const PASTE_POLL: Duration = Duration::from_millis(if cfg!(target_os = "macos") { 5 } else { 15 });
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
    /// Insertion method used: `accessibility` or `clipboard_paste`.
    pub method: &'static str,
    /// Whether the field's text was observed to change.
    pub paste_outcome: PasteOutcome,
    pub observation: &'static str,
    /// Time spent waiting for another Duma clipboard operation to finish.
    pub clipboard_wait_ms: u64,
    /// Time spent replacing the selection through Accessibility and reading it back, if set.
    pub accessibility_ms: Option<u64>,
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
    /// Time from the start, before the clipboard lock, until the shortcut was sent.
    pub paste_sent_ms: u64,
    /// Time from the start until the exact replacement was seen; unknown if unconfirmed.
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

fn wait_modifiers() -> Result<u64> {
    let started = Instant::now();
    while native::modifiers_down() {
        if started.elapsed() > MODIFIER_TIMEOUT {
            bail!(
                "a modifier key is still held; not pasting so it cannot trigger another shortcut"
            );
        }
        sleep(Duration::from_millis(5));
    }
    Ok(crate::duration_ms(started.elapsed()))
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
    before: Option<&str>,
    expected: &Expected,
    mut read: impl FnMut() -> Result<FieldState>,
) -> (PasteOutcome, &'static str) {
    let sent = Instant::now();
    let deadline = sent + confirm_window(before.unwrap_or_default());
    let mut observation = "timeout";
    while Instant::now() < deadline {
        sleep(PASTE_POLL);
        match read() {
            Ok(after)
                if after
                    .text
                    .as_deref()
                    .is_some_and(|text| expected.matches(text)) =>
            {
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

/// A native Mac text control applies an Accessibility replacement before replying. A field
/// that still reads unchanged after this window ignored it, so Duma pastes instead.
#[cfg(target_os = "macos")]
const DIRECT_APPLY_WINDOW: Duration = Duration::from_millis(50);

/// Reads back a replacement set through Accessibility. Any other change, or an unreadable
/// field, might hide the text, so it ends the delivery without a paste.
#[cfg(target_os = "macos")]
fn applied_directly(
    before: Option<&str>,
    expected: &Expected,
    mut read: impl FnMut() -> Result<FieldState>,
) -> Option<(PasteOutcome, &'static str)> {
    let deadline = Instant::now() + DIRECT_APPLY_WINDOW;
    loop {
        match read() {
            Ok(after)
                if after
                    .text
                    .as_deref()
                    .is_some_and(|text| expected.matches(text)) =>
            {
                return Some((PasteOutcome::Confirmed, "exact_replacement"));
            }
            Ok(after) if after.text.as_deref() != before => {
                return Some((PasteOutcome::Unverified, "other_change"));
            }
            Err(_) => return Some((PasteOutcome::Unverified, "read_failed")),
            Ok(_) if Instant::now() >= deadline => return None,
            Ok(_) => sleep(Duration::from_millis(1)),
        }
    }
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

/// Field values that prove the text replaced the original selection.
#[derive(Debug)]
struct Expected(Vec<String>);

impl Expected {
    fn matches(&self, value: &str) -> bool {
        let value = same_spaces(value);
        self.0.contains(&value)
    }
}

// Rich web editors store a space next to inserted text as a non-breaking space.
fn same_spaces(text: &str) -> String {
    text.replace('\u{a0}', " ")
}

fn expected_replacement(state: &FieldState, text: &str) -> Option<Expected> {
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
    let (head, tail) = (&before[..left], &before[right..]);
    let mut values = vec![format!("{head}{text}{tail}")];
    // Chromium exposes an empty line as a line break that disappears once the line has
    // text, and reports a caret on an empty last line before the final line break.
    if length == 0
        && let Some(rest) = tail.strip_prefix('\n')
    {
        if head.is_empty() || head.ends_with('\n') {
            values.push(format!("{head}{text}{rest}"));
        }
        if rest.is_empty() {
            values.push(format!("{head}\n{text}"));
        }
    }
    let before = same_spaces(before);
    let values: Vec<String> = values
        .iter()
        .map(|value| same_spaces(value))
        .filter(|value| *value != before)
        .collect();
    (!values.is_empty()).then_some(Expected(values))
}

/// Replace the selection once, through Accessibility in a native Mac text field or with
/// Paste elsewhere, and only confirm an exact replacement of the last observed selection.
pub fn insert_text(text: &str, target: &Focus, after: ClipboardAfter) -> Result<InsertReport> {
    let started = Instant::now();
    let _guard = CLIPBOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let clipboard_wait_ms = crate::duration_ms(started.elapsed());
    let mut report = InsertReport {
        method: "clipboard_paste",
        clipboard_wait_ms,
        ..Default::default()
    };
    let field = target.field.as_ref();
    let before = &target.state;
    let expected = expected_replacement(before, text);

    // Paste last and Paste raw promise to leave the text on the clipboard, so they always paste.
    #[cfg(target_os = "macos")]
    let ignored = match (field, &expected, after) {
        (Some(field), Some(expected), ClipboardAfter::Restore)
            if !crate::is_terminal(&target.app) =>
        {
            let step = Instant::now();
            // A worker failure leaves the field untouched, so paste instead.
            let set = field.replace_selection(text).unwrap_or(false);
            let sent_ms = crate::duration_ms(started.elapsed());
            let applied =
                set.then(|| applied_directly(before.text.as_deref(), expected, || field.read()));
            report.accessibility_ms = set.then(|| crate::duration_ms(step.elapsed()));
            if let Some(Some((outcome, observation))) = applied {
                report.method = "accessibility";
                report.paste_sent_ms = sent_ms;
                (report.paste_outcome, report.observation) = (outcome, observation);
                if outcome == PasteOutcome::Confirmed {
                    report.paste_observed_ms = Some(crate::duration_ms(started.elapsed()));
                }
                report.total_ms = crate::duration_ms(started.elapsed());
                return Ok(report);
            }
            set
        }
        _ => false,
    };
    #[cfg(not(target_os = "macos"))]
    let ignored = false;

    report.modifier_wait_ms = wait_modifiers()?;
    let step = Instant::now();
    let backup = save_clipboard()?;
    report.backup_ms = crate::duration_ms(step.elapsed());
    report.clipboard_formats_backed_up = backup.format_count();

    let step = Instant::now();
    let ours = native::set_clipboard_text(text, &backup)?;
    report.clipboard_write_ms = crate::duration_ms(step.elapsed());
    let step = Instant::now();
    sleep(PUBLISH_SETTLE);
    report.settle_ms = crate::duration_ms(step.elapsed());
    let send = || {
        ensure!(
            clipboard_sequence() == ours,
            "Clipboard changed. Use Paste last to recover the text."
        );
        // A toolkit that applies the ignored replacement late must not also get the paste.
        if ignored && let Some(field) = field {
            ensure!(
                field.read().ok().map(|state| state.text) == Some(before.text.clone()),
                "The field changed before Paste. Check it before trying again."
            );
        }
        native::send_shortcut(Shortcut::Paste)?;
        Ok(())
    };
    let step = Instant::now();
    send().map_err(|error: anyhow::Error| {
        restore_clipboard(&backup, ours, &mut report);
        let message = if report.restore_error.is_some() {
            "The paste failed and the clipboard could not be restored.".to_owned()
        } else { error.to_string() };
        anyhow::anyhow!("before_send: {error:#}, clipboard_restored={}, changed_by_other={}, restore_error={:?}",
            report.restored_clipboard, report.clipboard_changed_by_other, report.restore_error)
            .context(message)
    })?;
    report.send_shortcut_ms = crate::duration_ms(step.elapsed());
    report.paste_sent_ms = crate::duration_ms(started.elapsed());

    if let (Some(field), Some(expected)) = (field, &expected) {
        (report.paste_outcome, report.observation) =
            watch_paste(before.text.as_deref(), expected, || field.read());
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

/// Reads the selection by sending Ctrl/Cmd+C, for fields that do not expose text to accessibility APIs.
/// Returns `None` when nothing was copied. Restores the saved clipboard while the copied data is still current.
/// Do not use in terminals (Ctrl+C interrupts) or editors that copy the whole line when nothing is selected.
pub fn capture_selection_via_clipboard(target: &Focus) -> Result<Option<String>> {
    let _guard = CLIPBOARD
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    wait_modifiers()?;
    let backup = save_clipboard()?;
    let before = clipboard_sequence();
    let changed = "The selection changed. Select the text again.";
    ensure!(
        target.state.selection.is_some_and(|(_, len)| len > 0),
        changed
    );
    target.check_target().context(changed)?;
    ensure!(
        clipboard_sequence() == before,
        "Clipboard changed before Copy."
    );
    if let Err(error) = native::send_shortcut(Shortcut::Copy) {
        // A shortcut that failed part way may still have copied, so put the clipboard back.
        let sequence = clipboard_sequence();
        if sequence != before {
            backup.restore_if_current(sequence)?;
        }
        return Err(error);
    }
    let started = Instant::now();
    while started.elapsed() < COPY_TIMEOUT {
        if clipboard_sequence() != before {
            sleep(Duration::from_millis(10));
            let copied = clipboard_text();
            // An app that renders its copy lazily advances the sequence again when the text is
            // read, so the number that identifies the copied data is the one after the read.
            backup.restore_if_current(clipboard_sequence())?;
            target.check_target().context(changed)?;
            return Ok(copied.filter(|t| !t.is_empty()));
        }
        sleep(Duration::from_millis(5));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn expected(text: &str, selection: (usize, usize), insert: &str) -> Option<Vec<String>> {
        let state = FieldState {
            text: Some(text.into()),
            selection: Some(selection),
            ..FieldState::default()
        };
        expected_replacement(&state, insert).map(|expected| expected.0)
    }

    #[test]
    fn exact_replacement_uses_utf16_and_rejects_partial_or_opaque_ranges() {
        let mut state = FieldState {
            text: Some("🎧 helo!".into()),
            selection: Some((3, 4)),
            ..FieldState::default()
        };
        assert_eq!(
            expected("🎧 helo!", (3, 4), "hello"),
            Some(vec!["🎧 hello!".into()])
        );
        assert_eq!(expected("🎧 helo!", (3, 4), "helo"), None);
        assert_eq!(
            expected("🎧 helo!", (3, 0), "x"),
            Some(vec!["🎧 xhelo!".into()])
        );
        for range in [None, Some((1, 0)), Some((100, 1)), Some((usize::MAX, 1))] {
            state.selection = range;
            assert!(expected_replacement(&state, "x").is_none());
        }
    }

    #[test]
    fn web_editor_spaces_and_empty_lines_still_confirm_only_the_exact_text() {
        // Measured in Chrome and WebKit contenteditable: the leading space comes back as
        // U+00A0, and a caret on an empty last line is reported before its line break.
        let paragraph = expected_replacement(
            &FieldState {
                text: Some("Hi.\n".into()),
                selection: Some((3, 0)),
                ..FieldState::default()
            },
            " there",
        )
        .unwrap();
        assert!(paragraph.matches("Hi.\n\u{a0}there"));
        assert!(paragraph.matches("Hi. there\n"));
        assert!(!paragraph.matches("Hi.\n\u{a0}there!"));
        assert!(!paragraph.matches(" thereHi.\n"));
        // An empty editor or line exposes "\n", which the inserted text replaces.
        assert_eq!(
            expected("\n", (0, 0), "Okay."),
            Some(vec!["Okay.\n".into(), "Okay.".into(), "\nOkay.".into()])
        );
        assert_eq!(
            expected("a\n\nb", (2, 0), "x"),
            Some(vec!["a\nx\nb".into(), "a\nxb".into()])
        );
        // A caret before a line break that ends a non-empty line keeps it.
        assert_eq!(expected("a\nb", (1, 0), "x"), Some(vec!["ax\nb".into()]));
        assert_eq!(expected("ab\n", (0, 2), "x"), Some(vec!["x\n".into()]));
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
            watch_paste(Some("helo"), &Expected(vec!["hello".into()]), || {
                read(started.elapsed())
            });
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
    fn an_unchanged_field_keeps_the_full_window() {
        // An early failed read must not shorten the wait once the field reads unchanged again.
        let (outcome, _, waited) = timed_watch(|elapsed| {
            ensure!(elapsed > PASTE_GRACE / 4, "busy");
            Ok(field("helo"))
        });
        assert_eq!(outcome, PasteOutcome::Unverified);
        assert!(waited >= PASTE_CONFIRM_TIMEOUT);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_direct_replacement_pastes_only_when_the_field_never_changed() {
        let expected = Expected(vec!["hello".into()]);
        let direct = |mut read: Box<dyn FnMut(Duration) -> Result<FieldState>>| {
            let started = Instant::now();
            let result = applied_directly(Some("helo"), &expected, || read(started.elapsed()));
            (result, started.elapsed())
        };
        let (result, waited) = direct(Box::new(|_| Ok(field("hello"))));
        assert_eq!(result, Some((PasteOutcome::Confirmed, "exact_replacement")));
        assert!(waited < DIRECT_APPLY_WINDOW);
        // A late native apply still confirms; an unchanged field falls back to Paste.
        let late = |elapsed| {
            Ok(field(if elapsed < DIRECT_APPLY_WINDOW / 2 {
                "helo"
            } else {
                "hello"
            }))
        };
        assert_eq!(
            direct(Box::new(late)).0,
            Some((PasteOutcome::Confirmed, "exact_replacement"))
        );
        let (result, waited) = direct(Box::new(|_| Ok(field("helo"))));
        assert_eq!(result, None);
        assert!(waited >= DIRECT_APPLY_WINDOW);
        // Never paste over a field that changed some other way or can't be read.
        assert_eq!(
            direct(Box::new(|_| Ok(field("helo!")))).0,
            Some((PasteOutcome::Unverified, "other_change"))
        );
        assert_eq!(
            direct(Box::new(|_| bail!("gone"))).0,
            Some((PasteOutcome::Unverified, "read_failed"))
        );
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
