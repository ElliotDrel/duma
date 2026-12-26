//! A job owns a snapshot of its inputs. Only the engine can authorize delivery.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use duma_openai::transcribe;
use duma_platform::{Focus, InsertReport};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{OwnedSemaphorePermit, mpsc, watch};
use tokio::task::JoinSet;
use uuid::Uuid;

use super::ports::{Ports, Recorder};
use super::protected::{self, alternate_math};
use super::recording::{self, Capture, Chunks};
use super::selection::{self, capture};
use super::{Action, Level, Recording, State, UiEvent};
use crate::backend::Latest;
use crate::log::now_rfc3339;
use crate::math;
use crate::text;
use crate::{backend, config, history};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
    SignIn,
    Microphone,
    Transcription,
    Selection,
    Polish,
    SpellCheck,
    Delivery,
    LastResult,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Outcome {
    Completed {
        #[serde(skip_serializing_if = "Option::is_none")]
        output_text: Option<String>,
        delivery: InsertReport,
    },
    Retried {
        output_text: String,
    },
    Unchanged,
    Cancelled,
    Failed {
        stage: Stage,
        error: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Audio {
    Skipped,
    Saved(std::path::PathBuf),
    Reused(Uuid),
    Failed(String),
}

type Live = JoinSet<Result<(u128, transcribe::Transcript), backend::Error>>;

#[derive(Clone, Copy)]
enum Polish {
    Live,
    Background,
}

pub(super) enum Ready {
    Cancelled,
    Paste(String),
    Unchanged,
    Conflict(selection::Conflict),
}

#[derive(Clone, Default)]
pub(super) struct Last {
    pub(super) started: Option<Uuid>,
    result: Option<(Uuid, String)>,
    dictation: Option<(Uuid, String)>,
    pending: bool,
}

type Lookup = Result<Option<backend::SavedRun>, backend::Error>;

impl Last {
    fn cursor(&self) -> (Option<Uuid>, Option<Uuid>, Option<Uuid>, bool) {
        (
            self.result.as_ref().map(|r| r.0),
            self.dictation.as_ref().map(|r| r.0),
            self.started,
            self.pending,
        )
    }

    async fn resolve(
        mut self,
        shared: &tokio::sync::Mutex<Self>,
        paths: &crate::paths::Paths,
        latest: Latest,
        mut refresh: Option<Lookup>,
    ) -> Result<(Uuid, String, &'static str)> {
        loop {
            // A spell check can deliver while the server or disk is slow.
            // Never hold the delivery lock across History or a saved choice.
            let cursor = self.cursor();
            let root = paths.clone();
            let (updated, result) = tokio::task::spawn_blocking(move || {
                let result = self.read(&root, latest, refresh);
                (self, result)
            })
            .await?;
            let mut last = shared.lock().await;
            if last.cursor() == cursor {
                *last = updated;
                return result;
            }
            // Resolve the new local choice without replaying a stale lookup.
            self = last.clone();
            refresh = None;
        }
    }

    fn read(
        &mut self,
        paths: &crate::paths::Paths,
        latest: Latest,
        refresh: Option<Lookup>,
    ) -> Result<(Uuid, String, &'static str)> {
        let raw = latest == Latest::Dictation;
        let empty = if raw {
            "No dictation to paste yet."
        } else {
            "Nothing to paste yet."
        };
        let candidate = if raw { &self.dictation } else { &self.result }
            .as_ref()
            .map(|(id, _)| *id);
        // A sync page updates History independently of both the live request
        // and these slots. Keep immediate recovery and newer local work first.
        let synced = if refresh.is_some()
            && !self.pending
            && let Some(id) = candidate
        {
            history::synced_paste(paths, latest, id, self.started.unwrap_or(id))?
        } else {
            None
        };
        let remote = refresh.unwrap_or(Ok(None));
        if let Ok(Some(run)) = remote.as_ref()
            && candidate.is_none_or(|id| run.id > id)
            && synced.as_ref().is_none_or(|item| run.id > item.id)
            && (candidate.is_none() || Some(run.id) > self.started)
            // Session::newest checks terminal writes inside the deadline.
            // Recheck local cancellation and failed writes after the wait.
            && !super::unresolved(paths, run.id)
            && history::local_paste(paths, run.id).is_ok_and(|item| item.is_none_or(|record| record.eligible()))
        {
            ensure!(
                raw || !run.text.contains(protected::PREFIX),
                "That result contains protected references. Use History on the original device."
            );
            // Only use the server for missing rows or a failed model request.
            if let Some(transcript) = &run.transcript {
                self.dictation = Some((run.id, transcript.clone()));
            }
            if !raw {
                self.started = Some(run.id);
                self.result = Some((run.id, run.text.clone()));
            }
        } else if let Some(item) = &synced {
            if raw {
                self.dictation = Some((item.id, item.original.clone().context(empty)?));
            } else {
                self.result = Some((item.id, item.text.clone()));
            }
        }
        let (id, text) = if raw { &self.dictation } else { &self.result }
            .as_ref()
            .ok_or_else(|| anyhow!(remote.err().map_or(empty, |error| error.message(empty))))?;
        let saved = match synced {
            Some(item) if item.id == *id => Some(item),
            _ => history::cached_paste(paths, *id, latest)?,
        };
        Ok(if let Some(item) = saved {
            ensure!(item.eligible(), empty);
            if raw {
                (*id, item.original.context(empty)?, "original")
            } else {
                let (source, output) = history::preferred(paths, &item)?;
                (source, output, if item.raw { "original" } else { "final" })
            }
        } else {
            (*id, text.clone(), if raw { "original" } else { "final" })
        })
    }
}

// An empty ID-only file, independent of both the audio preference and logs directory.
pub(super) fn pending_result(paths: &crate::paths::Paths, id: Uuid) -> std::path::PathBuf {
    paths.root.join(format!("{id}.pending"))
}

pub(super) struct Job<P> {
    reservation: Option<tokio::sync::oneshot::Receiver<std::io::Result<()>>>,
    ports: P,
    snapshot: State,
    pub(super) id: Uuid,
    at: Instant,
    started_at: String,
    timings: BTreeMap<&'static str, u128>,
    stage: Stage,
    audio: Audio,
    claim: Option<std::sync::Arc<selection::Claim>>,
    capture: Option<Capture>,
    dictionary: std::sync::Arc<crate::dictionary::Dictionary>,
    steps: Vec<(&'static str, String)>,
    original: Option<(Focus, String)>,
    evidence: serde_json::Map<String, Value>,
}

impl<P: Ports> Job<P> {
    pub(super) fn new(at: Instant, state: &State, ports: P) -> Self {
        Self {
            ports,
            reservation: None,
            snapshot: state.clone(),
            id: Uuid::now_v7(),
            at,
            started_at: now_rfc3339(),
            timings: BTreeMap::from([("job_started", at.elapsed().as_millis())]),
            stage: Stage::SignIn,
            audio: Audio::Skipped,
            capture: None,
            dictionary: state.dictionary.snapshot(),
            steps: vec![],
            original: None,
            claim: None,
            evidence: serde_json::Map::new(),
        }
    }

    pub(super) fn admitted(&mut self, pending: usize) {
        self.evidence
            .insert("pending_at_start".into(), json!(pending));
    }

    pub(super) fn mark(&mut self, name: &'static str) {
        self.timings.insert(name, self.at.elapsed().as_millis());
    }
    pub(super) fn show_while_latest(&mut self, current: watch::Receiver<Uuid>) {
        let ui = std::sync::Arc::clone(&self.snapshot.ui);
        let id = self.id;
        self.snapshot.ui = std::sync::Arc::new(move |event| {
            if *current.borrow() == id || matches!(event, UiEvent::Formatting { .. }) {
                ui(event);
            }
        });
    }

    fn working(&self, label: &'static str) {
        (self.snapshot.ui)(UiEvent::Working { label });
    }

    async fn finish_capture(&mut self) {
        if let Some(capture) = self.capture.take() {
            self.mark("audio_save_started");
            self.audio = match capture.finish().await {
                Ok(Some(path)) => Audio::Saved(path),
                Ok(None) => Audio::Skipped,
                Err(error) => {
                    let path = self.snapshot.paths.audio().join(format!("{}.wav", self.id));
                    if recording::marker(&self.snapshot.paths, self.id).is_file()
                        && let Ok(ms) = recording::repair(&path)
                    {
                        self.evidence.insert("partial_audio_ms".into(), json!(ms));
                    }
                    Audio::Failed(error.to_string())
                }
            };
            self.mark("audio_save_done");
        }
    }

    pub(super) async fn stop_if_revoked(&mut self, action: Action) -> bool {
        if self.current() {
            return false;
        }
        self.finish_capture().await;
        self.log(action, &Outcome::Cancelled);
        true
    }

    /// Only this part needs the paste lock and the previous job's delivery slot.
    pub(super) fn deliver(
        &mut self,
        action: Action,
        result: Option<Result<Ready>>,
        last: &mut Last,
    ) -> Result<Outcome, selection::Conflict> {
        if !self.current() {
            return Ok(Outcome::Cancelled);
        }
        self.mark("delivery_started");
        let result = match result {
            Some(Ok(Ready::Paste(mut text))) => {
                let target = capture(&self.ports, &self.snapshot.settings);
                self.mark("target_ready");
                if action == Action::Dictate {
                    let before = target
                        .state
                        .text
                        .as_deref()
                        .map(|value| text::before_cursor(value, target.state.selection, 1));
                    self.note_cleanup(&text);
                    text = self.replace_shortcuts(text);
                    let spaced = text::join_with_before(before, &text);
                    self.step("Cursor spacing", &text, &spaced);
                    text = self.finish_inline(spaced, action);
                }
                // Preserve results even if focus moved. Re-pasting never changes either slot.
                let original = matches!(
                    action,
                    Action::Dictate | Action::SpellCheck | Action::SolveMath
                );
                if original && !target.info.is_secure {
                    last.result = Some((self.id, text.clone()));
                    if action == Action::Dictate {
                        last.dictation = self.evidence["transcript"]["text"]
                            .as_str()
                            .map(|raw| (self.id, raw.to_owned()));
                    }
                }
                let delivery = self.paste(&text, &target, action);
                if action != Action::PasteRaw {
                    last.pending = !delivery.as_ref().is_ok_and(|report| {
                        report.paste_outcome == duma_platform::PasteOutcome::Confirmed
                    });
                }
                if original && delivery.is_err() && !target.info.is_secure {
                    self.evidence.insert("prepared_text".into(), json!(text));
                }
                delivery.map(|delivery| Outcome::Completed {
                    output_text: original.then_some(text),
                    delivery,
                })
            }
            Some(Ok(Ready::Conflict(conflict))) => return Err(conflict),
            Some(Ok(Ready::Unchanged)) => Ok(Outcome::Unchanged),
            Some(Err(e)) => Err(e),
            None | Some(Ok(Ready::Cancelled)) => Ok(Outcome::Cancelled),
        };
        Ok(result.unwrap_or_else(|error| {
            if error.chain().len() > 1 {
                self.evidence
                    .insert("cause".into(), json!(format!("{error:#}")));
            }
            self.evidence
                .insert("accessibility_trusted".into(), json!(self.ports.trusted()));
            Outcome::Failed {
                stage: self.stage,
                error: error.to_string(),
            }
        }))
    }

    pub(super) async fn finish(
        mut self,
        action: Action,
        result: Result<Outcome, selection::Conflict>,
    ) -> UiEvent {
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(conflict) => return self.conflict(action, &conflict),
        };
        self.finish_capture().await;
        self.log(action, &outcome);
        if matches!(action, Action::Dictate | Action::SpellCheck) {
            self.record_usage(&outcome);
        }
        match (outcome, &self.audio) {
            (Outcome::Unchanged, _) if action == Action::SolveMath => {
                UiEvent::message(Level::Info, "No unfinished equations found.")
            }
            (Outcome::Unchanged, _) => {
                UiEvent::message(Level::Info, "Spell check: no changes needed.")
            }
            (Outcome::Failed { stage, error }, audio) => {
                let mut message = match stage {
                    Stage::Microphone => super::microphone_message(&error).to_owned(),
                    _ => error,
                };
                match (audio, stage) {
                    (Audio::Failed(_), _) => message.push_str(" The audio could not be saved."),
                    (Audio::Saved(_), Stage::Transcription) => {
                        message.push_str(" The audio was saved.");
                    }
                    _ => {}
                }
                UiEvent::message(Level::Error, message)
            }
            (_, Audio::Failed(_)) => {
                UiEvent::message(Level::Warning, "The audio could not be saved.")
            }
            (Outcome::Cancelled | Outcome::Retried { .. }, _) => UiEvent::Idle,
            (Outcome::Completed { delivery, .. }, _) => UiEvent::Done {
                action: match action {
                    Action::Dictate => "Dictation",
                    Action::SpellCheck => "Spelling",
                    Action::SolveMath => "Math",
                    Action::PasteLast => "Paste last",
                    Action::PasteRaw => "Paste raw",
                    Action::Cancel => "Cancel",
                },
                run_id: matches!(action, Action::Dictate | Action::SpellCheck).then_some(self.id),
                paste_outcome: delivery.paste_outcome,
            },
        }
    }

    fn conflict(&self, action: Action, conflict: &selection::Conflict) -> UiEvent {
        match conflict {
            selection::Conflict::Duplicate(id) => {
                self.snapshot.log.event(
                    "selection_duplicate",
                    json!({
                        "run_id":self.id, "duplicate_of":id, "action":action
                    }),
                );
                UiEvent::message(Level::Info, format!("{} already requested", action.label()))
            }
            selection::Conflict::SelectionChanged(id) => {
                self.snapshot.log.event(
                    "selection_changed",
                    json!({"run_id":self.id, "compared_with":id, "action":action}),
                );
                UiEvent::message(
                    Level::Warning,
                    "Could not confirm the selection. Check the selected text and try again.",
                )
            }
            selection::Conflict::Unverified(id) => {
                self.snapshot.log.event(
                    "selection_unverified",
                    json!({
                        "run_id":self.id, "compared_with":id, "action":action
                    }),
                );
                UiEvent::message(
                    Level::Warning,
                    "Could not verify the field. Try again after the other check finishes.",
                )
            }
        }
    }

    fn record_usage(&self, outcome: &Outcome) {
        let Outcome::Completed {
            output_text: Some(text),
            ..
        } = outcome
        else {
            return;
        };
        if self.dictionary.keywords.is_empty() {
            return;
        }
        // A slow usage write must not hold up the next capture or delivery.
        let book = std::sync::Arc::clone(&self.dictionary);
        let session = std::sync::Arc::clone(&self.snapshot.session);
        let owner = self.snapshot.owner;
        let root = self.snapshot.paths.root.clone();
        let text = text.clone();
        tokio::task::spawn_blocking(move || {
            if let Ok(_lease) = session.lease(owner)
                && book.record(&root, &text).is_err()
            {
                log::warn!("Could not record dictionary usage");
            }
        });
    }

    fn math_enabled(&self, action: Action) -> bool {
        let settings = &self.snapshot.settings;
        match action {
            Action::SolveMath => true,
            Action::SpellCheck => settings.math_spell_check,
            Action::Dictate => settings.math_dictation,
            _ => false,
        }
    }

    fn log(&self, action: Action, outcome: &Outcome) {
        let settings = &self.snapshot.settings;
        let enabled = self.math_enabled(action);
        let recovery = match outcome {
            Outcome::Failed {
                stage: Stage::Delivery,
                ..
            } => "manual_recovery",
            Outcome::Completed { delivery, .. }
                if delivery.paste_outcome == duma_platform::PasteOutcome::Unverified =>
            {
                "check_field_first"
            }
            Outcome::Failed {
                stage: Stage::Selection,
                ..
            } => "check_access_and_reselect",
            _ => "none",
        };
        let mut data = json!({
            "settings":{"version":1,"math_dictation":settings.math_dictation,"math_spell_check":settings.math_spell_check,"save_audio":settings.capture.save_audio},
            "solver":{"eligible":enabled,"explicit":action==Action::SolveMath,"skipped":if !enabled {Some("disabled_or_inapplicable")}else if !self.evidence.contains_key("solver"){Some("not_reached")}else{None}},
            "next_action":recovery,
            "run_id": self.id, "total_ms": self.at.elapsed().as_millis(),
            "started_at": self.started_at, "timings": self.timings,
            "writing_preferences":{"dictation":self.snapshot.settings.math_dictation,"spelling":self.snapshot.settings.math_spell_check},
            "run": {"action": action, "outcome": outcome}, "evidence": self.evidence,
        });
        if !self.steps.is_empty()
            && (matches!(outcome, Outcome::Completed { .. } | Outcome::Retried { .. })
                || self.evidence.contains_key("prepared_text"))
        {
            data["evidence"]["steps"] = json!(self.steps);
            if self.evidence.contains_key("dictionary_rules")
                && let Some(input) = data["evidence"]["transcript"]["text"]
                    .as_str()
                    .or_else(|| data["evidence"]["spell_input"].as_str())
            {
                let raw = self.dictionary.apply(input).0;
                data["evidence"]["dictionary_raw"] = json!(raw);
                if let [.., (_, before), ("Math", _)] = self.steps.as_slice() {
                    let clean = self
                        .steps
                        .first()
                        .filter(|(label, _)| *label != "Dictionary")
                        .map(|(_, text)| text);
                    data["evidence"]["dictionary_math"] = json!(alternate_math(&raw, before));
                    data["evidence"]["clean_math"] =
                        json!(clean.and_then(|clean| alternate_math(clean, before)));
                }
            }
            if let [.., (_, before), ("Math", _)] = self.steps.as_slice()
                && let Some(input) = data["evidence"]["transcript"]["text"]
                    .as_str()
                    .or_else(|| data["evidence"]["spell_input"].as_str())
                && let Some(solved) = alternate_math(input, before)
            {
                data["evidence"]["raw_math"] = json!(solved);
            }
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            data["os_build"] = json!(duma_platform::os_version());
        }
        if action == Action::Dictate {
            data["run"]["audio"] = json!(self.audio);
        } else if matches!(outcome, Outcome::Unchanged) {
            // An unchanged spell check has no output or delivery details.
            data["run"]["outcome"] = json!("unchanged");
        }
        let mut checkpoints = Vec::new();
        if matches!(self.audio, Audio::Saved(_) | Audio::Failed(_)) {
            checkpoints.push(recording::marker(&self.snapshot.paths, self.id));
        }
        if self.reservation.is_some() {
            checkpoints.push(pending_result(&self.snapshot.paths, self.id));
        }
        self.snapshot
            .log
            .event_with_checkpoints("run_completed", data, checkpoints);
        self.snapshot.session.sync.wake.notify_one();
    }

    fn restore_previous(
        last: &mut Last,
        saved: Option<&history::HistoryItem>,
        latest: Latest,
    ) -> bool {
        let raw = latest == Latest::Dictation;
        let cache = if raw {
            &mut last.dictation
        } else {
            &mut last.result
        };
        if cache.is_none()
            && let Some(item) = saved
        {
            *cache = Some((
                item.id,
                if raw {
                    item.original.clone().unwrap_or_default()
                } else {
                    item.text.clone()
                },
            ));
        }
        if raw {
            last.pending && last.dictation.is_some()
        } else {
            last.pending
                || saved.is_some_and(|i| {
                    matches!(i.outcome.as_str(), "not_pasted" | "unverified")
                        && last.result.as_ref().is_some_and(|(id, _)| *id == i.id)
                })
        }
    }

    async fn newest(&mut self, latest: Latest, budget: Duration) -> Lookup {
        self.mark("newest_started");
        let result = tokio::time::timeout(
            budget,
            self.snapshot.session.newest(
                self.ports.backend(),
                latest,
                &self.snapshot.paths,
                &self.snapshot.log,
                &self.dictionary,
            ),
        )
        .await
        .unwrap_or_else(|_| {
            self.mark("newest_timeout");
            Err(backend::Error::Timeout)
        });
        self.mark("newest_done");
        result
    }

    async fn previous(
        &mut self,
        shared: &tokio::sync::Mutex<Last>,
        latest: Latest,
    ) -> Result<String> {
        let raw = latest == Latest::Dictation;
        let last = shared.lock().await;
        let restore = if raw {
            last.dictation.is_none()
        } else {
            last.result.is_none()
        };
        drop(last);
        let saved = if restore {
            // Only a cold lookup needs earlier terminal writes. A cached result
            // can be pasted while the logger is saving unrelated work.
            let paths = self.snapshot.paths.clone();
            let flushed = self.snapshot.log.flush();
            tokio::task::spawn_blocking(move || {
                flushed.recv()?;
                Ok::<_, anyhow::Error>(history::latest(&paths, latest)?)
            })
            .await??
        } else {
            None
        };
        let mut last = shared.lock().await;
        let immediate = Self::restore_previous(&mut last, saved.as_ref(), latest);
        let snapshot = last.clone();
        drop(last);
        let refresh = if immediate {
            None
        } else {
            let budget = if restore && saved.is_none() {
                Duration::from_secs(2)
            } else {
                Duration::from_millis(125)
            };
            Some(self.newest(latest, budget).await)
        };
        let (source, output, side) = snapshot
            .resolve(shared, &self.snapshot.paths, latest, refresh)
            .await?;
        self.evidence.insert("source_run_id".into(), json!(source));
        self.evidence.insert("side".into(), json!(side));
        Ok(output)
    }

    fn current(&self) -> bool {
        let account = self.snapshot.session.account();
        !account.revoked && self.snapshot.owner == account.owner
    }

    fn require_sign_in(&self) -> Result<()> {
        if self.snapshot.owner.is_none() || !self.current() {
            (self.snapshot.ui)(UiEvent::ShowSettings);
            bail!(backend::SIGN_IN);
        }
        Ok(())
    }

    pub(super) async fn prepare(
        &mut self,
        action: Action,
        release: watch::Receiver<Recording>,
        last: &tokio::sync::Mutex<Last>,
    ) -> Result<Ready> {
        if action != Action::SolveMath {
            self.require_sign_in()?;
        }
        if matches!(action, Action::SolveMath | Action::SpellCheck) {
            return self.selection(action).await;
        }
        if matches!(action, Action::PasteLast | Action::PasteRaw) {
            self.stage = Stage::LastResult;
            self.mark("recovery_started");
            let text = self
                .previous(
                    last,
                    if action == Action::PasteRaw {
                        Latest::Dictation
                    } else {
                        Latest::Result
                    },
                )
                .await;
            self.mark("recovery_done");
            return Ok(Ready::Paste(text?));
        }
        self.dictate(release).await
    }

    async fn selection(&mut self, action: Action) -> Result<Ready> {
        self.stage = Stage::Selection;
        let desktop = self.ports.clone();
        let settings = self.snapshot.settings.clone();
        self.mark("focus_started");
        let session = std::sync::Arc::clone(&self.snapshot.session);
        let claims = std::sync::Arc::clone(&self.snapshot.claims);
        let id = self.id;
        let (
            claim,
            selection::Capture {
                focus,
                focused,
                trace,
                source,
            },
            steps,
        ) = tokio::task::spawn_blocking(move || {
            let mut steps = duma_platform::ClipboardTimings::new();
            let selection = selection::read(&desktop, action, &settings, &session, &mut steps);
            let claim = selection.source.as_deref().ok().map(|source| {
                claims.reserve(&desktop, id, action, &selection.focus, source, || {
                    !session.account().revoked
                        && selection
                            .focus
                            .replacement_block(&capture(&desktop, &settings), source)
                            .is_none()
                })
            });
            (claim, selection, steps)
        })
        .await?;
        self.claim = match claim.transpose() {
            Ok(claim) => claim,
            Err(conflict) => return Ok(Ready::Conflict(conflict)),
        };
        if !steps.is_empty() {
            self.evidence.insert("copy_timings".into(), json!(steps));
        }
        self.timings
            .insert("focus_ready", focused.duration_since(self.at).as_millis());
        self.mark("selection_ready");
        self.note_focus(&focus);
        self.evidence
            .insert("selection_source".into(), trace["method"].clone());
        self.evidence.insert("capture".into(), trace);
        let source = source?;
        let protected = protected::Protected::new(&source)?;
        if action == Action::SolveMath {
            let output =
                protected::finish(source.clone(), math::Mode::Selection, &mut self.evidence)?;
            self.step("Math", &source, &output);
            self.evidence.insert("selection".into(), json!(source));
            return self.ready_edit(focus, source, output).await;
        }
        let output = self.check_spelling(&source, &focus, &protected).await?;
        self.ready_edit(focus, source, output).await
    }

    // Only the live path prepares a replacement. History supplies its own input
    // and receives the same guarded text without inspecting the current editor.
    async fn check_spelling(
        &mut self,
        source: &str,
        focus: &Focus,
        protected: &protected::Protected<'_>,
    ) -> Result<String> {
        self.stage = Stage::SpellCheck;
        // Preserve the actual selection on success or error, but not when
        // the user cancels the request while it is still running.
        self.evidence
            .insert("input_equals".into(), json!(source.matches('=').count()));
        let result = {
            let _permit = self.polish_slot(Polish::Background).await;
            self.polish("spellcheck", source, focus, None).await
        };
        self.evidence.insert("spell_input".into(), json!(source));
        let solve = self.math_enabled(Action::SpellCheck);
        let result = result.and_then(|output| {
            if let Err(reason) = text::spell_guard(source, &output) {
                self.evidence.insert("guard_rejected".into(), json!(reason));
                // Only the local solver may add an answer to the original equation.
                if solve && source.contains('=') && !math::same_written_equations(source, &output) {
                    return Ok(source.to_owned());
                }
                self.evidence.insert(
                    "math_status".into(),
                    json!(if solve { "rejected" } else { "disabled" }),
                );
                bail!("Spell check may have changed the meaning. The selection is unchanged.");
            }
            protected.corrected(&output)
        });
        let output = match result {
            Ok(text) => {
                self.step("Spelling", source, &text);
                self.replace_shortcuts(text)
            }
            Err(error) if self.current() => {
                // Retain explicit user shortcuts even if the model failed or changed intent.
                let fallback = self.replace_shortcuts(source.to_owned());
                if fallback == source {
                    return Err(error);
                }
                fallback
            }
            Err(error) => return Err(error),
        };
        Ok(self.finish_inline(output, Action::SpellCheck))
    }

    async fn ready_edit(
        &mut self,
        mut focus: Focus,
        source: String,
        output: String,
    ) -> Result<Ready> {
        if output == source {
            return Ok(Ready::Unchanged);
        }
        // AX and AppKit can block. The hotkey loop must still accept
        // cancellation and a concurrent dictation during style projection.
        let ports = self.ports.clone();
        let settings = self.snapshot.settings.clone();
        let (focus, source, output, ask) = tokio::task::spawn_blocking(move || {
            let ask = if ports.preserves_format(&mut focus, &source, &output) {
                false
            } else {
                let current = capture(&ports, &settings);
                focus.replacement_block(&current, &source).is_none()
                    && !settings.is_excluded(
                        current.app.app_name.as_deref(),
                        current.app.app_id.as_deref(),
                    )
            };
            (focus, source, output, ask)
        })
        .await?;
        if ask {
            let allow = super::choice::ask(&self.snapshot.ui, self.id).await;
            self.evidence.insert("plain_approved".into(), json!(allow));
            if !allow {
                return Ok(Ready::Cancelled);
            }
        }
        #[cfg(target_os = "macos")]
        let focus = {
            let mut focus = focus;
            if ask {
                focus.allow_plain_replacement();
            }
            focus
        };
        self.original = Some((focus, source));
        Ok(Ready::Paste(output))
    }

    async fn wait_for_stop(
        &mut self,
        mut release: watch::Receiver<Recording>,
    ) -> Result<Option<Instant>> {
        // The chord may already have arrived while the microphone was opening.
        loop {
            match *release.borrow_and_update() {
                Recording::Held => (self.snapshot.ui)(UiEvent::Listening),
                Recording::AwaitingSecondTap => (),
                Recording::HandsFree => {
                    self.mark("hands_free");
                    (self.snapshot.ui)(UiEvent::HandsFree);
                }
                Recording::Stopped(at) => return Ok(at),
            }
            release.changed().await?;
        }
    }

    async fn dictate(&mut self, release: watch::Receiver<Recording>) -> Result<Ready> {
        self.stage = Stage::Microphone;
        // Capture polish context at key-down, even if macOS stalls opening the mic.
        let desktop = self.ports.clone();
        let settings = self.snapshot.settings.clone();
        self.mark("focus_started");
        // Buffer audio off the microphone thread until key-down focus confirms
        // that saving is permitted, independently of the slower field read.
        let (allow, permission) = std::sync::mpsc::channel();
        let stop_waiting = allow.clone();
        let focus = tokio::task::spawn_blocking(move || {
            let focus = selection::capture_with_permission(&desktop, &settings, |permitted| {
                let _ = allow.send(Some(permitted));
            });
            let before = focus.state.text.as_deref().map(|value| {
                text::before_cursor(value, focus.state.selection, config::MODEL_CONTEXT_CHARS)
                    .to_owned()
            });
            (focus, before, Instant::now())
        });
        let (tx, rx) = mpsc::unbounded_channel();
        let mut chunks = Chunks::live(tx);
        if self.snapshot.settings.capture.save_audio {
            match Capture::start(
                self.snapshot.paths.clone(),
                self.id,
                self.started_at.clone(),
                std::sync::Arc::clone(&self.snapshot.ui),
                (stop_waiting, permission),
                &mut chunks,
            ) {
                Ok(capture) => self.capture = Some(capture),
                Err(error) => self.audio = Audio::Failed(error.to_string()),
            }
        }
        self.evidence.insert(
            "configured_microphone".into(),
            json!(self.snapshot.settings.microphone.is_some()),
        );
        self.mark("mic_opening");
        let recorder = Recorder::open(
            &self.snapshot.microphone,
            &self.ports,
            self.snapshot.settings.microphone.take(),
            chunks,
            &release,
        )
        .await
        .inspect_err(|_| self.mark("mic_open_failed"))
        .map_err(|e| anyhow!("Couldn't open the microphone: {e}"))?;
        self.mark("mic_started");
        let ready = Instant::now();
        let mut live = self.start_live(rx);
        let released = self.wait_for_stop(release).await?;
        if let Some(at) = released {
            self.timings
                .insert("key_released", at.duration_since(self.at).as_millis());
        }
        self.mark("mic_stopping");
        let (samples, stats) = recorder
            .stop()
            .inspect_err(|_| self.mark("mic_stop_failed"))?;
        self.mark("mic_stopped");
        self.evidence.insert("recording".into(), stats);
        let at = released.ok_or_else(|| anyhow!("cancelled"))?;
        ensure!(at >= ready, "shortcut released before microphone ready");
        ensure!(!samples.is_empty(), "no input received");
        ensure!(
            transcribe::pcm16(&samples).any(|s| s != 0),
            "microphone silent ({} zero PCM16 samples)",
            samples.len()
        );
        self.stage = Stage::Transcription;
        self.working("Transcribing");
        let spoken = self.transcript(&mut live).await?;
        let (focus, before_cursor, focused) = focus.await?;
        self.timings
            .insert("focus_ready", focused.duration_since(self.at).as_millis());
        self.note_focus(&focus);
        self.stage = Stage::Polish;
        self.working("Cleaning up");
        let output = self
            .clean_live(&spoken, &focus, before_cursor.as_deref())
            .await;
        Ok(Ready::Paste(output))
    }

    fn start_live(&mut self, rx: mpsc::UnboundedReceiver<Vec<i16>>) -> Live {
        let source = if matches!(self.audio, Audio::Reused(_)) {
            transcribe::AudioSource::Recording
        } else {
            transcribe::AudioSource::Microphone
        };
        self.mark("live_started");
        let at = self.at;
        let speech = self.ports.clone();
        let session = std::sync::Arc::clone(&self.snapshot.session);
        let mut live = JoinSet::new();
        let keywords = self.dictionary.keywords.clone();
        live.spawn(async move {
            let secret = session.secret(speech.backend()).await?;
            let socket_started = at.elapsed().as_millis();
            let mut record = tokio::select! {
                biased;
                () = session.revoked() => return Err(backend::Error::SignedOut),
                record = speech.live(&secret, &keywords, rx, source) => record,
            };
            if let Some(error) = &mut record.error {
                // A server message or socket close reason can echo the bearer credential.
                if let Some(start) = error.to_ascii_lowercase().find("authorization:") {
                    error.replace_range(start.., "[redacted]");
                }
                *error = error.replace(&secret, "[redacted]");
                if record.session_ready_ms.is_none() {
                    session.forget_secret().await;
                }
            }
            Ok::<_, backend::Error>((socket_started, record))
        });
        live
    }

    async fn transcript(&mut self, live: &mut Live) -> Result<String> {
        // Overlap marker creation with the final transcription round trip.
        self.reserve_result();
        let failure = "Transcription failed, so try again.";
        let result = live
            .join_next()
            .await
            .expect("one live transcription was started");
        self.mark("transcript_done");
        let (socket_started, record) = result
            .map_err(|_| anyhow!(failure))?
            .map_err(|error| anyhow!(error.message(failure)))?;
        self.timings.insert("socket_started", socket_started);
        self.evidence.insert("transcript".into(), json!(record));
        ensure!(record.error.is_none(), failure);
        let spoken = record.text.trim();
        ensure!(!spoken.is_empty(), "Didn't catch anything.");
        if let Some(capture) = &self.capture {
            capture.complete_transcript(&record.text);
        }
        Ok(spoken.to_owned())
    }

    fn step(&mut self, label: &'static str, before: &str, after: &str) {
        if before != after {
            self.steps.push((label, after.to_owned()));
        }
    }

    fn replace_shortcuts(&mut self, text: String) -> String {
        let (output, ids) = self.dictionary.apply(&text);
        if ids.is_empty() {
            return text;
        }
        self.step("Dictionary", &text, &output);
        self.evidence.insert("dictionary_rules".into(), json!(ids));
        output
    }

    fn note_cleanup(&mut self, output: &str) {
        let label = if self.evidence.contains_key("model")
            && !self.evidence.contains_key("guard_rejected")
        {
            "AI polish"
        } else {
            "Local cleanup"
        };
        if self
            .evidence
            .get("transcript")
            .and_then(|t| t["text"].as_str())
            .is_some_and(|s| s != output)
        {
            self.steps.push((label, output.to_owned()));
        }
    }

    fn finish_inline(&mut self, text: String, action: Action) -> String {
        let enabled = self.math_enabled(action);
        let mode = math::Mode::Inline(enabled);
        if !enabled || !text.contains('=') {
            return math::finish(text, mode, &mut self.evidence);
        }
        let Ok(output) = protected::finish(text.clone(), mode, &mut self.evidence) else {
            // A mask collision cannot authorize edits to a document literal.
            self.evidence
                .insert("math_status".into(), json!("protected"));
            return text;
        };
        self.step("Math", &text, &output);
        output
    }

    // Start the polish deadline only after the request has a slot.
    async fn polish_slot(
        &mut self,
        kind: Polish,
    ) -> (Option<OwnedSemaphorePermit>, OwnedSemaphorePermit) {
        self.mark("polish_queued");
        // Queue slow checks and retries before they can consume the last live slot.
        let background = match kind {
            Polish::Live => None,
            Polish::Background => Some(
                std::sync::Arc::clone(&self.snapshot.background_slots)
                    .acquire_owned()
                    .await
                    .expect("the background queue is never closed"),
            ),
        };
        let permit = std::sync::Arc::clone(&self.snapshot.polish_slots)
            .acquire_owned()
            .await
            .expect("the polish queue is never closed");
        self.mark("polish_admitted");
        (background, permit)
    }

    async fn clean_live(
        &mut self,
        spoken: &str,
        focus: &Focus,
        before_cursor: Option<&str>,
    ) -> String {
        let _permit = self.polish_slot(Polish::Live).await;
        // Match the live transcript's three-second completion budget. Waiting
        // for the full upstream timeout would also stall later ordered pastes.
        let polish = self.polish("dictate", spoken, focus, before_cursor);
        match tokio::time::timeout(Duration::from_secs(3), polish).await {
            Ok(Ok(cleaned)) => match text::dictation_guard(spoken, &cleaned) {
                Ok(()) => return cleaned,
                Err(reason) => {
                    self.evidence.insert("guard_rejected".into(), json!(reason));
                }
            },
            Err(_) => self.mark("polish_timeout"),
            Ok(Err(_)) => {}
        }
        self.dictionary.cleanup(spoken)
    }

    /// A retry has no live destination. Never capture the current field or paste.
    pub(super) async fn retry(mut self, id: Uuid, mode: super::RetryMode) -> Result<Uuid> {
        ensure!(
            self.snapshot.owner.is_some() && self.current(),
            backend::SIGN_IN
        );
        let paths = self.snapshot.paths.clone();
        // A retry can follow Done before the worker has persisted the source row.
        let flushed = self.snapshot.log.flush();
        let (item, samples) = tokio::task::spawn_blocking(move || {
            flushed.recv()?;
            if mode != super::RetryMode::Full {
                let item = history::require_run(&paths, id)?;
                ensure!(
                    item.text_retry == Some(mode),
                    "No usable saved input for this retry."
                );
                return Ok((item, None));
            }
            let (item, bytes) = history::recording(&paths, id)?;
            let mut wav =
                hound::WavReader::new(bytes.as_slice()).context("Couldn’t read this recording.")?;
            ensure!(wav.spec() == wav_spec(), "Unsupported recording format.");
            let samples = wav
                .samples::<i16>()
                .collect::<std::result::Result<Vec<_>, _>>()?;
            ensure!(
                samples.len() >= transcribe::MIN_SAMPLES,
                "Recording is too short to transcribe."
            );
            ensure!(
                samples.iter().any(|&s| s != 0),
                "Recording contains only silence."
            );
            Ok::<_, anyhow::Error>((item, Some(samples)))
        })
        .await??;
        if item.has_audio {
            self.audio = Audio::Reused(item.recording_id);
        }
        if item.excluded_from_sync() {
            self.evidence.insert("excluded".into(), json!(true));
        }
        // Track explicit retries separately from fresh writing in timing reports.
        self.mark("history_retry");
        self.evidence.insert("retry_mode".into(), json!(mode));
        self.evidence.insert("root_run_id".into(), json!(item.root));
        self.evidence.insert(
            "can_choose_retry".into(),
            json!(item.eligible() || item.can_choose_retry),
        );
        self.evidence.insert("source_run_id".into(), json!(id));
        self.evidence
            .insert("recording".into(), json!({"duration_ms":item.duration_ms}));
        // Preserve the original app hint. History's focused field is unrelated.
        let mut focus = Focus::default();
        focus.app.app_name = item.app;
        self.evidence.insert("app".into(), app_metadata(&focus));
        let (action, outcome) = if mode == super::RetryMode::SpellCheck {
            let outcome = self.retry_spelling(&focus, id, item.original).await?;
            (Action::SpellCheck, outcome)
        } else {
            let outcome = if let Some(samples) = samples {
                self.retry_audio(&focus, &samples).await
            } else {
                let raw = item.original.context("No original transcript available.")?;
                self.evidence
                    .insert("transcript".into(), json!({"text": raw}));
                self.retry_polish(&focus, raw.trim()).await
            };
            let outcome = match outcome {
                Outcome::Retried { output_text } => {
                    self.note_cleanup(output_text.trim());
                    let output_text = self.replace_shortcuts(output_text.trim().to_owned());
                    Outcome::Retried {
                        output_text: self.finish_inline(output_text, Action::Dictate),
                    }
                }
                other => other,
            };
            (Action::Dictate, outcome)
        };
        ensure!(self.current(), backend::SIGN_IN);
        self.log(action, &outcome);
        Ok(self.id)
    }

    async fn retry_spelling(
        &mut self,
        focus: &Focus,
        id: Uuid,
        original: Option<String>,
    ) -> Result<Outcome> {
        let source = match original {
            Some(text) => text,
            None => self
                .snapshot
                .session
                .spell_inputs(self.ports.backend(), &[id])
                .await
                .map_err(|e| anyhow!(e.message("Couldn’t load the saved selection.")))?
                .remove(&id.to_string())
                .context("The original selection is unavailable.")?,
        };
        ensure!(
            !source.trim().is_empty() && source.chars().count() <= 20_000,
            "The saved selection is empty or too long."
        );
        let protected = protected::Protected::new(&source)?;
        Ok(
            match self.check_spelling(&source, focus, &protected).await {
                Ok(output_text) => Outcome::Retried { output_text },
                Err(error) => Outcome::Failed {
                    stage: Stage::SpellCheck,
                    error: error.to_string(),
                },
            },
        )
    }

    // Both retry modes keep their original transcript and report polish failures.
    async fn retry_polish(&mut self, focus: &Focus, spoken: &str) -> Outcome {
        let _permit = self.polish_slot(Polish::Background).await;
        match self.polish("dictate", spoken, focus, None).await {
            Ok(output_text) => match text::dictation_guard(spoken, &output_text) {
                Ok(()) => Outcome::Retried { output_text },
                Err(reason) => {
                    self.evidence.insert("guard_rejected".into(), json!(reason));
                    Outcome::Failed {
                        stage: Stage::Polish,
                        error: "AI polish changed too much of the transcript.".into(),
                    }
                }
            },
            Err(error) => Outcome::Failed {
                stage: Stage::Polish,
                error: format!("AI polish failed. {error}"),
            },
        }
    }

    async fn retry_audio(&mut self, focus: &Focus, samples: &[i16]) -> Outcome {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut live = self.start_live(rx);
        for chunk in samples.chunks(12_000) {
            if tx.send(chunk.to_vec()).is_err() {
                break;
            }
        }
        drop(tx);
        match self.transcript(&mut live).await {
            Ok(spoken) => self.retry_polish(focus, &spoken).await,
            Err(error) => Outcome::Failed {
                stage: Stage::Transcription,
                error: error.to_string(),
            },
        }
    }

    fn note_target(&mut self, focus: &Focus) {
        if self
            .snapshot
            .settings
            .is_excluded(focus.app.app_name.as_deref(), focus.app.app_id.as_deref())
        {
            self.evidence.insert("excluded".into(), json!(true));
        }
        self.evidence.insert(
            "target".into(),
            json!({
                "lookup": focus.lookup,"retries":focus.lookup_retries, "read_error": focus.read_error,
                "secure": focus.info.is_secure,
                "app_id": focus.app.app_id, "pid": focus.app.pid,
                "selection_utf16": focus.state.selection,
                "selected_text_available": focus.state.selected_text.is_some(),
                "value_available": focus.state.text.is_some(),
            }),
        );
        self.evidence.insert("field".into(), json!(focus.info));
        #[cfg(target_os = "macos")]
        if let Some(handle) = &focus.field {
            self.evidence
                .insert("capture_id".into(), json!(handle.capture_id()));
        }
    }

    fn note_focus(&mut self, focus: &Focus) {
        self.note_target(focus);
        self.evidence.insert("app".into(), app_metadata(focus));
    }

    fn reserve_result(&mut self) -> &mut tokio::sync::oneshot::Receiver<std::io::Result<()>> {
        self.reservation.get_or_insert_with(|| {
            self.snapshot
                .log
                .reserve(pending_result(&self.snapshot.paths, self.id))
        })
    }

    async fn polish(
        &mut self,
        mode: &str,
        text: &str,
        focus: &Focus,
        before: Option<&str>,
    ) -> Result<String> {
        // Start spell-check and text-only retry reservations alongside context setup.
        self.reserve_result();
        self.mark("context_started");
        // The polish function rejects longer values, and a long tab title is common.
        let clip = |value: &Option<String>, max| {
            value
                .as_ref()
                .map(|text| text.chars().take(max).collect::<String>())
        };
        let mut context = json!({});
        if let Some(name) = clip(&focus.app.app_name, config::APP_NAME_CHARS) {
            context["app_name"] = json!(name);
        }
        if mode == "dictate" && self.snapshot.settings.math_dictation
            || mode == "spellcheck" && self.snapshot.settings.math_spell_check
        {
            context["math_mode"] = json!(true);
        }
        if mode == "dictate" {
            if let Some(title) = clip(&focus.app.window_title, config::WINDOW_TITLE_CHARS) {
                context["window_title"] = json!(title);
            }
            if let Some(before) = before {
                context["before_cursor"] = json!(before);
            }
        }
        let hints = self.dictionary.hints(text);
        if !hints.is_empty() {
            context["vocabulary"] = json!(hints);
        }
        let ranges = protected::ranges(text);
        self.reserve_result().await??;
        self.mark("polish_sent");
        let mut body = json!({"run_id": self.id, "mode": mode, "text": text, "context": context, "timings": self.timings});
        if !ranges.is_empty() {
            body["literal_ranges"] = json!(ranges);
        }
        self.mark("access_started");
        let result = self
            .snapshot
            .session
            .polish(self.ports.backend(), body, || {
                self.timings
                    .insert("http_started", self.at.elapsed().as_millis());
            })
            .await;
        self.mark(if matches!(result, Err(backend::Error::Timeout)) {
            "polish_timeout"
        } else {
            "polish_done"
        });
        let failure = if mode == "spellcheck" {
            "Spell check failed, so try again."
        } else {
            "The original transcript is unchanged."
        };
        let polished = result.map_err(|error| {
            self.evidence
                .insert("polish_error".into(), json!(format!("{error:?}")));
            if error == backend::Error::Timeout && self.evidence.contains_key("retry_mode") {
                return anyhow!("No answer arrived. This retry may have been charged.");
            }
            anyhow!(error.message(failure))
        })?;
        if let Some(timings) = polished.server_timings {
            self.evidence.insert("server_timings".into(), timings);
        }
        self.evidence.insert("model".into(), json!(polished.model));
        let output = text::strip_wrapping(&polished.text);
        if output.trim().is_empty() {
            self.evidence.insert("polish_error".into(), json!("Empty"));
            bail!(failure);
        }
        // Only the writer may trigger or remove an unconditional shortcut.
        // A model that changes the set of matches cannot control local expansion.
        if !self.dictionary.preserves(text, &output) {
            self.evidence
                .insert("dictionary_fallback".into(), json!(true));
            self.evidence.insert(
                "guard_rejected".into(),
                json!("output changed a dictionary term or shortcut"),
            );
            bail!("AI changed a dictionary term or shortcut.");
        }
        Ok(output)
    }

    fn paste(&mut self, text: &str, target: &Focus, action: Action) -> Result<InsertReport> {
        const SECURE_FIELD: &str = "Duma won’t paste into a password field.";
        self.stage = Stage::Delivery;
        if self
            .snapshot
            .settings
            .is_excluded(target.app.app_name.as_deref(), target.app.app_id.as_deref())
        {
            self.evidence.insert("excluded".into(), json!(true));
        }
        self.evidence.insert(
            "target_at_paste".into(),
            json!({
                "lookup": target.lookup, "role": target.info.role, "secure": target.info.is_secure,
                "selection_utf16":target.state.selection, "read_error":target.read_error,
            }),
        );
        self.evidence
            .insert("focus_at_paste".into(), app_metadata(target));
        // Serialize account revocation with both kinds of clipboard delivery.
        let session = std::sync::Arc::clone(&self.snapshot.session);
        let _lease = session.lease(self.snapshot.owner)?;
        if matches!(action, Action::SpellCheck | Action::SolveMath) {
            self.mark("paste_started");
            let (original, source) = self
                .original
                .take()
                .context("Original selection unavailable.")?;
            let reason = if self
                .snapshot
                .settings
                .is_excluded(target.app.app_name.as_deref(), target.app.app_id.as_deref())
            {
                Some("excluded")
            } else {
                original.replacement_block(target, &source)
            };
            let mut steps = duma_platform::ClipboardTimings::new();
            let result = if let Some(reason) = reason {
                Err(anyhow!(reason))
            } else {
                self.ports
                    .replace(text, &original, &source, self.at, &mut steps)
                    .inspect_err(|_| {
                        self.evidence
                            .insert("failed_paste_timings".into(), json!(steps));
                    })
            };
            self.mark("paste_finished");
            self.evidence.insert(
                "target_check".into(),
                json!(reason.unwrap_or(if result.is_err() {
                    "dispatch_blocked"
                } else {
                    "matched"
                })),
            );
            let report = result.with_context(|| {
                if target.info.is_secure {
                    SECURE_FIELD
                } else if self.snapshot.owner.is_none() {
                    "Reselect the calculation and try again."
                } else {
                    "Couldn't replace. Copy from History or use Paste last if set."
                }
            })?;
            return Ok(self.record_delivery(report));
        }
        ensure!(!target.info.is_secure, SECURE_FIELD);
        if target.app.is_elevated {
            self.mark("clipboard_recovery_started");
            let recovered = self.ports.clipboard(text);
            self.mark("clipboard_recovery_done");
            recovered?;
            bail!(
                "This app runs as administrator, so Duma can't type into it. The text is on your clipboard."
            );
        }
        let after = if matches!(action, Action::PasteLast | Action::PasteRaw) {
            duma_platform::ClipboardAfter::Keep
        } else {
            duma_platform::ClipboardAfter::Restore
        };
        self.mark("paste_started");
        let mut steps = duma_platform::ClipboardTimings::new();
        let report = self.ports.paste(text, target, after, self.at, &mut steps);
        self.mark("paste_finished");
        let report = report.inspect_err(|_| {
            self.evidence
                .insert("failed_paste_timings".into(), json!(steps));
        })?;
        Ok(self.record_delivery(report))
    }

    fn record_delivery(&mut self, report: InsertReport) -> InsertReport {
        let start = self.timings["paste_started"];
        let released = self.timings.get("key_released").copied();
        let sent = start + u128::from(report.paste_sent_ms);
        self.timings.insert("press_to_paste_ms", sent);
        if let Some(released) = released {
            self.timings
                .insert("release_to_paste_ms", sent.saturating_sub(released));
        }
        // An unreadable or reformatted field has no observed insertion timestamp.
        if report.paste_outcome == duma_platform::PasteOutcome::Confirmed
            && let Some(ms) = report
                .paste_observed_ms
                .filter(|ms| *ms >= report.paste_sent_ms)
        {
            let observed = start + u128::from(ms);
            self.timings.insert("press_to_observed_ms", observed);
            if let Some(released) = released {
                self.timings
                    .insert("release_to_observed_ms", observed.saturating_sub(released));
            }
        }
        report
    }
}

fn app_metadata(focus: &Focus) -> Value {
    json!({"app_name":focus.app.app_name,"app_id":focus.app.app_id,"pid":focus.app.pid})
}

pub(super) fn wav_spec() -> hound::WavSpec {
    hound::WavSpec {
        channels: 1,
        sample_rate: transcribe::SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delayed_history_read_preserves_a_new_local_delivery() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            // Hold the sole disk worker so the read cannot finish before delivery.
            let (resume, wait) = tokio::sync::oneshot::channel::<()>();
            let gate = tokio::task::spawn_blocking(move || wait.blocking_recv());
            let old = Last {
                result: Some((Uuid::now_v7(), "old".into())),
                ..Last::default()
            };
            let shared = tokio::sync::Mutex::new(old.clone());
            let local = Uuid::now_v7();
            let remote = backend::SavedRun {
                id: Uuid::now_v7(),
                text: "remote".into(),
                transcript: None,
            };
            let lookup = old.resolve(&shared, &paths, Latest::Result, Some(Ok(Some(remote))));
            tokio::pin!(lookup);
            assert!(futures_util::poll!(&mut lookup).is_pending());
            {
                let mut last = shared.try_lock().expect("disk read held the paste lock");
                last.result = Some((local, "local".into()));
                last.started = Some(local);
                last.pending = true;
            }
            resume.send(()).unwrap();
            gate.await.unwrap().unwrap();
            let (id, text, _) = lookup.await.unwrap();
            assert_eq!((id, text.as_str()), (local, "local"));
            assert!(shared.lock().await.pending);
        });
    }
}
