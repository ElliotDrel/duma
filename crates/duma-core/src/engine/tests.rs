//! The actual engine, driven by shortcut events. Nothing talks to a device or a service.
use super::*;
use crate::backend::Error;
use crate::history::{self, Version};
use duma_openai::transcribe::Transcript;
use duma_platform::{FieldState, Focus, InsertReport, PasteOutcome};
use std::sync::Mutex;
use std::time::Duration;
use tempfile::TempDir;
use uuid::Uuid;

mod replay;

#[derive(Default)]
struct Listener {
    errors: Vec<(String, String)>,
    stopped: bool,
    denied: bool,
    recoverable: bool,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum TargetChange {
    #[default]
    None,
    DifferentField,
    NeedsPlain,
    Range,
    Secure,
    Unreadable,
}

const A: Uuid = Uuid::from_u128(1);
const B: Uuid = Uuid::from_u128(2);

fn stored(owner: Uuid, refresh: &str) -> String {
    json!({"owner":owner,"refresh":refresh}).to_string()
}

#[derive(Default)]
struct World {
    owner: Uuid,
    held_sync: Option<(mpsc::Sender<()>, oneshot::Receiver<()>)>,
    sync_rows: Vec<Value>,
    bindings: Vec<(String, String)>,
    listener: Listener,
    keychain: Option<String>,
    refreshes: usize,
    secrets: usize,
    prefetched: Option<mpsc::Sender<()>>,
    recordings: usize,
    mic_starts: Vec<Instant>,
    credential_reads: usize,
    refresh_error: Option<Error>,
    refresh_wait: Option<(mpsc::Sender<()>, oneshot::Receiver<()>)>,
    cleared: Option<mpsc::Sender<()>>,
    token_error: Option<Error>,
    secret_wait: Option<(mpsc::Sender<()>, oneshot::Receiver<()>)>,
    first_access_ttl: Option<i64>,
    secret_ttl: Option<i64>,
    newest: Option<Result<Value, Error>>,
    newest_dictation: Option<Uuid>,
    terminal_override: Option<Value>,
    reads: usize,
    observed: usize,
    clipboard: String,
    inserted_override: Option<String>,
    read_error: Option<String>,
    polish_gate: Option<replay::Gate>,
    unverified: bool,
    before: String,
    selection: String,
    /// Native reads that report a placeholder instead of the actual selection.
    opaque_reads: usize,
    copies: usize,
    change: TargetChange,
    /// Holds Copy on its own thread until the test releases it.
    held_copy: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    held_identity: Option<(mpsc::Sender<()>, mpsc::Receiver<Option<bool>>)>,
    held_focus: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    pasted: Option<mpsc::Sender<()>>,
    held_paste: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    feedback_changed_at: Option<Instant>,
    app: String,
    secure: bool,
    switch_to: Option<String>,
    reselect: Option<String>,
    model_started: usize,
    requests: Vec<Value>,
    pastes: Vec<(String, String)>,
    answer: String,
    stop_error: Option<&'static str>,
    microphone_error: Option<String>,
    samples: Option<Vec<f32>>,
    model_error: Option<Error>,
    missing_selection: Option<Uuid>,
    selection_batches: Vec<usize>,
    /// Holds the next polish request until the test fails it.
    release_polish: Option<(mpsc::Sender<()>, oneshot::Receiver<()>)>,
    held_polish: Option<(mpsc::Sender<()>, oneshot::Receiver<Error>)>,
    backup_failure: bool,
    blocked: Option<(Block, mpsc::Sender<()>)>,
    live: Transcript,
    keywords: Vec<Vec<String>>,
}

fn cloud_dictation(id: Uuid, input: &str, output: &str) -> Value {
    json!({"id":id, "mode":"dictate", "input":input, "output":output})
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);
impl Fake {
    async fn wait_for_refresh(&self) {
        let wait = self.world().refresh_wait.take();
        if let Some((started, resume)) = wait {
            assert_eq!(
                self.world().bindings,
                Settings::default().hotkeys.bindings(Mode::Idle)
            );
            started.send(()).unwrap();
            resume.await.unwrap();
        }
    }

    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

fn terminal_response(body: &Value, row: &Value) -> Value {
    let id = &row["id"];
    let input = &row["input"];
    let output = &row["output"];
    let exact = body["local_timeout"] != *id;
    let action = row["mode"].as_str().unwrap();
    let (evidence, stage) = match action {
        "dictate" => (json!({"transcript":{"text":input}}), "polish"),
        "spell_check" => (json!({"spell_input":input}), "spell_check"),
        "solve_math" => (json!({"selection":input}), "delivery"),
        _ => panic!("Unexpected sync action {action}"),
    };
    let outcome = if exact {
        json!({"status":"completed","output_text":output,"delivery":{"paste_outcome":"Confirmed"}})
    } else {
        json!({"status":"failed","stage":stage})
    };
    let data = json!({"run_id":id,"event":"run_completed","started_at":"2026-12-25T00:00:00Z",
        "run":{"action":action,"outcome":outcome},"evidence":evidence});
    json!([{"id":id,"mode":action,"input":evidence["transcript"]["text"],"output":output,"exact":exact,
        "records":[{"kind":"run","id":id,"revision":id,"data":data}]}])
}

fn latest_response(w: &mut World, body: &Value) -> Result<Value, Error> {
    if let Some(reply) = &w.terminal_override {
        return Ok(reply.clone());
    }
    let row = if body["dictation"] == true {
        if let Some(app) = w.switch_to.take() {
            w.app = app;
        }
        w.newest_dictation
            .map(|id| cloud_dictation(id, "hello world", "Hello, world!"))
    } else {
        w.newest.clone().transpose()?
    };
    Ok(row.map_or_else(|| json!([]), |row| terminal_response(body, &row)))
}

impl Backend for Fake {
    fn sync_enabled(&self) -> bool {
        self.world().held_sync.is_some()
    }
    fn load(&self) -> Result<Option<String>, Error> {
        let mut w = self.world();
        w.credential_reads += 1;
        Ok(w.keychain.clone())
    }
    fn save(&self, token: Option<&str>) -> Result<(), Error> {
        let mut w = self.world();
        w.keychain = token.map(str::to_owned);
        if token.is_none()
            && let Some(done) = w.cleared.take()
        {
            done.send(()).unwrap();
        }
        Ok(())
    }
    async fn send(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, Error> {
        if path == "/rest/v1/rpc/sync_writing" {
            let hold = self.world().held_sync.take();
            if let Some((entered, release)) = hold {
                entered.send(()).unwrap();
                let _ = release.await;
            }
            let mut w = self.world();
            let rows = std::mem::take(&mut w.sync_rows);
            return Ok(json!({"owner":w.owner,"rows":rows,"more":false}));
        }
        // A concurrent request may refresh access before this reply arrives.
        if !path.starts_with("/auth/v1/token?") {
            assert_eq!(
                bearer.unwrap(),
                format!("fake-access-{}", self.world().refreshes)
            );
        }
        let reply = self.wait_for_server(path).await?;
        if path == "/auth/v1/token?grant_type=refresh_token" {
            self.wait_for_refresh().await;
        }
        let mut w = self.world();
        if path.starts_with("/auth/v1/token?") {
            assert_eq!(bearer, None);
            if path == "/auth/v1/token?grant_type=refresh_token" {
                let token = w.keychain.as_deref().unwrap();
                let expected = serde_json::from_str::<Value>(token)
                    .map_or_else(|_| json!(token), |saved| saved["refresh"].clone());
                assert_eq!(body.unwrap()["refresh_token"], expected);
                w.refreshes += 1;
                if let Some(error) = w.refresh_error {
                    return Err(error);
                }
            } else {
                assert_eq!(path, "/auth/v1/token?grant_type=pkce");
                assert_eq!(
                    body.unwrap(),
                    json!({"auth_code":"code","code_verifier":"verifier"})
                );
            }
            return Ok(
                json!({"access_token": format!("fake-access-{}",w.refreshes),
                "refresh_token":format!("fake-rotated-{}",w.refreshes),
                "expires_in":w.first_access_ttl.take().unwrap_or(3600),"user":{"id":w.owner,"email":"duma@example.com"}}),
            );
        }
        match path {
            "/functions/v1/token" => {
                assert!(body.is_none());
                w.secrets += 1;
                if let Some(done) = w.prefetched.take() {
                    done.send(()).unwrap();
                }
                if let Some(error) = w.token_error.take() {
                    return Err(error);
                }
                Ok(json!({"value": format!("fake-secret-{}",w.secrets),
                    "expires_at": time::OffsetDateTime::now_utc().unix_timestamp() + w.secret_ttl.take().unwrap_or(600)}))
            }
            "/functions/v1/polish" => {
                w.requests.push(body.unwrap());
                if let Some(app) = w.switch_to.take() {
                    w.app = app;
                }
                if let Some(selection) = w.reselect.take() {
                    w.selection = selection;
                }
                if let Some(error) = w.model_error {
                    return Err(error);
                }
                let mut response =
                    json!({"text":reply.as_ref().unwrap_or(&w.answer), "model":"server-model"});
                // Exercise new and old server responses.
                if w.requests.last().unwrap()["mode"] == "spellcheck" {
                    response["server_timings"] = json!({"provider_ms": 17});
                }
                Ok(response)
            }
            "/rest/v1/rpc/latest_writing" => latest_response(&mut w, body.as_ref().unwrap()),
            "/auth/v1/logout?scope=local" => Ok(Value::Null),
            path if path
                .starts_with("/rest/v1/runs?select=id,input&mode=eq.spellcheck&id=in.(") =>
            {
                assert!(body.is_none());
                let ids = path.split_once("in.(").unwrap().1.trim_end_matches(')');
                let mut rows = Vec::new();
                for id in ids.split(',') {
                    let id = Uuid::parse_str(id).unwrap();
                    if w.missing_selection != Some(id) {
                        rows.push(json!({"id":id,"input":"  teh original\r\n"}));
                    }
                }
                w.selection_batches.push(ids.split(',').count());
                Ok(Value::Array(rows))
            }
            _ => unreachable!(),
        }
    }
}

impl Ports for Fake {
    fn record(&self, _device: Option<String>, chunks: recording::Chunks) -> Result<ports::Stop> {
        self.world().mic_starts.push(Instant::now());
        self.world().recordings += 1;
        if let Some(error) = self.world().microphone_error.clone() {
            anyhow::bail!(error);
        }
        let samples = self
            .world()
            .samples
            .take()
            .unwrap_or_else(|| vec![0.2, 0.4]);
        let stop_error = self.world().stop_error;
        Ok(Box::new(move || {
            chunks.send(duma_openai::transcribe::pcm16(&samples).collect());
            if let Some(error) = stop_error {
                anyhow::bail!(error);
            }
            Ok((samples, json!({"device_name":"fake"})))
        }))
    }

