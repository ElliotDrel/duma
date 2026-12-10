//! The engine: a hotkey-driven state machine plus the jobs it starts.
//!
//! The engine thread only reacts to events (never blocks on the network), so presses are timestamped,
//! a cancel key works at any time and stale presses are dropped. Slow work runs on a job thread:
//!
//! - **Dictate** (hold, or tap to toggle): stream audio to transcription while speaking; on release clean
//!   up the transcript and paste.
//! - **Preset**: run a saved prompt on the selection or the last output.
//! - **Paste last**: paste the last result again (recovery when a paste could not land).
//!
//! Every run writes the audio first (so nothing is lost), then one detailed `run_completed` event.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use duma_openai::file_transcribe::FileTranscript;
use duma_openai::responses::{ResponseOutcome, ResponseRequest, ResponsesClient};
use duma_openai::transcribe::{self, Connection, Transcript};
use duma_platform::hotkeys::{HotkeyEvent, Hotkeys};
use duma_platform::{FieldHandle, Focus, InsertReport};
use serde::Serialize;
use serde_json::{Value, json};

use crate::log::{EventLog, now_rfc3339};
use crate::paths::{Channel, Paths};
use crate::prompts::{self, PromptContext};
use crate::settings::{ModelSettings, Preset, Settings};
use crate::text;

const JOB_DONE: &str = "__job_done";
/// Apps where Ctrl+C means "interrupt", so the clipboard selection fallback must not run.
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

/// What the overlay and main window show.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    Listening {
        action: String,
        hands_free: bool,
    },
    Partial {
        text: String,
    },
    Working {
        label: String,
    },
    Done {
        action: String,
        text: String,
        ms: u64,
    },
    Message {
        level: String,
        text: String,
    },
    Idle,
}

pub type UiSink = Arc<dyn Fn(UiEvent) + Send + Sync>;

struct Inner {
    paths: Paths,
    log: EventLog,
    settings: RwLock<Settings>,
    api_key: RwLock<Option<String>>,
    rt: tokio::runtime::Runtime,
    client: ResponsesClient,
    ui: UiSink,
    last_result: Mutex<Option<String>>,
    hotkeys: Mutex<Option<Hotkeys>>,
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
    events: Sender<HotkeyEvent>,
}

// ---------------------------------------------------------------------------------------------
// Run record: one detailed log event per action
// ---------------------------------------------------------------------------------------------

#[derive(Default, Serialize)]
struct ModelCall {
    purpose: String,
    prompt_hash: String,
    outcome: ResponseOutcome,
}

#[derive(Default, Serialize)]
struct Run {
    run_id: String,
    action: String,
    hotkey: String,
    started_at: String,
    #[serde(skip)]
    t0: Option<Instant>,
    /// Milliseconds from the key press.
    timings: BTreeMap<String, u64>,
    hands_free: bool,
    app: Option<duma_platform::AppContext>,
    field: Option<duma_platform::FieldInfo>,
    /// Bounded field text around the cursor at the key press.
    field_context: Option<Value>,
    excluded_app: bool,
    recording: Option<Value>,
    audio_file: Option<String>,
    transcript: Option<Transcript>,
    fallback_transcript: Option<FileTranscript>,
    spoken_text: Option<String>,
    target: Option<String>,
    model_calls: Vec<ModelCall>,
    guard: Option<String>,
    output_text: Option<String>,
    insert: Option<InsertReport>,
    inserted: bool,
    focus_at_paste: Option<duma_platform::AppContext>,
    cancelled: bool,
    error: Option<String>,
    settings: Option<Value>,
}

impl Run {
    fn new(action: &str, hotkey: &str, t0: Instant) -> Self {
        Self {
            run_id: uuid::Uuid::now_v7().to_string(),
            action: action.into(),
            hotkey: hotkey.into(),
            started_at: now_rfc3339(),
            t0: Some(t0),
            ..Default::default()
        }
    }

    fn mark(&mut self, stage: &str) {
        if let Some(t0) = self.t0 {
            self.timings
                .insert(stage.into(), t0.elapsed().as_millis() as u64);
        }
    }

