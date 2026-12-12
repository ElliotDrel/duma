//! A job owns a snapshot of its inputs. Only the engine can authorize delivery.
use std::collections::BTreeMap;
use std::time::Instant;

use anyhow::{Result, anyhow, bail, ensure};
use duma_openai::transcribe;
use duma_platform::{Focus, InsertReport};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use uuid::Uuid;

use super::ports::{Desktop, Microphone, Model, Speech};
use super::{Action, Level, State, UiEvent};
use crate::config::{self, ModelConfig};
use crate::log::now_rfc3339;
use crate::prompts::{self, PromptContext};
use crate::settings::Settings;
use crate::text;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Key,
    Microphone,
    Transcription,
    Fallback,
    Selection,
    Polish,
    Delivery,
    LastResult,
}

#[derive(Serialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum Run<'a> {
    Dictate { audio: &'a Audio, outcome: Outcome },
    SpellCheck { outcome: Correction },
    PasteLast { outcome: Outcome },
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Outcome {
    Completed {
        #[serde(rename = "output_text")]
        text: String,
        delivery: InsertReport,
    },
    Cancelled,
    Failed {
        stage: Stage,
        error: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Correction {
    Unchanged,
    #[serde(untagged)]
    Attempt(Outcome),
}

fn excluded(focus: &mut Focus, settings: &Settings) -> bool {
    let app = &mut focus.app;
    if settings.is_excluded(app.app_name.as_deref(), app.app_id.as_deref()) {
        app.window_title = None;
        return true;
    }
    false
}

fn capture(desktop: &impl Desktop, settings: &Settings) -> Focus {
    let mut focus = desktop.focus();
    if !excluded(&mut focus, settings) && !focus.info.is_secure {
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
    Paste(String, Option<Box<Focus>>),
    Unchanged,
}

pub(super) struct Job<P> {
    ports: P,
    snapshot: State,
    id: Uuid,
    at: Instant,
    started_at: String,
    timings: BTreeMap<&'static str, u128>,
    stage: Stage,
    audio: Audio,
    evidence: serde_json::Map<String, Value>,
}

impl<P: Desktop + Microphone + Speech + Model + Clone + Send + 'static> Job<P> {
    pub(super) fn new(at: Instant, state: &State, ports: P) -> Self {
        Self {
            ports,
            snapshot: state.clone(),
            id: Uuid::now_v7(),
            at,
            started_at: now_rfc3339(),
            timings: BTreeMap::new(),
            stage: Stage::Key,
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
        state: &mut State,
    ) -> UiEvent {
        let result = match result {
            Some(Ok(Ready::Paste(text, target))) => {
                state.last = Some(text.as_str().into());
                self.paste(&text, target.as_deref(), &state.settings)
                    .map(|report| Outcome::Completed {
                        text,
                        delivery: report,
                    })
            }
            Some(Ok(Ready::Unchanged)) => {
                let outcome = Correction::Unchanged;
                self.log(&Run::SpellCheck { outcome });
                return UiEvent::message(Level::Info, "Spell check: no changes needed.");
            }
            Some(Err(e)) => Err(e),
            None => Ok(Outcome::Cancelled),
        };
        let outcome = result.unwrap_or_else(|error| Outcome::Failed {
            stage: self.stage,
            error: error.to_string(),
        });
        let event = match (&outcome, &self.audio) {
            (Outcome::Failed { error, .. }, Audio::Failed(_)) => UiEvent::message(
                Level::Error,
                format!("{error} The audio could not be saved."),
            ),
            (_, Audio::Failed(_)) => {
                UiEvent::message(Level::Warning, "The audio could not be saved.")
            }
            (Outcome::Failed { error, .. }, _) => UiEvent::message(Level::Error, error),
            (Outcome::Cancelled, _) => UiEvent::Idle,
            (Outcome::Completed { text, delivery }, _) => UiEvent::Done {
                paste_outcome: delivery.paste_outcome,
                text: text.clone(),
                ms: self.at.elapsed().as_millis(),
            },
        };
        let run = match action {
            Action::Dictate => Run::Dictate {
                audio: &self.audio,
                outcome,
            },
            Action::SpellCheck => Run::SpellCheck {
                outcome: Correction::Attempt(outcome),
            },
            Action::PasteLast => Run::PasteLast { outcome },
            Action::Cancel => unreachable!("cancel cannot start a run"),
        };
        self.log(&run);
        event
    }

    fn log(&self, run: &Run<'_>) {
        self.snapshot.log.event(
            "run_completed",
            json!({
                "run_id": self.id, "total_ms": self.at.elapsed().as_millis(),
                "started_at": self.started_at, "timings": self.timings,
                "run":run,"evidence":self.evidence,
            }),
        );
    }

    pub(super) async fn prepare(
        &mut self,
        action: Action,
        release: oneshot::Receiver<Option<Instant>>,
    ) -> Result<Ready> {
        if action == Action::PasteLast {
            self.stage = Stage::LastResult;
            return self
                .snapshot
                .last
                .take()
                .map(|text| Ready::Paste(text.to_string(), None))
                .ok_or_else(|| anyhow!("Nothing to paste yet."));
        }
        let Some(key) = self.snapshot.key.take() else {
            bail!("Add your OpenAI API key in Duma's settings first.");
        };
        if action == Action::Dictate {
            return self.dictate(key, release).await;
        }
        self.stage = Stage::Selection;
        let mut focus = self.ports.focus();
        let private = excluded(&mut focus, &self.snapshot.settings);
        ensure!(!private, "Spell check is unavailable in excluded apps.");
        ensure!(!focus.info.is_secure, "Cannot check a password field.");
        self.ports.read(&mut focus);
        self.note_focus(&focus);
        let source = self.selection(&focus)?;
        self.working("Spell check");
        let output = self
            .model(&key, config::SPELL_CHECK, prompts::spell_check(&source))
            .await
            .ok_or_else(|| anyhow!("Spell check failed; nothing was changed."))?;
        if output == source {
            return Ok(Ready::Unchanged);
        }
        Ok(Ready::Paste(output, Some(Box::new(focus))))
    }

    async fn dictate(
        &mut self,
        key: String,
        release: oneshot::Receiver<Option<Instant>>,
    ) -> Result<Ready> {
        self.stage = Stage::Microphone;
        let (tx, rx) = mpsc::unbounded_channel();
        let stop = self
            .ports
            .record(self.snapshot.settings.microphone.clone(), tx)
            .map_err(|e| anyhow!("Couldn't open the microphone: {e}"))?;
        self.mark("mic_started");
        let desktop = self.ports.clone();
        let settings = self.snapshot.settings.clone();
        let focus = tokio::task::spawn_blocking(move || capture(&desktop, &settings));
        let speech = self.ports.clone();
        let live_key = key.clone();
        let mut live = JoinSet::new();
        live.spawn(async move { speech.live(&live_key, rx).await });
        (self.snapshot.ui)(UiEvent::Listening);
        let released = release.await?;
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
        self.stage = Stage::Transcription;
        self.working("Transcribing");
        let record = live
            .join_next()
            .await
            .expect("one live transcription was started")?;
        self.mark("transcript_done");
        self.evidence.insert("transcript".into(), json!(record));
        let spoken = if record.error.is_none() {
            record.text
        } else if record.too_short {
            String::new()
        } else {
            self.stage = Stage::Fallback;
            self.working("Retrying transcription");
            let fallback = self.ports.fallback(&key, wav_bytes(&samples)?).await;
            self.mark("fallback_transcript_done");
            self.evidence.insert("fallback".into(), json!(fallback));
            if fallback.error.is_some() {
                bail!(match self.audio {
                    Audio::Saved(_) => "Transcription failed. The audio was saved.",
                    _ => "Transcription failed.",
                });
            }
            fallback.text
        };
        let spoken = spoken.trim();
        ensure!(!spoken.is_empty(), "Didn't catch anything.");
        let focus = focus.await?;
        self.note_focus(&focus);
        let before_cursor =
            focus.state.text.as_deref().map(|t| {
                text::context_around(t, focus.state.selection, config::MODEL_CONTEXT_CHARS).0
            });
        let context = PromptContext {
            app_name: focus.app.app_name,
            window_title: focus.app.window_title,
            before_cursor,
        };
        self.working("Cleaning up");
        let polished = self
            .model(&key, config::POLISH, prompts::dictation(spoken, &context))
            .await;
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
            text::join_with_before(context.before_cursor.as_deref(), &output),
            None,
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
                    "selection_utf16":focus.state.selection,"field_len_utf16":text::utf16_len(text),
                }),
            );
        }
    }

    fn selection(&self, focus: &Focus) -> Result<String> {
        if let Some(text) = focus.state.selected_text.as_ref().filter(|s| !s.is_empty()) {
            return Ok(text.clone());
        }
        if focus.state.text.is_none()
            && !text::is_terminal(&focus.app)
            && let Some(text) = self.ports.copy_selection()?
        {
            return Ok(text);
        }
        bail!("Select some text first.")
    }

    async fn model(
        &mut self,
        key: &str,
        model: ModelConfig,
        prompt: (String, String),
    ) -> Option<String> {
        self.stage = Stage::Polish;
        let request = model.request(prompt);
        self.mark("model_sent");
        let outcome = self.ports.complete(key, &request).await;
        self.mark("model_done");
        self.evidence.insert(
            "model".into(),
            json!({"prompt_hash":prompts::hash(&request.instructions),"outcome":outcome}),
        );
        let output = text::strip_wrapping(&outcome.text);
        (outcome.error.is_none() && !output.trim().is_empty()).then_some(output)
    }

    fn paste(
        &mut self,
        text: &str,
        original: Option<&Focus>,
        settings: &Settings,
    ) -> Result<InsertReport> {
        self.stage = Stage::Delivery;
        let mut now = self.ports.focus();
        let private = excluded(&mut now, settings);
        self.evidence
            .insert("focus_at_paste".into(), json!(now.app));
        if now.app.is_elevated {
            self.ports.clipboard(text)?;
            bail!(
                "This app runs as administrator, so Duma can't type into it. The text is on your clipboard."
            );
        }
        ensure!(
            !now.info.is_secure,
            "The focused field is a password field; Duma won't paste there."
        );
        if let Some(field) = original {
            ensure!(
                !private && self.ports.focused(field),
                "The field changed before the result was ready. Press paste-last to insert it."
            );
        }
        self.mark("paste_started");
        let report = self
            .ports
            .paste(text, (!private).then_some(original.unwrap_or(&now)))?;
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
    for sample in transcribe::to_pcm16(samples) {
        writer.write_sample(sample)?;
    }
    writer.finalize()?;
    Ok(cursor.into_inner())
}