    async fn live(
        &self,
        secret: &str,
        keywords: &[String],
        mut audio: UnboundedReceiver<Vec<i16>>,
        source: duma_openai::transcribe::AudioSource,
    ) -> Transcript {
        assert_eq!(secret, format!("fake-secret-{}", self.world().secrets));
        self.world().keywords.push(keywords.to_vec());
        let first = audio.recv().await.expect("recorded chunk");
        if source == duma_openai::transcribe::AudioSource::Recording {
            assert_eq!(first.len(), 12_000);
            assert_eq!(audio.recv().await.unwrap().len(), 500);
            assert_eq!(audio.recv().await, None);
        }
        self.pause(Block::Live).await;
        self.world().live.clone()
    }
    fn backend(&self) -> &impl Backend {
        self
    }
    fn bind(&self, bindings: &[(String, String)]) -> Vec<(String, String)> {
        self.world().bindings = bindings.to_vec();
        self.world().listener.errors.clone()
    }
    fn running(&self) -> bool {
        !self.world().listener.stopped
    }
    fn connect_keys(&mut self) {
        let mut w = self.world();
        if w.listener.recoverable {
            w.listener.stopped = false;
        }
    }
    fn disconnect_keys(&mut self) {
        self.world().listener.stopped = true;
    }
    fn trusted(&self) -> bool {
        !self.world().listener.denied
    }
    fn preserves_format(&self, _: &mut Focus, _: &str, _: &str) -> bool {
        self.world().change != TargetChange::NeedsPlain
    }
    fn replace(
        &self,
        text: &str,
        original: &Focus,
        source: &str,
        pressed_at: Instant,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<InsertReport> {
        let mut current = self.focus();
        self.read(&mut current);
        if let Some(reason) = original.replacement_block(&current, source) {
            anyhow::bail!(reason);
        }
        anyhow::ensure!(self.world().selection == source, "wrong_source");
        self.paste(
            text,
            original,
            duma_platform::ClipboardAfter::Restore,
            pressed_at,
            steps,
        )
    }
    fn same_field(
        &self,
        _prior: Option<&duma_platform::FieldHandle>,
        _current: Option<&duma_platform::FieldHandle>,
    ) -> Option<bool> {
        let held = self.world().held_identity.take();
        if let Some((entered, answer)) = held {
            entered.send(()).unwrap();
            return answer.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        Some(true)
    }
    fn focus(&self) -> Focus {
        let mut w = self.world();
        let mut focus = Focus::default();
        focus.app.pid = Some(1);
        // Simulate losing the original handle between preflight and dispatch.
        if w.change == TargetChange::DifferentField && w.reads >= 2 {
            focus.info.role = Some("other_field".into());
        }
        focus.app.app_name = Some(w.app.clone());
        focus.app.window_title = Some("sensitive-title".into());
        focus.info.is_secure = w.secure || (w.change == TargetChange::Secure && w.reads > 0);
        let held = w.held_focus.take();
        drop(w);
        if let Some((started, release)) = held {
            started.send(()).unwrap();
            release.recv_timeout(Duration::from_secs(8)).unwrap();
        }
        focus
    }
    fn read(&self, focus: &mut Focus) {
        let mut w = self.world();
        w.reads += 1;
        if w.change == TargetChange::Range && w.reads == 2 {
            w.before.push('a');
        }
        if w.change == TargetChange::Unreadable && w.reads > 1 {
            focus.read_error = Some("unavailable".into());
            return;
        }
        if let Some(error) = &w.read_error {
            focus.read_error = Some(error.clone());
            return;
        }
        let opaque = w.reads <= w.opaque_reads;
        focus.state = FieldState {
            text: (!opaque).then(|| format!("{}{}", w.before, w.selection)),
            selection: Some((
                w.before.encode_utf16().count(),
                w.selection.encode_utf16().count(),
            )),
            selected_text: Some(if opaque {
                " ".into()
            } else {
                w.selection.clone()
            }),
        };
    }
    #[expect(
        clippy::panic_in_result_fn,
        reason = "unexpected clipboard access or target must fail the test"
    )]
    fn copy_selection(
        &self,
        target: &Focus,
        trace: &mut duma_platform::CopyTrace,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<Option<String>> {
        assert_eq!(target.app.app_name.as_ref(), Some(&self.world().app));
        let held = self.world().held_copy.take();
        if let Some((entered, resume)) = held {
            entered.send(()).unwrap();
            resume.recv().unwrap();
        }
        let mut w = self.world();
        assert_ne!(w.selection.len(), 0, "unexpected copy at empty caret");
        w.copies += 1;
        steps.insert("copy_observed_wait_ms", 9);
        trace.restored = true;
        Ok(Some(w.selection.clone()))
    }
    #[expect(
        clippy::panic_in_result_fn,
        reason = "unexpected clipboard access or target must fail the test"
    )]
    fn clipboard(&self, _text: &str) -> Result<()> {
        panic!("unexpected clipboard write")
    }
    #[expect(
        clippy::panic_in_result_fn,
        reason = "unexpected clipboard access or target must fail the test"
    )]
    fn paste(
        &self,
        text: &str,
        target: &Focus,
        after: duma_platform::ClipboardAfter,
        pressed_at: Instant,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<InsertReport> {
        let hold = self.world().held_paste.take();
        if let Some((entered, resume)) = hold {
            entered.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        let mut w = self.world();
        if w.feedback_changed_at.is_some_and(|at| at >= pressed_at) {
            anyhow::bail!("Feedback focus changed. Use Paste last.");
        }
        if w.backup_failure {
            steps.insert("backup_ms", 7);
            anyhow::bail!("The clipboard could not be saved, so Duma left it untouched");
        }
        let app = w.app.clone();
        if target.state.text.is_some() {
            w.observed += 1;
            assert_eq!(target.app.app_name.as_ref(), Some(&app));
        }
        let saved = std::mem::replace(&mut w.clipboard, text.into());
        w.pastes.push((app, text.into()));
        if let Some(pasted) = w.pasted.take() {
            pasted.send(()).unwrap();
        }
        let inserted = w
            .inserted_override
            .take()
            .unwrap_or_else(|| w.clipboard.clone());
        w.before.push_str(&inserted);
        w.selection.clear();
        if after == duma_platform::ClipboardAfter::Restore {
            w.clipboard = saved;
        }
        Ok(InsertReport {
            observation: if w.unverified {
                "other_change"
            } else {
                "exact_replacement"
            },
            paste_outcome: if w.unverified {
                PasteOutcome::Unverified
            } else {
                PasteOutcome::Confirmed
            },
            paste_sent_ms: 12,
            paste_observed_ms: (!w.unverified).then_some(35),
            restored_clipboard: after == duma_platform::ClipboardAfter::Restore,
            ..Default::default()
        })
    }
}

struct Rig {
    engine: Engine,
    fake: Fake,
    ui: mpsc::Receiver<UiEvent>,
    dir: TempDir,
    profile: std::path::PathBuf,
}

impl Rig {
    fn new() -> Self {
        Self::start(tempfile::tempdir().unwrap())
    }
    // Fake sync is off. Match startup on a signed-in device without fetching
    // rows or charging schema creation to the shortcut under test.
    fn with_history() -> Self {
        let rig = Self::new();
        history::sync::restore(
            &rig.client().protected_paths().unwrap(),
            &mut Settings::default(),
        )
        .unwrap();
        rig
    }
    fn start(dir: TempDir) -> Self {
        Self::configure(dir, |_| {})
    }
    fn configure(dir: TempDir, configure: impl FnOnce(&mut World)) -> Self {
        let fake = Fake::default();
        {
            let mut w = fake.world();
            w.owner = A;
            w.keychain = Some(stored(A, "fake-credential"));
            w.app = "Editor".into();
            w.live.text = "hello world".into();
            w.answer = "Hello, world!".into();
            configure(&mut w);
        }
        let owner = Session::new(fake.world().keychain.clone()).account().owner;
        let profile = Paths {
            root: dir.path().to_owned(),
        }
        .scoped(owner)
        .root;
        let (tx, ui) = mpsc::channel();
        let engine = Engine::spawn(
            Paths {
                root: dir.path().to_owned(),
            },
            Arc::new(move |event| tx.send(event).unwrap()),
            Startup::Normal,
            |_, _| Ok(fake.clone()),
        )
        .unwrap();
        Self {
            engine,
            fake,
            ui,
            dir,
            profile,
        }
    }
    fn profile(&self) -> std::path::PathBuf {
        self.profile.clone()
    }

    fn warm_cloud_dictation(&self, input: &str, output: &str) {
        // Sync has already received the other device's result. In-memory Last
        // still points to our earlier paste, so the lookup has to select the newer one.
        self.engine.log.flush().recv().unwrap();
        let row = cloud_dictation(Uuid::now_v7(), input, output);
        let response = terminal_response(&json!({}), &row);
        let records = response[0]["records"].as_array().unwrap().clone();
        history::sync::cache_latest(&self.client().protected_paths().unwrap(), records).unwrap();
        self.fake.world().newest = Some(Ok(row));
    }

    fn press(&self, action: Action) {
        self.engine
            .events
            .send(Event::Press(action, Instant::now()))
            .unwrap();
    }
    fn release(&self) {
        self.engine
            .events
            .send(Event::Release(Action::Dictate, Instant::now()))
            .unwrap();
    }
    fn pulse(&self, name: &str, at: Instant) {
        let event = HotkeyEvent {
            name: name.into(),
            pressed: true,
            at,
        };
        self.engine
            .events
            .send(Event::hotkey(&event).unwrap())
            .unwrap();
    }
    fn with_fn() -> Self {
        let rig = Self::new();
        let mut settings = rig.engine.settings().unwrap();
        settings.hotkeys.dictate = "Fn".into();
        rig.engine.set_settings(settings).unwrap();
        rig
    }
    fn next(&self) -> UiEvent {
        loop {
            let event = self
                .ui
                .recv_timeout(Duration::from_secs(3))
                .expect("engine did not advance");
            if !matches!(event, UiEvent::AccountChanged) {
                return event;
            }
        }
    }
    fn finish(&self) -> UiEvent {
        loop {
            match self.next() {
                UiEvent::Working { .. } => {}
                event => return event,
            }
        }
    }
    fn assert_pasted(&self, event: &UiEvent, expected: &str) {
        assert!(
            matches!(event, UiEvent::Done { .. }),
            "expected paste, got {event:?}"
        );
        assert_eq!(self.fake.world().pastes.last().unwrap().1, expected);
    }
    fn dictate(&self) -> UiEvent {
        self.press(Action::Dictate);
        assert!(matches!(self.next(), UiEvent::Listening));
        self.release();
        self.finish()
    }
    fn reserve_restart(&self) -> Option<OwnedRwLockWriteGuard<()>> {
        self.engine.try_reserve_restart(Duration::ZERO)
    }
}

#[cfg(target_os = "macos")]
#[test]
fn mac_paste_last_matches_wispr_on_either_side_and_in_either_modifier_order() {
    let mut keys = Channel::Prod.hotkeys();
    assert_eq!(keys.paste_last, "Cmd+Ctrl+V");
    let config = json!({"prefs":{"user":{"shortcuts":{"63":"ptt","32+55+58":"polish_prompt_2","55+59+9":"paste_last_text"}}}});
    assert_eq!(
        keys.wispr_conflict(&config).as_deref(),
        Some("dictation, ⌘⌥U and ⌘⌃V")
    );
    keys.dictate = "Ctrl+Alt+1".into();
    keys.spell_check = "Ctrl+Alt+2".into();
    for code in ["55+59+9", "54+59+9", "55+62+9", "54+62+9"] {
        let config = json!({"prefs":{"user":{"shortcuts":{(code):"paste_last_text"}}}});
        for binding in ["Cmd+Ctrl+V", "Ctrl+Cmd+V"] {
            keys.paste_last = binding.into();
            assert_eq!(keys.wispr_conflict(&config).as_deref(), Some("⌘⌃V"));
        }
        keys.paste_last = "Ctrl+Alt+V".into();
        assert_eq!(keys.wispr_conflict(&config), None);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn raw_paste_uses_shift_and_warns_only_when_flow_also_binds_it() {
    let mut keys = Channel::Prod.hotkeys();
    assert_eq!(keys.paste_raw, "Cmd+Ctrl+Shift+V");
    let mut idle = keys.bindings(Mode::Idle);
    assert_eq!(idle.pop(), Some((PASTE_RAW.into(), keys.paste_raw.clone())));
    assert!(duma_platform::hotkeys::validate(&keys.paste_raw, &idle).is_ok());
    let config =
        json!({"prefs":{"user":{"shortcuts":{"55+56+59+9":"custom","54+62+9":"paste_last_text"}}}});
    assert_eq!(
        keys.wispr_conflict(&config).as_deref(),
        Some("⌘⌃V and ⌘⌃⇧V")
    );
    keys.paste_raw = "Ctrl+Shift+Cmd+V".into();
    let config = json!({"prefs":{"user":{"shortcuts":{"54+60+62+9":"custom"}}}});
    assert_eq!(keys.wispr_conflict(&config).as_deref(), Some("⌘⌃⇧V"));
    keys.paste_raw = "Alt+K".into();
    assert_eq!(keys.wispr_conflict(&config), None);
}

#[cfg(target_os = "macos")]
#[test]
fn wispr_warning_matches_the_saved_shortcuts_and_ignores_unrelated_bindings() {
    let mut keys = Channel::Prod.hotkeys();
    let config = json!({"prefs":{"user":{"shortcuts":{"63":"ptt","32+55+58":"polish_prompt_2"}}}});
    assert_eq!(
        keys.wispr_conflict(&config).as_deref(),
        Some("dictation and ⌘⌥U")
    );
    keys.dictate = "Ctrl+Alt+1".into();
    assert_eq!(keys.wispr_conflict(&config).as_deref(), Some("⌘⌥U"));
    keys.spell_check = "Ctrl+Alt+2".into();
    assert_eq!(keys.wispr_conflict(&config), None);
    let other = json!({"prefs":{"user":{"shortcuts":{"54+61":"ptt"}}}});
    assert_eq!(Channel::Prod.hotkeys().wispr_conflict(&other), None);
}

#[test]
fn hands_free_latches_a_hold_and_stops_once_even_with_a_trailing_space() {
    let rig = Rig::with_fn();
    let start = Instant::now().checked_sub(TAP_WINDOW).unwrap();
    rig.pulse(DICTATE, start);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.pulse("latch", Instant::now());
    assert!(matches!(rig.next(), UiEvent::HandsFree));
    rig.release();
    assert!(rig.engine.status().unwrap().busy);
    rig.press(Action::Dictate);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    rig.pulse("latch", Instant::now());
    rig.pulse("hands_free", start);
    rig.pulse("hands_free", start + Duration::from_millis(1));
    assert!(!rig.engine.status().unwrap().busy);
    assert_eq!(rig.fake.world().recordings, 1);
    assert_eq!(rig.fake.world().pastes.len(), 1);
    assert!(rig.runs()[0]["timings"]["hands_free"].is_number());
}

#[test]
fn hands_free_custom_chord_toggles_and_escape_cancels() {
    let rig = Rig::with_fn();
    rig.pulse(
        "hands_free",
        Instant::now().checked_sub(TAP_WINDOW).unwrap(),
    );
    assert!(matches!(rig.next(), UiEvent::HandsFree));
    rig.pulse("hands_free", Instant::now());
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 1);

    let rig = Rig::with_fn();
    rig.pulse("hands_free", Instant::now());
    assert!(matches!(rig.next(), UiEvent::HandsFree));
    cancel(&rig);
}

#[test]
fn hands_free_double_tap_latches_and_a_third_fast_tap_cancels() {
    let rig = Rig::with_fn();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.release();
    rig.press(Action::Dictate);
    rig.release();
    assert!(matches!(rig.next(), UiEvent::HandsFree));
    rig.press(Action::Dictate);
    assert!(matches!(rig.finish(), UiEvent::Idle));
    assert_eq!(rig.fake.world().recordings, 1);
    assert_eq!(rig.fake.world().pastes.len(), 0);
    assert_eq!(rig.fake.world().requests.len(), 0);
}

#[test]
fn hands_free_single_tap_expires_but_a_normal_hold_still_pastes() {
    let rig = Rig::with_fn();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.release();
    assert!(matches!(rig.finish(), UiEvent::Idle));
    assert_eq!(rig.fake.world().requests.len(), 0);

    let rig = Rig::with_fn();
    rig.pulse(DICTATE, Instant::now().checked_sub(TAP_WINDOW).unwrap());
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.release();
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[test]
fn hands_free_limit_finishes_the_run_without_a_keypress() {
    let rig = Rig::with_fn();
    let start = Instant::now().checked_sub(HANDS_FREE_LIMIT).unwrap() + Duration::from_millis(300);
    rig.pulse("hands_free", start);
    assert!(matches!(rig.next(), UiEvent::HandsFree));
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[test]
fn hands_free_lost_listener_stops_the_microphone_without_paste() {
    let rig = Rig::with_fn();
    rig.pulse("hands_free", Instant::now());
    assert!(matches!(rig.next(), UiEvent::HandsFree));
    rig.fake.world().listener.stopped = true;
    assert!(matches!(rig.finish(), UiEvent::Message {text,..} if text.contains("disconnected")));
    assert!(!rig.engine.status().unwrap().busy);
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[test]
fn dictate_pastes_polished_text_once_at_cursor_and_keeps_wav() {
    let rig = Rig::new();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    assert_eq!(
        rig.fake.world().pastes,
        [("Editor".into(), "Hello, world!".into())]
    );
    let file = std::fs::read_dir(rig.profile().join("audio"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let wav = hound::WavReader::open(file.path()).unwrap();
    assert_eq!(wav.spec().sample_rate, 24000);
    assert_eq!(wav.duration(), 2);
}

#[test]
fn an_old_server_dropping_a_reference_cannot_authorize_delivery() {
    let rig = Rig::new();
    rig.fake.world().selection = "teh [Assistant quote](t3-citation://v1/a)".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    let w = rig.fake.world();
    assert_eq!(w.pastes.len(), 0);
    assert_eq!(w.requests[0]["text"], w.selection);
    assert_eq!(
        w.requests[0]["literal_ranges"],
        json!([[4, w.selection.encode_utf16().count()]])
    );
}

#[test]
fn a_meaning_change_is_rejected_before_asking_to_flatten_formatting() {
    let rig = Rig::new();
    rig.fake.world().change = TargetChange::NeedsPlain;
    rig.fake.world().selection = "helo".into();
    // The fake model adds a word that was never selected.
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert!(rig.runs()[0]["evidence"]["guard_rejected"].is_string());
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[test]
fn formatting_approval_is_specific_to_the_unchanged_selection() {
    for (allow, moved) in [(false, false), (true, false), (true, true)] {
        let rig = Rig::new();
        rig.fake.world().change = TargetChange::NeedsPlain;
        rig.fake.world().selection = "helo world".into();
        rig.press(Action::SpellCheck);
        let UiEvent::Formatting { run_id, open: true } = rig.finish() else {
            panic!("expected plain text choice")
        };
        answer_formatting(Uuid::now_v7(), FormattingChoice::Plain);
        if moved {
            rig.fake.world().before.push('x');
        }
        answer_formatting(
            run_id,
            if allow {
                FormattingChoice::Plain
            } else {
                FormattingChoice::Cancel
            },
        );
        assert!(matches!(rig.next(),UiEvent::Formatting{run_id:id,open:false} if id==run_id));
        let event = rig.finish();
        if allow && !moved {
            rig.assert_pasted(&event, "Hello, world!");
        } else {
            assert_eq!(rig.fake.world().pastes.len(), 0);
        }
        assert_eq!(rig.fake.world().requests.len(), 1);
    }
}

#[test]
fn spell_check_replaces_selection() {
    let rig = Rig::new();
    rig.fake.world().selection = "  helo world\r\n".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.runs()[0]["evidence"]["spell_input"], "  helo world\r\n");
    let run = &rig.runs()[0];
    #[cfg(any(windows, target_os = "macos"))]
    assert_eq!(run["os_build"], duma_platform::os_version());
    assert_eq!(rig.fake.world().copies, 0);
    assert_eq!(run["evidence"]["capture"]["method"], "accessibility");
    assert_eq!(run["evidence"]["server_timings"]["provider_ms"], 17);
    let t = &run["timings"];
    assert_eq!(
        t["press_to_observed_ms"],
        t["paste_started"].as_u64().unwrap() + 35
    );
    assert!(t.get("release_to_observed_ms").is_none());
    assert!(t["selection_ready"].is_number());
    let w = rig.fake.world();
    assert_eq!(w.before, "  Hello, world!\r\n");
    assert_eq!(w.selection.len(), 0);
    assert_eq!(w.requests[0]["text"], "  helo world\r\n");
    assert_eq!(w.requests[0]["mode"], "spellcheck");
    assert_eq!(w.requests[0]["context"], json!({"app_name":"Editor"}));
}

#[test]
fn spell_check_recovers_a_real_selection_behind_an_accessibility_space() {
    let rig = Rig::new();
    rig.fake.world().selection = "helo world".into();
    rig.fake.world().opaque_reads = 1;
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.runs()[0]["evidence"]["spell_input"], "helo world");
    assert_eq!(
        rig.runs()[0]["evidence"]["copy_timings"]["copy_observed_wait_ms"],
        9
    );
    let w = rig.fake.world();
    assert_eq!(w.requests[0]["text"], "helo world");
    assert_eq!(w.before, "Hello, world!");
}

#[test]
fn copy_prepares_but_never_authorizes_an_opaque_replacement() {
    for (action, source, expected) in [
        (Action::SpellCheck, "helo world", "Hello, world!"),
        (Action::SolveMath, "2+2=", "2+2=4"),
    ] {
        let rig = Rig::new();
        rig.fake.world().selection = source.into();
        rig.fake.world().opaque_reads = usize::MAX;
        rig.press(action);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
        let run = &rig.runs()[0];
        assert_eq!(run["evidence"]["capture"]["method"], "clipboard");
        assert_eq!(
            run["evidence"]["target_check"],
            "content_changed_or_unreadable"
        );
        assert_eq!(rig.fake.world().copies, 1);
        assert_eq!(rig.fake.world().selection, source);
        assert_eq!(rig.fake.world().pastes.len(), 0);
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), expected);
        assert_eq!(rig.fake.world().pastes.len(), 1);
    }
}

#[tokio::test]
async fn earlier_spell_checks_fetch_only_missing_selections_by_id() {
    let rig = Rig::new();
    let paths = Paths {
        root: rig.profile(),
    };
    rig.fake.world().selection = "helo world".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    let mut legacy = rig.runs().remove(0);
    let client = rig.client();
    let current = Uuid::parse_str(legacy["run_id"].as_str().unwrap()).unwrap();
    assert!(
        client
            .missing_spell_inputs(vec![current, Uuid::now_v7()])
            .await
            .unwrap()
            .is_empty()
    );
    let id = Uuid::now_v7();
    legacy["run_id"] = json!(id);
    legacy["evidence"]["spell_input"] = Value::Null;
    std::fs::write(
        paths.logs().join("duma-2001-01-01.jsonl"),
        legacy.to_string(),
    )
    .unwrap();
    let inputs = client.missing_spell_inputs(vec![id]).await.unwrap();
    assert_eq!(inputs.len(), 1);
    assert_eq!(inputs[&id.to_string()], "  teh original\r\n");
    rig.fake.world().missing_selection = Some(id);
    assert!(
        rig.engine
            .retry_recording(id, RetryMode::SpellCheck)
            .await
            .is_err()
    );
    assert_eq!(rig.fake.world().requests.len(), 1);
    rig.fake.world().missing_selection = None;
    rig.fake.world().answer = "  the original\r\n".into();
    let result = rig
        .engine
        .retry_recording(id, RetryMode::SpellCheck)
        .await
        .unwrap();
    let row = history::require_run(&paths, result).unwrap();
    assert_eq!(row.original.as_deref(), Some("  teh original\r\n"));
    assert_eq!(row.text, "  the original\r\n");
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[tokio::test]
async fn older_spell_inputs_follow_displayed_ids_in_bounded_batches() {
    let rig = Rig::new();
    let client = rig.client();
    let paths = client.protected_paths().unwrap();
    // One current check has its selection. The 101 older checks need a lookup.
    rig.fake.world().selection = "helo world".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    let mut legacy = rig.runs().remove(0);
    legacy["evidence"]["spell_input"] = Value::Null;
    let ids: Vec<_> = (0..101).map(|_| Uuid::now_v7()).collect();
    let rows = ids
        .iter()
        .map(|id| {
            legacy["run_id"] = json!(id);
            legacy.to_string()
        })
        .collect::<Vec<_>>();
    std::fs::write(paths.logs().join("duma-2001-01-01.jsonl"), rows.join("\n")).unwrap();

    let first = client
        .missing_spell_inputs(ids[2..].to_vec())
        .await
        .unwrap();
    assert_eq!(first.len(), 99);
    assert!(!first.contains_key(&ids[1].to_string()));
    assert!(first.contains_key(&ids[2].to_string()));
    // This pinned row is now outside the first page. A new page read would miss it.
    let pinned = client
        .missing_spell_inputs(vec![ids[0], ids[0], Uuid::now_v7()])
        .await
        .unwrap();
    assert_eq!(pinned.len(), 1);
    assert!(pinned.contains_key(&ids[0].to_string()));
    let all = client.missing_spell_inputs(ids.clone()).await.unwrap();
    assert_eq!(all.len(), 101);
    assert_eq!(all[&ids[0].to_string()], "  teh original\r\n");
    assert_eq!(rig.fake.world().selection_batches, [99, 1, 100, 1]);
}

#[test]
fn spell_check_stops_blank_selections_before_polish() {
    let rig = Rig::new();
    let blank = " \t\r\n\u{85}\u{2003}";
    rig.fake.world().selection = blank.into();
    rig.press(Action::SpellCheck);
    assert!(
        matches!(rig.finish(), UiEvent::Message { text, .. } if text == "Select some text first.")
    );
    let w = rig.fake.world();
    assert_eq!(w.requests.len(), 0);
    assert_eq!(w.pastes.len(), 0);
    assert_eq!(w.selection, blank);
    assert_eq!(rig.runs()[0]["run"]["outcome"]["stage"], "selection");
    assert_unlisted(&rig);
}

#[test]
fn spell_check_counts_characters_at_the_selection_limit() {
    let rig = Rig::new();
    rig.fake.world().selection = "é".repeat(20_001);
    rig.press(Action::SpellCheck);
    assert!(
        matches!(rig.finish(), UiEvent::Message { text, .. } if text == "That selection is too long to spell check.")
    );
    assert_eq!(rig.fake.world().requests.len(), 0);
    assert_unlisted(&rig);
    rig.fake.world().selection.pop();
    rig.fake.world().answer = format!("É{}", "é".repeat(19_999));
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
}

#[test]
fn polish_choice_survives_restart_and_raw_paste_is_one_shot() {
    let rig = Rig::new();
    let paths = Paths {
        root: rig.profile(),
    };
    rig.fake.world().live.text = " hello world ".into();
    rig.dictate();
    let id = serde_json::from_value(rig.runs()[0]["run_id"].clone()).unwrap();
    rig.fake.world().newest = Some(Err(Error::Offline));
    rig.pulse(PASTE_RAW, Instant::now());
    rig.assert_pasted(&rig.finish(), " hello world ");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    history::set_version(&paths, id, Version::Raw).unwrap();
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), " hello world ");
    assert_eq!(rig.fake.world().requests.len(), 1);
    let runs = rig.runs();
    for (row, side) in runs[1..].iter().zip(["original", "final", "original"]) {
        assert_eq!(row["evidence"]["source_run_id"], json!(id));
        assert_eq!(row["evidence"]["side"], side);
        assert!(row["run"]["outcome"]["output_text"].is_null());
    }
    drop(rig.engine);

    let rig = Rig::start(rig.dir);
    let history = crate::history::recent(&paths).unwrap();
    assert_eq!(history.len(), 1);
    assert!(history[0].raw);
    assert_eq!(history[0].text, "Hello, world!");
    rig.fake.world().newest = Some(Ok(cloud_dictation(id, "hello world", "Hello, world!")));
    rig.fake.world().newest_dictation = Some(id);
    for action in [Action::PasteRaw, Action::PasteLast] {
        rig.press(action);
        rig.assert_pasted(&rig.finish(), " hello world ");
    }
    history::set_version(&paths, id, Version::Polished).unwrap();
    assert!(!crate::history::recent(&paths).unwrap()[0].raw);
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    assert_eq!(rig.fake.world().requests.len(), 0);
}

#[test]
fn paste_raw_skips_spell_checks_and_leaves_them_available_for_paste_last() {
    let rig = Rig::new();
    rig.dictate();
    rig.fake.world().selection = "fixd".into();
    rig.fake.world().answer = "fixed".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(
        rig.finish(),
        UiEvent::Done {
            action: "Spelling",
            run_id: Some(_),
            ..
        }
    ));
    let id = serde_json::from_value(rig.runs()[1]["run_id"].clone()).unwrap();
    let paths = Paths {
        root: rig.profile(),
    };
    assert!(history::set_version(&paths, id, Version::Raw).is_err());
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), "hello world");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "fixed");
}

#[test]
fn paste_raw_keeps_text_on_clipboard_in_the_current_app() {
    let rig = Rig::with_history();
    rig.fake.world().newest_dictation = Some(Uuid::now_v7());
    rig.fake.world().switch_to = Some("Mail".into());
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), "hello world");
    let w = rig.fake.world();
    assert_eq!(w.pastes[0].0, "Mail");
    assert_eq!(w.clipboard, "hello world");
}

#[test]
fn cached_paste_does_not_wait_for_unrelated_log_writes() {
    let rig = Rig::new();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    rig.engine.flush_log();
    rig.fake.world().newest = Some(Err(Error::Offline));
    let resume = rig.engine.log.pause();
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), "hello world");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    drop(resume);
}

#[test]
fn paste_last_uses_most_recent_result() {
    let rig = Rig::new();
    rig.dictate();
    rig.fake.world().selection = "fixd".into();
    rig.fake.world().answer = "fixed".into();
    rig.press(Action::SpellCheck);
    rig.finish();
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    let w = rig.fake.world();
    assert_eq!(w.pastes.len(), 3);
    assert_eq!(w.pastes[2].1, "fixed");
    assert_eq!(w.requests.len(), 2);
}

#[test]
fn only_dictation_and_explicit_paste_follow_the_cursor_to_another_app() {
    let rig = Rig::new();
    rig.fake.world().switch_to = Some("Mail".into());
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    rig.fake.world().selection = "fixd".into();
    rig.fake.world().answer = "fixed".into();
    rig.fake.world().switch_to = Some("Editor".into());
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(
        rig.fake.world().pastes,
        [("Mail".into(), "Hello, world!".into())]
    );
    assert_eq!(rig.runs()[1]["evidence"]["target_check"], "app_changed");
    assert_eq!(rig.fake.world().clipboard, "");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "fixed");
    assert_eq!(rig.fake.world().clipboard, "fixed");
}

#[test]
fn feedback_opened_after_key_down_blocks_older_work_but_allows_explicit_recovery() {
    for shortcut in [DICTATE, SPELL_CHECK] {
        let rig = Rig::new();
        let pressed = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        if shortcut == SPELL_CHECK {
            rig.fake.world().selection = "helo world".into();
        }
        // Even a queued key press can predate the editor. AX still sees Editor.
        rig.fake.world().feedback_changed_at = Some(pressed + Duration::from_millis(1));
        rig.pulse(shortcut, pressed);
        if shortcut == DICTATE {
            assert!(matches!(rig.next(), UiEvent::Listening));
            rig.release();
        }
        assert!(
            matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains("Paste last"))
        );
        assert_eq!(rig.fake.world().pastes.len(), 0);
        assert_eq!(history_of(&rig)[0].outcome, "not_pasted");
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), "Hello, world!");
        assert_eq!(rig.fake.world().requests.len(), 1);
    }
}

#[test]
fn blocked_results_survive_real_clipboard_failures() {
    let rig = Rig::new();
    rig.fake.world().backup_failure = true;
    assert!(matches!(rig.dictate(), UiEvent::Message { .. }));
    rig.engine.flush_log();
    let paths = Paths {
        root: rig.profile(),
    };
    let rows = history::recent(&paths).unwrap();
    assert_eq!(rows[0].outcome, "not_pasted");
    assert_eq!(rows[0].text, "Hello, world!");
}

#[test]
fn spell_check_leaves_new_selection_or_caret_untouched() {
    for replacement in ["", "new!"] {
        let rig = Rig::new();
        rig.fake.world().selection = "helo world".into();
        rig.fake.world().reselect = Some(replacement.into());
        rig.press(Action::SpellCheck);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
        assert_eq!(rig.fake.world().requests[0]["text"], "helo world");
        assert_eq!(rig.fake.world().pastes.len(), 0);
        assert_eq!(rig.fake.world().selection, replacement);
    }
}

