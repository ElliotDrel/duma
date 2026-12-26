use super::ports::Ports;
use crate::{settings::Settings, text};
use anyhow::{Result, anyhow};
use duma_platform::{CopyTrace, Focus};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;
use uuid::Uuid;

/// Only the active job holds a strong reference. Cancellation, failures and
/// delivery all release the claim without another message to the engine.
#[derive(Default)]
pub(super) struct Claims(Mutex<Vec<Weak<Claim>>>);

pub(super) struct Claim {
    id: Uuid,
    action: super::Action,
    pid: Option<i32>,
    field: Option<duma_platform::FieldHandle>,
    range: Option<(usize, usize)>,
    source: String,
}

pub(super) enum Conflict {
    Duplicate(Uuid),
    Unverified(Uuid),
    SelectionChanged(Uuid),
}

impl Claims {
    fn live(&self) -> std::sync::MutexGuard<'_, Vec<Weak<Claim>>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Compare native identities off the engine thread and outside the lock.
    /// Recheck new entries before publishing a claim after a slow comparison.
    pub(super) fn reserve(
        &self,
        desktop: &impl Ports,
        id: Uuid,
        action: super::Action,
        focus: &Focus,
        source: &str,
        still_selected: impl Fn() -> bool,
    ) -> Result<Arc<Claim>, Conflict> {
        let mut distinct = Vec::new();
        let mut live = self.live();
        loop {
            live.retain(|entry| entry.strong_count() > 0);
            let candidate = live
                .iter()
                .filter_map(Weak::upgrade)
                .find(|prior| {
                    prior.action == action
                        && prior.pid == focus.app.pid
                        && prior.range == focus.state.selection
                        && prior.source == source
                        && !distinct.contains(&prior.id)
                })
                .map(|prior| (prior.id, prior.field.clone()));
            let Some((prior, field)) = candidate else {
                let claim = Arc::new(Claim {
                    id,
                    action,
                    pid: focus.app.pid,
                    field: focus.field.clone(),
                    range: focus.state.selection,
                    source: source.to_owned(),
                });
                live.push(Arc::downgrade(&claim));
                return Ok(claim);
            };
            drop(live);
            // Keep only the native handle across the slow call. Holding the
            // claim itself here would extend a finished job's lifetime.
            let same = desktop.same_field(field.as_ref(), focus.field.as_ref());
            live = self.live();
            if !live
                .iter()
                .filter_map(Weak::upgrade)
                .any(|claim| claim.id == prior)
            {
                // The earlier edit may already have replaced this selection.
                // Recheck outside the lock before submitting the same text.
                drop(live);
                if same != Some(false) && !still_selected() {
                    return Err(Conflict::SelectionChanged(prior));
                }
                live = self.live();
                continue;
            }
            match same {
                Some(false) => distinct.push(prior),
                Some(true) => return Err(Conflict::Duplicate(prior)),
                None => return Err(Conflict::Unverified(prior)),
            }
        }
    }
}

fn redact_if_excluded(focus: &mut Focus, settings: &Settings) -> bool {
    let app = &mut focus.app;
    let excluded = settings.is_excluded(app.app_name.as_deref(), app.app_id.as_deref());
    if excluded || focus.info.is_secure {
        app.window_title = None;
    }
    excluded
}

pub(super) fn capture(desktop: &impl Ports, settings: &Settings) -> Focus {
    capture_with_permission(desktop, settings, |_| {})
}

pub(super) fn capture_with_permission(
    desktop: &impl Ports,
    settings: &Settings,
    notify: impl FnOnce(bool),
) -> Focus {
    let mut focus = desktop.focus();
    let permitted = !redact_if_excluded(&mut focus, settings) && !focus.info.is_secure;
    notify(permitted);
    if permitted {
        desktop.read(&mut focus);
    }
    focus
}

pub(super) struct Capture {
    pub focus: Focus,
    pub focused: Instant,
    pub trace: Value,
    pub source: Result<String>,
}

