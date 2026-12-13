//! One owner handles both hotkeys and UI commands, including while a job is pending.
mod job;
mod ports;
#[cfg(test)]
mod tests;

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
    Account(Option<(String, String)>, oneshot::Sender<Result<()>>),
    SettingsBlurred,
    ReserveRestart(Duration, mpsc::Sender<Option<OwnedRwLockWriteGuard<()>>>),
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
    Level {
        peak: f32,
    },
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

/// Public readiness information.
#[derive(Debug, Serialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent readiness flags for Settings"
)]
pub struct Status {
    pub signed_in: bool,
    pub email: Option<String>,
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
    if error.contains("released before microphone ready") {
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

/// Handle to the engine thread.
#[derive(Clone, Debug)]
pub struct Engine {
    events: UnboundedSender<Event>,
    activity: Arc<RwLock<()>>,
    sign_in: Arc<backend::SignIn>,
    log: EventLog,
}

#[derive(Clone)]
struct State {
    paths: Paths,
    settings: Settings,
    settings_warning: Option<String>,
    session: Arc<Session>,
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
        let refresh = match startup {
            Startup::Normal => ports.backend().load().unwrap_or_else(|error| {
                ui(UiEvent::message(
                    Level::Error,
                    error.message("Couldn't restore sign-in."),
                ));
                None
            }),
            Startup::Smoke => None,
        };
        let state = State {
            paths,
            settings,
            settings_warning,
            shortcut_errors: Vec::new(),
            shortcut_mode: ShortcutMode::Global,
            session: Session::new(refresh),
            ui,
            log: log.clone(),
        };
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
            events,
            activity,
            log,
            sign_in: Arc::default(),
        })
    }

    fn request<T>(&self, event: impl FnOnce(mpsc::Sender<T>) -> Event) -> Result<T> {
        let (tx, rx) = mpsc::channel();
        self.events
            .send(event(tx))
            .map_err(|_| anyhow::anyhow!("Duma engine is unavailable"))?;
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

    /// Current saved preferences.
    pub fn settings(&self) -> Result<Settings> {
        self.request(Event::Settings)
    }
    /// Saves and applies preferences.
    pub fn set_settings(&self, settings: Settings) -> Result<()> {
        let _activity = self.settings_activity()?;
        self.request(|reply| Event::Configure(settings, reply))?
    }
    /// The verifier and one-time code stay in Rust.
    pub async fn sign_in(
        &self,
        open: impl FnOnce(&str) -> Result<()>,
        on_return: impl FnOnce(),
    ) -> Result<()> {
        let _activity = self.settings_activity()?;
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
        self.events
            .send(Event::Account(credentials, tx))
            .map_err(|_| anyhow::anyhow!("Duma engine is unavailable"))?;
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
        self.log.event(event, data);
    }

    /// Wait up to one second before installer exit. Log delivery is best effort.
    pub fn flush_log(&self) {
        let _ = self.log.flush().recv_timeout(Duration::from_secs(1));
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
                let account = self.session.account();
                let _ = reply.send(Status {
                    settings_warning: self.settings_warning.clone(),
                    signed_in: account.signed_in,
                    email: account.email,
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
            Event::Account(_, reply) => {
                let _ = reply.send(Err(anyhow::anyhow!("Finish the current run first.")));
            }
            Event::ReserveRestart(_, reply) => {
                // During a job or account change we service commands but cannot exit.
                let _ = reply.send(None);
            }
            Event::Press(..) | Event::Release(..) | Event::SettingsBlurred => {}
        }
    }

    async fn change_account(
        &mut self,
        ports: &impl Ports,
        rx: &mut UnboundedReceiver<Event>,
        credentials: Option<(String, String)>,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let session = Arc::clone(&self.session);
        let change = async {
            if let Some((code, verifier)) = credentials {
                session
                    .sign_in(ports.backend(), code, verifier)
                    .await
                    .map_err(|e| anyhow::anyhow!(e.message("Sign-in failed, so try again.")))
            } else {
                session
                    .sign_out(ports.backend())
                    .await
                    .map_err(|e| anyhow::anyhow!(e.message("Duma couldn’t finish signing out.")))
            }
        };
        tokio::pin!(change);
        loop {
            tokio::select! {
                result = &mut change => {
                    let _ = reply.send(result);
                    break;
                }
                event = rx.recv() => match event {
                    Some(event) => self.command(event, ports, Mode::Idle),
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
        let signed_in = self.session.account().signed_in;
        if signed_in {
            self.session.prefetch(ports.backend());
        }
        self.log.event(
            "engine_started",
            json!({
                "data_dir": self.paths.root, "signed_in": signed_in,
                "accessibility_trusted": ports.trusted(),
                "os": std::env::consts::OS, "arch": std::env::consts::ARCH,
            }),
        );
    }

    async fn next_event(
        &mut self,
        rx: &mut UnboundedReceiver<Event>,
        ports: &mut impl Ports,
        startup: Startup,
        check_keys: &mut tokio::time::Interval,
    ) -> Option<Event> {
        loop {
            tokio::select! {
                event = rx.recv() => return event,
                _ = check_keys.tick(), if startup == Startup::Normal => {
                    let trusted = ports.trusted();
                    if trusted && !ports.running() {
                        ports.connect_keys();
                        if ports.running() {
                            self.bind(ports, Mode::Idle);
                            self.log.event("shortcuts_connected", json!({}));
                        }
                    } else if !trusted && ports.running() {
                        ports.disconnect_keys();
                        (self.ui)(UiEvent::message(Level::Error, "Accessibility is off. Allow Duma in System Settings to use shortcuts."));
                    }
                }
            }
        }
    }

    async fn run(
        mut self,
        mut rx: UnboundedReceiver<Event>,
        mut ports: impl Ports,
        startup: Startup,
        activity: Arc<RwLock<()>>,
    ) {
        self.initialize(&mut ports, startup);
        let mut quiet_since = Instant::now();
        let mut idle_since = None;
        let mut last: Option<String> = None;
        let mut last_run = None;
        let mut check_keys = tokio::time::interval(Duration::from_secs(1));
        check_keys.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while let Some(event) = self
            .next_event(&mut rx, &mut ports, startup, &mut check_keys)
            .await
        {
            // Only this loop can reserve a restart, so the check covers the entire job.
            // Settings writes already hold a read guard from before they were queued.
            if startup == Startup::Smoke || activity.try_read().is_err() {
                self.command(event, &ports, Mode::Idle);
                continue;
            }
            if let Event::ReserveRestart(quiet, reply) = event {
                let reservation = if self.shortcut_mode == ShortcutMode::Global
                    && quiet_since.elapsed() >= quiet
                {
                    Arc::clone(&activity).try_write_owned().ok()
                } else {
                    None
                };
                let _ = reply.send(reservation);
                continue;
            }
            if let Event::Account(credentials, reply) = event {
                last = None;
                last_run = None;
                self.change_account(&ports, &mut rx, credentials, reply)
                    .await;
                quiet_since = Instant::now();
                continue;
            }
            let Event::Press(action, at) = event else {
                let editing = matches!(
                    event,
                    Event::Configure(..) | Event::RecordShortcut(..) | Event::SettingsBlurred
                );
                self.command(event, &ports, Mode::Idle);
                if editing {
                    quiet_since = Instant::now();
                }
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
            self.log.event("shortcut_pressed", json!({"action":action}));
            self.bind(&ports, Mode::Active);
            let mut job = Job::new(at, &self, ports.clone());
            if matches!(action, Action::Dictate | Action::SpellCheck) {
                last_run = Some(job.id);
            }
            let (stop, release) = oneshot::channel();
            let mut stop = (action == Action::Dictate).then_some(stop);
            let result = {
                let work = job.prepare(action, release, last.as_deref(), last_run);
                tokio::pin!(work);
                loop {
                    tokio::select! {
                        biased;
                        event = rx.recv() => match event {
                            Some(Event::Press(Action::Cancel, _)) => {
                                self.log.event("shortcut_pressed", json!({"action":Action::Cancel}));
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
            quiet_since = Instant::now();
            idle_since = Some(quiet_since);
            (self.ui)(shown);
        }
    }
}