#[test]
fn provider_timeout_is_distinct_from_a_failed_or_rejected_edit() {
    let rig = Rig::new();
    rig.fake.world().model_error = Some(Error::Timeout);
    rig.fake.world().live.text = "The blue elephant is yellow.".into();
    rig.assert_pasted(&rig.dictate(), "The blue elephant is yellow.");
    let run = &rig.runs()[0];
    assert!(run["timings"]["polish_timeout"].is_number());
    assert!(run["timings"]["polish_done"].is_null());
    assert_eq!(history_of(&rig)[0].polish, Some("timeout"));
    assert_eq!(rig.fake.world().requests.len(), 1);
    assert!(run["timings"]["release_to_paste_ms"].is_number());
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[test]
fn early_release_explains_how_to_retry_without_polishing() {
    let rig = Rig::new();
    let released = Instant::now();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.engine
        .events
        .send(Event::Release(Action::Dictate, released))
        .unwrap();
    assert!(matches!(rig.finish(), UiEvent::Message {text,..} if text.contains("still starting")));
    assert_eq!(rig.fake.world().requests.len(), 0);
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[test]
fn second_dictation_starts_while_first_is_polishing_and_pastes_in_order() {
    let rig = Rig::new();
    let (tx, rx) = mpsc::channel();
    rig.fake.world().live.text = "Hello, world!".into();
    let (fail, result) = oneshot::channel();
    rig.fake.world().held_polish = Some((tx, result));
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.release();
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    rig.fake.world().live.text = "Another sentence.".into();
    rig.fake.world().answer = "Another sentence.".into();
    rig.press(Action::Dictate);
    assert!(matches!(rig.finish(), UiEvent::Listening));
    rig.release();
    fail.send(Error::Timeout).unwrap();
    let UiEvent::Secondary {
        run_id: Some(first),
        working: false,
        ..
    } = rig.finish()
    else {
        panic!("missing first result");
    };
    let UiEvent::Done {
        run_id: Some(second),
        ..
    } = rig.finish()
    else {
        panic!("missing second result");
    };
    assert_ne!(first, second);
    let w = rig.fake.world();
    assert_eq!(w.recordings, 2);
    assert_eq!(
        w.pastes,
        [
            ("Editor".into(), "Hello, world!".into()),
            ("Editor".into(), " Another sentence.".into())
        ]
    );
}

#[test]
fn k4_readable_field_supplies_polish_context_and_smart_spacing() {
    let rig = Rig::new();
    rig.fake.world().before = "Intro".into();
    rig.dictate();
    let w = rig.fake.world();
    assert_eq!(w.requests[0]["context"]["before_cursor"], "Intro");
    assert!(!rig.runs()[0].to_string().contains("Intro"));
    assert_eq!(w.requests[0]["mode"], "dictate");
    assert_eq!(w.requests[0]["run_id"], rig.runs()[0]["run_id"]);
    assert_eq!(w.pastes[0].1, " Hello, world!");
}

#[test]
fn long_app_names_are_clipped_to_what_the_polish_function_accepts() {
    let rig = Rig::new();
    rig.fake.world().app = "a".repeat(250);
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    let sent = rig.fake.world().requests[0]["context"]["app_name"].clone();
    assert_eq!(sent, json!("a".repeat(200)));
}

#[test]
fn failed_spell_check_never_touches_selection() {
    let rig = Rig::new();
    rig.fake.world().selection = "unchanged".into();
    rig.fake.world().model_error = Some(Error::Rejected(403));
    rig.press(Action::SpellCheck);
    assert!(matches!(
        rig.finish(),
        UiEvent::Message {
            level: Level::Error,
            ..
        }
    ));
    let w = rig.fake.world();
    assert_eq!(w.selection, "unchanged");
    assert_eq!(rig.runs()[0]["evidence"]["polish_error"], "Rejected(403)");
    assert_eq!(rig.runs()[0]["run"]["outcome"]["stage"], "spell_check");
    assert_eq!(w.pastes.len(), 0);
}

fn history_of(rig: &Rig) -> Vec<history::HistoryItem> {
    rig.runs();
    history::recent(&Paths {
        root: rig.profile(),
    })
    .unwrap()
}

/// Nothing to show in History, and no selection kept in the log.
fn assert_unlisted(rig: &Rig) {
    assert!(history_of(rig).is_empty());
    assert!(rig.runs()[0]["evidence"]["spell_input"].is_null());
}

#[test]
fn failed_spell_checks_join_history_beside_earlier_results() {
    let rig = Rig::new();
    rig.fake.world().selection = "helo world".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    for (selection, error, answer) in [
        (" teh\r\n", Some(Error::Timeout), "unused"),
        ("adn", None, " "),
    ] {
        {
            let mut w = rig.fake.world();
            w.selection = selection.into();
            w.model_error = error;
            w.answer = answer.into();
        }
        rig.press(Action::SpellCheck);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
        let items = history_of(&rig);
        assert_eq!(items[0].outcome, "failed");
        assert_eq!(items[0].original.as_deref(), Some(selection));
        assert_eq!(items[0].text, "");
        assert!(items[0].failure.is_some());
    }
    let items = history_of(&rig);
    assert_eq!(items.len(), 3);
    assert_eq!(items[2].outcome, "confirmed");
    assert_eq!(items[2].original.as_deref(), Some("helo world"));
    assert_eq!(items[2].text, "Hello, world!");
}

#[test]
fn spell_check_in_a_password_field_is_never_kept() {
    let rig = Rig::new();
    rig.fake.world().secure = true;
    rig.fake.world().selection = "private-selection".into();
    rig.press(Action::SpellCheck);
    assert!(
        matches!(rig.finish(), UiEvent::Message { text, .. } if text == "Cannot check a password field.")
    );
    assert_eq!(rig.fake.world().requests.len(), 0);
    assert_unlisted(&rig);
    assert!(!json!(rig.runs()).to_string().contains("private-selection"));
}

#[test]
fn service_errors_give_recovery_steps() {
    for (error, advice) in [
        (Error::Unauthorized, "Sign in again"),
        (Error::Limited, "usage limit"),
        (Error::Timeout, "timed out"),
        (Error::Offline, "internet"),
    ] {
        let rig = Rig::new();
        rig.fake.world().selection = "helo".into();
        rig.fake.world().model_error = Some(error);
        rig.press(Action::SpellCheck);
        assert!(matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains(advice)));
        assert_eq!(rig.fake.world().pastes.len(), 0);
    }
}

#[tokio::test]
async fn only_stream_after_signal_and_preserve_pauses() {
    for signal in [false, true] {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(vec![0; 160_256]).unwrap();
        if signal {
            tx.send(vec![-1, 0]).unwrap();
            tx.send(vec![0; 1200]).unwrap();
        }
        drop(tx);
        let mut sent = Vec::new();
        assert_eq!(
            ports::stream_audio(rx, |chunk| {
                sent.extend_from_slice(chunk);
                true
            })
            .await,
            signal
        );
        if signal {
            assert_eq!(sent, [vec![0; 2400], vec![-1, 0], vec![0; 1200]].concat());
        } else {
            assert_eq!(sent.len(), 0);
        }
    }
}

#[test]
fn missing_or_silent_audio_fails_before_polish_even_with_a_fake_transcript() {
    for (samples, advice) in [
        (vec![], "No audio arrived"),
        (vec![0.0; 67_840], "Check mute"),
        (vec![0.000_001; 1200], "Check mute"),
    ] {
        let rig = Rig::new();
        rig.fake.world().samples = Some(samples);
        assert!(
            matches!(rig.dictate(), UiEvent::Message { level: Level::Error, text } if text.contains(advice))
        );
        let runs = rig.runs();
        assert_eq!(runs[0]["run"]["outcome"]["stage"], "microphone");
        assert!(runs[0]["evidence"]["transcript"].is_null());
        assert_eq!(rig.fake.world().requests.len(), 0);
        assert_eq!(rig.fake.world().pastes.len(), 0);
    }
}

#[test]
fn microphone_failures_keep_system_detail_out_of_the_pill() {
    for (raw, advice) in [
        ("access was denied", "privacy"),
        ("no input device", "connect one"),
    ] {
        let rig = Rig::new();
        rig.fake.world().microphone_error = Some(raw.into());
        rig.press(Action::Dictate);
        assert!(
            matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains(advice) && !text.contains(raw))
        );
        assert!(
            rig.runs()[0]["run"]["outcome"]["error"]
                .as_str()
                .unwrap()
                .contains(raw)
        );
    }
}

#[test]
fn backup_failure_explains_why_nothing_was_pasted() {
    let rig = Rig::new();
    rig.fake.world().backup_failure = true;
    assert!(
        matches!(rig.dictate(),UiEvent::Message{level:Level::Error,text} if text=="The clipboard could not be saved, so Duma left it untouched")
    );
    assert_eq!(rig.fake.world().pastes.len(), 0);
    let run = &rig.runs()[0];
    assert_eq!(
        run["evidence"]["failed_paste_timings"],
        json!({"backup_ms": 7})
    );
    assert!(run["timings"].get("press_to_paste_ms").is_none());
}

#[test]
fn credentials_stay_out_of_logs_settings_and_status() {
    let rig = Rig::new();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    rig.fake.world().live.error = Some("rejected fake-secret-1".into());
    assert!(matches!(rig.dictate(), UiEvent::Message { .. }));
    assert_eq!(
        rig.runs()[1]["evidence"]["transcript"]["error"],
        "rejected [redacted]"
    );
    rig.fake.world().live.error = Some("Authorization: Bearer fake-secret-2".into());
    assert!(matches!(rig.dictate(), UiEvent::Message { .. }));
    assert_eq!(
        rig.engine.status().unwrap().email.as_deref(),
        Some("duma@example.com")
    );
    rig.engine.log.flush().recv().unwrap();
    let settings = std::fs::read_to_string(rig.profile().join("settings.json")).unwrap();
    let status = json!(rig.engine.status().unwrap()).to_string();
    for entry in std::fs::read_dir(rig.profile().join("logs")).unwrap() {
        let lines = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        for key in [
            "fake-credential",
            "fake-rotated-",
            "fake-access-",
            "fake-secret-",
            "Authorization:",
        ] {
            assert!(!settings.contains(key) && !lines.contains(key) && !status.contains(key));
        }
    }
}

#[test]
fn device_log_times_credentials_and_omits_sensitive_updater_diagnostics() {
    let rig = Rig::new();
    ::log::Log::log(
        &rig.engine.log,
        &::log::Record::builder()
            .target("tauri_plugin_updater::updater")
            .args(format_args!("synthetic-redirect-token"))
            .build(),
    );
    rig.engine.log.flush().recv().unwrap();
    let mut timed = 0;
    for entry in std::fs::read_dir(rig.dir.path().join("device-logs")).unwrap() {
        let lines = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        assert!(!lines.contains("synthetic-redirect-token"));
        assert!(!lines.contains("fake-credential"));
        for line in lines.lines() {
            let event: serde_json::Value = serde_json::from_str(line).unwrap();
            if event["event"] == "credential_read" {
                assert!(event["elapsed_ms"].is_u64());
                assert_eq!(event["success"], true);
                timed += 1;
            }
        }
    }
    assert_eq!(timed, 1);
}

#[test]
fn smoke_never_reads_a_saved_credential() {
    let fake = Fake::default();
    fake.world().keychain = Some("test-credential".into());
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::spawn(
        Paths {
            root: dir.path().to_owned(),
        },
        Arc::new(|_| {}),
        Startup::Smoke,
        |_, _| Ok(fake.clone()),
    )
    .unwrap();
    assert!(engine.status().unwrap().email.is_none());
    let w = fake.world();
    assert_eq!((w.credential_reads, w.refreshes, w.secrets), (0, 0, 0));
    assert_eq!(w.keychain.as_deref(), Some("test-credential"));
}

#[test]
fn signed_out_opens_settings_without_recording() {
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| w.keychain = None);
    for action in [
        Action::Dictate,
        Action::SpellCheck,
        Action::PasteLast,
        Action::PasteRaw,
    ] {
        rig.press(action);
        assert!(matches!(rig.next(), UiEvent::ShowSettings));
        assert!(matches!(rig.finish(), UiEvent::Message { text, .. } if text == backend::SIGN_IN));
    }
    let w = rig.fake.world();
    assert_eq!(
        (w.recordings, w.reads, w.refreshes, w.secrets),
        (0, 0, 0, 0)
    );
}

#[test]
fn expired_access_rotates_the_stored_refresh_token() {
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.first_access_ttl = Some(-1);
    });
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    let w = rig.fake.world();
    assert_eq!(w.refreshes, 2);
    assert_eq!(
        w.keychain.as_deref(),
        Some(stored(A, "fake-rotated-2").as_str())
    );
}

#[test]
fn startup_binds_before_refresh_and_records_while_offline() {
    let (started, waiting) = mpsc::channel();
    let (resume, wait) = oneshot::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.refresh_error = Some(Error::Offline);
        w.refresh_wait = Some((started, wait));
    });
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    let status = rig.engine.status().unwrap();
    assert!(status.signed_in && status.email.is_none() && status.busy);
    assert_eq!(rig.fake.world().recordings, 1);
    resume.send(()).unwrap();
    rig.release();
    assert!(
        matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains("Check your internet connection"))
    );
    assert!(rig.engine.status().unwrap().signed_in);
    assert_eq!(rig.fake.world().credential_reads, 1);
    assert_eq!(
        rig.fake.world().keychain.as_deref(),
        Some(stored(A, "fake-credential").as_str())
    );
    rig.fake.world().refresh_error = None;
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    assert!(rig.engine.status().unwrap().email.is_some());
}

#[test]
fn rejected_refresh_clears_session() {
    let (tx, rx) = mpsc::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.refresh_error = Some(Error::Rejected(400));
        w.cleared = Some(tx);
    });
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(!rig.engine.status().unwrap().signed_in);
    assert!(rig.fake.world().keychain.is_none());
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::ShowSettings));
    assert!(matches!(rig.finish(), UiEvent::Message { text, .. } if text == backend::SIGN_IN));
    assert_eq!(rig.fake.world().recordings, 0);
}

#[test]
fn pending_speech_token_never_blocks_spell_check_or_recovery() {
    let (started, waiting) = mpsc::channel();
    let (resume, wait) = oneshot::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.secret_wait = Some((started, wait));
        w.selection = "helo world".into();
    });
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    rig.warm_cloud_dictation("new text", "New text.");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "New text.");
    assert_eq!(rig.fake.world().secrets, 0);
    resume.send(()).unwrap();
    rig.assert_pasted(&rig.dictate(), " Hello, world!");
    assert_eq!(rig.runs().len(), 3);
    let w = rig.fake.world();
    assert_eq!((w.refreshes, w.secrets, w.requests.len()), (1, 1, 2));
}

#[test]
fn access_rotation_preserves_a_pending_speech_request_for_the_same_owner() {
    let (started, waiting) = mpsc::channel();
    let (resume, wait) = oneshot::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.first_access_ttl = Some(-1);
        w.secret_wait = Some((started, wait));
        w.selection = "helo world".into();
    });
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    assert_eq!(rig.fake.world().refreshes, 2);
    resume.send(()).unwrap();
    rig.assert_pasted(&rig.dictate(), " Hello, world!");
    assert_eq!(rig.runs().len(), 2);
    assert_eq!(rig.fake.world().secrets, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sign_out_discards_a_late_speech_token() {
    let (started, waiting) = mpsc::channel();
    let (resume, wait) = oneshot::channel();
    let backend = Fake::default();
    backend.world().secret_wait = Some((started, wait));
    backend.world().owner = A;
    backend.world().keychain = Some(stored(A, "test-session"));
    let session = backend::Session::new(backend.load().unwrap());
    let fetch = tokio::spawn({
        let session = Arc::clone(&session);
        let backend = backend.clone();
        async move { session.secret(&backend).await }
    });
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    session.revoke();
    tokio::time::timeout(Duration::from_secs(3), session.sign_out(&backend))
        .await
        .unwrap()
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), fetch)
        .await
        .expect("revocation must cancel the pending request")
        .unwrap();
    assert_eq!(result, Err(Error::SignedOut));
    assert!(resume.send(()).is_err(), "late speech reply still accepted");
    assert_eq!(backend.world().secrets, 0);
    assert!(matches!(
        session.secret(&backend).await,
        Err(Error::SignedOut)
    ));
    assert!(backend.world().keychain.is_none());
}

#[test]
fn secret_prefetched_once_and_replaced_near_expiry() {
    for (ttl, expected) in [(600, 1), (60, 2)] {
        let (tx, rx) = mpsc::channel();
        let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
            w.secret_ttl = Some(ttl);
            w.prefetched = Some(tx);
        });
        rx.recv_timeout(Duration::from_secs(3))
            .expect("secret fetched before key-down");
        rig.dictate();
        rig.dictate();
        assert_eq!(rig.fake.world().secrets, expected);
    }
}

#[tokio::test]
async fn returning_owner_recovers_on_disk_choices_after_sign_in() {
    let rig = Rig::new();
    rig.dictate();
    let paths = rig.client().protected_paths().unwrap();
    let id = history_of(&rig)[0].id;
    let original = history::audio(&paths, &id.to_string()).unwrap();
    rig.engine.sign_out().await.unwrap();
    assert_eq!(
        std::fs::read(paths.audio().join(format!("{id}.wav"))).unwrap(),
        original
    );
    assert!(rig.fake.world().keychain.is_none());
    assert!(!rig.engine.status().unwrap().signed_in);
    assert!(rig.engine.status().unwrap().email.is_none());
    rig.engine
        .account(Some(("code".into(), "verifier".into())))
        .await
        .unwrap();
    assert!(rig.engine.status().unwrap().signed_in);
    assert!(rig.engine.status().unwrap().email.is_some());
    // A fresh login for this same verified owner recovers the disk copy.
    // A different owner is covered by profiles_survive_offline_restart.
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), "hello world");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    rig.dictate();
    assert_eq!(rig.fake.world().secrets, 2);
}

#[test]
fn unauthorized_requests_refresh_access_on_the_next_call() {
    let (tx, rx) = mpsc::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.token_error = Some(Error::Unauthorized);
        w.prefetched = Some(tx);
    });
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().refreshes, 2);
    rig.fake.world().model_error = Some(Error::Unauthorized);
    rig.fake.world().selection = "typo".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    rig.fake.world().newest = Some(Err(Error::Unauthorized));
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().refreshes, 3);
    rig.fake.world().model_error = None;
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().refreshes, 4);
}

#[test]
fn paste_last_keeps_local_cleanup_after_failed_polish_and_offline() {
    let rig = Rig::new();
    rig.fake.world().model_error = Some(Error::Other);
    let older = Uuid::now_v7();
    rig.dictate();
    let pasted = rig.fake.world().pastes[0].1.clone();
    for response in [
        Ok(cloud_dictation(older, "Old", "old")),
        Err(Error::Offline),
    ] {
        rig.fake.world().newest = Some(response);
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), &pasted);
    }
}

#[test]
fn paste_last_ignores_same_run_after_unchanged_spell_check() {
    let rig = Rig::new();
    rig.dictate();
    rig.fake.world().selection = "unchanged".into();
    rig.fake.world().answer = "unchanged".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(
        rig.finish(),
        UiEvent::Message {
            level: Level::Info,
            ..
        }
    ));
    let id = serde_json::from_value(rig.runs()[1]["run_id"].clone()).unwrap();
    rig.fake.world().newest = Some(Ok(cloud_dictation(id, "Unchanged", "unchanged")));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
}

#[test]
fn paste_last_rejects_unresolved_cloud_markers_before_caching() {
    let rig = Rig::new();
    let marked = "__DUMA_KEEP_0__";
    rig.fake.world().newest = Some(Ok(json!({
        "id":Uuid::now_v7(), "mode":"spell_check", "input":marked, "output":marked,
    })));
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    rig.fake.world().newest = Some(Err(Error::Offline));
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[test]
fn completed_cloud_edits_keep_local_expansions_and_solved_math() {
    for (action, input, output) in [
        (
            "spell_check",
            "send to myemail",
            "Send to writer@example.org",
        ),
        ("dictate", "myemail", "writer@example.org"),
        ("solve_math", "2+2", "2+2=4"),
    ] {
        let rig = Rig::with_history();
        rig.fake.world().newest = Some(Ok(
            json!({"id":Uuid::now_v7(),"mode":action,"input":input,"output":output}),
        ));
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), output);
    }
}

#[test]
fn paste_last_uses_newer_cloud_run() {
    let rig = Rig::new();
    rig.dictate();
    rig.warm_cloud_dictation("Cloud", "cloud");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "cloud");
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), "Cloud");
}

#[test]
fn newer_synced_history_respects_pending_recovery_and_local_start_order() {
    let rig = Rig::new();
    rig.fake.world().unverified = true;
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    rig.fake.world().unverified = false;
    rig.warm_cloud_dictation("Cloud", "cloud");
    rig.fake.world().newest = Some(Err(Error::Offline));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");

    // A newer local shortcut finished without replacing either slot.
    rig.fake.world().selection = "unchanged".into();
    rig.fake.world().answer = "unchanged".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    for (action, text) in [
        (Action::PasteLast, "Hello, world!"),
        (Action::PasteRaw, "hello world"),
    ] {
        rig.press(action);
        rig.assert_pasted(&rig.finish(), text);
    }
}

