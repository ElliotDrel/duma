//! One owner handles both hotkeys and UI commands, including while a job is pending.
mod job;
mod ports;
#[cfg(test)]
mod tests;

use std::sync::{Arc, mpsc};
use std::time::Instant;

use anyhow::{Context, Result};
use duma_openai::responses::KeyCheck;
use duma_platform::hotkeys::{HotkeyEvent, Hotkeys};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    oneshot,
};

use crate::log::EventLog;
use crate::paths::{Channel, Paths};
use crate::settings::Settings;
use job::Job;
use ports::{Native, Ports};

/// Logical shortcuts. Only the platform adapter deals with names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Dictate,
    SpellCheck,
    PasteLast,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Idle,
    Active,
}

const DICTATE: &str = "dictate";
const SPELL_CHECK: &str = "spell_check";
const PASTE_LAST: &str = "paste_last";
const CANCEL: &str = "cancel";

impl crate::settings::Hotkeys {
    pub(crate) fn bindings(&self, mode: Mode) -> Vec<(String, String)> {
        let mut bindings = vec![
            (DICTATE.into(), self.dictate.clone()),
            (SPELL_CHECK.into(), self.spell_check.clone()),
            (PASTE_LAST.into(), self.paste_last.clone()),
        ];
        if mode == Mode::Active {
            bindings.push((CANCEL.into(), self.cancel.clone()));
        }
        bindings
    }
}

/// Route key presses to global actions or to the focused shortcut field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutMode {
    Global,
    Record,
}

enum Event {
    Press(Action, Instant),
    Release(Action, Instant),
    RecordShortcut(ShortcutMode, mpsc::Sender<Result<()>>),
    Settings(mpsc::Sender<Settings>),
    Configure(Settings, mpsc::Sender<Result<()>>),
    CheckKey(String, mpsc::Sender<KeyCheck>),
    Key(String, mpsc::Sender<Result<()>>),
    Status(mpsc::Sender<Status>),
}

impl Event {
    fn hotkey(event: &HotkeyEvent) -> Option<Self> {
        let action = match event.name.as_str() {
            DICTATE => Action::Dictate,
            SPELL_CHECK => Action::SpellCheck,
            PASTE_LAST => Action::PasteLast,
            CANCEL => Action::Cancel,
            _ => return None,
        };
        Some(if event.pressed {
            Self::Press(action, event.at)
        } else {
            Self::Release(action, event.at)
        })
    }
}

/// What the overlay and main window show.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UiEvent {
    ShowSettings,
    Listening,
    Working {
        label: &'static str,
    },
    Done {
        text: String,
        ms: u128,
        paste_outcome: duma_platform::PasteOutcome,
    },
    Message {
        level: Level,
        text: String,
    },
    Idle,
}

impl UiEvent {
    fn message(level: Level, text: impl Into<String>) -> Self {
        Self::Message {
            level,
            text: text.into(),
        }
    }
}

/// Severity of a user-facing message.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Warning,
    Error,
}

pub type UiSink = Arc<dyn Fn(UiEvent) + Send + Sync>;

/// Public readiness information. The key is masked before leaving the engine.
#[derive(Debug, Serialize)]
pub struct Status {
    pub api_key: Option<String>,
    pub settings_warning: Option<String>,
    pub accessibility_trusted: bool,
    pub listener_running: bool,
    pub shortcut_errors: Vec<(String, String)>,
    /// A dictation, spell check or paste is in progress.
    pub busy: bool,
    pub data_dir: String,
    pub logs_dir: String,
    pub channel: Channel,
    pub version: &'static str,
}

/// Smoke checks exercise initialization without reading credentials or intercepting keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Startup {
    Normal,
    Smoke,
}

/// The same recovery advice applies to a test recording and a dictation.
pub fn microphone_message(error: &str) -> &'static str {
    let error = error.to_ascii_lowercase();
    if error.contains("denied") || error.contains("permission") {
        "Microphone access is off, so allow Duma in system privacy settings."
    } else if error.contains("no input received") || error.contains("never delivered audio") {
        "No audio arrived, so check your microphone and try again."
    } else if error.contains("silent") {
        "The microphone was silent, so unmute it or speak during the test."
    } else if error.contains("in use") {
        "The microphone is busy, so close other recording apps and retry."
    } else {
        "Duma couldn’t open the microphone, so connect one or choose another in Settings."
    }
}

/// Handle to the engine thread.
#[derive(Clone, Debug)]
pub struct Engine {
    events: UnboundedSender<Event>,
    log: EventLog,
}

#[derive(Clone)]
struct State {
    paths: Paths,
    settings: Settings,
    settings_warning: Option<String>,
    key: Option<String>,
    shortcut_errors: Vec<(String, String)>,
    shortcut_mode: ShortcutMode,
    ui: UiSink,
    log: EventLog,
}