    fn elapsed_ms(&self) -> u64 {
        self.t0.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------------------------
// State machine
// ---------------------------------------------------------------------------------------------

struct Recording {
    key: String,
    pressed_at: Instant,
    hands_free: bool,
    run: Run,
    mic: duma_platform::audio::Recording,
    transcript: tokio::task::JoinHandle<Transcript>,
    focus: std::thread::JoinHandle<Focus>,
}

enum State {
    Idle,
    Recording(Box<Recording>),
    Working(Arc<AtomicBool>),
}

impl Engine {
    /// Starts the engine, its hotkeys and its runtime.
    pub fn start(paths: Paths, ui: UiSink) -> Result<Self> {
        duma_openai::install_crypto_provider();
        paths.ensure()?;
        let log = EventLog::open(paths.logs(), Channel::current());
        let settings = Settings::load(&paths.settings());
        if !paths.settings().exists() {
            let _ = settings.save(&paths.settings());
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("duma-net")
            .enable_all()
            .build()?;
        let (events, receiver) = channel();
        let inner = Arc::new(Inner {
            paths,
            log,
            settings: RwLock::new(settings),
            api_key: RwLock::new(crate::secrets::api_key()),
            rt,
            client: ResponsesClient::new(),
            ui,
            last_result: Mutex::new(None),
            hotkeys: Mutex::new(None),
        });
        let engine = Self {
            inner: inner.clone(),
            events: events.clone(),
        };

        match Hotkeys::start(events.clone()) {
            Ok(hotkeys) => {
                *inner.hotkeys.lock().unwrap() = Some(hotkeys);
                engine.rebind(false);
            }
            Err(error) => {
                inner
                    .log
                    .event("hotkeys_unavailable", json!({ "error": error.to_string() }));
                inner.message(
                    "error",
                    &format!("Global shortcuts are unavailable: {error}"),
                );
            }
        }
        inner.log.event(
            "engine_started",
            json!({
                "data_dir": inner.paths.root, "api_key_set": inner.api_key.read().unwrap().is_some(),
                "accessibility_trusted": duma_platform::accessibility_trusted(),
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
            }),
        );
        let loop_engine = engine.clone();
        std::thread::Builder::new()
            .name("duma-engine".into())
            .spawn(move || loop_engine.run_loop(receiver))?;
        Ok(engine)
    }

    fn rebind(&self, include_cancel: bool) {
        let bindings = self.inner.settings.read().unwrap().bindings(include_cancel);
        if let Some(hotkeys) = self.inner.hotkeys.lock().unwrap().as_ref() {
            let failed = hotkeys.set_bindings(&bindings);
            if !failed.is_empty() {
                self.inner
                    .log
                    .event("hotkeys_failed", json!({ "failed": failed }));
                let names: Vec<String> = failed.iter().map(|(n, e)| format!("{n} ({e})")).collect();
                self.inner.message(
                    "warning",
                    &format!(
                        "Some shortcuts could not be registered: {}",
                        names.join(", ")
                    ),
                );
            }
        }
    }

    fn run_loop(self, receiver: Receiver<HotkeyEvent>) {
        let mut state = State::Idle;
        for event in receiver {
            state = self.handle(state, event);
        }
    }

    fn handle(&self, state: State, event: HotkeyEvent) -> State {
        let tap_ms = self.inner.settings.read().unwrap().tap_toggle_ms;
        match state {
            State::Idle => {
                if !event.pressed {
                    return State::Idle;
                }
                match event.name.as_str() {
                    "dictate" => self.start_recording(event),
                    name if name == "paste_last" || name.starts_with("preset:") => {
                        let cancel = Arc::new(AtomicBool::new(false));
                        self.rebind(true);
                        let engine = self.clone();
                        let job_cancel = cancel.clone();
                        let name = name.to_string();
                        std::thread::spawn(move || {
                            engine.run_job(|e| e.direct_action(&name, event.at, &job_cancel))
                        });
                        State::Working(cancel)
                    }
                    _ => State::Idle,
                }
            }
            State::Recording(mut recording) => {
                if event.name == "cancel" && event.pressed {
                    self.cancel_recording(*recording);
                    return State::Idle;
                }
                if event.name != recording.key {
                    return State::Recording(recording);
                }
                let held = event.at.duration_since(recording.pressed_at);
                if !event.pressed && !recording.hands_free && held < Duration::from_millis(tap_ms) {
                    recording.hands_free = true;
                    recording.run.hands_free = true;
                    self.inner.ui(UiEvent::Listening {
                        action: recording.run.action.clone(),
                        hands_free: true,
                    });
                    return State::Recording(recording);
                }
                if !event.pressed && recording.hands_free {
                    return State::Recording(recording);
                }
                self.finish_recording(*recording, event.at)
            }
            State::Working(cancel) => {
                if event.name == JOB_DONE {
                    self.rebind(false);
                    return State::Idle;
                }
                if event.name == "cancel" && event.pressed {
                    cancel.store(true, Ordering::SeqCst);
                    self.inner.log.event("cancel_requested", json!({}));
                } else if event.pressed {
                    self.inner
                        .log
                        .event("press_ignored_busy", json!({ "hotkey": event.name }));
                }
                State::Working(cancel)
            }
        }
    }

    fn start_recording(&self, event: HotkeyEvent) -> State {
        let inner = &self.inner;
        let action = "dictate";
        let mut run = Run::new(action, &event.name, event.at);
        let Some(api_key) = inner.api_key.read().unwrap().clone() else {
            inner.message("error", "Add your OpenAI API key in Duma's settings first.");
            inner.log.event(
                "run_blocked",
                json!({ "reason": "no_api_key", "action": action }),
            );
            return State::Idle;
        };
        let settings = inner.settings.read().unwrap().clone();

        // Mic first: it is the only thing the user is waiting on.
        let (audio_tx, mut audio_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<i16>>();
        let mic = match duma_platform::audio::start(
            settings.microphone.clone(),
            transcribe::SAMPLE_RATE,
            Box::new(move |chunk| {
                let _ = audio_tx.send(transcribe::to_pcm16(chunk));
            }),
        ) {
            Ok(mic) => mic,
            Err(error) => {
                inner.message("error", &format!("Couldn't open the microphone: {error}"));
                inner.log.event("run_failed", json!({ "run_id": run.run_id, "stage": "microphone", "error": error.to_string() }));
                return State::Idle;
            }
        };
        run.mark("mic_started");

        // Focus is a cross-process call; keep it off this thread.
        let focus = std::thread::spawn(duma_platform::focus);

        // Open the socket while the user talks; audio queues until it is ready.
        let config = settings.transcribe_config();
        let ui = inner.ui.clone();
        let key = api_key.clone();
        let transcript = inner.rt.spawn(async move {
            let connection = match Connection::open(&key, &config).await {
                Ok(connection) => connection,
                Err(record) => return record,
            };
            let partial = Arc::new(Mutex::new(String::new()));
            let session = connection.start(Box::new(move |delta| {
                let mut text = partial.lock().unwrap();
                text.push_str(delta);
                ui(UiEvent::Partial { text: text.clone() });
            }));
            while let Some(chunk) = audio_rx.recv().await {
                if !session.send_audio(&chunk) {
                    break;
                }
            }
            session.finish().await
        });
        let client = inner.client.clone();
        let warm_model = settings.cleanup.model.clone();
        inner
            .rt
            .spawn(async move { client.warm(&api_key, &warm_model).await });

        self.rebind(true);
        inner.ui(UiEvent::Listening {
            action: action.into(),
            hands_free: false,
        });
        State::Recording(Box::new(Recording {
            key: event.name,
            pressed_at: event.at,
            hands_free: false,
            run,
            mic,
            transcript,
            focus,
        }))
    }

    fn cancel_recording(&self, recording: Recording) {
        let mut run = recording.run;
        run.cancelled = true;
        recording.transcript.abort();
        if let Ok((samples, stats)) = recording.mic.stop() {
            run.recording = serde_json::to_value(&stats).ok();
            run.audio_file = self.inner.save_audio(&run.run_id, &samples);
        }
        run.mark("cancelled");
        self.inner.log_run(&run);
        self.inner.ui(UiEvent::Idle);
        self.rebind(false);
    }

    fn finish_recording(&self, recording: Recording, released_at: Instant) -> State {
        let mut run = recording.run;
        run.timings.insert(
            "key_released".into(),
            released_at.duration_since(recording.pressed_at).as_millis() as u64,
        );
        let (samples, stats) = match recording.mic.stop() {
            Ok(result) => result,
            Err(error) => {
                recording.transcript.abort();
                run.error = Some(format!("microphone: {error}"));
                self.inner.log_run(&run);
                self.inner
                    .message("error", &format!("Recording failed: {error}"));
                self.rebind(false);
                return State::Idle;
            }
        };
        run.mark("mic_stopped");
        run.recording = serde_json::to_value(&stats).ok();
        // Durable first: the audio is on disk before anything can fail.
        run.audio_file = self.inner.save_audio(&run.run_id, &samples);
        self.inner.log.event(
            "run_pending",
            json!({ "run_id": run.run_id, "audio_file": run.audio_file }),
        );
        self.inner.ui(UiEvent::Working {
            label: "Transcribing".into(),
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let job_cancel = cancel.clone();
        let engine = self.clone();
        let (transcript, focus) = (recording.transcript, recording.focus);
        std::thread::spawn(move || {
            engine.run_job(move |e| e.spoken_job(run, samples, transcript, focus, &job_cancel))
        });
        State::Working(cancel)
    }

    /// Runs a job, reports failures, and always returns the engine to idle.
    fn run_job(&self, job: impl FnOnce(&Engine) -> Result<()>) {
        if let Err(error) = job(self) {
            self.inner.message("error", &error.to_string());
        }
        let _ = self.events.send(HotkeyEvent {
            name: JOB_DONE.into(),
            pressed: true,
            at: Instant::now(),
        });
    }
}

// ---------------------------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------------------------

enum Target {
    Cursor,
    Selection(String),
}

impl Target {
    fn name(&self) -> &'static str {
        match self {
            Target::Cursor => "cursor",
            Target::Selection(_) => "selection",
        }
    }

    fn text(&self) -> Option<&str> {
        match self {
            Target::Cursor => None,
            Target::Selection(text) => Some(text),
        }
    }
}

impl Engine {
    fn spoken_job(
        &self,
        mut run: Run,
        samples: Vec<f32>,
        transcript: tokio::task::JoinHandle<Transcript>,
        focus: std::thread::JoinHandle<Focus>,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let inner = &self.inner;
        let settings = inner.settings.read().unwrap().clone();
        let api_key = inner.api_key.read().unwrap().clone().unwrap_or_default();

        let mut record = inner.rt.block_on(transcript).unwrap_or_default();
        run.mark("transcript_done");
        let mut spoken = record.text.trim().to_string();
        if record.error.is_some() && !record.too_short {
            inner.ui(UiEvent::Working {
                label: "Retrying transcription".into(),
            });
            let wav = wav_bytes(&samples);
            let prompt = (!settings.vocabulary.is_empty()).then(|| settings.vocabulary.join(", "));
            let fallback = inner.rt.block_on(inner.client.transcribe_wav(
                &api_key,
                &settings.fallback_transcription_model,
                wav,
                prompt,
            ));
            run.mark("fallback_transcript_done");
            if fallback.error.is_none() {
                spoken = fallback.text.trim().to_string();
            }
            run.fallback_transcript = Some(fallback);
        }
        record.text = record.text.trim().to_string();
        run.transcript = Some(record);

        let focus = focus.join().unwrap_or_default();
        run.mark("focus_ready");
        let excluded =
            settings.is_excluded(focus.app.app_name.as_deref(), focus.app.app_id.as_deref());
        self.note_focus(&mut run, &focus, excluded, &settings);

        if spoken.is_empty() {
            run.spoken_text = Some(String::new());
            run.error = run.transcript.as_ref().and_then(|t| t.error.clone());
            inner.log_run(&run);
            let message = if run.error.is_some() {
                "Transcription failed; the audio was saved."
            } else {
                "Didn't catch anything."
            };
            inner.message("info", message);
            return Ok(());
        }
        run.spoken_text = Some(spoken.clone());
        if cancel.load(Ordering::SeqCst) {
            run.cancelled = true;
            inner.log_run(&run);
            inner.ui(UiEvent::Idle);
            return Ok(());
        }

        let result = self.dictate(&mut run, &settings, &focus, &spoken, excluded, cancel);
        self.finish_run(run, result)
    }

    fn finish_run(&self, mut run: Run, result: Result<()>) -> Result<()> {
        run.mark("total");
        if let Err(error) = &result {
            run.error = Some(error.to_string());
        }
        self.inner.log_run(&run);
        if result.is_ok() && run.inserted {
            self.inner.ui(UiEvent::Done {
                action: run.action.clone(),
                text: run.output_text.clone().unwrap_or_default(),
                ms: run.elapsed_ms(),
            });
        } else if result.is_ok() || run.cancelled {
            self.inner.ui(UiEvent::Idle);
        }
        result
    }

    fn note_focus(&self, run: &mut Run, focus: &Focus, excluded: bool, settings: &Settings) {
        run.app = Some(focus.app.clone());
        run.field = Some(focus.info.clone());
        run.excluded_app = excluded;
        if !excluded && let Some(text) = &focus.state.text {
            let (before, selected, after) = text::context_around(
                text,
                focus.state.selection,
                settings.capture.log_context_chars,
            );
            run.field_context = Some(json!({
                "before": before, "selected": selected, "after": after,
                "selection_utf16": focus.state.selection, "field_len_utf16": text::utf16_len(text),
            }));
        }
    }

    fn prompt_context(&self, focus: &Focus, excluded: bool, settings: &Settings) -> PromptContext {
        let before_cursor = (!excluded && settings.capture.model_context_chars > 0)
            .then_some(focus.state.text.as_deref())
            .flatten()
            .map(|t| {
                text::context_around(
                    t,
                    focus.state.selection,
                    settings.capture.model_context_chars,
                )
                .0
            });
        PromptContext {
            app_name: focus.app.app_name.clone(),
            window_title: (!excluded)
                .then(|| focus.app.window_title.clone())
                .flatten(),
            before_cursor,
            vocabulary: settings.vocabulary.clone(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dictate(
        &self,
        run: &mut Run,
        settings: &Settings,
        focus: &Focus,
        spoken: &str,
        excluded: bool,
        cancel: &AtomicBool,
    ) -> Result<()> {
        run.target = Some("cursor".into());
        let words = spoken.split_whitespace().count();
        let mut output =
            if settings.rules_only_max_words > 0 && words <= settings.rules_only_max_words {
                run.guard = Some("rules_only".into());
                text::rules_cleanup(spoken)
            } else {
                self.inner.ui(UiEvent::Working {
                    label: "Cleaning up".into(),
                });
                let context = self.prompt_context(focus, excluded, settings);
                let (instructions, input) = prompts::dictation(settings, spoken, &context);
                let outcome = self.call_model(
                    run,
                    "dictation_cleanup",
                    &settings.cleanup,
                    &instructions,
                    input,
                    settings,
                );
                match outcome {
                    Some(cleaned) => {
                        let cleaned = text::strip_wrapping(&cleaned, spoken);
                        match text::dictation_guard(spoken, &cleaned) {
                            Ok(()) => cleaned,
                            Err(reason) => {
                                run.guard = Some(format!("rejected: {reason}"));
                                text::rules_cleanup(spoken)
                            }
                        }
                    }
                    None => {
                        run.guard = Some("model_failed: raw transcript".into());
                        text::rules_cleanup(spoken)
                    }
                }
            };
        if !excluded {
            let before = focus
                .state
                .text
                .as_deref()
                .map(|t| text::context_around(t, focus.state.selection, 1).0);
            output = text::join_with_before(before.as_deref(), &output);
        }
        if cancel.load(Ordering::SeqCst) {
            run.cancelled = true;
            return Ok(());
        }
        run.output_text = Some(output.clone());
        self.deliver(run, focus, &Target::Cursor, &output)?;
        Ok(())
    }

    /// Preset and paste-last: no recording.
    fn direct_action(&self, name: &str, at: Instant, cancel: &AtomicBool) -> Result<()> {
        let inner = &self.inner;
        let settings = inner.settings.read().unwrap().clone();
        let mut run = Run::new(name, name, at);
        let result = (|| -> Result<()> {
            if name == "paste_last" {
                let text = inner
                    .last_result
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(|| anyhow!("Nothing to paste yet."))?;
                let focus = duma_platform::focus();
                run.app = Some(focus.app.clone());
                run.output_text = Some(text.clone());
                return self.deliver(&mut run, &focus, &Target::Cursor, &text);
            }
            let focus = duma_platform::focus();
            run.mark("focus_ready");
            let excluded =
                settings.is_excluded(focus.app.app_name.as_deref(), focus.app.app_id.as_deref());
            self.note_focus(&mut run, &focus, excluded, &settings);

            let preset_id = name.trim_start_matches("preset:");
            let preset = settings
                .presets
                .iter()
                .find(|p| p.id == preset_id)
                .cloned()
                .ok_or_else(|| anyhow!("Unknown preset {preset_id}"))?;
            let target = self.selection_target(&focus, excluded)?;
            self.run_preset(&mut run, &settings, &focus, &preset, target, cancel)
        })();
        self.finish_run(run, result)
    }

    /// The selection (via accessibility, else the clipboard where safe).
    fn selection_target(&self, focus: &Focus, excluded: bool) -> Result<Target> {
        if let Some(selection) = focus.state.selected_text.clone().filter(|s| !s.is_empty()) {
            return Ok(Target::Selection(selection));
        }
        let field_unreadable = focus.state.text.is_none();
        let app = format!(
            "{} {}",
            focus.app.app_name.as_deref().unwrap_or(""),
            focus.app.app_id.as_deref().unwrap_or("")
        )
        .to_lowercase();
        let terminal = TERMINALS.iter().any(|t| app.contains(t));
        if field_unreadable
            && !terminal
            && !excluded
            && let Some(selection) = duma_platform::capture_selection_via_clipboard()?
        {
            return Ok(Target::Selection(selection));
        }
        bail!("Select some text first.")
    }

    #[allow(clippy::too_many_arguments)]
    fn run_preset(
        &self,
        run: &mut Run,
        settings: &Settings,
        focus: &Focus,
        preset: &Preset,
        target: Target,
        cancel: &AtomicBool,
    ) -> Result<()> {
        run.target = Some(target.name().into());
        let source = target.text().unwrap_or_default().to_string();
        self.inner.ui(UiEvent::Working {
            label: preset.name.clone(),
        });
        let (instructions, input) = prompts::preset(preset, &source);
        let model = ModelSettings {
            model: preset.model.clone().unwrap_or(settings.edit.model.clone()),
            ..settings.edit.clone()
        };
        let output = self
            .call_model(
                run,
                &format!("preset:{}", preset.id),
                &model,
                &instructions,
                input,
                settings,
            )
            .map(|o| text::strip_wrapping(&o, &source))
            .ok_or_else(|| anyhow!("{} failed; nothing was changed.", preset.name))?;
        if cancel.load(Ordering::SeqCst) {
            run.cancelled = true;
            return Ok(());
        }
        run.output_text = Some(output.clone());
        if output == source {
            self.inner
                .message("info", &format!("{}: no changes needed.", preset.name));
            return Ok(());
        }
        self.deliver(run, focus, &target, &output)?;
        Ok(())
    }

    /// Calls a model and records the call. Returns the text, or `None` on failure.
    fn call_model(
        &self,
        run: &mut Run,
        purpose: &str,
        model: &ModelSettings,
        instructions: &str,
        input: String,
        settings: &Settings,
    ) -> Option<String> {
        let api_key = self
            .inner
            .api_key
            .read()
            .unwrap()
            .clone()
            .unwrap_or_default();
        let request = ResponseRequest {
            model: model.model.clone(),
            instructions: instructions.to_string(),
            input,
            reasoning_effort: model.reasoning_effort.clone(),
            verbosity: model.verbosity.clone(),
            service_tier: None,
            store: settings.openai_store,
            timeout_ms: model.timeout_ms,
        };
        run.mark(&format!("{purpose}_sent"));
        let outcome = self
            .inner
            .rt
            .block_on(self.inner.client.create(&api_key, &request));
        run.mark(&format!("{purpose}_done"));
        let text = outcome.error.is_none().then(|| outcome.text.clone());
        run.model_calls.push(ModelCall {
            purpose: purpose.into(),
            prompt_hash: prompts::hash(instructions),
            outcome,
        });
        text
    }

    /// Puts `output` into the target field with the paste guards.
    fn deliver(&self, run: &mut Run, focus: &Focus, target: &Target, output: &str) -> Result<()> {
        let inner = &self.inner;
        *inner.last_result.lock().unwrap() = Some(output.to_string());
        let now = duma_platform::focus();
        run.focus_at_paste = Some(now.app.clone());
        if now.app.is_elevated {
            duma_platform::set_clipboard_text(output)?;
            bail!(
                "This app runs as administrator, so Duma can't type into it. The text is on your clipboard."
            );
        }
        if now.info.is_secure {
            bail!("The focused field is a password field; Duma won't paste there.");
        }
        let field = match target {
            Target::Cursor => now.field.clone(),
            Target::Selection(_) => {
                let original = focus.field.clone();
                if !original.as_ref().is_some_and(FieldHandle::is_focused) {
                    bail!(
                        "The field changed before the result was ready. Press paste-last to insert it."
                    );
                }
                original
            }
        };
        run.mark("paste_started");
        let report = duma_platform::insert_text(output, field.as_ref())?;
        run.mark("paste_sent");
        if let Some(observed) = report.paste_observed_ms {
            run.timings.insert(
                "paste_observed".into(),
                run.timings["paste_started"] + observed,
            );
        }
        run.insert = Some(report);
        run.inserted = true;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Inner helpers
// ---------------------------------------------------------------------------------------------

impl Inner {
    fn ui(&self, event: UiEvent) {
        (self.ui)(event);
    }

    fn message(&self, level: &str, text: &str) {
        self.ui(UiEvent::Message {
            level: level.into(),
            text: text.into(),
        });
    }

    fn log_run(&self, run: &Run) {
        let mut value = serde_json::to_value(run).unwrap_or(Value::Null);
        if let Value::Object(map) = &mut value {
            map.insert("settings".into(), json!(self.settings_snapshot()));
        }
        self.log.event("run_completed", value);
    }

    fn settings_snapshot(&self) -> Value {
        let settings = self.settings.read().unwrap();
        json!({
            "transcription": settings.transcription,
            "cleanup": settings.cleanup,
            "edit": settings.edit,
            "dictation_prompt_hash": prompts::hash(&settings.dictation_prompt),
            "vocabulary_size": settings.vocabulary.len(),
            "openai_store": settings.openai_store,
        })
    }

    fn save_audio(&self, run_id: &str, samples: &[f32]) -> Option<String> {
        if !self.settings.read().unwrap().capture.save_audio || samples.is_empty() {
            return None;
        }
        let path = self.paths.audio().join(format!("{run_id}.wav"));
        std::fs::write(&path, wav_bytes(samples)).ok()?;
        Some(path.to_string_lossy().into_owned())
    }
}

fn wav_bytes(samples: &[f32]) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: transcribe::SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = std::io::Cursor::new(Vec::new());
    if let Ok(mut writer) = hound::WavWriter::new(&mut cursor, spec) {
        for sample in transcribe::to_pcm16(samples) {
            let _ = writer.write_sample(sample);
        }
        let _ = writer.finalize();
    }
    cursor.into_inner()
}

// ---------------------------------------------------------------------------------------------
// Public API for the UI
// ---------------------------------------------------------------------------------------------

#[derive(Serialize)]
pub struct Status {
    pub api_key: Option<String>,
    pub accessibility_trusted: bool,
    pub data_dir: String,
    pub logs_dir: String,
    pub channel: &'static str,
    pub version: &'static str,
}

impl Engine {
    pub fn settings(&self) -> Settings {
        self.inner.settings.read().unwrap().clone()
    }

    pub fn set_settings(&self, settings: Settings) -> Result<()> {
        settings.save(&self.inner.paths.settings())?;
        *self.inner.settings.write().unwrap() = settings;
        self.inner.log.event(
            "settings_changed",
            json!({ "settings": self.inner.settings_snapshot() }),
        );
        self.rebind(false);
        Ok(())
    }

    pub fn set_api_key(&self, key: &str) -> Result<()> {
        crate::secrets::set_api_key(key)?;
        let key = key.trim();
        *self.inner.api_key.write().unwrap() = (!key.is_empty()).then(|| key.to_string());
        self.inner
            .log
            .event("api_key_changed", json!({ "set": !key.is_empty() }));
        Ok(())
    }

    pub fn status(&self) -> Status {
        Status {
            api_key: self
                .inner
                .api_key
                .read()
                .unwrap()
                .as_deref()
                .map(crate::secrets::masked),
            accessibility_trusted: duma_platform::accessibility_trusted(),
            data_dir: self.inner.paths.root.to_string_lossy().into_owned(),
            logs_dir: self.inner.paths.logs().to_string_lossy().into_owned(),
            channel: Channel::current().as_str(),
            version: crate::APP_VERSION,
        }
    }

    pub fn log_event(&self, event: &str, data: Value) {
        self.inner.log.event(event, data);
    }

    /// Sends a synthetic hotkey event (used by the UI's buttons and by tests).
    pub fn press(&self, name: &str, pressed: bool) {
        let _ = self.events.send(HotkeyEvent {
            name: name.into(),
            pressed,
            at: Instant::now(),
        });
    }
}