#[test]
fn both_shortcuts_use_newer_synced_history_while_latest_is_stalled() {
    let (entered, started) = mpsc::channel();
    let (release, wait) = oneshot::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.held_sync = Some((entered, wait));
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    let paths = rig.client().protected_paths().unwrap();
    let id = Uuid::now_v7();
    let row = cloud_dictation(id, " two plus two ", " 2+2=4 ");
    let mut run = terminal_response(&json!({}), &row)[0]["records"][0].take();
    run["seq"] = json!(1);
    run["data"]["evidence"]["steps"] = json!([["AI polish", " 2+2= "], ["Math", " 2+2=4 "]]);
    let choice = json!({"kind":"choice","id":id,"revision":Uuid::now_v7(),"seq":2,
        "data":{"run":id,"edits":1}});
    rig.fake.world().sync_rows = vec![run, choice];
    release.send(()).unwrap();
    rig.until(|event| matches!(event, UiEvent::Synced));
    assert_eq!(history::require_run(&paths, id).unwrap().selected, Some(1));

    // The ordinary sync page is committed. Neither a live reply nor a log
    // flush can supply this result while the shortcuts run.
    let (block, blocked) = mpsc::channel();
    rig.fake.world().blocked = Some((Block::Latest, block));
    let resume = rig.engine.log.pause();
    for (action, text) in [
        (Action::PasteRaw, " two plus two "),
        (Action::PasteLast, " 2+2= "),
    ] {
        rig.press(action);
        blocked.recv_timeout(Duration::from_secs(3)).unwrap();
        rig.assert_pasted(&rig.finish(), text);
    }
    history::set_version(&paths, id, Version::Polished).unwrap();
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), " 2+2=4 ");
    drop(resume);
    for run in &rig.runs()[1..] {
        assert_eq!(run["evidence"]["source_run_id"], json!(id));
        assert!(run["timings"]["newest_timeout"].is_number());
    }
}

#[tokio::test]
async fn paste_last_uses_cached_result_while_cloud_validation_is_stalled() {
    let rig = Rig::new();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    rig.engine.log.flush().recv().unwrap();
    rig.fake.world().newest = Some(Ok(cloud_dictation(Uuid::now_v7(), "Cloud", "cloud")));

    // The newer row cannot pass its log barrier before the paste finishes.
    let resume = rig.engine.log.pause();
    rig.press(Action::PasteLast);
    let result = rig.finish();
    drop(resume);
    rig.assert_pasted(&result, "Hello, world!");

    // Drain any late cache write before removing the temporary profile.
    rig.engine.sign_out().await.unwrap();
    let runs = rig.runs();
    assert!(runs[1]["timings"]["newest_timeout"].is_number());
    assert_eq!(runs[1]["evidence"]["source_run_id"], runs[0]["run_id"]);
    assert_eq!(rig.fake.world().pastes.len(), 2);
}

#[test]
fn paste_last_uses_cloud_after_restart() {
    let rig = Rig::with_history();
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        Uuid::now_v7(),
        "Previous session",
        "previous session",
    )));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "previous session");
}

fn timed_out_model(rig: &Rig, action: &str, input: &str) -> Uuid {
    let id = Uuid::now_v7();
    let row = json!({"id":id, "mode":action, "input":input});
    let response = terminal_response(&json!({"local_timeout":id}), &row);
    let data = &response[0]["records"][0]["data"];
    crate::log::append(&rig.profile().join("logs/duma-2026-12-25.jsonl"), data).unwrap();
    id
}

#[test]
fn paste_last_rechecks_dictation_after_restart() {
    let rig = Rig::new();
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        timed_out_model(&rig, "dictate", "hello"),
        "hello",
        "an unrelated answer invented by the model",
    )));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello");
}

#[test]
fn paste_last_strips_cloud_wrapper() {
    let rig = Rig::new();
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        timed_out_model(&rig, "dictate", "Clean"),
        "Clean",
        "<text>clean</text>",
    )));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "clean");
}

#[test]
fn custom_shortcut_and_audio_preference_are_loaded() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        {
            let p = Paths {
                root: dir.path().to_owned(),
            }
            .scoped(Some(A));
            p.ensure().unwrap();
            p.settings()
        },
        r#"{"hotkeys":{"dictate":"Alt+D","paste_last":"Alt+V"},"capture":{"save_audio":false}}"#,
    )
    .unwrap();
    let rig = Rig::start(dir);
    let keys = rig.engine.settings().unwrap().hotkeys;
    assert_eq!(keys.dictate, "Alt+D");
    assert_eq!(keys.solve_math, Channel::current().hotkeys().solve_math);
    assert!(
        keys.bindings(Mode::Idle)
            .contains(&(SOLVE_MATH.into(), keys.solve_math.clone()))
    );
    assert_eq!(keys.paste_last, "Alt+V");
    assert_eq!(keys.paste_raw, Channel::current().hotkeys().paste_raw);
    assert!(
        rig.fake
            .world()
            .bindings
            .contains(&("dictate".into(), "Alt+D".into()))
    );
    rig.dictate();
    assert_eq!(
        std::fs::read_dir(rig.profile().join("audio"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn g18_wrapper_never_reaches_selection_or_paste_last() {
    let rig = Rig::new();
    rig.fake.world().selection = "helo".into();
    rig.fake.world().answer = "<text>\nHello.\n</text>".into();
    for action in [Action::SpellCheck, Action::PasteLast] {
        rig.press(action);
        rig.finish();
    }
    assert_eq!(rig.fake.world().before, "Hello.Hello.");
}

fn secondary(event: &UiEvent) -> Option<&str> {
    match event {
        UiEvent::Secondary { label, .. } => Some(label),
        _ => None,
    }
}

fn secondary_result(event: &UiEvent) -> bool {
    matches!(event, UiEvent::Secondary { working: false, .. })
}

impl Rig {
    /// Collects every event up to and including the first one that matches.
    fn until(&self, done: impl Fn(&UiEvent) -> bool) -> Vec<UiEvent> {
        let mut seen = Vec::new();
        loop {
            let event = self.next();
            let stop = done(&event);
            seen.push(event);
            if stop {
                return seen;
            }
        }
    }
    fn assert_idle(&self) {
        assert!(!self.engine.status().unwrap().busy);
        assert!(
            !self
                .fake
                .world()
                .bindings
                .iter()
                .any(|(n, _)| n == "cancel")
        );
        assert!(self.ui.recv_timeout(Duration::from_millis(300)).is_err());
    }
    /// A spell check held at the model, with a sender that fails it.
    fn held_spell_check(&self) -> oneshot::Sender<Error> {
        let (entered, started) = mpsc::channel();
        let (fail, failure) = oneshot::channel();
        self.fake.world().selection = "helo".into();
        self.fake.world().held_polish = Some((entered, failure));
        self.press(Action::SpellCheck);
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        fail
    }
}

#[test]
fn completed_check_leaves_the_pending_action_visible() {
    for (action, expected) in [
        (Action::PasteLast, "Paste last"),
        (Action::PasteRaw, "Paste raw"),
        (Action::SolveMath, "Math"),
    ] {
        let mut queue = Queue::new();
        let at = Instant::now();
        queue.active.push(Active {
            id: A,
            action,
            at,
            control: watch::channel(Recording::Stopped(Some(at))).0,
        });
        let (tx, rx) = mpsc::channel();
        let ui: UiSink = Arc::new(move |event| tx.send(event).unwrap());
        let done = UiEvent::Done {
            action: "Spelling",
            run_id: Some(B),
            paste_outcome: PasteOutcome::Confirmed,
        };
        queue.show_result(&ui, Action::SpellCheck, done);
        assert!(matches!(rx.try_recv(), Ok(UiEvent::Working { label }) if label == expected));
        assert!(matches!(
            rx.try_recv(),
            Ok(UiEvent::Secondary { run_id, .. }) if run_id == Some(B)
        ));
    }
}

#[test]
fn spell_check_starts_and_pastes_while_fn_is_held() {
    let rig = Rig::new();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.fake.world().selection = "helo world".into();
    rig.press(Action::SpellCheck);
    let seen = rig.until(secondary_result);
    assert!(
        matches!(&seen[0], UiEvent::Secondary { working: true, label, .. } if label == "Spell check")
    );
    assert_eq!(secondary(seen.last().unwrap()), Some("Spelling pasted"));
    let spelling = serde_json::to_value(seen.last().unwrap()).unwrap();
    assert_eq!(spelling["run_id"], rig.runs()[0]["run_id"]);
    assert!(seen.iter().all(|e| secondary(e).is_some()), "{seen:?}");
    {
        let w = rig.fake.world();
        assert_eq!(w.pastes, [("Editor".into(), "Hello, world!".into())]);
        assert_eq!(w.requests[0]["mode"], "spellcheck");
    }
    // The microphone is still live and the dictation still pastes after the check.
    assert!(rig.engine.status().unwrap().busy);
    {
        let mut w = rig.fake.world();
        w.live.text = "Dictated.".into();
        w.answer = "Dictated.".into();
    }
    rig.release();
    assert!(matches!(
        rig.finish(),
        UiEvent::Done {
            run_id: Some(_),
            ..
        }
    ));
    assert_eq!(rig.fake.world().pastes.len(), 2);
    assert!(rig.fake.world().pastes[1].1.ends_with("Dictated."));
    assert_eq!(rig.fake.world().recordings, 1);
    rig.assert_idle();
    // Paste Last follows the order results reached the field.
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert!(rig.fake.world().pastes[2].1.ends_with("Dictated."));
}

#[test]
fn dictation_starts_and_finishes_while_a_spell_check_runs() {
    let rig = Rig::new();
    let fail = rig.held_spell_check();
    rig.press(Action::Dictate);
    let seen = rig.until(|e| matches!(e, UiEvent::Listening));
    assert!(
        seen.iter()
            .any(|e| matches!(e, UiEvent::Secondary { working: true, .. }))
    );
    rig.release();
    let seen = rig.until(secondary_result);
    assert!(matches!(
        &seen[seen.len() - 2],
        UiEvent::Working {
            label: "Spell check"
        }
    ));
    assert_eq!(secondary(seen.last().unwrap()), Some("Dictation pasted"));
    let dictation = serde_json::to_value(seen.last().unwrap()).unwrap();
    assert_eq!(dictation["run_id"], rig.runs()[0]["run_id"]);
    assert_eq!(rig.fake.world().pastes.len(), 1);
    // The check still runs, so the engine is busy and Escape stays bound.
    assert!(rig.engine.status().unwrap().busy);
    fail.send(Error::Offline).unwrap();
    let event = rig.next();
    assert!(
        matches!(
            &event,
            UiEvent::Message {
                level: Level::Error,
                ..
            }
        ),
        "{event:?}"
    );
    assert_eq!(rig.fake.world().pastes.len(), 1);
    rig.assert_idle();
}

#[test]
fn an_overlapped_failure_is_reported_after_the_later_result() {
    let rig = Rig::new();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.press(Action::SpellCheck); // No selection
    let seen = rig.until(secondary_result);
    assert!(matches!(
        seen.last(),
        Some(UiEvent::Secondary {
            level: Level::Error,
            ..
        })
    ));
    rig.release();
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert!(matches!(rig.ui.recv_timeout(Duration::from_secs(6)),
        Ok(UiEvent::Message { level: Level::Warning, text }) if text.contains("History")));
}

#[test]
fn escape_targets_the_primary_action_and_repeated_spell_check_does_not_double_paste() {
    let rig = Rig::new();
    let _fail = rig.held_spell_check();
    rig.press(Action::Dictate);
    rig.until(|e| matches!(e, UiEvent::Listening));
    rig.press(Action::SpellCheck);
    assert_eq!(
        secondary(&rig.next()),
        Some("Spell check already requested")
    );
    rig.press(Action::Cancel);
    let seen = rig.until(secondary_result);
    assert_eq!(secondary(seen.last().unwrap()), Some("Dictation cancelled"));
    assert!(rig.engine.status().unwrap().busy);
    rig.press(Action::Cancel);
    assert!(matches!(rig.finish(), UiEvent::Idle));
    assert_eq!(rig.fake.world().pastes.len(), 0);
    let runs = rig.runs();
    assert_eq!(runs.len(), 2);
    assert!(
        runs.iter()
            .all(|r| r["run"]["outcome"]["status"] == "cancelled")
    );
    rig.assert_idle();
}

#[test]
fn escape_cancels_a_standalone_spell_check_in_the_pill() {
    let rig = Rig::new();
    let _fail = rig.held_spell_check();
    rig.press(Action::Cancel);
    assert!(matches!(rig.finish(), UiEvent::Idle));
    assert_eq!(rig.fake.world().pastes.len(), 0);
    rig.assert_idle();
}

#[test]
fn hands_free_stops_on_fn_after_an_unverified_spell_check_pastes() {
    let rig = Rig::new();
    let start = Instant::now();
    rig.engine
        .events
        .send(Event::Press(Action::Dictate, start))
        .unwrap();
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.engine.events.send(Event::Latch).unwrap();
    assert!(matches!(rig.next(), UiEvent::HandsFree));
    {
        let mut w = rig.fake.world();
        w.selection = "helo world".into();
        w.unverified = true;
    }
    rig.press(Action::SpellCheck);
    let seen = rig.until(secondary_result);
    // An unverified paste never reads as a confirmation.
    assert_eq!(secondary(seen.last().unwrap()), Some("Spelling sent"));
    rig.engine
        .events
        .send(Event::Press(Action::Dictate, start + TAP_WINDOW))
        .unwrap();
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 2);
    rig.assert_idle();
}

#[test]
fn a_stalled_copy_never_blocks_the_microphone_shortcut() {
    let rig = Rig::new();
    let (entered, copying) = mpsc::channel();
    let (resume, held) = mpsc::channel();
    {
        let mut w = rig.fake.world();
        // Accessibility reports a space, so the check falls back to Copy.
        w.selection = "helo world".into();
        w.opaque_reads = 1;
        w.held_copy = Some((entered, held));
    }
    rig.press(Action::SpellCheck);
    copying.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.press(Action::Dictate);
    rig.until(|e| matches!(e, UiEvent::Listening));
    resume.send(()).unwrap();
    let seen = rig.until(secondary_result);
    assert_eq!(secondary(seen.last().unwrap()), Some("Spelling pasted"));
    let spelling = serde_json::to_value(seen.last().unwrap()).unwrap();
    assert_eq!(spelling["run_id"], rig.runs()[0]["run_id"]);
    rig.release();
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 2);
    rig.assert_idle();
}

#[test]
fn status_reports_busy_only_while_a_run_is_active() {
    let rig = Rig::new();
    assert!(!rig.engine.status().unwrap().busy);
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    assert!(rig.engine.status().unwrap().busy);
    rig.release();
    rig.finish();
    assert!(!rig.engine.status().unwrap().busy);
}

#[test]
fn restart_waits_for_a_quiet_engine_and_never_interrupts_work() {
    let rig = Rig::new();
    let quiet = Duration::from_secs(10);
    assert!(rig.engine.try_reserve_restart(quiet).is_none());
    rig.press(Action::Dictate);
    assert!(rig.reserve_restart().is_none());
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.release();
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert!(rig.engine.try_reserve_restart(quiet).is_none());
    assert!(rig.reserve_restart().is_some());

    let spell = blocked(Block::Model, Action::SpellCheck);
    assert!(spell.reserve_restart().is_none());
    cancel(&spell);
}

#[tokio::test]
async fn restart_refuses_new_work_until_a_failed_install_releases_it() {
    let rig = Rig::new();
    let engine = &rig.engine;
    let restart = rig.reserve_restart().unwrap();
    assert!(rig.reserve_restart().is_none());
    for action in [Action::Dictate, Action::SpellCheck, Action::PasteLast] {
        rig.press(action);
    }
    assert!(engine.set_settings(engine.settings().unwrap()).is_err());
    assert!(engine.set_shortcut_mode(ShortcutMode::Record).is_err());
    assert!(engine.sign_out().await.is_err());
    assert!(
        engine
            .sign_in(
                |_| panic!("unexpected browser launch"),
                || panic!("unexpected focus")
            )
            .await
            .is_err()
    );
    assert!(engine.settings_activity().is_err());
    assert!(engine.with_profile(|_| Ok(())).is_err());
    // The status reply is ordered after all three presses.
    assert!(engine.status().unwrap().signed_in);
    assert_eq!(rig.fake.world().recordings, 0);
    assert!(rig.ui.try_recv().is_err());

    drop(restart);
    engine.set_settings(engine.settings().unwrap()).unwrap();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
}

#[test]
fn restart_waits_for_history_writes_and_their_data_survives_a_failed_install() {
    let rig = Rig::new();
    let engine = &rig.engine;
    std::thread::scope(|scope| {
        let (started, writing) = mpsc::channel();
        let (release, finish) = mpsc::channel();
        scope.spawn(move || {
            engine
                .with_profile(|paths| {
                    let draft = paths.root.join("draft");
                    std::fs::write(&draft, "pending")?;
                    started.send(()).unwrap();
                    finish.recv_timeout(Duration::from_secs(5)).unwrap();
                    std::fs::write(&draft, "saved")?;
                    Ok(())
                })
                .unwrap();
        });
        writing.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(rig.reserve_restart().is_none(), "active feedback write");
        release.send(()).unwrap();
    });

    let install = || -> std::io::Result<()> {
        let _reservation = rig.reserve_restart().unwrap();
        assert!(engine.with_profile(|_| Ok(())).is_err());
        Err(std::io::ErrorKind::Interrupted.into())
    };
    assert_eq!(
        install().unwrap_err().kind(),
        std::io::ErrorKind::Interrupted
    );
    let draft = engine
        .with_profile(|paths| Ok(std::fs::read_to_string(paths.root.join("draft"))?))
        .unwrap();
    assert_eq!(draft, "saved");
}

#[test]
fn restart_defers_to_settings_even_when_no_job_is_running() {
    let rig = Rig::new();
    let engine = &rig.engine;
    engine.status().unwrap();
    let quiet = Duration::from_millis(200);
    std::thread::sleep(quiet);
    assert!(engine.try_reserve_restart(quiet).is_some());
    engine.settings_blurred();
    assert!(engine.try_reserve_restart(quiet).is_none());
    let operation = engine.settings_activity().unwrap();
    assert!(rig.reserve_restart().is_none());
    drop(operation);
    engine.set_shortcut_mode(ShortcutMode::Record).unwrap();
    assert!(rig.reserve_restart().is_none());
    engine.set_shortcut_mode(ShortcutMode::Global).unwrap();
    assert!(rig.reserve_restart().is_some());
}

#[test]
fn stale_press_predating_the_last_shortcut_is_dropped() {
    let rig = Rig::new();
    let during_run = Instant::now();
    rig.dictate();
    rig.engine
        .events
        .send(Event::Press(Action::PasteLast, during_run))
        .unwrap();
    // The status reply is ordered after the stale press.
    rig.engine.status().unwrap();
    assert_eq!(rig.fake.world().pastes.len(), 1);
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 2);
}

#[test]
fn meaning_guard_protects_spell_check_and_cloud_recovery() {
    let rig = Rig::new();
    let source = "do not email Sam at 5";
    rig.fake.world().selection = source.into();
    rig.fake.world().answer = "<text>Do not email Jo at 5.</text>".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(rig.fake.world().selection, source);
    assert_eq!(rig.fake.world().pastes.len(), 0);
    assert_eq!(history_of(&rig)[0].original.as_deref(), Some(source));
    assert!(rig.runs()[0]["evidence"]["guard_rejected"].is_string());

    for (mode, expected) in [
        ("spell_check", source),
        ("dictate", "Do not email Sam at 5"),
    ] {
        let rig = Rig::new();
        rig.fake.world().newest = Some(Ok(json!({
            "id": timed_out_model(&rig, mode, source), "mode": mode, "input": source, "output": "Do not email Sam at 6."
        })));
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), expected);
    }
}

#[test]
fn spelling_preserves_symbolic_operators_on_delivery_and_recovery() {
    for (source, changed) in [
        ("n-1", "n+1"),
        ("x+y", "x-y"),
        ("a/b", "a*b"),
        ("2-x", "2+x"),
    ] {
        let rig = Rig::new();
        rig.fake.world().selection = source.into();
        rig.fake.world().answer = changed.into();
        rig.press(Action::SpellCheck);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
        assert_eq!(rig.fake.world().selection, source);
        assert_eq!(rig.fake.world().pastes.len(), 0);

        let restarted = Rig::new();
        restarted.fake.world().newest = Some(Ok(json!({
            "id": timed_out_model(&restarted, "spell_check", source), "mode": "spell_check", "input": source, "output": changed
        })));
        restarted.press(Action::PasteLast);
        restarted.assert_pasted(&restarted.finish(), source);
    }
}

#[tokio::test]
async fn meaning_guard_keeps_the_transcript_on_delivery_and_retry() {
    for (source, output, fallback) in [
        ("do not approve", "Approve.", "Do not approve"),
        (
            "please approve the plan",
            "Please reject the plan now.",
            "Please approve the plan",
        ),
    ] {
        let rig = Rig::new();
        rig.fake.world().samples = Some(vec![0.25; 12_500]);
        rig.fake.world().live.text = source.into();
        rig.fake.world().answer = output.into();
        rig.assert_pasted(&rig.dictate(), fallback);
        let id = history_of(&rig)[0].id;
        for mode in [RetryMode::Polish, RetryMode::Full] {
            rig.engine.retry_recording(id, mode).await.unwrap();
            let retry = history_of(&rig).remove(0);
            assert_eq!(retry.original.as_deref(), Some(source));
            assert!(retry.failure.unwrap().contains("changed too much"));
            assert_eq!(retry.text, "");
            assert_eq!(retry.text_retry, Some(RetryMode::Polish));
            assert_eq!(rig.fake.world().pastes.len(), 1);
        }
        let restarted = Rig::new();
        restarted.fake.world().newest = Some(Ok(cloud_dictation(
            timed_out_model(&restarted, "dictate", source),
            source,
            output,
        )));
        restarted.press(Action::PasteLast);
        restarted.assert_pasted(&restarted.finish(), fallback);
    }
}

#[test]
fn meaning_guard_accepts_spelling_without_weakening_negation() {
    for (source, output) in [
        ("Helo world", "Hello, world!"),
        ("Teh dog doesnt bark", "The dog doesn't bark."),
        ("I've finishd", "I have finished."),
    ] {
        let rig = Rig::new();
        rig.fake.world().selection = source.into();
        rig.fake.world().answer = output.into();
        rig.press(Action::SpellCheck);
        rig.assert_pasted(&rig.finish(), output);
    }
}

