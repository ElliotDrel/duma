//! One owner handles both hotkeys and UI commands, including while a job is pending.
mod choice;
mod job;
mod ports;
mod protected;
mod recording;
mod selection;
pub use choice::{FormattingChoice, answer_formatting};
#[cfg(test)]
mod tests;

use futures_util::{StreamExt, stream::FuturesUnordered};
use std::collections::HashMap;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use crate::backend::{self, Backend, Http, Session};
use anyhow::{Context, Result};
use duma_platform::hotkeys::HotkeyEvent;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::{
    OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock,
    mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel},
    oneshot, watch,
};

use crate::log::EventLog;
use crate::paths::{Channel, Paths};
use crate::settings::Settings;
use job::Job;
use ports::{Native, Ports};

/// An unfinished local run must not be promoted by a later download.
pub(crate) fn unresolved(paths: &Paths, id: uuid::Uuid) -> bool {
    !matches!(job::pending_result(paths, id).try_exists(), Ok(false))
        || !matches!(recording::marker(paths, id).try_exists(), Ok(false))
}

pub(crate) fn has_placeholders(text: &str) -> bool {
    text.contains(protected::PREFIX)
}

/// Logical shortcuts. Only the platform adapter deals with names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Dictate,
    SpellCheck,
    SolveMath,
    PasteLast,
    PasteRaw,
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Idle,
    Active,
}

// Reserve capacity up front. Speech starts immediately, but independent
// requests cannot multiply into unbounded jobs or provider calls.
const MAX_PENDING: usize = 24;
const MAX_POLISH: usize = 4;

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::SpellCheck => "Spell check",
            Self::SolveMath => "Math",
            Self::Dictate => "Dictation",
            Self::PasteLast => "Paste last",
            Self::PasteRaw => "Paste raw",
            Self::Cancel => "Cancel",
        }
    }

    fn selection(self) -> bool {
        matches!(self, Self::SpellCheck | Self::SolveMath)
    }
}

