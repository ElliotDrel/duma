//! A job owns a snapshot of its inputs. Only the engine can authorize delivery.
use std::collections::BTreeMap;
use std::time::Instant;

use anyhow::{Result, anyhow, bail, ensure};
use duma_openai::responses::ResponseRequest;
use duma_openai::transcribe;
use duma_platform::{Focus, InsertReport};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use uuid::Uuid;

use super::ports::{Desktop, Microphone, Model, Speech};
use super::{Action, Level, State, UiEvent, UiSink};
use crate::config::{self, ModelConfig};
use crate::log::{EventLog, now_rfc3339};
use crate::paths::Paths;
use crate::prompts::{self, PromptContext};
use crate::settings::Settings;
use crate::text;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Stage {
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
enum Run {
    Dictate { audio: Audio, outcome: Outcome },
    SpellCheck { outcome: Outcome },
    PasteLast { outcome: Outcome },
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(super) enum Outcome {
    Completed {
        output_text: String,
        delivery: Delivery,
    },
    Cancelled,
    Failed {
        stage: Stage,
        error: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Delivery {
    Sent(InsertReport),
    Unchanged,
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
    Cursor(String),
    Selection(String, Box<Focus>),
    Unchanged(String),
}

pub(super) struct Job<P> {
    ports: P,
    ui: UiSink,
    paths: Paths,
    settings: Settings,
    key: Option<String>,
    last: Option<String>,
    id: Uuid,
    at: Instant,
    started_at: String,
    timings: BTreeMap<&'static str, u128>,
    stage: Stage,
    audio: Audio,
    evidence: serde_json::Map<String, Value>,
}

impl<P: Desktop + Microphone + Speech + Model + Clone + Send + 'static> Job<P> {
    pub fn new(at: Instant, state: &State, ports: P) -> Self {
        Self {
            ports,
            ui: state.ui.clone(),
            paths: state.paths.clone(),
            settings: state.settings.clone(),
            key: state.key.clone(),
            last: state.last.clone(),
            id: Uuid::now_v7(),
            at,
            started_at: now_rfc3339(),
            timings: BTreeMap::new(),
            stage: Stage::Key,
            audio: Audio::Skipped,
            evidence: Default::default(),
        }
    }

    fn mark(&mut self, name: &'static str) {
        self.timings.insert(name, self.at.elapsed().as_millis());
    }
    fn working(&self, label: &'static str) {
        (self.ui)(UiEvent::Working { label });
    }

    pub fn failure(&self, error: anyhow::Error) -> Outcome {
        Outcome::Failed {
            stage: self.stage,
            error: error.to_string(),
        }
    }

    pub fn finish(mut self, action: Action, outcome: Outcome, log: &EventLog) {
        self.mark("total");
        let event = match &outcome {
            Outcome::Cancelled => UiEvent::Idle,
            Outcome::Failed { error, .. } => UiEvent::Message {
                level: Level::Error,
                text: error.clone(),
            },
            Outcome::Completed {
                delivery: Delivery::Unchanged,
                ..
            } => UiEvent::Message {
                level: Level::Info,
                text: "Spell check: no changes needed.".into(),
            },
            Outcome::Completed {
                output_text,
                delivery: Delivery::Sent(report),
            } => UiEvent::Done {
                paste_outcome: report.paste_outcome,
                text: output_text.clone(),
                ms: self.at.elapsed().as_millis(),
            },
        };
        let event = if matches!(self.audio, Audio::Failed(_)) {
            let prefix = match event {
                UiEvent::Message { text, .. } => text,
                _ => String::new(),
            };
            UiEvent::Message {
                level: Level::Warning,
                text: format!("{prefix} The audio could not be saved.")
                    .trim()
                    .to_owned(),
            }
        } else {
            event
        };
        let run = match action {
            Action::Dictate => Run::Dictate {
                audio: self.audio,
                outcome,
            },
            Action::SpellCheck => Run::SpellCheck { outcome },
            Action::PasteLast => Run::PasteLast { outcome },
            Action::Cancel => unreachable!("cancel cannot start a run"),
        };
        log.event("run_completed",json!({"run_id":self.id,"started_at":self.started_at,"timings":self.timings,"run":run,"evidence":self.evidence}));
        (self.ui)(event);
    }

    pub async fn prepare(
        &mut self,
        action: Action,
        release: oneshot::Receiver<Option<Instant>>,
    ) -> Result<Ready> {
        if action == Action::PasteLast {
            self.stage = Stage::LastResult;
            return self
                .last
                .take()
                .map(Ready::Cursor)
                .ok_or_else(|| anyhow!("Nothing to paste yet."));
        }
        let key = self
            .key
            .take()
            .ok_or_else(|| anyhow!("Add your OpenAI API key in Duma's settings first."))?;
        if action == Action::Dictate {
            return self.dictate(key, release).await;
        }
        self.stage = Stage::Selection;
        let mut focus = capture(&self.ports, &self.settings);
        ensure!(
            !excluded(&mut focus, &self.settings),
            "Spell check is unavailable in excluded apps."
        );
        ensure!(
            !focus.info.is_secure,
            "Duma cannot spell check a password field."
        );
        self.note_focus(&focus);
        let source = self.selection(&focus)?;
        self.working("Spell check");
        let output = self
            .model(&key, config::SPELL_CHECK, prompts::spell_check(&source))
            .await
            .ok_or_else(|| anyhow!("Spell check failed; nothing was changed."))?;
        let output = text::strip_wrapping(&output);
        if output == source {
            return Ok(Ready::Unchanged(source));
        }
        Ok(Ready::Selection(output, Box::new(focus)))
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
            .record(self.settings.microphone.clone(), tx)
            .map_err(|e| anyhow!("Couldn't open the microphone: {e}"))?;
        self.mark("mic_started");
        let desktop = self.ports.clone();
        let settings = self.settings.clone();
        let focus = tokio::task::spawn_blocking(move || capture(&desktop, &settings));
        let speech = self.ports.clone();
        let live_key = key.clone();
        let mut live = JoinSet::new();
        live.spawn(async move { speech.live(&live_key, rx).await });
        (self.ui)(UiEvent::Listening);
        let released = release.await?;
        let (samples, stats) = stop()?;
        self.mark("mic_stopped");
        self.evidence.insert("recording".into(), stats);
        if self.settings.capture.save_audio && !samples.is_empty() {
            let path = self.paths.audio().join(format!("{}.wav", self.id));
            self.audio = match wav_bytes(&samples).and_then(|wav| Ok(std::fs::write(&path, wav)?)) {
                Ok(()) => Audio::Saved(path),
                Err(error) => Audio::Failed(error.to_string()),
            };
        }
        let Some(at) = released else {
            bail!("cancelled")
        };
        self.timings
            .insert("key_released", at.duration_since(self.at).as_millis());
        self.stage = Stage::Transcription;
        self.working("Transcribing");
        let record = live
            .join_next()
            .await
            .expect("one live transcription was started")?;
        self.mark("transcript_done");
        let mut spoken = if record.error.is_none() {
            record.text.trim().to_owned()
        } else {
            String::new()
        };
        if record.error.is_some() && !record.too_short {
            self.stage = Stage::Fallback;
            self.working("Retrying transcription");
            let fallback = self.ports.fallback(&key, wav_bytes(&samples)?).await;
            self.mark("fallback_transcript_done");
            if fallback.error.is_none() {
                spoken = fallback.text.trim().to_owned();
            }
            self.evidence.insert("fallback".into(), json!(fallback));
        }
        self.evidence.insert("transcript".into(), json!(record));
        if spoken.is_empty() {
            if record.error.is_some() {
                bail!(match self.audio {
                    Audio::Saved(_) => "Transcription failed. The audio was saved.",
                    _ => "Transcription failed.",
                });
            }
            bail!("Didn't catch anything.");
        }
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
            .model(&key, config::POLISH, prompts::dictation(&spoken, &context))
            .await;
        let polished = polished.ok_or_else(|| anyhow!("Polish failed. Nothing was pasted."))?;
        let cleaned = text::strip_wrapping(&polished);
        let output = match text::dictation_guard(&spoken, &cleaned) {
            Ok(()) => cleaned,
            Err(reason) => {
                self.evidence.insert("guard_rejected".into(), json!(reason));
                text::rules_cleanup(&spoken)
            }
        };
        Ok(Ready::Cursor(text::join_with_before(
            context.before_cursor.as_deref(),
            &output,
        )))
    }

    fn note_focus(&mut self, focus: &Focus) {
        self.mark("focus_ready");
        self.evidence.insert("app".into(), json!(focus.app));
        self.evidence.insert("field".into(), json!(focus.info));
        if let Some(text) = &focus.state.text {
            let (before, selected, after) =
                text::context_around(text, focus.state.selection, config::LOG_CONTEXT_CHARS);
            self.evidence.insert("field_context".into(),json!({"before":before,"selected":selected,"after":after,"selection_utf16":focus.state.selection,"field_len_utf16":text::utf16_len(text)}));
        }
    }

    fn selection(&self, focus: &Focus) -> Result<String> {
        if let Some(text) = focus.state.selected_text.as_ref().filter(|s| !s.is_empty()) {
            return Ok(text.clone());
        }
        // Ctrl+C interrupts the process in a terminal.
        const TERMINALS: &[&str] = &[
            "windowsterminal",
            "powershell",
            "pwsh",
            "cmd",
            "wezterm",
            "alacritty",
            "kitty",
            "terminal",
            "iterm",
            "ghostty",
            "warp",
        ];
        let app = format!(
            "{} {}",
            focus.app.app_name.as_deref().unwrap_or_default(),
            focus.app.app_id.as_deref().unwrap_or_default()
        )
        .to_lowercase();
        if focus.state.text.is_none()
            && !TERMINALS.iter().any(|t| app.contains(t))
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
        (instructions, input): (String, String),
    ) -> Option<String> {
        self.stage = Stage::Polish;
        let request = ResponseRequest {
            model: model.model.into(),
            instructions,
            input,
            reasoning_effort: model.reasoning_effort.map(str::to_owned),
            verbosity: None,
            service_tier: None,
            store: config::OPENAI_STORE,
            timeout_ms: model.timeout_ms,
        };
        self.mark("model_sent");
        let outcome = self.ports.complete(key, &request).await;
        self.mark("model_done");
        self.evidence.insert(
            "model".into(),
            json!({"prompt_hash":prompts::hash(&request.instructions),"outcome":outcome}),
        );
        (outcome.error.is_none() && !text::strip_wrapping(&outcome.text).trim().is_empty())
            .then_some(outcome.text)
    }

    pub fn deliver(&mut self, ready: Ready, state: &mut State) -> Outcome {
        self.stage = Stage::Delivery;
        let (output, original) = match ready {
            Ready::Unchanged(output_text) => {
                return Outcome::Completed {
                    output_text,
                    delivery: Delivery::Unchanged,
                };
            }
            Ready::Cursor(text) => (text, None),
            Ready::Selection(text, focus) => (text, Some(focus)),
        };
        state.last = Some(output.clone());
        match self.paste(&output, original.as_deref(), &state.settings) {
            Ok(report) => Outcome::Completed {
                output_text: output,
                delivery: Delivery::Sent(report),
            },
            Err(error) => self.failure(error),
        }
    }

    fn paste(
        &mut self,
        text: &str,
        original: Option<&Focus>,
        settings: &Settings,
    ) -> Result<InsertReport> {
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