#[test]
fn only_local_math_can_supply_an_answer() {
    for (model, expected, rejected) in [
        ("120+3=", "120+3=123", false),
        (
            "120+3=123",
            "One hundred and twenty plus three equals",
            true,
        ),
        ("120-3=", "One hundred and twenty plus three equals", true),
    ] {
        let rig = Rig::new();
        let mut settings = rig.engine.settings().unwrap();
        settings.math_dictation = true;
        rig.engine.set_settings(settings).unwrap();
        rig.fake.world().live.text = "one hundred and twenty plus three equals".into();
        rig.fake.world().answer = model.into();
        rig.assert_pasted(&rig.dictate(), expected);
        assert_eq!(rig.fake.world().requests.len(), 1);
        assert_eq!(
            rig.runs()[0]["evidence"]["guard_rejected"].is_string(),
            rejected
        );
    }
}

#[test]
fn meaning_guard_delivers_a_clear_correction() {
    let rig = Rig::new();
    rig.fake.world().live.text = "Friday, sorry, Monday".into();
    rig.fake.world().answer = "Monday.".into();
    rig.assert_pasted(&rig.dictate(), "Monday.");
    assert!(rig.runs()[0]["evidence"]["guard_rejected"].is_null());
}

#[test]
fn rejected_polish_preserves_speech() {
    let rig = Rig::new();
    rig.fake.world().answer =
        "Here is a long, unrelated answer with new information from the model.".into();
    let spoken = rig.fake.world().live.text.clone();
    rig.assert_pasted(&rig.dictate(), &crate::text::rules_cleanup(&spoken));
    assert!(rig.runs()[0]["evidence"]["guard_rejected"].is_string());
}

#[test]
fn failed_polish_still_delivers_the_spoken_words() {
    let rig = Rig::new();
    rig.fake.world().model_error = Some(Error::Other);
    let spoken = rig.fake.world().live.text.clone();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    let pasted = rig.fake.world().pastes[0].1.clone();
    assert_eq!(pasted.trim(), crate::text::rules_cleanup(&spoken));
    assert_eq!(history_of(&rig)[0].polish, Some("failed"));
    assert_eq!(rig.fake.world().requests.len(), 1);
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes[1].1, pasted);
}

impl Rig {
    fn runs(&self) -> Vec<Value> {
        self.engine.log.flush().recv().unwrap();
        let mut rows = Vec::new();
        for entry in std::fs::read_dir(self.profile().join("logs")).unwrap() {
            let data = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            for line in data.lines() {
                let row: Value = serde_json::from_str(line).unwrap();
                if row["event"] == "run_completed" {
                    assert!(uuid::Uuid::parse_str(row["run_id"].as_str().unwrap()).is_ok());
                    rows.push(row);
                }
            }
        }
        rows
    }
}

#[test]
fn only_live_failures_before_session_ready_replace_the_secret() {
    for (ready, expected) in [(None, 2), (Some(10), 1)] {
        let rig = Rig::new();
        rig.fake.world().live.session_ready_ms = ready;
        rig.fake.world().live.error = Some("disconnected".into());
        assert!(matches!(rig.dictate(), UiEvent::Message { .. }));
        rig.fake.world().live.error = None;
        assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
        assert_eq!(rig.fake.world().secrets, expected);
    }
}

#[test]
fn live_failure_discards_partial_text_without_polish_or_paste() {
    let rig = Rig::new();
    rig.fake.world().live.error = Some("disconnected".into());
    // Hold the terminal log write to inspect what would survive a crash.
    let resume = rig.engine.log.pause();
    assert!(matches!(
        rig.dictate(),
        UiEvent::Message { level: Level::Error, text } if text == "Transcription failed, so try again. The audio was saved."
    ));
    assert_eq!(rig.fake.world().requests.len(), 0);
    assert_eq!(rig.fake.world().pastes.len(), 0);
    let marker = std::fs::read_dir(rig.profile().join("pending-recordings"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert_eq!(std::fs::read_to_string(marker).unwrap().lines().count(), 1);
    drop(resume);
    let rows = rig.runs();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["run"]["outcome"]["stage"], "transcription");
    assert_eq!(rows[0]["schema"], crate::log::SCHEMA_VERSION);
    assert_eq!(rows[0]["evidence"]["transcript"]["error"], "disconnected");
}

#[test]
fn a7_excluded_dictation_and_paste_last_never_read_or_log_the_field() {
    let rig = Rig::new();
    rig.fake.world().app = "Bitwarden".into();
    rig.fake.world().before = "private-value".into();
    rig.dictate();
    assert!(!history_of(&rig)[0].has_audio);
    rig.press(Action::PasteLast);
    rig.finish();
    let w = rig.fake.world();
    assert_eq!((w.reads, w.observed), (0, 0));
    assert_eq!(w.pastes.len(), 2);
    assert_eq!(w.pastes[0].1, "Hello, world!");
    for data in [w.requests[0].to_string(), json!(rig.runs()).to_string()] {
        assert!(!data.contains("private-value") && !data.contains("sensitive-title"));
    }
}

#[test]
fn a7_excluded_spell_check_refuses_before_selection_or_model() {
    let rig = Rig::new();
    rig.fake.world().app = "1Password".into();
    rig.fake.world().selection = "private-selection".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(),UiEvent::Message{text,..} if text.contains("excluded")));
    let w = rig.fake.world();
    assert_eq!(w.reads, 0);
    assert!(w.pastes.is_empty() && w.requests.is_empty());
    assert!(!json!(rig.runs()).to_string().contains("private-selection"));
    assert_unlisted(&rig);
}

#[test]
fn a7_recheck_exclusions_when_focus_changes_before_paste() {
    let rig = Rig::new();
    rig.fake.world().switch_to = Some("KeePass".into());
    rig.dictate();
    let w = rig.fake.world();
    assert_eq!(w.pastes.len(), 1);
    assert_eq!((w.reads, w.observed), (1, 0));
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Block {
    Live,
    Model,
    Latest,
}
impl Fake {
    async fn wait_for_server(&self, path: &str) -> Result<Option<String>, Error> {
        if path == "/rest/v1/rpc/latest_writing" {
            self.pause(Block::Latest).await;
        }
        if path == "/functions/v1/token" {
            let wait = self.world().secret_wait.take();
            if let Some((started, resume)) = wait {
                started.send(()).unwrap();
                resume.await.map_err(|_| Error::SignedOut)?;
            }
        }
        if path != "/functions/v1/polish" {
            return Ok(None);
        }
        self.world().model_started += 1;
        self.pause(Block::Model).await;
        let release = self.world().release_polish.take();
        if let Some((entered, resume)) = release {
            entered.send(()).unwrap();
            resume.await.unwrap();
        }
        let held = self.world().held_polish.take();
        if let Some((entered, fail)) = held {
            entered.send(()).unwrap();
            return Err(fail.await.unwrap());
        }
        let gate = self.world().polish_gate.take();
        match gate {
            Some(gate) => Ok(Some(gate.respond().await)),
            None => Ok(None),
        }
    }

    async fn pause(&self, stage: Block) {
        let blocked = self.world().blocked.clone();
        if let Some((target, entered)) = blocked
            && stage == target
        {
            entered.send(()).unwrap();
            std::future::pending::<()>().await;
        }
    }
}

fn cancel(rig: &Rig) {
    rig.press(Action::Cancel);
    assert!(matches!(rig.finish(), UiEvent::Idle));
    assert_eq!(rig.fake.world().pastes.len(), 0);
    assert_eq!(rig.runs()[0]["run"]["outcome"]["status"], "cancelled");
    assert!(!rig.fake.world().bindings.iter().any(|(n, _)| n == "cancel"));
}

#[test]
fn a8_save_while_recording_keeps_cancel_and_cancel_saves_wav() {
    let rig = Rig::new();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.engine
        .set_settings(rig.engine.settings().unwrap())
        .unwrap();
    assert!(rig.fake.world().bindings.iter().any(|(n, _)| n == "cancel"));
    cancel(&rig);
    assert_eq!(
        std::fs::read_dir(rig.profile().join("audio"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn late_focus_after_cancel_preserves_only_permitted_audio_without_delaying_paste() {
    for (app, secure, allowed) in [
        ("Editor", false, true),
        ("Editor", true, false),
        ("Bitwarden", false, false),
    ] {
        let rig = Rig::new();
        rig.assert_pasted(&rig.dictate(), "Hello, world!");
        let paths = rig.client().protected_paths().unwrap();
        let (entered, started) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let (paste, pasted) = mpsc::channel();
        {
            let mut w = rig.fake.world();
            w.samples = Some(vec![0.2; 1200]);
            w.held_focus = Some((entered, held));
            w.pasted = Some(paste);
            w.app = app.into();
            w.secure = secure;
        }
        rig.press(Action::Dictate);
        assert!(matches!(rig.next(), UiEvent::Listening));
        started.recv_timeout(Duration::from_secs(3)).unwrap();
        rig.fake.world().app = "Editor".into();
        rig.fake.world().secure = false;
        rig.press(Action::Cancel);
        rig.press(Action::PasteLast);
        pasted.recv_timeout(Duration::from_secs(3)).unwrap();
        // Hold the original focus reply beyond the old post-stop cutoff.
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(std::fs::read_dir(paths.audio()).unwrap().count(), 1);
        assert_eq!(secondary(&rig.finish()), Some("Paste last · Pasted"));
        assert_eq!(rig.fake.world().pastes[1].1, "Hello, world!");
        release.send(()).unwrap();
        assert!(matches!(rig.finish(), UiEvent::Idle));
        let cancelled = history_of(&rig)
            .into_iter()
            .find(|item| item.outcome == "cancelled")
            .unwrap();
        assert_eq!(cancelled.has_audio, allowed);
        assert_eq!(rig.fake.world().pastes.len(), 2);
        assert_eq!(
            std::fs::read_dir(paths.audio()).unwrap().count(),
            if allowed { 2 } else { 1 }
        );
        if allowed {
            let audio = history::audio(&paths, &cancelled.id.to_string()).unwrap();
            let wav = hound::WavReader::new(audio.as_slice()).unwrap();
            assert_eq!(wav.duration(), 1200);
        }
    }
}

fn blocked(stage: Block, action: Action) -> Rig {
    let rig = Rig::new();
    let (tx, rx) = mpsc::channel();
    rig.fake.world().blocked = Some((stage, tx));
    rig.fake.world().selection = "selected".into();
    rig.press(action);
    if action == Action::Dictate {
        assert!(matches!(rig.next(), UiEvent::Listening));
        rig.release();
    }
    rx.recv_timeout(Duration::from_secs(3))
        .expect("stage never started");
    rig
}

#[test]
fn a8_cancel_live_transcription() {
    cancel(&blocked(Block::Live, Action::Dictate));
}
#[test]
fn a8_cancel_polishing() {
    let rig = blocked(Block::Model, Action::Dictate);
    cancel(&rig);
    let item = &history_of(&rig)[0];
    assert_eq!(item.outcome, "cancelled");
    assert!(item.has_audio && item.original.is_some());
    rig.fake.world().newest = Some(Ok(cloud_dictation(item.id, "cancelled", "cancelled")));
    rig.fake.world().newest_dictation = Some(item.id);
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    }
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[test]
fn unreadable_log_never_overrides_a_chosen_version() {
    let rig = Rig::new();
    let paths = Paths {
        root: rig.profile(),
    };
    rig.fake.world().live.text = " hello world ".into();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    let id = history_of(&rig)[0].id;
    history::set_version(&paths, id, Version::Raw).unwrap();
    std::fs::rename(paths.logs(), paths.root.join("unavailable")).unwrap();
    rig.fake.world().newest = Some(Ok(cloud_dictation(Uuid::now_v7(), "unknown", "unknown")));
    rig.press(Action::PasteLast);
    assert!(matches!(
        rig.finish(),
        UiEvent::Message {
            level: Level::Error,
            ..
        }
    ));
    assert_eq!(rig.fake.world().pastes.len(), 1);
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), " hello world ");
}

#[test]
fn unreadable_log_cannot_replace_the_last_eligible_paste() {
    let rig = Rig::new();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    rig.runs();
    let logs = rig.profile().join("logs");
    std::fs::rename(&logs, rig.profile().join("unavailable")).unwrap();
    rig.fake.world().newest = Some(Ok(cloud_dictation(Uuid::now_v7(), "unknown", "unknown")));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
}

#[test]
fn failed_terminal_write_blocks_only_that_remote_result_after_log_recovery() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.capture.save_audio = false;
    rig.engine.set_settings(settings).unwrap();
    rig.fake.world().live.text = " hello world ".into();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    let paths = rig.client().protected_paths().unwrap();
    let previous = history_of(&rig)[0].id;
    assert!(!job::pending_result(&paths, previous).exists());
    history::set_version(&paths, previous, Version::Raw).unwrap();

    let (entered, started) = mpsc::channel();
    rig.fake.world().blocked = Some((Block::Model, entered));
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.release();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    let marker = std::fs::read_dir(&paths.root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "pending"))
        .unwrap();
    assert_eq!(marker.metadata().unwrap().len(), 0);
    let cancelled = Uuid::parse_str(marker.file_stem().unwrap().to_str().unwrap()).unwrap();
    assert!(!recording::marker(&paths, cancelled).exists());
    let paused = rig.profile().join("paused");
    std::fs::rename(paths.logs(), &paused).unwrap();
    rig.press(Action::Cancel);
    assert!(matches!(rig.finish(), UiEvent::Idle));
    let other = Uuid::now_v7();
    rig.client()
        .log_event("shortcut_pressed", json!({"run_id":other}));
    rig.engine.log.flush().recv().unwrap();
    std::fs::rename(paused, paths.logs()).unwrap();
    assert!(history::find(&paths, cancelled).unwrap().is_none());
    assert!(marker.exists());
    rig.fake.world().newest = Some(Ok(cloud_dictation(cancelled, "late result", "late result")));
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        rig.assert_pasted(&rig.finish(), " hello world ");
    }
    let paths = rig.client().protected_paths().unwrap();
    assert!(history::find(&paths, cancelled).unwrap().is_none());
    assert_eq!(
        history::latest(&paths, crate::backend::Latest::Result)
            .unwrap()
            .unwrap()
            .text,
        "Hello, world!"
    );

    drop(rig.engine);
    let rig = Rig::start(rig.dir);
    rig.fake.world().newest = Some(Ok(cloud_dictation(cancelled, "late result", "late result")));
    rig.fake.world().newest_dictation = Some(cancelled);
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        // Restart now restores the previous eligible local version, never the cancelled one.
        rig.assert_pasted(&rig.finish(), " hello world ");
    }
    rig.fake.world().newest = Some(Ok(cloud_dictation(other, "cloud", "cloud")));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "cloud");
}

#[test]
fn failed_interrupted_write_blocks_remote_paste_until_recovery_succeeds() {
    let rig = Rig::new();
    let paths = rig.client().protected_paths().unwrap();
    let id = Uuid::now_v7();
    let checkpoint = recording::marker(&paths, id);
    std::fs::create_dir_all(checkpoint.parent().unwrap()).unwrap();
    std::fs::write(&checkpoint, crate::log::now_rfc3339()).unwrap();
    let path = paths.audio().join(format!("{id}.wav"));
    let mut wav = hound::WavWriter::create(path, job::wav_spec()).unwrap();
    wav.write_sample(1_i16).unwrap();
    wav.finalize().unwrap();
    // A directory at today's log path permits History reads but refuses append.
    rig.engine.log.flush().recv().unwrap();
    let paused = paths.root.join("paused");
    std::fs::rename(paths.logs(), &paused).unwrap();
    let date = crate::log::now_rfc3339();
    std::fs::create_dir_all(paths.logs().join(format!("duma-{}.jsonl", &date[..10]))).unwrap();
    assert!(recording::recover(&paths).is_err());
    assert!(checkpoint.is_file());
    std::fs::rename(paths.logs(), paths.root.join("blocked")).unwrap();
    std::fs::rename(paused, paths.logs()).unwrap();
    assert!(history::find(&paths, id).unwrap().is_none());
    rig.fake.world().newest = Some(Ok(cloud_dictation(id, "late result", "late result")));
    rig.fake.world().newest_dictation = Some(id);
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    }
    assert_eq!(rig.fake.world().pastes.len(), 0);
    recording::recover(&paths).unwrap();
    assert!(!checkpoint.exists());
    assert_eq!(
        history::find(&paths, id).unwrap().unwrap().outcome,
        "interrupted"
    );
}

#[test]
fn cancelled_cloud_result_does_not_hide_an_earlier_dictation() {
    let rig = Rig::new();
    rig.fake.world().live.text = " hello world ".into();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    let (entered, started) = mpsc::channel();
    rig.fake.world().blocked = Some((Block::Model, entered));
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.release();
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    rig.press(Action::Cancel);
    assert!(matches!(rig.finish(), UiEvent::Idle));
    let item = &history_of(&rig)[0];
    assert_eq!(item.outcome, "cancelled");
    rig.fake.world().newest = Some(Ok(cloud_dictation(item.id, "unconfirmed", "unconfirmed")));
    rig.fake.world().newest_dictation = Some(item.id);
    for (action, expected) in [
        (Action::PasteLast, "Hello, world!"),
        (Action::PasteRaw, " hello world "),
    ] {
        rig.press(action);
        rig.assert_pasted(&rig.finish(), expected);
    }
    assert_eq!(rig.fake.world().pastes.len(), 3);
}

#[test]
fn unplugged_mic_keeps_available_samples_without_delivery() {
    let rig = Rig::new();
    rig.fake.world().stop_error = Some("microphone disconnected");
    assert!(matches!(rig.dictate(), UiEvent::Message { .. }));
    let item = &history_of(&rig)[0];
    assert!(item.has_audio && item.failure.is_some());
    rig.fake.world().newest = Some(Ok(cloud_dictation(item.id, "late", "late")));
    rig.fake.world().newest_dictation = Some(item.id);
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    }
    assert_eq!(rig.fake.world().pastes.len(), 0);
}
#[test]
fn a8_save_while_working_keeps_cancel_and_cancel_stops_spell_check() {
    let rig = blocked(Block::Model, Action::SpellCheck);
    let mut settings = rig.engine.settings().unwrap();
    settings.hotkeys.cancel = "Ctrl+K".into();
    rig.engine.set_settings(settings).unwrap();
    assert!(
        rig.fake
            .world()
            .bindings
            .contains(&("cancel".into(), "Ctrl+K".into()))
    );
    cancel(&rig);
    assert_unlisted(&rig);
    let id = serde_json::from_value(rig.runs()[0]["run_id"].clone()).unwrap();
    let paths = rig.client().protected_paths().unwrap();
    let stopped = history::find(&paths, id).unwrap().unwrap();
    assert_eq!(stopped.action, "spell_check");
    assert_eq!(stopped.outcome, "cancelled");
    assert_eq!(stopped.original, None);
    rig.fake.world().blocked = None;
    rig.fake.world().newest = Some(Ok(
        json!({"id":id, "mode":"spell_check", "input":"late spelling", "output":"late spelling"}),
    ));
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[test]
fn a9_failed_audio_write_is_recorded_and_never_reported_saved() {
    let rig = Rig::new();
    let audio = rig.profile().join("audio");
    std::fs::rename(&audio, rig.profile().join("empty")).unwrap();
    std::fs::write(audio, []).unwrap();
    rig.fake.world().live.error = Some("offline".into());
    assert!(
        matches!(rig.dictate(),UiEvent::Message{text,..} if text.contains("could not be saved") && !text.contains("was saved"))
    );
    assert!(rig.runs()[0]["run"]["audio"]["failed"].is_string());
}

#[test]
fn a9_disabled_audio_is_not_reported_saved() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.capture.save_audio = false;
    rig.engine.set_settings(settings).unwrap();
    rig.fake.world().live.error = Some("offline".into());
    assert!(matches!(rig.dictate(),UiEvent::Message{text,..} if !text.contains("was saved")));
}

#[test]
fn completion_reports_verification_without_exposing_text_or_timing() {
    for expected in ["Confirmed", "Unverified"] {
        let rig = Rig::new();
        rig.fake.world().unverified = expected == "Unverified";
        let ui = json!(rig.dictate());
        let report = &rig.runs()[0]["run"]["outcome"]["delivery"];
        assert_eq!(report["paste_outcome"], expected);
        let run = &rig.runs()[0];
        assert!(run["evidence"].get("field_context").is_none());
        let times = &run["timings"];
        let started = times["paste_started"].as_u64().unwrap();
        let released = times["key_released"].as_u64().unwrap();
        assert_eq!(times["press_to_paste_ms"], started + 12);
        assert_eq!(times["release_to_paste_ms"], started + 12 - released);
        if expected == "Confirmed" {
            assert_eq!(times["press_to_observed_ms"], started + 35);
            assert_eq!(times["release_to_observed_ms"], started + 35 - released);
        } else {
            assert!(times.get("press_to_observed_ms").is_none());
            assert!(times.get("release_to_observed_ms").is_none());
        }
        for key in [
            "job_started",
            "socket_started",
            "prepared",
            "delivery_queued",
            "delivery_lock_started",
            "delivery_started",
            "http_started",
        ] {
            assert!(times[key].is_number(), "{key}");
        }
        assert_eq!(report["restored_clipboard"], true);
        assert_eq!(
            ui,
            json!({"type":"done", "action":"Dictation", "paste_outcome":expected, "run_id":run["run_id"]})
        );
        if expected == "Unverified" {
            rig.fake.world().newest = Some(Ok(cloud_dictation(
                Uuid::now_v7(),
                "Different",
                "different",
            )));
            rig.press(Action::PasteLast);
            rig.assert_pasted(&rig.finish(), "Hello, world!");
        }
    }
}

#[cfg(not(feature = "audio"))]
#[test]
fn a11_headless_build_only_disables_the_native_microphone() {
    let native = Native {
        hotkeys: None,
        events: mpsc::channel().0,
        key_error: None,
        client: Http::new("http://127.0.0.1", "fake").unwrap(),
    };
    let (tx, _rx) = unbounded_channel();
    assert!(native.record(None, recording::Chunks::live(tx)).is_err());
    assert!(matches!(Rig::new().dictate(), UiEvent::Done { .. }));
}