const DICTATE: &str = "dictate";
const SOLVE_MATH: &str = "solve_math";
const SPELL_CHECK: &str = "spell_check";
const PASTE_LAST: &str = "paste_last";
const PASTE_RAW: &str = "paste_raw";
const CANCEL: &str = "cancel";
const TAP_WINDOW: Duration = Duration::from_millis(500);
const HANDS_FREE_LIMIT: Duration = Duration::from_mins(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recording {
    Held,
    AwaitingSecondTap,
    HandsFree,
    Stopped(Option<Instant>),
}

impl Recording {
    fn deadline(self, at: Instant) -> Option<Instant> {
        match self {
            Self::AwaitingSecondTap => Some(at + TAP_WINDOW),
            Self::HandsFree => Some(at + HANDS_FREE_LIMIT),
            _ => None,
        }
    }

    fn transition(self, event: &Event, start: Instant, binding: &str) -> Option<Self> {
        let tap_end = start + TAP_WINDOW;
        match (self, event) {
            (Self::Held, Event::Release(Action::Dictate, at)) => {
                Some(if binding == "Fn" && *at < tap_end {
                    Self::AwaitingSecondTap
                } else {
                    Self::Stopped(Some(*at))
                })
            }
            (Self::AwaitingSecondTap, Event::Press(Action::Dictate, at)) if *at < tap_end => {
                Some(Self::HandsFree)
            }
            (Self::Held, Event::Latch | Event::HandsFree(_)) => Some(Self::HandsFree),
            (Self::HandsFree, Event::Press(Action::Dictate, at) | Event::HandsFree(at)) => {
                Some(Self::Stopped((*at >= tap_end).then_some(*at)))
            }
            _ => None,
        }
    }
}

impl crate::settings::Hotkeys {
    #[cfg(target_os = "macos")]
    fn uses_shifted_paste(&self) -> bool {
        // The shortcut recorder and the default use different modifier orders.
        matches!(
            self.paste_raw.as_str(),
            "Cmd+Ctrl+Shift+V" | "Ctrl+Shift+Cmd+V"
        )
    }

    #[cfg(target_os = "macos")]
    fn wispr_conflict(&self, config: &Value) -> Option<String> {
        let bindings = config.pointer("/prefs/user/shortcuts")?.as_object()?;
        let voice = self.dictate == "Fn"
            && bindings
                .keys()
                .any(|key| key.split('+').any(|code| code == "63") || key == "47+49+61");
        let spelling = matches!(self.spell_check.as_str(), "Cmd+Alt+U" | "Alt+Cmd+U")
            && ["32+55+58", "32+54+58", "32+55+61", "32+54+61"]
                .iter()
                .any(|key| bindings.contains_key(*key));
        let math = matches!(self.solve_math.as_str(), "Cmd+Alt+M" | "Alt+Cmd+M")
            && ["46+55+58", "46+54+58", "46+55+61", "46+54+61"]
                .iter()
                .any(|key| bindings.contains_key(*key));
        // Flow sorts key codes as strings. Command is 55/54, Control is 59/62 and V is 9.
        let paste = matches!(self.paste_last.as_str(), "Cmd+Ctrl+V" | "Ctrl+Cmd+V")
            && ["55+59+9", "54+59+9", "55+62+9", "54+62+9"]
                .iter()
                .any(|key| bindings.contains_key(*key));
        // Shift is 56/60, with either left or right Command and Control.
        let raw = self.uses_shifted_paste()
            && [
                "54+56+59+9",
                "54+56+62+9",
                "54+59+60+9",
                "54+60+62+9",
                "55+56+59+9",
                "55+56+62+9",
                "55+59+60+9",
                "55+60+62+9",
            ]
            .iter()
            .any(|key| bindings.contains_key(*key));
        let conflicts: Vec<_> = [
            voice.then_some("dictation"),
            spelling.then_some("⌘⌥U"),
            math.then_some("⌘⌥M"),
            paste.then_some("⌘⌃V"),
            raw.then_some("⌘⌃⇧V"),
        ]
        .into_iter()
        .flatten()
        .collect();
        match conflicts.as_slice() {
            [] => None,
            ["dictation"] => Some("a dictation shortcut".into()),
            [one] => Some((*one).to_owned()),
            [others @ .., last] => Some(format!("{} and {last}", others.join(", "))),
        }
    }

    pub(crate) fn bindings(&self, mode: Mode) -> Vec<(String, String)> {
        [
            (DICTATE, &self.dictate),
            (SPELL_CHECK, &self.spell_check),
            (PASTE_LAST, &self.paste_last),
            (SOLVE_MATH, &self.solve_math),
            (PASTE_RAW, &self.paste_raw),
            (CANCEL, &self.cancel),
        ]
        .into_iter()
        .filter(|(name, key)| !key.is_empty() && (*name != CANCEL || mode == Mode::Active))
        .map(|(name, key)| (name.to_owned(), key.clone()))
        .collect()
    }
}

/// Route key presses to global actions or to the focused shortcut field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutMode {
    Global,
    Record,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetryMode {
    Full,
    Polish,
    SpellCheck,
}

enum Event {
    Scoped(uuid::Uuid, Box<Event>),
    Profile(mpsc::Sender<Result<Profile>>),
    Press(Action, Instant),
    Release(Action, Instant),
    HandsFree(Instant),
    Latch,
    RecordShortcut(ShortcutMode, mpsc::Sender<Result<()>>),
    Settings(mpsc::Sender<Settings>),
    Retry(uuid::Uuid, RetryMode, oneshot::Sender<Result<uuid::Uuid>>),
    SpellInputs(
        Vec<uuid::Uuid>,
        oneshot::Sender<Result<HashMap<String, String>>>,
    ),
    Configure(Settings, [bool; 2], mpsc::Sender<Result<()>>),
    Account(Option<(String, String)>, oneshot::Sender<Result<()>>),
    SettingsBlurred,
    ReserveRestart(Duration, mpsc::Sender<Option<OwnedRwLockWriteGuard<()>>>),
    Status(mpsc::Sender<Status>),
}

impl Event {
    fn hotkey(event: &HotkeyEvent) -> Option<Self> {
        let action = match event.name.as_str() {
            "hands_free" if event.pressed => return Some(Self::HandsFree(event.at)),
            "latch" if event.pressed => return Some(Self::Latch),
            DICTATE => Action::Dictate,
            SPELL_CHECK => Action::SpellCheck,
            SOLVE_MATH => Action::SolveMath,
            PASTE_LAST => Action::PasteLast,
            PASTE_RAW => Action::PasteRaw,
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
    AccountChanged,
    Synced,
    Formatting {
        run_id: uuid::Uuid,
        open: bool,
    },
    ShowSettings,
    Listening,
    HandsFree,
    Level {
        peak: f32,
    },
    Working {
        label: &'static str,
    },
    Done {
        action: &'static str,
        run_id: Option<uuid::Uuid>,
        paste_outcome: duma_platform::PasteOutcome,
    },
    Message {
        level: Level,
        text: String,
    },
    /// A completed secondary result keeps its own feedback target.
    Secondary {
        run_id: Option<uuid::Uuid>,
        working: bool,
        label: String,
        level: Level,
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

    // The foreground result may clear a secondary notice before it can be
    // read. Keep actionable warnings intact when the queue returns to idle.
    fn remember_warning(&self, missed: &mut Option<String>) {
        match self {
            Self::Message {
                level: Level::Warning,
                text,
            } => *missed = Some(text.clone()),
            Self::Message {
                level: Level::Error,
                ..
            } if missed.is_none() => {
                *missed = Some(
                    "An earlier action had a problem. Check History for saved results.".into(),
                );
            }
            _ => {}
        }
    }

    fn secondary(self, name: &str) -> Self {
        let run_id = match &self {
            Self::Done { run_id, .. } => *run_id,
            _ => None,
        };
        let working = matches!(self, Self::Working { .. });
        let (label, level) = match self {
            Self::Working { label } => (label.to_owned(), Level::Info),
            // Only a verified replacement may claim the paste happened.
            Self::Done {
                action,
                paste_outcome,
                ..
            } => {
                let confirmed = matches!(paste_outcome, duma_platform::PasteOutcome::Confirmed);
                let label = if run_id.is_some() {
                    let delivery = if confirmed { "pasted" } else { "sent" };
                    format!("{action} {delivery}")
                } else {
                    let delivery = if confirmed { "Pasted" } else { "Paste sent" };
                    format!("{action} · {delivery}")
                };
                (label, Level::Info)
            }
            Self::Message { level, text } => (text, level),
            Self::Idle => (format!("{name} cancelled"), Level::Info),
            other => return other,
        };
        Self::Secondary {
            run_id,
            label,
            level,
            working,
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

/// Public readiness information.
#[derive(Debug, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent readiness flags for Settings"
)]
pub struct Status {
    pub epoch: uuid::Uuid,
    pub signed_in: bool,
    pub email: Option<String>,
    pub sync_pending: bool,
    pub settings_warning: Option<String>,
    pub accessibility_trusted: bool,
    pub listener_running: bool,
    pub shortcut_errors: Vec<(String, String)>,
    pub missing_shortcuts: Vec<&'static str>,
    pub default_hotkeys: crate::settings::Hotkeys,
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
    if error.contains("keyboard shortcuts disconnected") {
        "Keyboard shortcuts disconnected. Recording stopped."
    } else if error.contains("released before microphone ready") {
        "The mic was still starting. Hold the shortcut until you see Listening, then speak."
    } else if error.contains("denied") || error.contains("permission") {
        "Microphone access is off, so allow Duma in system privacy settings."
    } else if error.contains("no input received") || error.contains("never delivered audio") {
        "No audio arrived, so check your microphone and try again."
    } else if error.contains("silent") {
        "Mic silent. Check mute and system mic access, then test in Duma Settings."
    } else if error.contains("in use") {
        "The microphone is busy, so close other recording apps and retry."
    } else {
        "Duma couldn’t open the microphone, so connect one or choose another in Settings."
    }
}

/// A verified storage namespace for a single account on this device.
/// Obtain it from a session-scoped engine again before publishing async results.
struct Profile {
    owner: uuid::Uuid,
    paths: Paths,
    session: Arc<Session>,
}

/// Handle to the engine thread.
#[derive(Clone, Debug)]
pub struct Engine {
    epoch: Option<uuid::Uuid>,
    events: UnboundedSender<Event>,
    activity: Arc<RwLock<()>>,
    sign_in: Arc<backend::SignIn>,
    log: EventLog,
}

#[derive(Clone)]
struct State {
    claims: Arc<selection::Claims>,
    microphone: Arc<tokio::sync::Mutex<()>>,
    polish_slots: Arc<tokio::sync::Semaphore>,
    background_slots: Arc<tokio::sync::Semaphore>,
    device: Paths,
    epoch: uuid::Uuid,
    owner: Option<uuid::Uuid>,
    paths: Paths,
    settings: Settings,
    settings_warning: Option<String>,
    restore_pending: bool,
    dictionary: Arc<crate::dictionary::ProfileDictionary>,
    session: Arc<Session>,
    retrying: Arc<tokio::sync::Mutex<()>>,
    shortcut_errors: Vec<(String, String)>,
    shortcut_mode: ShortcutMode,
    #[cfg(target_os = "macos")]
    checked_wispr: Option<i32>,
    ui: UiSink,
    log: EventLog,
}

impl Engine {
    /// Starts hotkeys and the engine on its own runtime.
    pub fn start(paths: Paths, ui: UiSink, startup: Startup) -> Result<Self> {
        duma_openai::install_crypto_provider();
        Self::spawn(paths, ui, startup, |events, ui| {
            #[cfg(not(feature = "audio"))]
            let _ = ui;
            let client = Http::new(crate::config::URL, crate::config::KEY)
                .context("creating HTTP client")?;
            let (tx, rx) = mpsc::channel();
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
            Ok(Native {
                hotkeys: None,
                key_error: None,
                events: tx,
                client,
                #[cfg(feature = "audio")]
                ui: Arc::clone(ui),
            })
        })
    }

    fn spawn<P: Ports>(
        paths: Paths,
        ui: UiSink,
        startup: Startup,
        connect: impl FnOnce(&UnboundedSender<Event>, &UiSink) -> Result<P>,
    ) -> Result<Self> {
        let diagnostics = paths.root.join("device-logs");
        std::fs::create_dir_all(&diagnostics)?;
        let log = EventLog::open(diagnostics, Channel::current()).context("starting event log")?;
        // Process diagnostics stay separate from private run records.
        if log::set_boxed_logger(Box::new(log.clone())).is_ok() {
            log::set_max_level(log::LevelFilter::Warn);
            // Avoid recording panic payloads, which can contain private input.
            #[cfg(not(test))]
            {
                let events = log.clone();
                let previous = std::panic::take_hook();
                std::panic::set_hook(Box::new(move |panic| {
                    events.event(
                        "panic",
                        json!({
                            "location": panic.location().map(ToString::to_string),
                            "thread": std::thread::current().name(),
                        }),
                    );
                    let _ = events.flush().recv_timeout(Duration::from_millis(250));
                    previous(panic);
                }));
            }
        }
        let (events, rx) = unbounded_channel();
        let ports = connect(&events, &ui)?;
        let refresh = match startup {
            Startup::Normal => {
                let started = Instant::now();
                let credentials = ports.backend().load();
                log.event(
                    "credential_read",
                    json!({"elapsed_ms":started.elapsed().as_millis(), "success":credentials.is_ok()}),
                );
                credentials.unwrap_or_else(|error| {
                    ui(UiEvent::message(
                        Level::Error,
                        error.message("Couldn't restore sign-in."),
                    ));
                    None
                })
            }
            Startup::Smoke => None,
        };
        let session = Session::new(refresh);
        let owner = session.account().owner;
        let profile = paths.scoped(owner);
        profile.ensure()?;
        let mut state = State {
            claims: Arc::default(),
            microphone: Arc::default(),
            polish_slots: Arc::new(tokio::sync::Semaphore::new(MAX_POLISH)),
            background_slots: Arc::new(tokio::sync::Semaphore::new(MAX_POLISH - 1)),
            device: paths,
            epoch: uuid::Uuid::now_v7(),
            owner,
            paths: profile,
            settings: Settings::default(),
            settings_warning: None,
            restore_pending: false,
            dictionary: Arc::default(),
            shortcut_errors: Vec::new(),
            shortcut_mode: ShortcutMode::Global,
            #[cfg(target_os = "macos")]
            checked_wispr: None,
            session,
            retrying: Arc::default(),
            ui,
            log: log.clone(),
        };
        state.load_profile();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("duma-net")
            .enable_all()
            .build()?;
        let activity = Arc::new(RwLock::new(()));
        let engine_activity = Arc::clone(&activity);
        std::thread::Builder::new()
            .name("duma-engine".into())
            .spawn(move || rt.block_on(state.run(rx, ports, startup, engine_activity)))?;
        Ok(Self {
            epoch: None,
            events,
            activity,
            log,
            sign_in: Arc::default(),
        })
    }

    /// Pin webview work to the login that rendered it, even across A → B → A.
    #[must_use]
    pub fn scoped(&self, epoch: uuid::Uuid) -> Self {
        Self {
            epoch: Some(epoch),
            ..self.clone()
        }
    }

    /// Serialize a short synchronous operation with revocation. Do not call back into the engine.
    pub fn with_profile<T>(&self, work: impl FnOnce(&Paths) -> Result<T>) -> Result<T> {
        // History, attachments and feedback must complete before the updater can exit.
        let _activity = self.settings_activity()?;
        let profile = self.profile()?;
        let _lease = profile.session.lease(Some(profile.owner))?;
        work(&profile.paths)
    }

    #[cfg(test)]
    fn protected_paths(&self) -> Result<Paths> {
        self.with_profile(|paths| Ok(paths.clone()))
    }

    pub fn request_history(&self, limit: usize) {
        if let Ok(profile) = self.profile() {
            profile
                .session
                .sync
                .demand
                .fetch_max(limit, std::sync::atomic::Ordering::Relaxed);
            profile.session.sync.wake.notify_one();
        }
    }
    pub fn request_sync(&self) {
        if let Ok(profile) = self.profile() {
            profile.session.sync.wake.notify_one();
        }
    }

    fn profile(&self) -> Result<Profile> {
        self.request(Event::Profile)?
    }

    fn send(&self, event: Event) -> Result<()> {
        let event = match self.epoch {
            Some(epoch) => Event::Scoped(epoch, Box::new(event)),
            None => event,
        };
        self.events
            .send(event)
            .map_err(|_| anyhow::anyhow!("Duma engine is unavailable"))
    }

    fn request<T>(&self, event: impl FnOnce(mpsc::Sender<T>) -> Event) -> Result<T> {
        let (tx, rx) = mpsc::channel();
        self.send(event(tx))?;
        rx.recv().context("Duma engine stopped before replying")
    }

    /// Give the webview time to send edits saved on blur, even between updater polls.
    pub fn settings_blurred(&self) {
        let _ = self.events.send(Event::SettingsBlurred);
    }

    /// Keep the guard through install and exit.
    /// Dropping it (including on installer failure) immediately allows work again.
    pub fn try_reserve_restart(&self, quiet: Duration) -> Option<OwnedRwLockWriteGuard<()>> {
        match self.request(|reply| Event::ReserveRestart(quiet, reply)) {
            Ok(reservation) => reservation,
            // A stopped engine cannot start jobs. Still protect independent Settings work.
            Err(_) if self.events.is_closed() => Arc::clone(&self.activity).try_write_owned().ok(),
            Err(_) => None, // Lost reply from a live engine. Retry on the next idle poll.
        }
    }

    /// Settings operations can extend outside the event loop, e.g. waiting for the browser.
    pub fn settings_activity(&self) -> Result<OwnedRwLockReadGuard<()>> {
        Arc::clone(&self.activity)
            .try_read_owned()
            .context("Duma is restarting for an update.")
    }

    /// Keep cancellation available even without a registered Cancel shortcut.
    pub fn cancel_active(&self) -> Result<()> {
        self.send(Event::Press(Action::Cancel, Instant::now()))
    }

    /// Current saved preferences.
    pub fn settings(&self) -> Result<Settings> {
        self.request(Event::Settings)
    }

    pub async fn retry_recording(&self, id: uuid::Uuid, mode: RetryMode) -> Result<uuid::Uuid> {
        let _activity = self.settings_activity()?;
        let (tx, rx) = oneshot::channel();
        self.send(Event::Retry(id, mode, tx))?;
        let retried = rx.await.context("Duma engine stopped before replying")??;
        self.flush_log();
        self.profile()?;
        Ok(retried)
    }

    /// Only query older local spell checks that predate exact selection logging.
    pub async fn missing_spell_inputs(&self) -> Result<HashMap<String, String>> {
        let ids: Vec<_> = self
            .with_profile(|paths| crate::history::recent(paths).map_err(Into::into))?
            .into_iter()
            .filter(|item| item.action == "spell_check" && item.original.is_none())
            .map(|item| item.id)
            .collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let requested = ids.len();
        let (tx, rx) = oneshot::channel();
        self.send(Event::SpellInputs(ids, tx))?;
        let inputs = rx.await.context("Duma engine stopped before replying")?;
        self.profile()?;
        self.log_event(
            "history_lookup",
            json!({
                "requested": requested, "found": inputs.as_ref().ok().map(HashMap::len)
            }),
        );
        inputs
    }

    /// Saves and applies preferences.
    pub fn set_settings(&self, settings: Settings) -> Result<()> {
        self.edit_settings(settings, [true, true])
    }
    /// Preserve shared preferences the form did not edit, even when a sync just arrived.
    pub fn edit_settings(&self, settings: Settings, math_changes: [bool; 2]) -> Result<()> {
        let _activity = self.settings_activity()?;
        self.request(|reply| Event::Configure(settings, math_changes, reply))?
    }
    /// The verifier and one-time code stay in Rust.
    pub async fn sign_in(
        &self,
        open: impl FnOnce(&str) -> Result<()>,
        on_return: impl FnOnce(),
    ) -> Result<()> {
        let _activity = self.settings_activity()?;
        anyhow::ensure!(!self.status()?.signed_in, "Sign out first.");
        if let Some((code, verifier, mut stream)) =
            self.sign_in.google("127.0.0.1:53682", open).await?
        {
            let result = match code {
                Some(code) => self.account(Some((code, verifier))).await,
                None => Err(anyhow::anyhow!("Google sign-in didn’t finish. Try again.")),
            };
            backend::finish_browser(
                &mut stream,
                if result.is_ok() {
                    backend::LoginResult::SignedIn
                } else {
                    backend::LoginResult::Failed
                },
            )
            .await;
            on_return();
            return result;
        }
        Ok(())
    }

    pub async fn sign_out(&self) -> Result<()> {
        let _activity = self.settings_activity()?;
        self.account(None).await
    }

    async fn account(&self, credentials: Option<(String, String)>) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.send(Event::Account(credentials, tx))?;
        rx.await.context("Duma engine stopped before replying")?
    }

    /// Temporarily release registered keys so the Settings window can record them.
    pub fn set_shortcut_mode(&self, mode: ShortcutMode) -> Result<()> {
        let _activity = self.settings_activity()?;
        self.request(|reply| Event::RecordShortcut(mode, reply))?
    }

    /// Reports readiness to the shell.
    pub fn status(&self) -> Result<Status> {
        self.request(Event::Status)
    }
    /// Records a shell event alongside runs.
    pub fn log_event(&self, event: &str, data: Value) {
        if self.epoch.is_some() {
            let _ = self.with_profile(|paths| {
                self.log.scoped(paths.logs()).event(event, data);
                Ok(())
            });
        } else {
            self.log.event(event, data);
        }
    }

    /// Wait up to one second before installer exit. Log delivery is best effort.
    pub fn flush_log(&self) {
        let _ = self.log.flush().recv_timeout(Duration::from_secs(1));
    }
}

impl State {
    fn load_profile(&mut self) {
        self.log = self.log.scoped(self.paths.logs());
        let (settings, warning) = Settings::profile(&self.device, &self.paths);
        self.settings = settings;
        self.dictionary = self
            .owner
            .map(|_| crate::dictionary::ProfileDictionary::open(&self.paths.root))
            .unwrap_or_default();
        self.settings_warning =
            warning.map(|error| format!("Writing paused. Review and save your settings. {error}"));
        if self.owner.is_some() {
            let _ = self.log.flush().recv();
            if recording::recover(&self.paths).is_err() {
                (self.ui)(UiEvent::message(
                    Level::Warning,
                    "Could not recover a recording. Check disk space and restart Duma.",
                ));
            }
        }
    }

    fn refresh_settings(&mut self) {
        self.restore_pending =
            crate::history::sync::restore(&self.paths, &mut self.settings).is_err();
        if !self.restore_pending {
            (self.ui)(UiEvent::Synced);
        }
    }

    fn start_sync(&mut self, ports: &impl Ports) {
        self.restore_pending = false;
        if let Some(owner) = self.owner
            && ports.backend().sync_enabled()
        {
            self.restore_pending =
                crate::history::sync::restore(&self.paths, &mut self.settings).is_err();
            crate::history::sync::start(
                self.paths.clone(),
                owner,
                Arc::clone(&self.session),
                ports.backend().clone(),
                self.log.clone(),
            );
        }
    }

    async fn switch_profile(&mut self, ports: &impl Ports, queue: &mut Queue) {
        self.epoch = uuid::Uuid::now_v7();
        self.owner = self.session.account().owner;
        self.paths = self.device.scoped(self.owner);
        // Drain the previous recorder before looking for interrupted work.
        queue.reset().await;
        self.claims = Arc::default();
        self.load_profile();
        self.start_sync(ports);
        self.shortcut_mode = ShortcutMode::Global;
        self.bind(ports, Mode::Idle);
        (self.ui)(UiEvent::AccountChanged);
    }

    fn validate(&self, event: Event) -> Option<Event> {
        if let Event::Scoped(epoch, inner) = event {
            return (epoch == self.epoch && self.owner == self.session.account().owner)
                .then_some(*inner);
        }
        Some(event)
    }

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

    fn current_profile(&self) -> Result<Profile> {
        let account = self.session.account();
        let owner = self
            .owner
            .filter(|owner| !account.revoked && Some(*owner) == account.owner)
            .context(backend::SIGN_IN)?;
        Ok(Profile {
            owner,
            session: Arc::clone(&self.session),
            paths: self.paths.clone(),
        })
    }

    fn save_settings(
        &self,
        settings: &mut Settings,
        [dictation, spell_check]: [bool; 2],
    ) -> Result<()> {
        if !dictation {
            settings.math_dictation = self.settings.math_dictation;
        }
        if !spell_check {
            settings.math_spell_check = self.settings.math_spell_check;
        }
        let save = || settings.save_profile(&self.device, &self.paths);
        if self.owner.is_none() {
            return save();
        }
        if crate::history::sync::settings(&self.paths, &self.settings, settings, save, || {
            self.settings.save_profile(&self.device, &self.paths)
        })? {
            self.session.sync.wake.notify_one();
        }
        Ok(())
    }

    fn start_retry(
        &self,
        id: uuid::Uuid,
        retry_mode: RetryMode,
        reply: oneshot::Sender<Result<uuid::Uuid>>,
        ports: &impl Ports,
    ) {
        if let Some(warning) = &self.settings_warning {
            let _ = reply.send(Err(anyhow::anyhow!(warning.clone())));
            return;
        }
        // A second webview or reopened History must not queue a second paid request.
        let Ok(retrying) = Arc::clone(&self.retrying).try_lock_owned() else {
            let _ = reply.send(Err(anyhow::anyhow!("A History retry is already running.")));
            return;
        };
        let job = Job::new(Instant::now(), self, ports.clone());
        tokio::spawn(async move {
            let result = job.retry(id, retry_mode).await;
            drop(retrying);
            let _ = reply.send(result);
        });
    }

    fn command(&mut self, event: Event, ports: &impl Ports, mode: Mode) {
        match event {
            Event::Scoped(..) => unreachable!(),
            Event::Profile(reply) => {
                let _ = reply.send(self.current_profile());
            }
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
            Event::Retry(id, mode, reply) => self.start_retry(id, mode, reply, ports),
            Event::SpellInputs(ids, reply) => {
                let session = Arc::clone(&self.session);
                let backend = ports.backend().clone();
                tokio::spawn(async move {
                    let inputs = session.spell_inputs(&backend, &ids).await.map_err(|error| {
                        anyhow::anyhow!(error.message("Couldn’t load earlier selections."))
                    });
                    let _ = reply.send(inputs);
                });
            }
            Event::Status(reply) => {
                let account = self.session.account();
                let _ = reply.send(Status {
                    sync_pending: self.restore_pending
                        || self
                            .session
                            .sync
                            .failed
                            .load(std::sync::atomic::Ordering::Relaxed),
                    settings_warning: self.settings_warning.clone(),
                    epoch: self.epoch,
                    signed_in: account.owner.is_some() && account.owner == self.owner,
                    email: account.email,
                    accessibility_trusted: ports.trusted(),
                    listener_running: ports.running(),
                    shortcut_errors: self.shortcut_errors.clone(),
                    missing_shortcuts: [
                        (DICTATE, &self.settings.hotkeys.dictate),
                        (SPELL_CHECK, &self.settings.hotkeys.spell_check),
                    ]
                    .into_iter()
                    .filter_map(|(name, binding)| binding.is_empty().then_some(name))
                    .collect(),
                    default_hotkeys: Channel::current().hotkeys(),
                    busy: mode == Mode::Active,
                    data_dir: self.paths.root.display().to_string(),
                    logs_dir: self.paths.logs().display().to_string(),
                    channel: Channel::current(),
                    version: crate::APP_VERSION,
                });
            }
            Event::Configure(mut settings, math_changes, reply) => {
                let result = self.save_settings(&mut settings, math_changes).map(|()| {
                    #[cfg(target_os = "macos")]
                    if settings.hotkeys != self.settings.hotkeys {
                        self.checked_wispr = None;
                    }
                    self.settings = settings;
                    self.settings_warning = None;
                    self.log
                        .event("settings_changed", json!({"settings":self.settings}));
                    self.bind(ports, mode);
                });
                let _ = reply.send(result);
            }
            Event::Account(_, reply) => {
                let _ = reply.send(Err(anyhow::anyhow!("Finish the current run first.")));
            }
            Event::ReserveRestart(_, reply) => {
                // During a job or account change we service commands but cannot exit.
                let _ = reply.send(None);
            }
            Event::Press(..)
            | Event::Release(..)
            | Event::HandsFree(_)
            | Event::Latch
            | Event::SettingsBlurred => {}
        }
    }

    async fn change_account(
        &mut self,
        ports: &impl Ports,
        rx: &mut UnboundedReceiver<Event>,
        queue: &mut Queue,
        credentials: Option<(String, String)>,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let Some((code, verifier)) = credentials else {
            let old = std::mem::replace(&mut self.session, Session::new(None));
            old.revoke();
            let result = old
                .sign_out(ports.backend())
                .await
                .map_err(|e| anyhow::anyhow!(e.message("Duma couldn’t finish signing out.")));
            self.switch_profile(ports, queue).await;
            let _ = reply.send(result);
            return;
        };
        if self.owner.is_some() {
            let _ = reply.send(Err(anyhow::anyhow!("Sign out first.")));
            return;
        }
        // A legacy startup refresh must never overwrite the new login.
        self.session.revoke();
        self.session = Session::new(None);
        let session = Session::new(None);
        let change = session.sign_in(ports.backend(), code, verifier);
        tokio::pin!(change);
        loop {
            tokio::select! {
                result = &mut change => {
                    if result.is_ok() {
                        self.session.revoke();
                        self.session = Arc::clone(&session);
                        self.switch_profile(ports,queue).await;
                    }
                    let _ = reply.send(result.map_err(|e|anyhow::anyhow!(e.message("Sign-in failed, so try again."))));
                    break;
                }
                event = rx.recv() => match event {
                    Some(event) => if let Some(event) = self.validate(event) {self.command(event, ports, Mode::Idle)},
                    None => return,
                }
            }
        }
    }

    fn initialize(&mut self, ports: &mut impl Ports, startup: Startup) {
        if startup == Startup::Normal && ports.trusted() {
            ports.connect_keys();
        }
        self.bind(ports, Mode::Idle);
        let signed_in = self.owner.is_some();
        if startup == Startup::Normal {
            self.session.prefetch(ports.backend());
        }
        #[cfg(any(windows, target_os = "macos"))]
        let os_version = duma_platform::os_version();
        #[cfg(not(any(windows, target_os = "macos")))]
        let os_version = std::env::consts::OS;
        self.log.event(
            "engine_started",
            json!({
                "data_dir": self.paths.root, "signed_in": signed_in,
                "accessibility_trusted": ports.trusted(),
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH, "os_version": os_version,
                "revision": option_env!("GITHUB_SHA"),
            }),
        );
    }

    // Event taps can share a key silently. Check once per Flow launch, on the
    // existing idle timer, without requesting notification permissions.
    #[cfg(target_os = "macos")]
    fn check_wispr(&mut self) {
        let keys = &self.settings.hotkeys;
        if keys.dictate != "Fn"
            && !matches!(keys.solve_math.as_str(), "Cmd+Alt+M" | "Alt+Cmd+M")
            && !matches!(keys.spell_check.as_str(), "Cmd+Alt+U" | "Alt+Cmd+U")
            && !matches!(keys.paste_last.as_str(), "Cmd+Ctrl+V" | "Ctrl+Cmd+V")
            && !keys.uses_shifted_paste()
        {
            return;
        }
        let pid = duma_platform::running_pid("com.electron.wispr-flow");
        if self.checked_wispr == pid {
            return;
        }
        self.checked_wispr = pid;
        if pid.is_none() {
            return;
        }
        let Some(path) = dirs::data_local_dir().map(|d| d.join("Wispr Flow/config.json")) else {
            return;
        };
        let Ok(file) = std::fs::File::open(path) else {
            return;
        };
        let Ok(config) = serde_json::from_reader::<_, Value>(std::io::BufReader::new(file)) else {
            return;
        };
        if let Some(conflict) = keys.wispr_conflict(&config) {
            self.log.event(
                "shortcut_conflict",
                json!({"app":"Wispr Flow", "keys":conflict}),
            );
            (self.ui)(UiEvent::message(
                Level::Warning,
                format!("Wispr Flow also uses {conflict}. Quit Flow or change the shortcut."),
            ));
        }
    }

    fn maintain(&mut self, ports: &mut impl Ports, mode: Mode, current: Option<&Active>) -> bool {
        let trusted = ports.trusted();
        if let Some(Active { control: tx, .. }) = current
            && !matches!(*tx.borrow(), Recording::Stopped(_))
            && (!trusted || !ports.running())
        {
            tx.send_replace(Recording::Stopped(None));
            return true;
        }
        #[cfg(target_os = "macos")]
        if trusted && mode == Mode::Idle && self.shortcut_mode == ShortcutMode::Global {
            self.check_wispr();
        }
        if trusted && !ports.running() {
            ports.connect_keys();
            if ports.running() {
                self.bind(ports, mode);
                self.log.event("shortcuts_connected", json!({}));
            }
        } else if !trusted && ports.running() {
            ports.disconnect_keys();
            (self.ui)(UiEvent::message(
                Level::Error,
                "Accessibility is off. Allow Duma in System Settings to use shortcuts.",
            ));
        }
        if self.restore_pending && mode == Mode::Idle {
            self.refresh_settings();
        }
        false
    }

    fn control_recording(&self, queue: &mut Queue, event: &Event) -> bool {
        if matches!(event, Event::Press(Action::Cancel, _)) {
            let prompt =
                choice::visible().and_then(|id| queue.active.iter().find(|run| run.id == id));
            if let Some(run) = prompt.or_else(|| queue.primary()) {
                self.log.event(
                    "shortcut_pressed",
                    json!({
                        "action":Action::Cancel, "run_id":run.id
                    }),
                );
                run.control.send_replace(Recording::Stopped(None));
            }
            return true;
        }
        if let Some(run) = queue.recording() {
            let state = *run.control.borrow();
            if let Some(next) = state.transition(event, run.at, &self.settings.hotkeys.dictate) {
                run.control.send_replace(next);
                if let Event::Press(_, at) | Event::HandsFree(at) = event {
                    queue.latest_press = Some(*at);
                }
                return true;
            }
            // A held key can repeat. Never open a second microphone.
            return matches!(
                event,
                Event::Press(Action::Dictate, _) | Event::HandsFree(_)
            );
        }
        false
    }

    fn shortcut(
        &mut self,
        event: Event,
        ports: &impl Ports,
        mode: Mode,
        quiet_since: &mut Instant,
    ) -> Option<(Action, Instant, Recording)> {
        let (action, at, recording) = match event {
            Event::HandsFree(at) => (Action::Dictate, at, Recording::HandsFree),
            Event::Press(Action::Dictate, at) => (Action::Dictate, at, Recording::Held),
            Event::Press(action, at) => (action, at, Recording::Stopped(Some(at))),
            event => {
                let editing = matches!(
                    event,
                    Event::Configure(..) | Event::RecordShortcut(..) | Event::SettingsBlurred
                );
                self.command(event, ports, mode);
                if editing {
                    *quiet_since = Instant::now();
                }
                return None;
            }
        };
        if self.shortcut_mode == ShortcutMode::Record {
            return None;
        }
        Some((action, at, recording))
    }

    async fn process(
        mut job: Job<impl Ports>,
        action: Action,
        release: watch::Receiver<Recording>,
        last: Arc<tokio::sync::Mutex<job::Last>>,
        mut prior: Option<oneshot::Receiver<()>>,
        send: Option<oneshot::Sender<()>>,
        capture: Option<oneshot::Sender<()>>,
    ) -> UiEvent {
        // Only the paste and its clipboard restore are serialized. Speech and
        // polish for later jobs proceed while an earlier job is still working.
        let id = job.id;
        let repeat = matches!(action, Action::PasteLast | Action::PasteRaw);
        if repeat && let Some(wait) = prior.take() {
            job.mark("order_wait_started");
            let _ = wait.await;
            job.mark("order_wait_done");
        }
        let mut cancel = release.clone();
        let result = tokio::select! {
            biased;
            outcome = job.prepare(action, release, &last) => Some(outcome),
            // Each action owns a sender until it finishes, even after another press.
            Ok(_) = cancel.wait_for(|r| *r == Recording::Stopped(None)) => None,
        };
        // On revocation, finish the old owner's writer before signalling
        // recorder completion. Never wait for an older job to paste.
        let revoked = job.stop_if_revoked(action).await;
        drop(capture);
        if revoked {
            return UiEvent::Idle;
        }
        job.mark("prepared");
        if let Some(wait) = prior {
            job.mark("order_wait_started");
            let _ = wait.await;
            job.mark("order_wait_done");
        }
        job.mark("delivery_queued");
        let delivered = tokio::task::spawn_blocking(move || {
            job.mark("delivery_lock_started");
            let mut last = last.blocking_lock();
            // Escape while waiting for the clipboard must still cancel delivery.
            let result = if *cancel.borrow() == Recording::Stopped(None) {
                None
            } else {
                result
            };
            if !repeat && !matches!(&result, Some(Ok(job::Ready::Conflict(_)))) {
                last.started = Some(last.started.map_or(id, |previous| previous.max(id)));
            }
            let outcome = job.deliver(action, result, &mut last);
            (job, outcome)
        })
        .await;
        // Let the next paste through before waiting for audio to finish.
        drop(send);
        // A cancelled recording can still be waiting for the key-down privacy
        // check. Keep that wait in the owning queue, outside both paste locks.
        match delivered {
            Ok((job, outcome)) => job.finish(action, outcome).await,
            Err(_) => UiEvent::message(Level::Error, "Couldn’t finish this result. Check History."),
        }
    }

    fn reserve_when_idle(
        &self,
        activity: &Arc<RwLock<()>>,
        since: Instant,
        quiet: Duration,
    ) -> Option<OwnedRwLockWriteGuard<()>> {
        if self.shortcut_mode == ShortcutMode::Global && since.elapsed() >= quiet {
            Arc::clone(activity).try_write_owned().ok()
        } else {
            None
        }
    }

    fn dispatch(
        &mut self,
        event: Event,
        ports: &impl Ports,
        queue: &mut Queue,
        activity: Option<&Arc<RwLock<()>>>,
        quiet_since: &mut Instant,
    ) {
        let mode = queue.mode();
        if self.control_recording(queue, &event) {
            return;
        }
        if mode == Mode::Active && matches!(event, Event::ReserveRestart(..)) {
            self.command(event, ports, mode);
            return;
        }
        // Only this loop can reserve a restart, so the check covers the entire job.
        // Settings writes already hold a read guard from before they were queued.
        let Some(activity) = activity.filter(|lock| lock.try_read().is_ok()) else {
            self.command(event, ports, Mode::Idle);
            return;
        };
        if let Event::ReserveRestart(quiet, reply) = event {
            let reservation = self.reserve_when_idle(activity, *quiet_since, quiet);
            let _ = reply.send(reservation);
            return;
        }
        let Some((action, at, recording)) = self.shortcut(event, ports, mode, quiet_since) else {
            return;
        };
        if let Some(warning) = &self.settings_warning {
            (self.ui)(UiEvent::message(Level::Error, warning.clone()));
            return;
        }
        queue.launch(self, ports, mode, (action, at, recording));
    }

    async fn run(
        mut self,
        mut rx: UnboundedReceiver<Event>,
        mut ports: impl Ports,
        startup: Startup,
        activity: Arc<RwLock<()>>,
    ) {
        self.initialize(&mut ports, startup);
        self.start_sync(&ports);
        let mut quiet_since = Instant::now();
        let mut queue = Queue::new();
        let mut disconnected = false;
        // An overlapped job's failure is held until the queue drains.
        let mut missed = None;
        let period = Duration::from_secs(1);
        let mut maintenance =
            tokio::time::interval_at(tokio::time::Instant::now() + period, period);
        maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let mut changes = self.session.subscribe();
            let account = changes.borrow().clone();
            if account.revoked || self.owner != account.owner {
                if account.revoked {
                    self.session = Session::new(None);
                }
                self.switch_profile(&ports, &mut queue).await;
                missed = None;
                continue;
            }
            let mode = queue.mode();
            let deadline = queue
                .recording()
                .and_then(|run| run.control.borrow().deadline(run.at));
            let event = tokio::select! {
                biased;
                _ = changes.changed() => continue,
                // Poll completed work first to make space for the next press.
                Some((id, mut done)) = queue.jobs.next(), if !queue.jobs.is_empty() => {
                    let action = queue.remove(id);
                    if queue.mode() == Mode::Idle {
                        self.bind(&ports, Mode::Idle);
                        quiet_since = Instant::now();
                        if std::mem::take(&mut disconnected) {
                            done = UiEvent::message(Level::Error, "Keyboard shortcuts disconnected. Recording stopped.");
                        }
                        (self.ui)(done);
                    } else {
                        done.remember_warning(&mut missed);
                        queue.show_result(&self.ui, action, done);
                    }
                    continue;
                }
                event = rx.recv() => match event { Some(event) => event, None => return },
                () = self.session.sync.changed.notified() => {
                    self.refresh_settings();
                    continue;
                }
                _ = maintenance.tick(), if startup == Startup::Normal => {
                    disconnected |= self.maintain(&mut ports, mode, queue.recording());
                    continue;
                }
                () = tokio::time::sleep_until((quiet_since + Duration::from_secs(4)).into()), if missed.is_some() && mode == Mode::Idle => {
                    if let Some(text) = missed.take() {
                        (self.ui)(UiEvent::message(Level::Warning, text));
                    }
                    continue;
                }
                () = tokio::time::sleep_until(deadline.unwrap_or(quiet_since).into()), if deadline.is_some() => {
                    queue.expire();
                    continue;
                }
            };
            let Some(event) = self.validate(event) else {
                continue;
            };
            if startup == Startup::Normal
                && let Event::Account(credentials, reply) = event
            {
                self.change_account(&ports, &mut rx, &mut queue, credentials, reply)
                    .await;
                missed = None;
                quiet_since = Instant::now();
                continue;
            }
            let activity = (startup == Startup::Normal).then_some(&activity);
            self.dispatch(event, &ports, &mut queue, activity, &mut quiet_since);
        }
    }
}

type Run<T> = futures_util::future::LocalBoxFuture<'static, T>;

struct Active {
    id: uuid::Uuid,
    action: Action,
    at: Instant,
    control: watch::Sender<Recording>,
}

struct Queue {
    jobs: FuturesUnordered<Run<(uuid::Uuid, UiEvent)>>,
    active: Vec<Active>,
    latest_press: Option<Instant>,
    /// Shared so Paste Last follows the order results reached the field.
    last: Arc<tokio::sync::Mutex<job::Last>>,
    capture: Option<oneshot::Receiver<()>>,
    previous: Option<oneshot::Receiver<()>>,
    /// Only the newest ordered action can change the main progress pill.
    visible: watch::Sender<uuid::Uuid>,
}

impl Queue {
    fn new() -> Self {
        Self {
            jobs: FuturesUnordered::new(),
            active: Vec::new(),
            latest_press: None,
            last: Arc::default(),
            capture: None,
            previous: None,
            visible: watch::channel(uuid::Uuid::nil()).0,
        }
    }

    fn mode(&self) -> Mode {
        if self.active.is_empty() {
            Mode::Idle
        } else {
            Mode::Active
        }
    }

    fn recording(&self) -> Option<&Active> {
        self.active.iter().rev().find(|run| {
            run.action == Action::Dictate && !matches!(*run.control.borrow(), Recording::Stopped(_))
        })
    }

    /// Without a visible formatting prompt, live speech takes precedence, then
    /// ordered work, then the newest independent selection.
    fn primary(&self) -> Option<&Active> {
        let mut pending = self
            .active
            .iter()
            .rev()
            .filter(|run| *run.control.borrow() != Recording::Stopped(None));
        self.recording()
            .or_else(|| pending.clone().find(|run| !run.action.selection()))
            .or_else(|| pending.next())
    }

    fn remove(&mut self, id: uuid::Uuid) -> Action {
        let at = self
            .active
            .iter()
            .position(|run| run.id == id)
            .expect("queued action");
        self.active.remove(at).action
    }

    /// Another account must not paste or order after this one's results.
    async fn reset(&mut self) {
        if let Some(mut stopped) = self.capture.take() {
            if let Some(run) = self
                .active
                .iter()
                .rev()
                .find(|run| run.action == Action::Dictate)
            {
                run.control.send_replace(Recording::Stopped(None));
            }
            // Drive the current recorder until it releases its samples.
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    next = self.jobs.next() => if next.is_none() { break; },
                }
            }
        }
        *self = Self::new();
    }

    fn show_result(&self, ui: &UiSink, action: Action, result: UiEvent) {
        // A secondary completion must leave the remaining action on screen.
        // Dictation drives its own listening and processing stages.
        if let Some(run) = self.primary()
            && run.action != Action::Dictate
            && run.action != action
        {
            ui(UiEvent::Working {
                label: run.action.label(),
            });
        }
        let name = if action == Action::SpellCheck {
            "Spelling"
        } else {
            action.label()
        };
        ui(result.secondary(name));
    }

    /// A hands-free limit finishes the run. A missed second tap cancels it.
    fn expire(&self) {
        if let Some(run) = self.recording() {
            let stop =
                matches!(*run.control.borrow(), Recording::HandsFree).then_some(Instant::now());
            run.control.send_replace(Recording::Stopped(stop));
        }
    }

    fn launch(
        &mut self,
        state: &mut State,
        ports: &impl Ports,
        mode: Mode,
        (action, at, recording): (Action, Instant, Recording),
    ) {
        // A shortcut queued during delivery can arrive after the result. Only
        // reject events predating a newer press, not everything before idle.
        if self.latest_press.is_some_and(|last| at <= last) && recording != Recording::Held {
            state.log.event("stale_shortcut", json!({"action":action}));
            return;
        }
        self.latest_press = Some(at);
        let pending = self.active.len();
        if pending >= MAX_PENDING {
            state
                .log
                .event("queue_full", json!({"action":action,"pending":pending}));
            (state.ui)(UiEvent::Secondary {
                working: false,
                run_id: None,
                label: "Too many pending actions. Try again shortly.".into(),
                level: Level::Warning,
            });
            return;
        }
        let mut job = Job::new(at, state, ports.clone());
        job.admitted(pending);
        let id = job.id;
        state
            .log
            .event("shortcut_pressed", json!({"action":action, "run_id":id}));
        if mode == Mode::Idle {
            state.bind(ports, Mode::Active);
        }

        let (control, release) = watch::channel(recording);
        let last = Arc::clone(&self.last);
        let capture = (action == Action::Dictate).then(|| {
            let (done, stopped) = oneshot::channel();
            self.capture = Some(stopped);
            done
        });
        let (prior, send) = if action.selection() {
            if state.owner.is_some() && !self.active.iter().any(|run| run.action.selection()) {
                let progress = UiEvent::Working {
                    label: action.label(),
                };
                (state.ui)(if pending == 0 {
                    progress
                } else {
                    progress.secondary(action.label())
                });
            }
            (None, None)
        } else if self.recording().is_some() {
            // Explicit recovery during speech uses the last completed result.
            // It must not wait for or repeat the live recording.
            (None, None)
        } else {
            if let Some(check) = self.active.iter().rev().find(|run| run.action.selection()) {
                (state.ui)(
                    UiEvent::Working {
                        label: check.action.label(),
                    }
                    .secondary(check.action.label()),
                );
            }
            self.visible.send_replace(id);
            job.show_while_latest(self.visible.subscribe());
            let (send, receive) = oneshot::channel();
            (self.previous.replace(receive), Some(send))
        };
        self.active.push(Active {
            id,
            action,
            at,
            control,
        });
        self.jobs.push(Box::pin(async move {
            let shown = State::process(job, action, release, last, prior, send, capture).await;
            (id, shown)
        }));
    }
}