impl Engine {
    /// Starts hotkeys and the engine on its own runtime.
    pub fn start(paths: Paths, ui: UiSink, startup: Startup) -> Result<Self> {
        duma_openai::install_crypto_provider();
        Self::spawn(paths, ui, startup, |events, ui| {
            let client =
                duma_openai::responses::ResponsesClient::new().context("creating HTTP client")?;
            if startup == Startup::Smoke {
                return Ok(Native {
                    hotkeys: None,
                    client,
                });
            }
            let (tx, rx) = mpsc::channel();
            let hotkeys = Hotkeys::start(tx)
                .inspect_err(|e| {
                    log::error!("starting shortcuts: {e}");
                    ui(UiEvent::message(
                        Level::Error,
                        "Shortcuts are off. Restart Duma from Settings.",
                    ));
                })
                .ok();
            let weak = events.downgrade();
            std::thread::Builder::new()
                .name("duma-keys".into())
                .spawn(move || {
                    for event in rx.into_iter().filter_map(|event| Event::hotkey(&event)) {
                        let Some(events) = weak.upgrade() else { break };
                        if events.send(event).is_err() {
                            break;
                        }
                    }
                })?;
            Ok(Native { hotkeys, client })
        })
    }

    fn spawn<P: Ports>(
        paths: Paths,
        ui: UiSink,
        startup: Startup,
        connect: impl FnOnce(&UnboundedSender<Event>, &UiSink) -> Result<P>,
    ) -> Result<Self> {
        paths.ensure()?;
        let log = EventLog::open(paths.logs(), Channel::current()).context("starting event log")?;
        // Warnings and errors from every crate go to the same file as the run records.
        if log::set_boxed_logger(Box::new(log.clone())).is_ok() {
            log::set_max_level(log::LevelFilter::Warn);
        }
        let (settings, settings_warning) = match Settings::load(&paths.settings()) {
            Ok(settings) => (settings, None),
            Err(error) => (
                Settings::default(),
                Some(format!("Using temporary defaults. {error}")),
            ),
        };
        let (events, rx) = unbounded_channel();
        let ports = connect(&events, &ui)?;
        let state = State {
            paths,
            settings,
            settings_warning,
            shortcut_errors: Vec::new(),
            shortcut_mode: ShortcutMode::Global,
            key: if startup == Startup::Normal {
                ports.key()
            } else {
                None
            },
            ui,
            log: log.clone(),
        };
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("duma-net")
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("duma-engine".into())
            .spawn(move || rt.block_on(state.run(rx, ports)))?;
        Ok(Self { events, log })
    }

    fn request<T>(&self, event: impl FnOnce(mpsc::Sender<T>) -> Event) -> Result<T> {
        let (tx, rx) = mpsc::channel();
        self.events
            .send(event(tx))
            .map_err(|_| anyhow::anyhow!("Duma engine is unavailable"))?;
        rx.recv().context("Duma engine stopped before replying")
    }

    /// Current saved preferences.
    pub fn settings(&self) -> Result<Settings> {
        self.request(Event::Settings)
    }
    /// Saves and applies preferences.
    pub fn set_settings(&self, settings: Settings) -> Result<()> {
        self.request(|reply| Event::Configure(settings, reply))?
    }
    /// Verifies a replacement before overwriting the stored key. Empty clears it.
    pub fn set_api_key(&self, key: &str) -> Result<&'static str> {
        let key = key.trim();
        let message = if key.is_empty() {
            "Key removed"
        } else {
            match self.request(|reply| Event::CheckKey(key.to_owned(), reply))? {
                KeyCheck::Accepted => "Key works",
                KeyCheck::Rejected => anyhow::bail!("OpenAI rejected this key"),
                KeyCheck::Unavailable => "Key saved, but Duma couldn’t check it with OpenAI.",
            }
        };
        self.request(|reply| Event::Key(key.to_owned(), reply))??;
        Ok(message)
    }
    /// Temporarily release registered keys so the Settings window can record them.
    pub fn set_shortcut_mode(&self, mode: ShortcutMode) -> Result<()> {
        self.request(|reply| Event::RecordShortcut(mode, reply))?
    }

    /// Reports readiness to the shell.
    pub fn status(&self) -> Result<Status> {
        self.request(Event::Status)
    }
    /// Records a shell event alongside runs.
    pub fn log_event(&self, event: &str, data: Value) {
        self.log.event(event, data);
    }
}