#[test]
fn r12_invalid_settings_are_backed_up_and_warn_until_explicit_repair() {
    let dir = tempfile::tempdir().unwrap();
    let path = {
        let p = Paths {
            root: dir.path().to_owned(),
        }
        .scoped(Some(A));
        p.ensure().unwrap();
        p.settings()
    };
    let bad = b"{broken";
    std::fs::write(&path, bad).unwrap();
    std::fs::write(
        dir.path().join("device.json"),
        br#"{"capture":{"save_audio":false,"excluded_apps":["Private"]}}"#,
    )
    .unwrap();
    let rig = Rig::start(dir);
    let status = json!(rig.engine.status().unwrap());
    assert!(
        status["settings_warning"]
            .as_str()
            .is_some_and(|s| s.contains("settings.invalid.json"))
    );
    assert_eq!(std::fs::read(&path).unwrap(), bad);
    let mut edited = rig.engine.settings().unwrap();
    assert!(!edited.capture.save_audio);
    assert!(edited.is_excluded(Some("Private"), None));
    edited.hotkeys.dictate = "Ctrl+T".into();
    rig.engine.set_settings(edited).unwrap();
    assert!(json!(rig.engine.status().unwrap())["settings_warning"].is_null());
    assert_eq!(
        std::fs::read(path.with_extension("invalid.json")).unwrap(),
        bad
    );
}

#[test]
fn damaged_device_settings_stop_capture_until_repaired() {
    let dir = tempfile::tempdir().unwrap();
    let device = Paths {
        root: dir.path().to_owned(),
    };
    let account = device.scoped(Some(A));
    account.ensure().unwrap();
    let mut saved = Settings {
        math_spell_check: true,
        ..Settings::default()
    };
    saved.hotkeys.dictate = "Ctrl+T".into();
    saved.save(&account.settings()).unwrap();
    std::fs::write(dir.path().join("device.json"), b"{broken").unwrap();
    let rig = Rig::start(dir);
    let settings = rig.engine.settings().unwrap();
    assert!(!settings.capture.save_audio);
    for action in [Action::Dictate, Action::SpellCheck, Action::SolveMath] {
        rig.press(action);
        assert!(matches!(rig.next(), UiEvent::Message { .. }));
    }
    assert_eq!(rig.fake.world().requests.len(), 0);
    assert_eq!(
        std::fs::read_dir(rig.profile().join("audio"))
            .unwrap()
            .count(),
        0
    );
    assert_eq!(settings.hotkeys.dictate, "Ctrl+T");
    assert!(settings.math_spell_check);
    rig.engine.set_settings(settings).unwrap();
    assert!(rig.engine.status().unwrap().settings_warning.is_none());
    let (reloaded, warning) = Settings::profile(&device, &account);
    assert!(warning.is_none());
    assert_eq!(reloaded.hotkeys.dictate, "Ctrl+T");
    assert!(reloaded.math_spell_check);
    assert!(!reloaded.capture.save_audio);
}

#[test]
fn status_keeps_binding_failures_and_checks_listener_liveness_each_time() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    let failures = vec![(DICTATE.to_owned(), "unavailable".to_owned())];
    rig.fake.world().listener.errors.clone_from(&failures);
    rig.engine.set_settings(settings.clone()).unwrap();
    assert_eq!(rig.engine.status().unwrap().shortcut_errors, failures);
    rig.fake.world().listener.stopped = true;
    let status = rig.engine.status().unwrap();
    assert!(!status.listener_running);
    assert_eq!(status.shortcut_errors, failures);
    rig.fake.world().listener.errors.clear();
    settings
        .hotkeys
        .cancel
        .clone_from(&settings.hotkeys.dictate);
    rig.engine.set_settings(settings.clone()).unwrap();
    assert_eq!(rig.engine.status().unwrap().shortcut_errors[0].0, CANCEL);
    settings.hotkeys.cancel = "Escape".into();
    rig.engine.set_settings(settings).unwrap();
    assert_eq!(rig.engine.status().unwrap().shortcut_errors, []);
}

#[test]
fn startup_with_unbound_core_shortcuts_keeps_other_keys_and_recovers_individually() {
    let dir = tempfile::tempdir().unwrap();
    let mut settings = Settings::default();
    settings.hotkeys.dictate.clear();
    settings.hotkeys.spell_check.clear();
    settings.save(&dir.path().join("settings.json")).unwrap();
    let rig = Rig::start(dir);
    let status = rig.engine.status().unwrap();
    assert_eq!(status.missing_shortcuts, [DICTATE, SPELL_CHECK]);
    assert_eq!(status.shortcut_errors, []);
    assert_eq!(
        rig.fake.world().bindings,
        settings.hotkeys.bindings(Mode::Idle)
    );

    settings.hotkeys.dictate = "Ctrl+K".into();
    rig.engine.set_settings(settings.clone()).unwrap();
    assert_eq!(
        rig.engine.status().unwrap().missing_shortcuts,
        [SPELL_CHECK]
    );
    settings.hotkeys.spell_check = "Ctrl+J".into();
    rig.engine.set_settings(settings).unwrap();
    assert_eq!(
        rig.engine.status().unwrap().missing_shortcuts,
        Vec::<&str>::new()
    );
}

#[test]
fn clearing_shortcuts_releases_keys_and_reset_preserves_preferences() {
    let rig = Rig::with_fn();
    let mut settings = rig.engine.settings().unwrap();
    settings.capture.save_audio = false;
    settings.hotkeys.dictate.clear();
    settings.hotkeys.solve_math.clear();
    rig.engine.set_settings(settings.clone()).unwrap();
    assert_eq!(
        rig.fake.world().bindings,
        settings.hotkeys.bindings(Mode::Idle)
    );
    assert!(
        rig.fake
            .world()
            .bindings
            .iter()
            .any(|(name, _)| name == SPELL_CHECK)
    );
    let status = rig.engine.status().unwrap();
    assert_eq!(status.shortcut_errors, []);
    assert_eq!(status.missing_shortcuts, [DICTATE]);
    assert_eq!(status.default_hotkeys, Channel::current().hotkeys());
    settings.hotkeys = status.default_hotkeys;
    rig.engine.set_settings(settings.clone()).unwrap();
    assert_eq!(rig.engine.settings().unwrap(), settings);
    assert_eq!(
        rig.fake.world().bindings,
        settings.hotkeys.bindings(Mode::Idle)
    );
}

#[test]
fn cancel_from_window_after_unbinding_cancel_during_recording() {
    let rig = Rig::new();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    let mut settings = rig.engine.settings().unwrap();
    settings.hotkeys.cancel.clear();
    rig.engine.set_settings(settings).unwrap();
    assert!(
        !rig.fake
            .world()
            .bindings
            .iter()
            .any(|(name, _)| name == CANCEL)
    );
    rig.engine.cancel_active().unwrap();
    assert!(matches!(rig.finish(), UiEvent::Idle));
    assert_eq!(rig.fake.world().pastes, []);
    assert_eq!(rig.runs()[0]["run"]["outcome"]["status"], "cancelled");
}

#[test]
fn recording_a_shortcut_releases_the_hook_but_never_interrupts_a_run() {
    let rig = Rig::new();
    rig.engine.set_shortcut_mode(ShortcutMode::Record).unwrap();
    assert_eq!(rig.fake.world().bindings.len(), 0);
    rig.engine.set_shortcut_mode(ShortcutMode::Global).unwrap();
    assert_eq!(
        rig.fake.world().bindings,
        Settings::default().hotkeys.bindings(Mode::Idle)
    );
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    assert!(rig.engine.set_shortcut_mode(ShortcutMode::Record).is_err());
    cancel(&rig);
}

#[test]
fn unknown_shortcuts_are_ignored() {
    let event = HotkeyEvent {
        name: "unknown".into(),
        pressed: true,
        at: Instant::now(),
    };
    assert!(Event::hotkey(&event).is_none());
}

#[test]
fn registered_shortcuts_round_trip_at_the_boundary() {
    let mut keys = Settings::default().hotkeys;
    keys.paste_raw = "Ctrl+Alt+Shift+R".into();
    let bindings = keys.bindings(Mode::Active);
    let expected = [
        Action::Dictate,
        Action::SpellCheck,
        Action::PasteLast,
        Action::SolveMath,
        Action::PasteRaw,
        Action::Cancel,
    ];
    assert_eq!(bindings.len(), expected.len());
    for ((name, _), expected) in bindings.into_iter().zip(expected) {
        let raw = HotkeyEvent {
            name,
            pressed: true,
            at: Instant::now(),
        };
        assert!(matches!(Event::hotkey(&raw),Some(Event::Press(action,_)) if action==expected));
    }
}

#[test]
fn unchanged_spell_check_reports_no_edit_and_does_not_paste() {
    let rig = Rig::new();
    rig.fake.world().selection = "Hello, world!".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(
        rig.finish(),
        UiEvent::Message {
            level: Level::Info,
            ..
        }
    ));
    assert_eq!(rig.fake.world().pastes.len(), 0);
    assert_eq!(rig.runs()[0]["run"]["outcome"], "unchanged");
    assert_eq!(rig.runs()[0]["evidence"]["spell_input"], "Hello, world!");
}

#[test]
fn disconnected_engine_refuses_commands_but_allows_restart_after_settings_finish() {
    let rig = Rig::new();
    let (events, rx) = unbounded_channel();
    drop(rx);
    let engine = Engine {
        events,
        ..rig.engine
    };
    assert!(engine.status().is_err());
    let operation = engine.settings_activity().unwrap();
    assert!(engine.try_reserve_restart(Duration::ZERO).is_none());
    drop(operation);
    assert!(engine.try_reserve_restart(Duration::ZERO).is_some());
    assert!(engine.settings().is_err());
    assert!(engine.set_settings(Settings::default()).is_err());
}

#[test]
fn accepted_command_reports_a_lost_reply() {
    let rig = Rig::new();
    let (events, mut rx) = unbounded_channel();
    let engine = Engine {
        events,
        ..rig.engine
    };
    let worker = std::thread::spawn(move || {
        drop(rx.blocking_recv().unwrap());
        drop(rx.blocking_recv().unwrap());
    });
    // A live engine that loses its reply must not grant permission to restart.
    assert!(engine.try_reserve_restart(Duration::ZERO).is_none());
    assert!(
        engine
            .status()
            .unwrap_err()
            .to_string()
            .contains("before replying")
    );
    worker.join().unwrap();
}

#[test]
fn granting_accessibility_after_launch_reconnects_saved_shortcuts() {
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.listener.denied = true;
        w.listener.stopped = true;
        w.listener.recoverable = true;
    });
    assert!(!rig.engine.status().unwrap().listener_running);
    {
        let mut w = rig.fake.world();
        w.bindings.clear();
        w.listener.denied = false;
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rig.engine.status().unwrap().listener_running {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(25));
    }
    let expected = rig.engine.settings().unwrap().hotkeys.bindings(Mode::Idle);
    assert_eq!(rig.fake.world().bindings, expected);
}

#[test]
fn revoking_accessibility_disconnects_shortcuts_and_warns() {
    let rig = Rig::new();
    assert!(rig.engine.status().unwrap().listener_running);
    rig.fake.world().listener.denied = true;
    assert!(
        matches!(rig.next(), UiEvent::Message { level: Level::Error, text } if text.contains("Accessibility"))
    );
    assert!(!rig.engine.status().unwrap().listener_running);
}

#[tokio::test]
async fn history_retries_an_existing_wav_without_recording_or_pasting() {
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.samples = Some(vec![0.25; 12_500]);
        w.live.error = Some("disconnected".into());
    });
    let paths = Paths {
        root: rig.profile(),
    };
    assert!(matches!(rig.dictate(), UiEvent::Message { .. }));
    rig.engine.flush_log();
    let items = history::recent(&paths).unwrap();
    let failed = &items[0];
    assert_eq!(failed.outcome, "failed");
    assert!(failed.failure.is_some() && failed.has_audio && failed.text.is_empty());
    assert_eq!(failed.text_retry, None);
    let wav = history::audio(&paths, &failed.id.to_string()).unwrap();
    let reads = rig.fake.world().reads;
    assert!(
        rig.engine
            .retry_recording(failed.id, RetryMode::Polish)
            .await
            .is_err()
    );
    let again = rig
        .engine
        .retry_recording(failed.id, RetryMode::Full)
        .await
        .unwrap();
    assert_ne!(again, failed.id);
    assert_eq!(history::recent(&paths).unwrap()[0].outcome, "failed");
    rig.fake.world().live.error = None;
    rig.fake.world().before = "unrelated active field".into();
    let result = rig
        .engine
        .retry_recording(again, RetryMode::Full)
        .await
        .unwrap();
    let items = history::recent(&paths).unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].id, result);
    assert_eq!(items[0].outcome, "retried");
    assert_eq!(items[0].text, "Hello, world!");
    assert_eq!(items[0].original.as_deref(), Some("hello world"));
    assert_eq!(history::audio(&paths, &result.to_string()).unwrap(), wav);
    assert_eq!(rig.runs()[2]["evidence"]["source_run_id"], json!(again));
    let second = rig
        .engine
        .retry_recording(result, RetryMode::Full)
        .await
        .unwrap();
    assert_ne!(second, result);
    assert_eq!(std::fs::read_dir(paths.audio()).unwrap().count(), 1);
    let w = rig.fake.world();
    assert_eq!(w.recordings, 1);
    assert_eq!(w.reads, reads);
    assert_eq!(w.pastes.len(), 0);
    assert_eq!(w.requests.len(), 2);
    assert_eq!(w.requests[0]["context"], json!({}));
}

#[tokio::test]
async fn audio_retry_polish_timeout_keeps_the_transcript_without_resending_audio() {
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.samples = Some(vec![0.25; 12_500]);
        w.live.error = Some("disconnected".into());
    });
    assert!(matches!(rig.dictate(), UiEvent::Message { .. }));
    let source = history_of(&rig)[0].id;
    {
        let mut w = rig.fake.world();
        w.live.error = None;
        w.live.item_id = Some("recovered".into());
        w.live.text = "  recovered speech  ".into();
        w.model_error = Some(Error::Timeout);
    }
    let failed = rig
        .engine
        .retry_recording(source, RetryMode::Full)
        .await
        .unwrap();
    let row = history_of(&rig).remove(0);
    assert_eq!(row.id, failed);
    assert_eq!(row.outcome, "failed");
    assert!(row.failure.unwrap().contains("may have been charged"));
    assert_eq!(row.original.as_deref(), Some("  recovered speech  "));
    assert_eq!(row.text_retry, Some(RetryMode::Polish));
    assert_eq!(row.recording_id, source);
    let run = &rig.runs()[1];
    assert_eq!(run["run"]["outcome"]["stage"], "polish");
    assert_eq!(run["evidence"]["transcript"]["item_id"], "recovered");
    {
        let mut w = rig.fake.world();
        assert_eq!(w.requests.len(), 1);
        w.model_error = None;
        w.answer = "Recovered speech.".into();
    }
    rig.engine
        .retry_recording(failed, RetryMode::Polish)
        .await
        .unwrap();
    let recovered = history_of(&rig).remove(0);
    assert_eq!(recovered.text, "Recovered speech.");
    assert_eq!(recovered.source_run_id, Some(failed));
    assert_eq!(recovered.root, source);
    let w = rig.fake.world();
    assert_eq!(w.requests.len(), 2);
    assert!(w.requests.iter().all(|r| r["text"] == "recovered speech"));
    assert_eq!(w.keywords.len(), 2); // One microphone stream and one audio retry.
    assert_eq!(w.recordings, 1);
    assert_eq!(w.pastes.len(), 0);
}

#[tokio::test]
async fn retry_refuses_missing_corrupt_or_silent_recordings_before_ai() {
    let rig = Rig::new();
    rig.fake.world().samples = Some(vec![0.0; 3_000]);
    rig.dictate();
    let id = Uuid::parse_str(rig.runs()[0]["run_id"].as_str().unwrap()).unwrap();
    let path = rig.profile().join("audio").join(format!("{id}.wav"));
    assert!(
        rig.engine
            .retry_recording(id, RetryMode::Full)
            .await
            .unwrap_err()
            .to_string()
            .contains("silence")
    );
    std::fs::write(&path, b"invalid").unwrap();
    assert!(
        rig.engine
            .retry_recording(id, RetryMode::Full)
            .await
            .is_err()
    );
    std::fs::remove_file(path).unwrap();
    assert!(
        rig.engine
            .retry_recording(id, RetryMode::Full)
            .await
            .is_err()
    );
    assert!(
        rig.engine
            .retry_recording(Uuid::now_v7(), RetryMode::Full)
            .await
            .is_err()
    );
    assert_eq!(rig.fake.world().requests.len(), 0);
}

#[tokio::test]
async fn retry_polish_uses_saved_raw_text_without_audio_capture_or_paste() {
    let rig = Rig::new();
    let paths = Paths {
        root: rig.profile(),
    };
    let mut settings = rig.engine.settings().unwrap();
    settings.capture.save_audio = false;
    rig.engine.set_settings(settings).unwrap();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    let id = Uuid::parse_str(rig.runs()[0]["run_id"].as_str().unwrap()).unwrap();
    let reads = rig.fake.world().reads;
    rig.fake.world().answer = "Hello world.".into();
    rig.fake.world().live.error = Some("must not retranscribe".into());
    let retried = rig
        .engine
        .retry_recording(id, RetryMode::Polish)
        .await
        .unwrap();
    let items = history::recent(&paths).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].text, "Hello, world!");
    assert_eq!(items[0].id, retried);
    assert_eq!(items[0].text, "Hello world.");
    assert_eq!(items[0].original.as_deref(), Some("hello world"));
    assert!(!items[0].has_audio);
    assert_eq!(rig.runs()[1]["evidence"]["retry_mode"], "polish");
    let w = rig.fake.world();
    assert_eq!(w.requests.len(), 2);
    assert_eq!(w.requests[1]["text"], "hello world");
    assert_eq!(w.requests[1]["context"], json!({"app_name":"Editor"}));
    assert_eq!(w.reads, reads);
    assert_eq!(w.recordings, 1);
    assert_eq!(w.pastes.len(), 1);
}

#[tokio::test]
async fn retry_polish_reports_failure_and_keeps_the_source_recording() {
    let rig = Rig::new();
    let paths = Paths {
        root: rig.profile(),
    };
    rig.dictate();
    let id = Uuid::parse_str(rig.runs()[0]["run_id"].as_str().unwrap()).unwrap();
    rig.fake.world().model_error = Some(Error::Offline);
    let retried = rig
        .engine
        .retry_recording(id, RetryMode::Polish)
        .await
        .unwrap();
    let item = history::find(&paths, retried).unwrap().unwrap();
    assert_eq!(item.outcome, "failed");
    assert!(item.failure.unwrap().contains("AI polish failed"));
    assert_eq!(item.recording_id, id);
    assert!(item.has_audio);
    assert_eq!(item.text_retry, Some(RetryMode::Polish));
    rig.fake.world().model_error = Some(Error::Timeout);
    let timed_out = rig
        .engine
        .retry_recording(retried, RetryMode::Polish)
        .await
        .unwrap();
    let failed = history::require_run(&paths, timed_out).unwrap();
    assert!(failed.failure.unwrap().contains("may have been charged"));
    rig.fake.world().model_error = None;
    assert_eq!(rig.fake.world().requests.len(), 3);
    let recovered = rig
        .engine
        .retry_recording(timed_out, RetryMode::Polish)
        .await
        .unwrap();
    let row = history::require_run(&paths, recovered).unwrap();
    assert_eq!(row.root, id);
    assert_eq!(row.source_run_id, Some(timed_out));
    assert_eq!(row.text, "Hello, world!");
    assert_eq!(row.selected, None);
    assert_eq!(rig.fake.world().requests.len(), 4);
    assert_eq!(rig.fake.world().recordings, 1);
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[tokio::test]
async fn retry_uses_saved_selection_and_current_math_without_delivery() {
    let rig = Rig::new();
    let source = "  teh [total](https://example.test/3+4=) is 2+3=\r\n";
    rig.fake.world().selection = source.into();
    rig.fake.world().model_error = Some(Error::Timeout);
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    let failed = history_of(&rig).remove(0);
    assert_eq!(failed.text_retry, Some(RetryMode::SpellCheck));
    assert!(
        rig.client()
            .retry_recording(failed.id, RetryMode::Polish)
            .await
            .is_err()
    );
    let reads = rig.fake.world().reads;
    {
        let mut w = rig.fake.world();
        w.selection = "new private selection".into();
        w.app = "Other".into();
        w.model_error = None;
        w.answer = "The [total](https://example.test/3+4=) is 2+3=".into();
    }
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    assert_eq!(rig.fake.world().requests.len(), 1);
    let id = rig
        .client()
        .retry_recording(failed.id, RetryMode::SpellCheck)
        .await
        .unwrap();
    let rows = history_of(&rig);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].source_run_id, Some(failed.id));
    assert_eq!(rows[0].action, "spell_check");
    assert_eq!(rows[0].outcome, "retried");
    assert_eq!(rows[0].original.as_deref(), Some(source));
    assert_eq!(
        rows[0].text,
        "  The [total](https://example.test/3+4=) is 2+3=5\r\n"
    );
    assert_eq!(rows[0].stages, ["Spelling", "Math"]);
    assert!(!rows[0].can_choose_retry);
    assert_eq!(rows[1].outcome, "failed");
    let w = rig.fake.world();
    assert_eq!(w.requests.len(), 2);
    assert_eq!(w.requests[1]["text"], source);
    assert_eq!(w.requests[1]["mode"], "spellcheck");
    assert!(w.requests[1]["timings"]["history_retry"].is_number());
    assert_eq!(
        w.requests[1]["context"],
        json!({"app_name":"Editor","math_mode":true})
    );
    assert_eq!(w.selection, "new private selection");
    assert_eq!(w.reads, reads);
    assert_eq!(w.pastes.len(), 0);
    assert_eq!(w.recordings, 0);
}

