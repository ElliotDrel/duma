//! A job owns a snapshot of its inputs. Only the engine can authorize delivery.
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail, ensure};
use duma_openai::transcribe;
use duma_platform::{Focus, InsertReport};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use uuid::Uuid;

use super::ports::Ports;
use super::{Action, Level, Recording, State, UiEvent};
use crate::backend::Latest;
use crate::log::now_rfc3339;
use crate::settings::Settings;
use crate::text;
use crate::{backend, config, history};

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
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
enum Outcome {
    Completed {
        #[serde(rename = "output_text")]
        text: String,
        delivery: InsertReport,
    },
    Unchanged,
    Cancelled,
    Failed {
        stage: Stage,
        error: String,
    },
}

fn redact_if_excluded(focus: &mut Focus, settings: &Settings) -> bool {
    let app = &mut focus.app;
    if settings.is_excluded(app.app_name.as_deref(), app.app_id.as_deref()) {
        app.window_title = None;
        return true;
    }
    false
}

fn capture(desktop: &impl Ports, settings: &Settings) -> Focus {
    let mut focus = desktop.focus();
    if !redact_if_excluded(&mut focus, settings) && !focus.info.is_secure {
        desktop.read(&mut focus);
    }
    focus
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Audio {
    Skipped,
    Saved(std::path::PathBuf),
    Failed(String),
}

pub(super) enum Ready {
    Paste(String, Box<Focus>),
    Unchanged,
}

#[derive(Default)]
pub(super) struct Last {
    pub(super) started: Option<Uuid>,
    result: Option<(Uuid, String)>,
    dictation: Option<(Uuid, String)>,
}

pub(super) struct Job<P> {
    ports: P,
    snapshot: State,
    pub(super) id: Uuid,
    at: Instant,
    started_at: String,
    timings: BTreeMap<&'static str, u128>,
    stage: Stage,
    audio: Audio,
    evidence: serde_json::Map<String, Value>,
}

impl<P: Ports> Job<P> {
    pub(super) fn new(at: Instant, state: &State, ports: P) -> Self {
        Self {
            ports,
            snapshot: state.clone(),
            id: Uuid::now_v7(),
            at,
            started_at: now_rfc3339(),
            timings: BTreeMap::new(),
            stage: Stage::SignIn,
            audio: Audio::Skipped,
            evidence: serde_json::Map::new(),
        }
    }

    fn mark(&mut self, name: &'static str) {
        self.timings.insert(name, self.at.elapsed().as_millis());
    }
    fn working(&self, label: &'static str) {
        (self.snapshot.ui)(UiEvent::Working { label });
    }

    /// Delivers and logs the run, and returns what the UI should show once the engine is idle.
    pub(super) fn finish(
        mut self,
        action: Action,
        result: Option<Result<Ready>>,
        settings: &Settings,
        last: &mut Last,
    ) -> UiEvent {
        let result = match result {
            Some(Ok(Ready::Paste(text, target))) => {
                // Preserve results even if focus moved. Re-pasting never changes either slot.
                if matches!(action, Action::Dictate | Action::SpellCheck) {
                    last.result = Some((self.id, text.clone()));
                    if action == Action::Dictate {
                        last.dictation = self.evidence["transcript"]["text"]
                            .as_str()
                            .map(|raw| (self.id, raw.to_owned()));
                    }
                }
                self.paste(&text, &target, settings, action)
                    .map(|report| Outcome::Completed {
                        text,
                        delivery: report,
                    })
            }
            Some(Ok(Ready::Unchanged)) => Ok(Outcome::Unchanged),
            Some(Err(e)) => Err(e),
            None => Ok(Outcome::Cancelled),
        };
        let outcome = result.unwrap_or_else(|error| Outcome::Failed {
            stage: self.stage,
            error: format!("{error:#}"),
        });
        self.log(action, &outcome);
        match (outcome, &self.audio) {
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
            (Outcome::Cancelled, _) => UiEvent::Idle,
            (Outcome::Completed { text, delivery }, _) => UiEvent::Done {
                paste_outcome: delivery.paste_outcome,
                text,
                ms: self.at.elapsed().as_millis(),
            },
        }
    }

    fn log(&self, action: Action, outcome: &Outcome) {
        let mut data = json!({
            "run_id": self.id, "total_ms": self.at.elapsed().as_millis(),
            "started_at": self.started_at, "timings": self.timings,
            "run": {"action": action, "outcome": outcome}, "evidence": self.evidence,
        });
        if action == Action::Dictate {
            data["run"]["audio"] = json!(self.audio);
        } else if matches!(outcome, Outcome::Unchanged) {
            // An unchanged spell check has no output or delivery details.
            data["run"]["outcome"] = json!("unchanged");
        }
        self.snapshot.log.event("run_completed", data);
    }

    async fn previous(&self, last: &mut Last, latest: Latest) -> Result<String> {
        let raw = latest == Latest::Dictation;
        if raw && let Some((_, transcript)) = &last.dictation {
            return Ok(transcript.clone());
        }
        let empty = if raw {
            "No dictation to paste yet."
        } else {
            "Nothing to paste yet."
        };
        let newest = self
            .snapshot
            .session
            .newest(self.ports.backend(), latest)
            .await;
        match newest {
            Ok(Some(run)) if raw || last.result.is_none() || Some(run.id) > last.started => {
                let mut text = run.text;
                if let Some(mut transcript) = run.transcript {
                    // A matching local run preserves exact spacing omitted by the server.
                    if let Some(item) =
                        history::recent(&self.snapshot.paths)
                            .ok()
                            .and_then(|items| {
                                items
                                    .into_iter()
                                    .find(|i| i.id == run.id && i.action == "dictate")
                            })
                    {
                        transcript = item.original.unwrap_or(transcript);
                        text = item.text;
                    }
                    last.dictation = Some((run.id, transcript));
                }
                if !raw {
                    last.started = Some(run.id);
                    last.result = Some((run.id, text));
                }
            }
            Err(error) if raw || last.result.is_none() => bail!(error.message(empty)),
            _ => {}
        }
        if raw {
            return last
                .dictation
                .as_ref()
                .map(|(_, text)| text.clone())
                .ok_or_else(|| anyhow!(empty));
        }
        let (id, text) = last.result.as_ref().ok_or_else(|| anyhow!(empty))?;
        if let Some((dictation_id, transcript)) = &last.dictation
            && dictation_id == id
            && history::raw_ids(&self.snapshot.paths)
                .map_err(|_| anyhow!("Couldn’t read the saved polish choice."))?
                .contains(&id.to_string())
        {
            return Ok(transcript.clone());
        }
        Ok(text.clone())
    }

    pub(super) async fn prepare(
        &mut self,
        action: Action,
        release: watch::Receiver<Recording>,
        last: &mut Last,
    ) -> Result<Ready> {
        if !self.snapshot.session.account().signed_in {
            (self.snapshot.ui)(UiEvent::ShowSettings);
            bail!(backend::SIGN_IN);
        }
        if matches!(action, Action::PasteLast | Action::PasteRaw) {
            self.stage = Stage::LastResult;
            let focus = capture(&self.ports, &self.snapshot.settings);
            let text = self
                .previous(
                    last,
                    if action == Action::PasteRaw {
                        Latest::Dictation
                    } else {
                        Latest::Result
                    },
                )
                .await?;
            return Ok(Ready::Paste(text, Box::new(focus)));
        }
        if action == Action::Dictate {
            return self.dictate(release).await;
        }
        self.stage = Stage::Selection;
        let mut focus = self.ports.focus();
        let private = redact_if_excluded(&mut focus, &self.snapshot.settings);
        ensure!(!private, "Spell check is unavailable in excluded apps.");
        ensure!(!focus.info.is_secure, "Cannot check a password field.");
        self.ports.read(&mut focus);
        self.note_focus(&focus);
        let source = self.selection(&focus)?;
        ensure!(!source.trim().is_empty(), "Select some text first.");
        ensure!(
            source.chars().count() <= 20_000,
            "That selection is too long to spell check."
        );
        self.stage = Stage::SpellCheck;
        self.working("Spell check");
        let output = self.polish("spellcheck", &source, &focus, None).await?;
        // Accessibility may expose a placeholder even when Copy recovered the full selection.
        self.evidence.insert("spell_input".into(), json!(source));
        if output == source {
            return Ok(Ready::Unchanged);
        }
        Ok(Ready::Paste(output, Box::new(focus)))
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
        // Capture the destination at key-down, even if macOS stalls opening the mic.
        let desktop = self.ports.clone();
        let settings = self.snapshot.settings.clone();
        let focus = tokio::task::spawn_blocking(move || capture(&desktop, &settings));
        let (tx, rx) = mpsc::unbounded_channel();
        let stop = self
            .ports
            .record(self.snapshot.settings.microphone.take(), tx)
            .map_err(|e| anyhow!("Couldn't open the microphone: {e}"))?;
        self.mark("mic_started");
        let ready = Instant::now();
        let speech = self.ports.clone();
        let session = std::sync::Arc::clone(&self.snapshot.session);
        let mut live = JoinSet::new();
        live.spawn(async move {
            let secret = session.secret(speech.backend()).await?;
            let mut record = speech.live(&secret, rx).await;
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
            Ok::<_, backend::Error>(record)
        });
        let released = self.wait_for_stop(release).await?;
        let (samples, stats) = stop()?;
        self.mark("mic_stopped");
        self.evidence.insert("recording".into(), stats);
        if self.snapshot.settings.capture.save_audio && !samples.is_empty() {
            let path = self.snapshot.paths.audio().join(format!("{}.wav", self.id));
            self.audio = match wav_bytes(&samples).and_then(|wav| Ok(std::fs::write(&path, wav)?)) {
                Ok(()) => Audio::Saved(path),
                Err(error) => Audio::Failed(error.to_string()),
            };
        }
        let at = released.ok_or_else(|| anyhow!("cancelled"))?;
        self.timings
            .insert("key_released", at.duration_since(self.at).as_millis());
        ensure!(at >= ready, "shortcut released before microphone ready");
        ensure!(!samples.is_empty(), "no input received");
        ensure!(
            transcribe::pcm16(&samples).any(|s| s != 0),
            "microphone silent ({} zero PCM16 samples)",
            samples.len()
        );
        self.stage = Stage::Transcription;
        self.working("Transcribing");
        let failure = "Transcription failed, so try again.";
        let record = live
            .join_next()
            .await
            .expect("one live transcription was started")
            .map_err(|_| anyhow!(failure))?
            .map_err(|error| anyhow!(error.message(failure)))?;
        self.mark("transcript_done");
        self.evidence.insert("transcript".into(), json!(record));
        ensure!(record.error.is_none(), failure);
        let spoken = record.text.trim();
        ensure!(!spoken.is_empty(), "Didn't catch anything.");
        let focus = focus.await?;
        self.note_focus(&focus);
        let before_cursor =
            focus.state.text.as_deref().map(|t| {
                text::context_around(t, focus.state.selection, config::MODEL_CONTEXT_CHARS).0
            });
        self.stage = Stage::Polish;
        self.working("Cleaning up");
        // Short, punctuated speech is already usable. Don't let optional cleanup
        // hold it for several seconds. Longer passages keep the full cleanup window.
        let polish = self.polish("dictate", spoken, &focus, before_cursor.as_deref());
        let polished =
            if spoken.ends_with(['.', '?', '!']) && spoken.split_whitespace().count() <= 20 {
                tokio::time::timeout(Duration::from_millis(1200), polish)
                    .await
                    .inspect_err(|_| self.mark("polish_timeout"))
                    .ok()
                    .and_then(Result::ok)
            } else {
                polish.await.ok()
            };
        // The user already spoke. A failed or rejected polish still delivers their words.
        let output = match polished {
            Some(cleaned) => match text::dictation_guard(spoken, &cleaned) {
                Ok(()) => cleaned,
                Err(reason) => {
                    self.evidence.insert("guard_rejected".into(), json!(reason));
                    text::rules_cleanup(spoken)
                }
            },
            None => text::rules_cleanup(spoken),
        };
        Ok(Ready::Paste(
            text::join_with_before(before_cursor.as_deref(), &output),
            Box::new(focus),
        ))
    }

    fn note_focus(&mut self, focus: &Focus) {
        self.mark("focus_ready");
        self.evidence.insert("app".into(), json!(focus.app));
        self.evidence.insert("field".into(), json!(focus.info));
        if let Some(text) = &focus.state.text {
            let (before, selected, after) =
                text::context_around(text, focus.state.selection, config::LOG_CONTEXT_CHARS);
            let selected: String = selected.chars().take(config::LOG_CONTEXT_CHARS).collect();
            self.evidence.insert(
                "field_context".into(),
                json!({
                    "before":before, "selected":selected, "after":after,
                    "selection_utf16":focus.state.selection,"field_len_utf16":duma_platform::utf16_len(text),
                }),
            );
        }
    }

    fn selection(&self, focus: &Focus) -> Result<String> {
        if let Some(text) = focus
            .state
            .selected_text
            .as_ref()
            .filter(|s| !s.trim().is_empty())
        {
            return Ok(text.clone());
        }
        // Some editors expose a selected space through Accessibility for a real selection.
        // Avoid Copy at a known empty caret: editors can copy the entire line.
        if focus.state.selection.is_some_and(|(_, len)| len > 0)
            && !text::is_terminal(&focus.app)
            && let Some(text) = self.ports.copy_selection(focus)?
        {
            return Ok(text);
        }
        bail!("Select some text first.")
    }

    async fn polish(
        &mut self,
        mode: &str,
        text: &str,
        focus: &Focus,
        before: Option<&str>,
    ) -> Result<String> {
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
        if mode == "dictate" {
            if let Some(title) = clip(&focus.app.window_title, config::WINDOW_TITLE_CHARS) {
                context["window_title"] = json!(title);
            }
            if let Some(before) = before {
                context["before_cursor"] = json!(before);
            }
        }
        self.mark("polish_sent");
        let body = json!({"run_id": self.id, "mode": mode, "text": text, "context": context, "timings": self.timings});
        let result = self
            .snapshot
            .session
            .polish(self.ports.backend(), body)
            .await;
        self.mark("polish_done");
        let failure = "Spell check failed, so try again.";
        let polished = result.map_err(|error| {
            self.evidence
                .insert("polish_error".into(), json!(format!("{error:?}")));
            anyhow!(error.message(failure))
        })?;
        self.evidence.insert("model".into(), json!(polished.model));
        let output = text::strip_wrapping(&polished.text);
        ensure!(!output.trim().is_empty(), failure);
        Ok(output)
    }

    fn paste(
        &mut self,
        text: &str,
        field: &Focus,
        settings: &Settings,
        action: Action,
    ) -> Result<InsertReport> {
        self.stage = Stage::Delivery;
        let mut now = self.ports.focus();
        let private = redact_if_excluded(&mut now, settings);
        self.evidence
            .insert("focus_at_paste".into(), json!(now.app));
        ensure!(
            !field.info.is_secure && !now.info.is_secure,
            "The focused field is a password field; Duma won't paste there."
        );
        ensure!(
            field.app.pid == now.app.pid
                && (!private || field.state == duma_platform::FieldState::default())
                && self.ports.focused(field),
            "The field changed. Press {} to insert the result.",
            if action == Action::PasteRaw {
                &settings.hotkeys.paste_raw
            } else {
                &settings.hotkeys.paste_last
            }
        );
        if now.app.is_elevated {
            self.ports.clipboard(text)?;
            bail!(
                "This app runs as administrator, so Duma can't type into it. The text is on your clipboard."
            );
        }
        self.mark("paste_started");
        let report = self.ports.paste(text, field)?;
        if let Some(released) = self.timings.get("key_released") {
            let sent = self.timings["paste_started"] + u128::from(report.paste_sent_ms);
            self.timings
                .insert("release_to_paste_ms", sent.saturating_sub(*released));
        }
        self.mark("paste_finished");
        Ok(report)
    }
}

fn wav_bytes(samples: &[f32]) -> Result<Vec<u8>> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: transcribe::SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut writer = hound::WavWriter::new(&mut cursor, spec)?;
    for sample in transcribe::pcm16(samples) {
        writer.write_sample(sample)?;
    }
    writer.finalize()?;
    Ok(cursor.into_inner())
}