pub(super) fn read(
    desktop: &impl Ports,
    action: super::Action,
    settings: &Settings,
    session: &crate::backend::Session,
    steps: &mut duma_platform::ClipboardTimings,
) -> Capture {
    let started = Instant::now();
    let focus = capture(desktop, settings);
    let focused = Instant::now();
    let state = &focus.state;
    let mut copy = CopyTrace::default();
    let mut method = "accessibility";
    let empty = "Select some text first.";
    let unreadable = "Couldn't read the selection. Select it again.";
    let (status, source) = if session.account().revoked {
        ("signed_out", Err(anyhow!(crate::backend::SIGN_IN)))
    } else if settings.is_excluded(focus.app.app_name.as_deref(), focus.app.app_id.as_deref()) {
        (
            "excluded",
            Err(anyhow!(
                "Selection shortcuts are unavailable in excluded apps."
            )),
        )
    } else if focus.info.is_secure {
        ("secure", Err(anyhow!("Cannot check a password field.")))
    } else if !desktop.trusted() {
        (
            "permission_denied",
            Err(anyhow!("Allow Accessibility access to read selections.")),
        )
    } else if focus.lookup == "app_changed" {
        ("focus_changed", Err(anyhow!(unreadable)))
    } else if focus.lookup == "ax_cannot_complete"
        || focus
            .read_error
            .as_deref()
            .is_some_and(|s| s.contains("not responding"))
    {
        ("timeout", Err(anyhow!(unreadable)))
    } else if focus.read_error.is_some() {
        ("read_failed", Err(anyhow!(unreadable)))
    } else if state.selection.is_some_and(|(_, n)| n == 0) {
        ("empty", Err(anyhow!(empty)))
    } else if let Some(text) = state
        .selected_text
        .as_ref()
        .filter(|s| !s.trim().is_empty())
    {
        ("selected", Ok(text.clone()))
    } else if let Some(text) = state.range_text().filter(|s| !s.trim().is_empty()) {
        method = "accessibility_range";
        ("selected", Ok(text.to_owned()))
    } else if state.selection.is_none() {
        ("unreadable", Err(anyhow!(unreadable)))
    } else if text::is_terminal(&focus.app) {
        ("copy_prohibited", Err(anyhow!(unreadable)))
    } else {
        method = "clipboard";
        match desktop.copy_selection(&focus, &mut copy, steps) {
            Ok(Some(s)) if !s.trim().is_empty() => ("selected", Ok(s)),
            Ok(_) if state.selected_text.is_some() => ("whitespace", Err(anyhow!(empty))),
            Ok(_) => ("copy_empty", Err(anyhow!(unreadable))),
            Err(error) => ("copy_failed", Err(error.context(unreadable))),
        }
    };
    // Reject unusable input before capturing styles or claiming the target.
    let (status, source) = match source {
        Ok(s) if s.trim().is_empty() => ("whitespace", Err(anyhow!(empty))),
        Ok(s) if s.chars().count() > 20_000 => {
            let task = if action == super::Action::SolveMath {
                "solve"
            } else {
                "spell check"
            };
            (
                "too_long",
                Err(anyhow!("That selection is too long to {task}.")),
            )
        }
        source => (status, source),
    };
    let placeholder = state
        .selected_text
        .as_ref()
        .is_some_and(|s| s.trim().is_empty() && !s.is_empty());
    #[cfg(target_os = "macos")]
    let focus = {
        let mut focus = focus;
        if source.is_ok() {
            focus.capture_formatting();
        }
        focus
    };
    let trace = json!({"method":method,"status":status,"copy":copy,
        "placeholder":placeholder,
        "length_utf16":source.as_deref().ok().map(duma_platform::utf16_len),
        "elapsed_ms":started.elapsed().as_millis()});
    Capture {
        focus,
        focused,
        trace,
        source,
    }
}