#[tokio::test]
async fn retry_after_a_secure_delivery_block_stays_private_and_cannot_change_intent_or_links() {
    let rig = Rig::new();
    let source = "do not send [link](https://example.test/teh)";
    let corrected = "Do not send [link](https://example.test/teh)";
    {
        let mut w = rig.fake.world();
        w.selection = source.into();
        w.answer = corrected.into();
        w.change = TargetChange::Secure;
    }
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    let original = history_of(&rig).remove(0);
    assert!(original.excluded_from_sync());
    assert_eq!(original.outcome, "failed");

    // A retry may use the saved, originally nonsecure selection only. Any
    // attempted focus lookup consumes this gate, even if read() is skipped.
    let (entered, _focus) = mpsc::channel();
    let (resume, held) = mpsc::channel();
    resume.send(()).unwrap();
    {
        let mut w = rig.fake.world();
        w.held_focus = Some((entered, held));
        w.secure = true;
        w.selection = "unrelated secret".into();
    }
    let mut previous = original.id;
    for (answer, expected) in [
        ("Send [link](https://example.test/teh)", ""),
        ("Do not send [link](https://example.test/the)", ""),
        (corrected, corrected),
    ] {
        rig.fake.world().answer = answer.into();
        let id = rig
            .client()
            .retry_recording(previous, RetryMode::SpellCheck)
            .await
            .unwrap();
        let row = history_of(&rig).remove(0);
        assert_eq!(row.id, id);
        assert_eq!(row.root, original.id);
        assert_eq!(row.source_run_id, Some(previous));
        assert!(row.excluded_from_sync() && !row.can_choose_retry);
        assert_eq!(row.text, expected);
        assert_eq!(row.failure.is_some(), expected.is_empty());
        previous = id;
    }
    let w = rig.fake.world();
    assert!(w.held_focus.is_some());
    assert_eq!(w.requests.len(), 4);
    assert!(w.requests.iter().all(|request| request["text"] == source));
    assert_eq!(w.pastes.len(), 0);
}

#[tokio::test]
async fn duplicate_retry_is_rejected_while_a_new_recording_can_finish() {
    let rig = Rig::new();
    rig.fake.world().selection = "helo world".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    let source = history_of(&rig)[0].id;
    let (entered, started) = mpsc::channel();
    let (resume, release) = oneshot::channel();
    rig.fake.world().release_polish = Some((entered, release));
    let client = rig.client();
    let retry =
        tokio::spawn(async move { client.retry_recording(source, RetryMode::SpellCheck).await });
    tokio::task::spawn_blocking(move || started.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .unwrap();
    let duplicate = rig
        .client()
        .retry_recording(source, RetryMode::SpellCheck)
        .await
        .unwrap_err();
    assert!(duplicate.to_string().contains("already running"));
    rig.fake.world().before.clear();
    rig.fake.world().live.text = "new dictation".into();
    rig.fake.world().answer = "New dictation.".into();
    rig.assert_pasted(&rig.dictate(), "New dictation.");
    rig.fake.world().answer = "Hello world.".into();
    resume.send(()).unwrap();
    let retried = retry.await.unwrap().unwrap();
    let rows = history_of(&rig);
    assert_eq!(rows[0].id, retried);
    assert_eq!(rows[0].selected, None);
    assert!(rows[0].can_choose_retry);
    assert_eq!(rig.fake.world().requests.len(), 3);
    assert_eq!(rig.fake.world().pastes.len(), 2);
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "New dictation.");
}

#[test]
fn solve_selection_is_local_and_keeps_misspellings() {
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| w.keychain = None);
    rig.fake.world().selection = "  teh answr is 3*4= today.\r\n".into();
    rig.pulse(SOLVE_MATH, Instant::now());
    rig.assert_pasted(&rig.finish(), "  teh answr is 3 * 4=12 today.\r\n");
    assert_eq!(rig.fake.world().requests.len(), 0);
    let history = history_of(&rig);
    assert_eq!(
        history[0].original.as_deref(),
        Some("  teh answr is 3*4= today.\r\n")
    );
    assert_eq!(history[0].action, "solve_math");
    rig.fake.world().selection = "teh 3*4=12".into();
    rig.press(Action::SolveMath);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[test]
fn a_multiline_answer_is_not_another_equation_or_an_undo_target() {
    let rig = Rig::new();
    let source = "2+2=\n5 and 3+4=";
    rig.fake.world().selection = source.into();
    rig.press(Action::SolveMath);
    rig.assert_pasted(&rig.finish(), "2+2=\n5 and 3+4=7");
    let items = history_of(&rig);
    assert_eq!(items[0].original.as_deref(), Some(source));
    assert_eq!(items[0].math_ranges, [(15, 16)]);
    assert_eq!(
        rig.runs()[0]["evidence"]["math_undo"],
        json!([[[15, 16, ""]]])
    );
}

#[test]
fn math_guard_precedes_both_switches_and_only_local_answers_get_undo_edits() {
    for (voice, spell) in [(false, false), (false, true), (true, false), (true, true)] {
        let rig = Rig::new();
        let mut settings = rig.engine.settings().unwrap();
        settings.math_dictation = voice;
        settings.math_spell_check = spell;
        rig.engine.set_settings(settings).unwrap();
        let original = "2+2= and 2+2=5 and 3*4=";
        let solved = "2+2=4 and 2+2=5 and 3 * 4=12";
        {
            let mut w = rig.fake.world();
            w.live.text = original.into();
            w.answer = "2+2=4 and 2+2=4 and 3*4=99".into();
        }
        rig.assert_pasted(&rig.dictate(), if voice { solved } else { original });
        rig.fake.world().selection = original.into();
        rig.press(Action::SpellCheck);
        let event = rig.finish();
        if spell {
            rig.assert_pasted(&event, solved);
        } else {
            assert!(matches!(event, UiEvent::Message { .. }));
            assert_eq!(rig.fake.world().pastes.len(), 1);
        }
        assert_eq!(rig.fake.world().requests.len(), 2);
        let runs = rig.runs();
        for (run, enabled) in runs.iter().zip([voice, spell]) {
            let e = &run["evidence"];
            assert!(e["guard_rejected"].is_string());
            if enabled {
                assert_eq!(e["math_status"], "solved");
                let undo: Vec<Vec<(usize, usize, String)>> =
                    serde_json::from_value(e["math_undo"].clone()).unwrap();
                assert_eq!(undo.len(), 2);
                let mut restored = solved.encode_utf16().collect::<Vec<_>>();
                let mut edits = undo.into_iter().flatten().collect::<Vec<_>>();
                edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
                for (start, end, replacement) in edits {
                    restored.splice(start..end, replacement.encode_utf16());
                }
                assert_eq!(String::from_utf16(&restored).unwrap(), original);
            } else {
                assert_eq!(e["math_status"], "disabled");
                assert!(e["math_undo"].is_null());
            }
        }
    }
}

#[test]
fn voice_math_always_requests_polish_and_preserves_uncertain_or_supplied_answers() {
    for (source, model, expected, status) in [
        (
            "two plus two equals five",
            "2+2=5",
            "2+2=5",
            "no_eligible_equation",
        ),
        (
            "two plus three, no, four equals",
            "2+4=",
            "Two plus three, no, four equals",
            "no_equals",
        ),
        (
            "one two plus three equals",
            "12+3=",
            "One two plus three equals",
            "no_equals",
        ),
        (
            "two plus three equals",
            "23=",
            "Two plus three equals",
            "no_equals",
        ),
        (
            "negative point five plus two equals",
            "-0.5+2=",
            "-0.5+2=1.5",
            "solved",
        ),
        (
            "negative two multiplied by three equals",
            "-2*3=",
            "-2 * 3=-6",
            "solved",
        ),
        ("2^3=", "2*3=", "2^3=", "no_eligible_equation"),
        ("x*2=10", "x*2=10 -> x=9", "x * 2=10 -> x=5", "solved"),
        ("2+2=5", "2+2=4", "2+2=5", "no_eligible_equation"),
        ("2+2=5", "2+2=", "2+2=5", "no_eligible_equation"),
        ("2+2", "2+2=", "2+2", "no_equals"),
    ] {
        let rig = Rig::new();
        let mut settings = rig.engine.settings().unwrap();
        settings.math_dictation = true;
        rig.engine.set_settings(settings).unwrap();
        rig.fake.world().live.text = source.into();
        rig.fake.world().answer = model.into();
        rig.assert_pasted(&rig.dictate(), expected);
        let run = &rig.runs()[0];
        assert_eq!(rig.fake.world().requests.len(), 1);
        assert_eq!(run["evidence"]["math_status"], status, "{source}");
        assert_eq!(history_of(&rig)[0].original.as_deref(), Some(source));
    }
}

#[test]
fn an_unrelated_meaning_change_still_blocks_spell_check_when_math_is_enabled() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    let source = "do not send 2+2=";
    rig.fake.world().selection = source.into();
    rig.fake.world().answer = "Send 2+2=".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(rig.fake.world().selection, source);
    assert_eq!(rig.fake.world().pastes.len(), 0);
    assert_eq!(rig.runs()[0]["evidence"]["math_status"], "rejected");
}

#[test]
fn math_runs_only_on_the_enabled_final_output() {
    for (dictate, spell) in [(false, false), (true, false), (false, true), (true, true)] {
        let rig = Rig::new();
        let mut settings = rig.engine.settings().unwrap();
        settings.math_dictation = dictate;
        settings.math_spell_check = spell;
        rig.engine.set_settings(settings).unwrap();
        {
            let mut w = rig.fake.world();
            w.selection = "teh result is 3+4=".into();
            w.live.text = "the result is three plus four equals".into();
            w.answer = "The result is 3+4=.".into();
        }
        let expected = |on| {
            if on {
                "The result is 3+4=7."
            } else {
                "The result is 3+4=."
            }
        };
        rig.press(Action::SpellCheck);
        rig.assert_pasted(&rig.finish(), expected(spell));
        rig.assert_pasted(&rig.dictate(), &format!(" {}", expected(dictate)));
        let items = history_of(&rig);
        assert_eq!(
            items[0].math_ranges,
            if dictate { vec![(19, 20)] } else { vec![] }
        );
        assert_eq!(
            items[1].math_ranges,
            if spell { vec![(18, 19)] } else { vec![] }
        );
        let w = rig.fake.world();
        assert_eq!(
            w.requests[0]["context"]["math_mode"]
                .as_bool()
                .unwrap_or(false),
            spell
        );
        assert_eq!(
            w.requests[1]["context"]["math_mode"]
                .as_bool()
                .unwrap_or(false),
            dictate
        );
    }
}

#[test]
fn spoken_numbers_can_contract_without_dropping_prose() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_dictation = true;
    rig.engine.set_settings(settings).unwrap();
    {
        let mut w = rig.fake.world();
        w.live.text =
            "one million four hundred forty thousand divided by one hundred twenty thousand equals"
                .into();
        w.answer = "1440000/120000=".into();
    }
    rig.assert_pasted(&rig.dictate(), "1440000/120000=12");
    rig.fake.world().live.text =
        "open paren 108 minus 92 close paren divided by open paren 6 times 3 close paren equals."
            .into();
    rig.fake.world().answer = "(108-92)/(6*3)=".into();
    rig.assert_pasted(&rig.dictate(), " (108-92)/(6 * 3)=8/9=0.88889...");
    let numbers = "one two three four five six seven eight nine ten three plus four equals";
    rig.fake.world().live.text = numbers.into();
    rig.fake.world().answer = "3+4=".into();
    rig.assert_pasted(
        &rig.dictate(),
        " One two three four five six seven eight nine ten three plus four equals",
    );
    let prose = "please keep the rest of the words in this message about three plus four equals";
    rig.fake.world().live.text = prose.into();
    rig.fake.world().answer = "3+4=".into();
    rig.assert_pasted(
        &rig.dictate(),
        " Please keep the rest of the words in this message about three plus four equals",
    );
}

#[test]
fn paste_last_recovers_solved_text_after_math_is_disabled() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    rig.fake.world().selection = "teh total is 4+5=".into();
    rig.fake.world().answer = "The total is 4+5=".into();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "The total is 4+5=9");
    let id = history_of(&rig)[0].id;
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = false;
    rig.engine.set_settings(settings).unwrap();
    let rig = Rig::start(rig.dir);
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        id,
        "the total is four plus five equals",
        "The total is 4+5=",
    )));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "The total is 4+5=9");
}

#[tokio::test]
async fn math_on_retry_preserves_raw_speech_and_never_pastes() {
    let rig = Rig::new();
    rig.fake.world().samples = Some(vec![0.25; 12_500]);
    rig.fake.world().live.text = "two times three equals".into();
    rig.fake.world().answer = "2*3=".into();
    rig.assert_pasted(&rig.dictate(), "2*3=");
    let id = history_of(&rig)[0].id;
    let mut settings = rig.engine.settings().unwrap();
    settings.math_dictation = true;
    rig.engine.set_settings(settings).unwrap();
    for mode in [RetryMode::Polish, RetryMode::Full] {
        rig.engine.retry_recording(id, mode).await.unwrap();
        let items = history_of(&rig);
        assert_eq!(items[0].original.as_deref(), Some("two times three equals"));
        assert_eq!(items[0].text, "2 * 3=6");
    }
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[test]
fn local_math_outranks_an_older_cloud_result() {
    let rig = Rig::with_history();
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        Uuid::now_v7(),
        "Old result",
        "old result",
    )));
    rig.fake.world().selection = "3+4=".into();
    rig.press(Action::SolveMath);
    assert!(matches!(
        rig.finish(),
        UiEvent::Done {
            action: "Math",
            run_id: None,
            ..
        }
    ));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "3+4=7");
}

#[test]
fn bare_arithmetic_requires_the_selection_shortcut() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_dictation = true;
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    let input = "52,000 + 46,000";
    {
        let mut w = rig.fake.world();
        w.selection = input.into();
        w.live.text = input.into();
        w.answer = input.into();
    }
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    rig.press(Action::SolveMath);
    rig.assert_pasted(&rig.finish(), "52,000 + 46,000 = 98,000");
    rig.assert_pasted(&rig.dictate(), " 52,000 + 46,000");
}

#[test]
fn selection_failures_are_distinct_and_private() {
    for (error, status) in [
        ("not responding", "timeout"),
        ("unavailable", "read_failed"),
        ("", "empty"),
    ] {
        let rig = Rig::new();
        rig.fake.world().before = "unrelated-secret".into();
        if !error.is_empty() {
            rig.fake.world().read_error = Some(error.into());
        }
        rig.press(Action::SolveMath);
        rig.finish();
        let run = &rig.runs()[0];
        assert_eq!(run["evidence"]["capture"]["status"], status);
        assert!(!run.to_string().contains("unrelated-secret"));
        assert!(!run.to_string().contains("sensitive-title"));
        assert_eq!(rig.fake.world().copies, 0);
    }
}

#[test]
fn math_trace_distinguishes_disabled_unsupported_and_solved() {
    for (enabled, input, count) in [
        (false, "1+1=", None),
        (true, "1^2=", Some(0)),
        (true, "1+1=; 3+4=", Some(2)),
    ] {
        let rig = Rig::new();
        let mut settings = rig.engine.settings().unwrap();
        settings.math_spell_check = enabled;
        rig.engine.set_settings(settings).unwrap();
        rig.fake.world().selection = input.into();
        rig.fake.world().answer = input.into();
        rig.press(Action::SpellCheck);
        rig.finish();
        let run = &rig.runs()[0];
        assert_eq!(run["settings"]["math_spell_check"], enabled);
        assert_eq!(run["settings"]["math_dictation"], false);
        assert_eq!(run["evidence"]["solver"]["matched_ranges"], json!(count));
    }
}

#[test]
fn fake_dispatch_rejects_wrong_source_and_stale_focus() {
    let fake = Fake::default();
    fake.world().selection = "test".into();
    let mut original = fake.focus();
    fake.read(&mut original);
    assert!(
        fake.replace(
            "edit",
            &original,
            "typo",
            Instant::now(),
            &mut duma_platform::ClipboardTimings::new()
        )
        .is_err()
    );
    fake.world().before.push('x');
    assert!(
        fake.replace(
            "edit",
            &original,
            "test",
            Instant::now(),
            &mut duma_platform::ClipboardTimings::new()
        )
        .is_err()
    );
    assert_eq!(fake.world().pastes.len(), 0);
}

#[test]
fn signed_out_math_can_be_reselected_after_a_blocked_replacement() {
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.keychain = None;
        w.selection = "3*4=".into();
        w.change = TargetChange::Range;
    });
    rig.press(Action::SolveMath);
    assert!(matches!(rig.finish(), UiEvent::Message { text, .. }
        if text.contains("Reselect") && !text.contains("Paste last")));
    assert_eq!(rig.fake.world().pastes.len(), 0);

    rig.fake.world().change = TargetChange::None;
    rig.press(Action::SolveMath);
    rig.assert_pasted(&rig.finish(), "3 * 4=12");
    assert_eq!(rig.fake.world().requests.len(), 0);
    rig.engine.flush_log();
}

#[test]
fn replacements_require_same_field_range_and_access() {
    for action in [Action::SpellCheck, Action::SolveMath] {
        for (change, reason) in [
            (TargetChange::DifferentField, "dispatch_blocked"),
            (TargetChange::Range, "range_changed"),
            (TargetChange::Secure, "protected"),
            (TargetChange::Unreadable, "read_failed"),
        ] {
            let rig = Rig::new();
            {
                let mut w = rig.fake.world();
                w.selection = if action == Action::SolveMath {
                    "2+2="
                } else {
                    "helo world"
                }
                .into();
                w.change = change;
            }
            rig.press(action);
            let UiEvent::Message { text, .. } = rig.finish() else {
                panic!("expected a blocked replacement");
            };
            if change == TargetChange::Secure {
                assert_eq!(text, "Duma won’t paste into a password field.");
            } else {
                assert!(text.contains("Paste last"));
            }
            assert_eq!(rig.fake.world().pastes.len(), 0);
            let run = &rig.runs()[0];
            assert_eq!(run["evidence"]["target_check"], reason);
            assert_eq!(run["run"]["outcome"]["stage"], "delivery");
            if reason != "protected" {
                rig.press(Action::PasteLast);
                rig.assert_pasted(
                    &rig.finish(),
                    if action == Action::SolveMath {
                        "2+2=4"
                    } else {
                        "Hello, world!"
                    },
                );
                assert_eq!(rig.fake.world().pastes.len(), 1);
            }
        }
    }
}

#[test]
fn successful_late_spell_check_cannot_overwrite_new_dictation() {
    let rig = Rig::new();
    let (entered, started) = mpsc::channel();
    let (resume, release) = oneshot::channel();
    rig.fake.world().release_polish = Some((entered, release));
    rig.fake.world().selection = "helo".into();
    rig.press(Action::SpellCheck);
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.press(Action::Dictate);
    rig.until(|e| matches!(e, UiEvent::Listening));
    rig.release();
    rig.until(secondary_result);
    rig.fake.world().answer = "hello".into();
    resume.send(()).unwrap();
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 1);
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "hello");
    assert_eq!(rig.fake.world().pastes.len(), 2);
}

#[test]
fn blocked_selection_is_recoverable_without_another_model_call() {
    let rig = Rig::new();
    rig.fake.world().selection = "helo world".into();
    rig.fake.world().backup_failure = true;
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    assert_eq!(rig.fake.world().pastes.len(), 0);
    let run = &rig.runs()[0];
    assert_eq!(run["evidence"]["prepared_text"], "Hello, world!");
    rig.fake.world().backup_failure = false;
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    assert_eq!(rig.fake.world().requests.len(), 1);
}

impl Rig {
    async fn login(&self, owner: Uuid) {
        self.fake.world().owner = owner;
        self.engine
            .account(Some(("code".into(), "verifier".into())))
            .await
            .unwrap();
    }

    fn client(&self) -> Engine {
        self.engine.scoped(self.engine.status().unwrap().epoch)
    }
}