impl State {
    fn bind(&mut self, ports: &impl Ports, mode: Mode) {
        let mut valid = Vec::new();
        let mut failed = Vec::new();
        for (name, binding) in self.settings.hotkeys.bindings(Mode::Active) {
            if let Err(reason) = duma_platform::hotkeys::validate(&binding, &valid) {
                failed.push((name, reason.into()));
            } else if name != CANCEL || mode == Mode::Active {
                valid.push((name, binding));
            }
        }
        if self.shortcut_mode == ShortcutMode::Global {
            failed.extend(ports.bind(&valid));
        }
        if !failed.is_empty() && failed != self.shortcut_errors {
            self.log.event("hotkeys_failed", json!({"failed":failed}));
        }
        self.shortcut_errors = failed;
    }

    fn command(&mut self, event: Event, ports: &impl Ports, mode: Mode) {
        match event {
            Event::RecordShortcut(next, reply) => {
                if next == ShortcutMode::Record && mode == Mode::Active {
                    let _ = reply.send(Err(anyhow::anyhow!("Finish the current run first.")));
                    return;
                }
                self.shortcut_mode = next;
                if next == ShortcutMode::Record {
                    ports.bind(&[]);
                } else {
                    self.bind(ports, mode);
                }
                let _ = reply.send(Ok(()));
            }
            Event::Settings(reply) => {
                let _ = reply.send(self.settings.clone());
            }
            Event::Status(reply) => {
                let _ = reply.send(Status {
                    settings_warning: self.settings_warning.clone(),
                    api_key: self.key.as_deref().map(crate::secrets::masked),
                    accessibility_trusted: ports.trusted(),
                    listener_running: ports.running(),
                    shortcut_errors: self.shortcut_errors.clone(),
                    busy: mode == Mode::Active,
                    data_dir: self.paths.root.display().to_string(),
                    logs_dir: self.paths.logs().display().to_string(),
                    channel: Channel::current(),
                    version: crate::APP_VERSION,
                });
            }
            Event::Configure(settings, reply) => {
                let result = settings.save(&self.paths.settings()).map(|()| {
                    self.settings = settings;
                    self.settings_warning = None;
                    self.log
                        .event("settings_changed", json!({"settings":self.settings}));
                    self.bind(ports, mode);
                });
                let _ = reply.send(result);
            }
            Event::CheckKey(key, reply) => {
                let client = ports.clone();
                tokio::spawn(async move {
                    let _ = reply.send(client.check_key(&key).await);
                });
            }
            Event::Key(key, reply) => {
                let result = ports.store_key(&key).map(|()| {
                    self.key = (!key.is_empty()).then_some(key);
                    self.log
                        .event("api_key_changed", json!({"set":self.key.is_some()}));
                });
                let _ = reply.send(result);
            }
            Event::Press(..) | Event::Release(..) => {}
        }
    }

    async fn run(mut self, mut rx: UnboundedReceiver<Event>, ports: impl Ports) {
        self.bind(&ports, Mode::Idle);
        self.log.event(
            "engine_started",
            json!({
                "data_dir": self.paths.root, "api_key_set": self.key.is_some(),
                "accessibility_trusted": ports.trusted(),
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
            }),
        );
        let mut idle_since = None;
        let mut last: Option<String> = None;
        while let Some(event) = rx.recv().await {
            let Event::Press(action, at) = event else {
                self.command(event, &ports, Mode::Idle);
                continue;
            };
            // Delivery blocks this loop for up to a few seconds. A press made during it queued
            // up behind the run and must not start a second one afterwards.
            if self.shortcut_mode == ShortcutMode::Record
                || action == Action::Cancel
                || idle_since.is_some_and(|idle| at < idle)
            {
                continue;
            }
            self.bind(&ports, Mode::Active);
            let mut job = Job::new(at, &self, ports.clone());
            let (stop, release) = oneshot::channel();
            let mut stop = (action == Action::Dictate).then_some(stop);
            let result = {
                let work = job.prepare(action, release, last.as_deref());
                tokio::pin!(work);
                loop {
                    tokio::select! {
                        biased;
                        event = rx.recv() => match event {
                            Some(Event::Press(Action::Cancel, _)) => {
                                if let Some(tx) = stop.take() {
                                    // Recording cancellation still stops the device and keeps the WAV.
                                    let _ = tx.send(None);
                                    let _ = work.await;
                                }
                                break None;
                            }
                            Some(Event::Release(Action::Dictate, at)) => {
                                if let Some(tx) = stop.take() { let _ = tx.send(Some(at)); }
                            }
                            Some(event) => self.command(event, &ports, Mode::Active),
                            None => return,
                        },
                        result = &mut work => break Some(result),
                    }
                }
            };
            self.bind(&ports, Mode::Idle);
            let shown = job.finish(action, result, &self.settings, &mut last);
            idle_since = Some(Instant::now());
            (self.ui)(shown);
        }
    }
}