#[tokio::test]
async fn profiles_survive_offline_restart_without_sharing_files_or_commands() {
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("settings.json");
    let before = br#"{"math_spell_check":true,"microphone":"device"}"#;
    std::fs::write(&legacy, before).unwrap();
    let rig = Rig::start(dir);
    let a = rig.client();
    let mut prefs = a.settings().unwrap();
    assert!(!prefs.math_spell_check);
    assert_eq!(prefs.microphone.as_deref(), Some("device"));
    prefs.math_dictation = true;
    prefs.microphone = Some("usb".into());
    a.set_settings(prefs.clone()).unwrap();
    let UiEvent::Done {
        run_id: Some(id), ..
    } = rig.dictate()
    else {
        panic!("missing result")
    };
    a.flush_log();
    let paths = a.protected_paths().unwrap();
    let wav = history::audio(&paths, &id.to_string()).unwrap();
    let file = history::attach(&paths, id, None, "note.png", b"synthetic").unwrap();
    let feedback = history::Feedback {
        version: None,
        helpful: true,
        note: "private".into(),
        attachments: vec![history::Attachment {
            id: file,
            name: "note.png".into(),
        }],
    };
    history::save_feedback(&paths, id, &feedback).unwrap();
    history::set_version(&paths, id, Version::Raw).unwrap();
    std::fs::write(paths.root.join("pending"), b"unsynced").unwrap();
    a.sign_out().await.unwrap();
    assert!(a.protected_paths().is_err());
    assert!(rig.client().protected_paths().is_err());
    rig.fake.world().selection = "2+2=".into();
    rig.press(Action::SolveMath);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    rig.login(B).await;
    let b = rig.client();
    assert!(!b.settings().unwrap().math_dictation);
    assert_eq!(b.settings().unwrap().microphone.as_deref(), Some("usb"));
    assert!(a.set_settings(prefs).is_err());
    assert!(a.sign_out().await.is_err());
    assert!(a.missing_spell_inputs(vec![Uuid::now_v7()]).await.is_err());
    assert_eq!(rig.fake.world().selection_batches, Vec::<usize>::new());
    let profile = b.profile().unwrap();
    assert_eq!(profile.owner, B);
    let other = profile.paths;
    b.flush_log();
    assert!(history::recent(&other).unwrap().is_empty());
    assert!(history::require_run(&other, id).is_err());
    assert!(history::attach(&other, id, None, "note.png", b"x").is_err());
    assert!(history::save_feedback(&other, id, &feedback).is_err());
    assert!(!other.root.join("pending").exists());
    assert!(history::audio(&other, &id.to_string()).is_err());
    assert!(history::set_version(&other, id, Version::Raw).is_err());
    assert!(history::attachment(&other, id, file).is_err());
    for mode in [RetryMode::Full, RetryMode::Polish] {
        assert!(b.retry_recording(id, mode).await.is_err());
    }
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    }
    assert_eq!(rig.fake.world().pastes.len(), 2);
    drop((a, b));
    let key = rig.fake.world().keychain.clone();
    drop(rig.engine);
    let rig = Rig::configure(rig.dir, |w| {
        w.owner = B;
        w.keychain = key;
        w.refresh_error = Some(Error::Offline);
    });
    assert_eq!(rig.client().protected_paths().unwrap().root, other.root);
    rig.engine.sign_out().await.unwrap();
    rig.login(A).await;
    let restored = rig.client().protected_paths().unwrap();
    assert_eq!(history::audio(&restored, &id.to_string()).unwrap(), wav);
    let item = history::require_run(&restored, id).unwrap();
    assert!(item.raw);
    assert_eq!(item.feedback, Some(feedback));
    assert_eq!(
        std::fs::read(history::attachment(&restored, id, file).unwrap()).unwrap(),
        b"synthetic"
    );
    assert_eq!(
        std::fs::read(restored.root.join("pending")).unwrap(),
        b"unsynced"
    );
    assert!(rig.engine.settings().unwrap().math_dictation);
    assert_eq!(std::fs::read(legacy).unwrap(), before);
    let second = Rig::new();
    assert!(history::audio(&second.client().protected_paths().unwrap(), &id.to_string()).is_err());
}

#[tokio::test]
async fn sign_out_aborts_pending_delivery_and_old_commands_even_when_same_owner_returns() {
    let rig = Rig::new();
    let a = rig.client();
    let blocked = rig.held_spell_check();
    a.sign_out().await.unwrap();
    rig.login(A).await;
    assert!(blocked.send(Error::Offline).is_err());
    assert!(a.protected_paths().is_err());
    assert!(a.set_settings(Settings::default()).is_err());
    assert_eq!(rig.fake.world().pastes.len(), 0);
    assert!(rig.client().protected_paths().is_ok());
}

#[test]
fn unknown_token_does_not_unlock_history_before_verification() {
    let (started, waiting) = mpsc::channel();
    let (resume, wait) = oneshot::channel();
    let (ready, done) = mpsc::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.keychain = Some("legacy-refresh".into());
        w.refresh_wait = Some((started, wait));
        w.prefetched = Some(ready);
    });
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    let stale = rig.client();
    assert!(!rig.engine.status().unwrap().signed_in);
    assert!(stale.protected_paths().is_err());
    resume.send(()).unwrap();
    done.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(
        rig.ui.recv_timeout(Duration::from_secs(5)),
        Ok(UiEvent::AccountChanged)
    ));
    assert!(stale.protected_paths().is_err());
    assert!(
        rig.client()
            .protected_paths()
            .unwrap()
            .root
            .ends_with(A.to_string())
    );
}

#[test]
fn refresh_cannot_reassign_a_profile() {
    let (tx, rx) = mpsc::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.owner = B;
        w.cleared = Some(tx);
    });
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(rig.client().protected_paths().is_err());
    assert!(rig.fake.world().keychain.is_none());
}

#[tokio::test]
async fn reset_drives_the_recorder_past_an_already_completed_delivery() {
    let mut queue = Queue::new();
    let (control, mut release) = watch::channel(Recording::Held);
    queue.active.push(Active {
        id: B,
        at: Instant::now(),
        action: Action::Dictate,
        control,
    });
    let (finished, stopped) = oneshot::channel();
    queue.capture = Some(stopped);
    let (saved, receipt) = oneshot::channel();
    queue.jobs.push(Box::pin(async { (A, UiEvent::Idle) }));
    queue.jobs.push(Box::pin(async move {
        release
            .wait_for(|r| *r == Recording::Stopped(None))
            .await
            .unwrap();
        saved.send(()).unwrap();
        drop(finished);
        std::future::pending().await
    }));
    queue.reset().await;
    receipt.await.unwrap();
}

#[tokio::test]
async fn sign_out_saves_a_second_recording_behind_a_stalled_first_job() {
    let rig = blocked(Block::Live, Action::Dictate);
    rig.fake.world().blocked = None;
    let paths = rig.client().protected_paths().unwrap();
    rig.press(Action::Dictate);
    assert!(matches!(rig.finish(), UiEvent::Listening));
    rig.engine.sign_out().await.unwrap();
    assert_eq!(std::fs::read_dir(paths.audio()).unwrap().count(), 2);
    assert_eq!(rig.fake.world().pastes.len(), 0);
    rig.login(A).await;
    let rows = history::recent(&paths).unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert!(matches!(row.outcome.as_str(), "cancelled" | "interrupted"));
        assert!(history::audio(&paths, &row.id.to_string()).is_ok());
    }
}

#[tokio::test]
async fn sign_out_stops_capture_and_preserves_the_original_recording() {
    let rig = Rig::new();
    let paths = rig.client().protected_paths().unwrap();
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    rig.engine.sign_out().await.unwrap();
    rig.login(B).await;
    assert_eq!(std::fs::read_dir(paths.audio()).unwrap().count(), 1);
    assert_eq!(
        std::fs::read_dir(rig.client().protected_paths().unwrap().audio())
            .unwrap()
            .count(),
        0
    );
    assert_eq!(rig.fake.world().pastes.len(), 0);
    rig.engine.sign_out().await.unwrap();
    rig.login(A).await;
    let rows = history::recent(&paths).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].has_audio);
    assert_eq!(rows[0].outcome, "cancelled");
    assert!(history::audio(&paths, &rows[0].id.to_string()).is_ok());
}

#[tokio::test]
async fn recovery_waits_for_its_owner_and_never_promotes_an_interrupted_result() {
    let rig = Rig::new();
    let paths = rig.client().protected_paths().unwrap();
    let id = Uuid::now_v7();
    let (allow, permission) = mpsc::channel();
    allow.send(Some(true)).unwrap();
    let mut chunks = recording::Chunks::live(tokio::sync::mpsc::unbounded_channel().0);
    let capture = recording::Capture::start(
        paths.clone(),
        id,
        crate::log::now_rfc3339(),
        Arc::new(|_| {}),
        (allow, permission),
        &mut chunks,
    )
    .unwrap();
    chunks.send(vec![123; 12_500]);
    drop(chunks);
    capture.complete_transcript("complete speech");
    let wav = capture.finish().await.unwrap().unwrap();
    let bytes = std::fs::read(&wav).unwrap();

    rig.engine.sign_out().await.unwrap();
    rig.login(B).await;
    assert!(recording::marker(&paths, id).exists());
    assert!(history::require_run(&rig.client().protected_paths().unwrap(), id).is_err());
    rig.engine.sign_out().await.unwrap();
    rig.login(A).await;
    assert!(!recording::marker(&paths, id).exists());
    let row = history::require_run(&paths, id).unwrap();
    assert_eq!(row.outcome, "interrupted");
    assert_eq!(row.original.as_deref(), Some("complete speech"));
    assert_eq!(row.text_retry, Some(RetryMode::Polish));
    assert_eq!(history::audio(&paths, &id.to_string()).unwrap(), bytes);
    rig.fake.world().newest = Some(Ok(cloud_dictation(id, "unconfirmed", "unconfirmed")));
    rig.fake.world().newest_dictation = Some(id);
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    }
    assert_eq!(rig.fake.world().requests.len(), 0);
    assert_eq!(rig.fake.world().pastes.len(), 0);
    let alternative = rig
        .client()
        .retry_recording(id, RetryMode::Full)
        .await
        .unwrap();
    assert_ne!(alternative, id);
    assert_eq!(std::fs::read(wav).unwrap(), bytes);
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[tokio::test]
async fn sign_out_interrupts_refresh_before_it_can_install_a_credential() {
    let (started, waiting) = mpsc::channel();
    let (resume, wait) = oneshot::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.refresh_wait = Some((started, wait));
    });
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    rig.client().sign_out().await.unwrap();
    assert!(resume.send(()).is_err());
    assert!(rig.fake.world().keychain.is_none());
    assert!(rig.client().protected_paths().is_err());
}

#[tokio::test]
async fn switching_accounts_cancels_a_detached_history_retry() {
    let rig = Rig::new();
    let UiEvent::Done {
        run_id: Some(id), ..
    } = rig.dictate()
    else {
        panic!("missing dictation")
    };
    let a = rig.client();
    let paths = a.protected_paths().unwrap();
    let (entered, started) = mpsc::channel();
    let (fail, failure) = oneshot::channel();
    rig.fake.world().held_polish = Some((entered, failure));
    let retry = tokio::spawn(async move { a.retry_recording(id, RetryMode::Polish).await });
    tokio::task::spawn_blocking(move || started.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .unwrap();
    rig.engine.sign_out().await.unwrap();
    rig.login(B).await;
    assert!(retry.await.unwrap().is_err());
    assert!(fail.send(Error::Offline).is_err());
    rig.engine.flush_log();
    assert_eq!(history::recent(&paths).unwrap().len(), 1);
    assert!(
        history::recent(&rig.client().protected_paths().unwrap())
            .unwrap()
            .is_empty()
    );
    assert_eq!(rig.fake.world().pastes.len(), 1);
}

#[test]
fn spelling_and_math_versions_preserve_literals_and_answer_offsets() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    let source = "teh `🍒 1+1=` total is 4+5=";
    let spelled = "The `🍒 1+1=` total is 4+5=";
    rig.fake.world().selection = source.into();
    rig.fake.world().answer = spelled.into();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), &format!("{spelled}9"));
    let item = &history_of(&rig)[0];
    assert_eq!(item.stages, ["Spelling", "Math"]);
    let start = spelled.encode_utf16().count();
    assert_eq!(item.math_ranges, [(start, start + 1)]);
    assert_eq!(item.variant(0), Some(source));
    assert_eq!(item.variant(1), Some(spelled));
    assert_eq!(item.variant(2).unwrap(), format!("{source}9"));
    assert_eq!(item.variant(3).unwrap(), format!("{spelled}9"));
}

#[test]
fn versions_undo_independent_steps_and_survive_offline_beyond_the_first_page() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_dictation = true;
    rig.engine.set_settings(settings).unwrap();
    {
        let mut w = rig.fake.world();
        w.before = "Cost".into();
        w.live.text = "the total is 4+5=".into();
        w.answer = "The total is 4+5=".into();
    }
    rig.assert_pasted(&rig.dictate(), " The total is 4+5=9");
    let item = &history_of(&rig)[0];
    assert_eq!(item.stages, ["AI polish", "Cursor spacing", "Math"]);
    let paths = rig.client().protected_paths().unwrap();
    let rating = history::Feedback {
        version: None,
        helpful: true,
        note: "keep".into(),
        attachments: vec![],
    };
    history::save_feedback(&paths, item.id, &rating).unwrap();
    for (mask, expected) in [
        "the total is 4+5=",
        "The total is 4+5=",
        " the total is 4+5=",
        " The total is 4+5=",
        "the total is 4+5=9",
        "The total is 4+5=9",
        " the total is 4+5=9",
        " The total is 4+5=9",
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(item.variant(mask), Some(expected));
        history::set_version(&paths, item.id, Version::Edits(mask)).unwrap();
        let current = history::require_run(&paths, item.id).unwrap();
        assert_eq!(current.selected, Some(mask));
        assert_eq!(current.text, item.text);
        assert_eq!(current.feedback.as_ref(), Some(&rating));
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), expected);
    }
    assert_eq!(rig.fake.world().requests.len(), 1);
    assert!(history::set_version(&paths, item.id, Version::Edits(8)).is_err());
    let mut log = String::new();
    for _ in 0..111 {
        let row = json!({"event":"run_completed", "run_id":Uuid::now_v7(), "started_at":"2026-12-25T01:00:00Z",
            "run":{"action":"dictate","outcome":{"status":"cancelled"}}});
        log.push_str(&row.to_string());
        log.push('\n');
    }
    std::fs::write(paths.logs().join("duma-2099-01-01.jsonl"), log).unwrap();
    assert!(
        history::recent(&paths)
            .unwrap()
            .iter()
            .all(|r| r.id != item.id)
    );
    history::set_version(&paths, item.id, Version::Edits(3)).unwrap();
    drop(rig.engine);
    let rig = Rig::start(rig.dir);
    rig.fake.world().newest = Some(Err(Error::Offline));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), " The total is 4+5=");
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), "the total is 4+5=");
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        item.id,
        "obsolete polish",
        "obsolete polish",
    )));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), " The total is 4+5=");
    assert_eq!(rig.fake.world().requests.len(), 0);
}

#[tokio::test]
async fn retry_is_only_used_after_explicit_choice_and_never_changes_raw() {
    let rig = Rig::new();
    rig.dictate();
    let paths = rig.client().protected_paths().unwrap();
    let source = history_of(&rig)[0].id;
    rig.fake.world().answer = "Hello world.".into();
    let retry = rig
        .client()
        .retry_recording(source, RetryMode::Polish)
        .await
        .unwrap();
    let row = history::require_run(&paths, retry).unwrap();
    assert_eq!(row.source_run_id, Some(source));
    assert_eq!(row.selected, None);
    assert!(row.can_copy_version(&row.text));
    assert!(!row.can_copy_version("not a stored version"));
    let mut copy_only = row;
    copy_only.can_choose_retry = false;
    assert!(!copy_only.can_copy_version(&copy_only.text));
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        retry,
        "unselected retry",
        "unselected retry",
    )));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    history::set_version(&paths, retry, Version::Polished).unwrap();
    assert_eq!(rig.fake.world().pastes.len(), 2);
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello world.");
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), "hello world");
    history::set_version(&paths, source, Version::Polished).unwrap();
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    assert_eq!(rig.fake.world().requests.len(), 2);
}

#[test]
fn cancelled_and_secure_results_cannot_be_selected_even_with_a_cloud_answer() {
    let rig = blocked(Block::Model, Action::Dictate);
    cancel(&rig);
    let paths = rig.client().protected_paths().unwrap();
    let cancelled = history_of(&rig)[0].id;
    assert!(history::set_version(&paths, cancelled, Version::Edits(0)).is_err());
    rig.fake.world().blocked = None;
    rig.fake.world().secure = true;
    rig.dictate();
    let secure = history_of(&rig)[0].id;
    assert_ne!(secure, cancelled);
    assert!(history::set_version(&paths, secure, Version::Polished).is_err());
    rig.fake.world().secure = false;
    for id in [cancelled, secure] {
        rig.fake.world().newest = Some(Ok(cloud_dictation(id, "late result", "late result")));
        rig.fake.world().newest_dictation = Some(id);
        for action in [Action::PasteLast, Action::PasteRaw] {
            rig.press(action);
            assert!(matches!(rig.finish(), UiEvent::Message { .. }));
        }
    }
    assert_eq!(rig.fake.world().pastes.len(), 0);
}

#[test]
fn recover_server_completion_only_after_a_model_failure() {
    for (stage, secure, retry, allowed) in [
        ("polish", false, false, true),
        ("polish", true, false, false),
        ("polish", false, true, false),
        ("delivery", false, false, false),
    ] {
        let rig = Rig::new();
        let paths = rig.client().protected_paths().unwrap();
        let id = Uuid::now_v7();
        let row = json!({"event":"run_completed", "run_id":id, "started_at":"2026-12-25T01:00:00Z",
            "run":{"action":"dictate","outcome":{"status":"failed","stage":stage,"error":"timed out"}},
            "evidence":{"source_run_id":retry.then(Uuid::now_v7), "target":{"secure":secure},
                        "transcript":{"text":"hello"}}});
        std::fs::write(paths.logs().join("duma-2099-01-01.jsonl"), row.to_string()).unwrap();
        rig.fake.world().newest = Some(Ok(cloud_dictation(id, "hello", "Hello!")));
        rig.fake.world().newest_dictation = Some(id);
        for (action, expected) in [(Action::PasteLast, "Hello!"), (Action::PasteRaw, "hello")] {
            rig.press(action);
            if allowed {
                rig.assert_pasted(&rig.finish(), expected);
            } else {
                assert!(matches!(rig.finish(), UiEvent::Message { .. }));
                assert_eq!(rig.fake.world().pastes.len(), 0);
            }
        }
    }
}

#[test]
fn both_shortcuts_keep_prior_local_result_after_newer_ineligible_server_rows() {
    // A local cancellation or unselected retry beats an earlier cloud response.
    for status in ["cancelled", "interrupted", "retried"] {
        let rig = Rig::new();
        rig.dictate();
        let original = history_of(&rig)[0].id;
        let paths = rig.client().protected_paths().unwrap();
        let id = Uuid::now_v7();
        let row = json!({"event":"run_completed", "run_id":id, "started_at":"2026-12-25T01:00:00Z",
            "run":{"action":"dictate","outcome":{"status":status,"output_text":"unselected"}},
            "evidence":{"source_run_id":original, "transcript":{"text":"unselected raw"}}});
        std::fs::write(paths.logs().join("duma-2099-01-01.jsonl"), row.to_string()).unwrap();
        drop(rig.engine);
        let rig = Rig::start(rig.dir);
        rig.fake.world().newest = Some(Ok(cloud_dictation(id, "unselected", "unselected")));
        rig.fake.world().newest_dictation = Some(id);
        for _ in 0..2 {
            rig.press(Action::PasteLast);
            rig.assert_pasted(&rig.finish(), "Hello, world!");
            rig.press(Action::PasteRaw);
            rig.assert_pasted(&rig.finish(), "hello world");
        }
        assert_eq!(rig.fake.world().requests.len(), 0);
    }
}

#[test]
fn settings_restore_retries_a_bad_snapshot_without_reporting_success() {
    let rig = Rig::new();
    let profile = rig.client().profile().unwrap();
    let original = rig.engine.settings().unwrap();
    let mut updated = original.clone();
    updated.math_dictation = !original.math_dictation;
    updated.math_spell_check = !original.math_spell_check;
    let save = || {
        history::sync::settings(&profile.paths, &original, &updated, || Ok(()), || Ok(())).unwrap()
    };
    assert!(save());
    let db = rusqlite::Connection::open(rig.profile().join("history.sqlite3")).unwrap();
    db.execute(
        "UPDATE writing SET data='broken' WHERE kind='setting' AND id=?1",
        [Uuid::from_u128(2).to_string()],
    )
    .unwrap();
    profile.session.sync.changed.notify_one();
    let until = Instant::now() + Duration::from_secs(3);
    while !rig.engine.status().unwrap().sync_pending {
        assert!(Instant::now() < until, "failed restore was not surfaced");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        rig.engine.settings().unwrap().math_dictation,
        original.math_dictation
    );
    assert!(
        !rig.ui
            .try_iter()
            .any(|event| matches!(event, UiEvent::Synced))
    );
    assert!(save());
    // A local retry must pick up the repair without another network event.
    assert!(matches!(rig.next(), UiEvent::Synced));
    let actual = rig.engine.settings().unwrap();
    assert_eq!(actual.math_dictation, updated.math_dictation);
    assert_eq!(actual.math_spell_check, updated.math_spell_check);
    assert!(!rig.engine.status().unwrap().sync_pending);
}

#[test]
fn stalled_sync_does_not_gate_release_or_selection_replacement() {
    let (entered, started) = mpsc::channel();
    let (finish, wait) = oneshot::channel();
    let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.held_sync = Some((entered, wait));
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    {
        let mut w = rig.fake.world();
        w.selection = "teh".into();
        w.answer = "the".into();
    }
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "the");
    let rows = rig.runs();
    let release = &rows[0]["timings"]["release_to_paste_ms"];
    let press = &rows[1]["timings"]["press_to_paste_ms"];
    assert!(release.is_number() && press.is_number());
    eprintln!("Simulated dispatch with sync blocked. Release {release} ms, selection {press} ms");
    finish.send(()).unwrap();
}

mod dictionary;

#[test]
fn missing_terminal_response_never_replaces_a_safe_result() {
    let rig = Rig::new();
    rig.fake.world().terminal_override = Some(
        json!([{"id":Uuid::now_v7(),"mode":"dictate","input":"unconfirmed","output":"unconfirmed","exact":true}]),
    );
    for action in [Action::PasteLast, Action::PasteRaw] {
        rig.press(action);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    }
    assert_eq!(rig.fake.world().pastes.len(), 0);
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "Hello, world!");
}

#[test]
fn changing_a_device_setting_keeps_math_edits_from_a_newer_profile() {
    let rig = Rig::new();
    let mut stale = rig.engine.settings().unwrap();
    let mut current = stale.clone();
    current.math_dictation = !current.math_dictation;
    current.math_spell_check = !current.math_spell_check;
    rig.engine.set_settings(current.clone()).unwrap();
    stale.show_menu_bar_icon = !stale.show_menu_bar_icon;
    rig.engine
        .edit_settings(stale.clone(), [false, false])
        .unwrap();
    let saved = rig.engine.settings().unwrap();
    assert_eq!(saved.math_dictation, current.math_dictation);
    assert_eq!(saved.math_spell_check, current.math_spell_check);
    assert_eq!(saved.show_menu_bar_icon, stale.show_menu_bar_icon);
}
