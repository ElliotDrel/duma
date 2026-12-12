//! The actual engine, driven by shortcut events. Nothing talks to a device or a service.
use super::*;
use duma_openai::file_transcribe::FileTranscript;
use duma_openai::responses::{ResponseOutcome, ResponseRequest};
use duma_openai::transcribe::Transcript;
use duma_platform::{FieldState, Focus, InsertReport, PasteOutcome};
use std::sync::Mutex;
use std::time::Duration;
use tempfile::TempDir;

#[derive(Default)]
struct Listener {
    errors: Vec<(String, String)>,
    stopped: bool,
}

#[derive(Default)]
struct World {
    bindings: Vec<(String, String)>,
    listener: Listener,
    keychain: Option<String>,
    check: Option<KeyCheck>,
    checked: Vec<String>,
    reads: usize,
    observed: usize,
    unverified: bool,
    before: String,
    selection: String,
    app: String,
    switch_to: Option<String>,
    requests: Vec<ResponseRequest>,
    pastes: Vec<(String, String)>,
    answer: String,
    model_failure: bool,
    microphone_error: Option<String>,
    model_status: Option<u16>,
    backup_failure: bool,
    blocked: Option<(Block, mpsc::Sender<()>)>,
    live: Transcript,
    fallback: FileTranscript,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<World>>);
impl Fake {
    fn world(&self) -> std::sync::MutexGuard<'_, World> {
        self.0.lock().unwrap()
    }
}

impl Ports for Fake {
    fn record(
        &self,
        _device: Option<String>,
        chunks: UnboundedSender<Vec<i16>>,
    ) -> Result<ports::Stop> {
        if let Some(error) = self.world().microphone_error.clone() {
            anyhow::bail!(error);
        }
        Ok(Box::new(move || {
            let _ = chunks.send(vec![1, 2]);
            Ok((vec![0.2, 0.4], json!({"device_name":"fake"})))
        }))
    }

    async fn live(&self, _key: &str, mut audio: UnboundedReceiver<Vec<i16>>) -> Transcript {
        assert_eq!(audio.recv().await, Some(vec![1, 2]));
        self.pause(Block::Live).await;
        self.world().live.clone()
    }
    async fn fallback(&self, _key: &str, wav: Vec<u8>) -> FileTranscript {
        assert!(wav.starts_with(b"RIFF"));
        self.pause(Block::Fallback).await;
        self.world().fallback.clone()
    }

    async fn complete(&self, key: &str, request: &ResponseRequest) -> ResponseOutcome {
        self.pause(Block::Model).await;
        let mut w = self.world();
        assert_eq!(w.keychain.as_deref(), Some(key));
        w.requests.push(request.clone());
        if let Some(app) = w.switch_to.take() {
            w.app = app;
        }
        ResponseOutcome {
            text: w.answer.clone(),
            error: w.model_failure.then(|| "model failed".into()),
            attempts: vec![duma_openai::responses::Attempt {
                http_status: w.model_status,
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    fn check_key(&self, key: &str) -> impl Future<Output = KeyCheck> + Send {
        let mut w = self.world();
        w.checked.push(key.to_owned());
        std::future::ready(w.check.unwrap_or(KeyCheck::Accepted))
    }
    fn key(&self) -> Option<String> {
        self.world().keychain.clone()
    }
    fn store_key(&self, key: &str) -> Result<()> {
        self.world().keychain = Some(key.to_owned());
        Ok(())
    }
    fn bind(&self, bindings: &[(String, String)]) -> Vec<(String, String)> {
        self.world().bindings = bindings.to_vec();
        self.world().listener.errors.clone()
    }
    fn running(&self) -> bool {
        !self.world().listener.stopped
    }
    fn trusted(&self) -> bool {
        true
    }
    fn focus(&self) -> Focus {
        let w = self.world();
        let mut focus = Focus::default();
        focus.app.app_name = Some(w.app.clone());
        focus.app.window_title = Some("sensitive-title".into());
        focus
    }
    fn read(&self, focus: &mut Focus) {
        let mut w = self.world();
        w.reads += 1;
        focus.state = FieldState {
            text: Some(format!("{}{}", w.before, w.selection)),
            selection: Some((
                w.before.encode_utf16().count(),
                w.selection.encode_utf16().count(),
            )),
            selected_text: Some(w.selection.clone()),
        };
    }
    fn focused(&self, original: &Focus) -> bool {
        original.app.app_name.as_ref() == Some(&self.world().app)
    }
    #[expect(
        clippy::panic_in_result_fn,
        reason = "unexpected clipboard access or target must fail the test"
    )]
    fn copy_selection(&self) -> Result<Option<String>> {
        panic!("unexpected clipboard read")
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
    fn paste(&self, text: &str, target: Option<&Focus>) -> Result<InsertReport> {
        let mut w = self.world();
        if w.backup_failure {
            anyhow::bail!("The clipboard could not be saved, so Duma left it untouched");
        }
        let app = w.app.clone();
        if let Some(target) = target {
            w.observed += 1;
            assert_eq!(target.app.app_name.as_ref(), Some(&app));
        }
        w.pastes.push((app, text.into()));
        w.before.push_str(text);
        w.selection.clear();
        Ok(InsertReport {
            paste_outcome: if w.unverified {
                PasteOutcome::Unverified
            } else {
                PasteOutcome::Confirmed
            },
            restored_clipboard: true,
            ..Default::default()
        })
    }
}

struct Rig {
    engine: Engine,
    fake: Fake,
    ui: mpsc::Receiver<UiEvent>,
    dir: TempDir,
}

impl Rig {
    fn new() -> Self {
        Self::start(tempfile::tempdir().unwrap())
    }
    fn start(dir: TempDir) -> Self {
        let fake = Fake::default();
        {
            let mut w = fake.world();
            w.keychain = Some("fake-credential".into());
            w.app = "Editor".into();
            w.live.text = "hello world".into();
            w.answer = "Hello, world!".into();
        }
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
        }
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
    fn next(&self) -> UiEvent {
        self.ui
            .recv_timeout(Duration::from_secs(3))
            .expect("engine did not advance")
    }
    fn finish(&self) -> UiEvent {
        loop {
            match self.next() {
                UiEvent::Working { .. } => {}
                event => return event,
            }
        }
    }
    fn dictate(&self) -> UiEvent {
        self.press(Action::Dictate);
        assert!(matches!(self.next(), UiEvent::Listening));
        self.release();
        self.finish()
    }
}

#[test]
fn dictate_pastes_polished_text_once_at_cursor_and_keeps_wav() {
    let rig = Rig::new();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    assert_eq!(
        rig.fake.world().pastes,
        [("Editor".into(), "Hello, world!".into())]
    );
    let file = std::fs::read_dir(rig.dir.path().join("audio"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    let wav = hound::WavReader::open(file.path()).unwrap();
    assert_eq!(wav.spec().sample_rate, 24000);
    assert_eq!(wav.duration(), 2);
}

#[test]
fn spell_check_replaces_selection() {
    let rig = Rig::new();
    rig.fake.world().selection = "helo world".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    let w = rig.fake.world();
    assert_eq!(w.before, "Hello, world!");
    assert_eq!(w.selection.len(), 0);
    assert_eq!(w.requests[0].input, "<text>\nhelo world\n</text>");
}

#[test]
fn paste_last_uses_most_recent_result() {
    let rig = Rig::new();
    rig.dictate();
    rig.fake.world().selection = "typo".into();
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
fn k6_dictation_uses_current_window_when_ready() {
    let rig = Rig::new();
    rig.fake.world().switch_to = Some("Mail".into());
    rig.dictate();
    assert_eq!(
        rig.fake.world().pastes,
        [("Mail".into(), "Hello, world!".into())]
    );
}

#[test]
fn k6_spell_check_requires_original_field_and_keeps_result_for_paste_last() {
    let rig = Rig::new();
    rig.fake.world().selection = "helo".into();
    rig.fake.world().switch_to = Some("Mail".into());
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(),UiEvent::Message{text,..} if text.contains("field changed")));
    assert_eq!(rig.fake.world().pastes.len(), 0);
    rig.press(Action::PasteLast);
    rig.finish();
    assert_eq!(
        rig.fake.world().pastes,
        [("Mail".into(), "Hello, world!".into())]
    );
}

#[test]
fn changed_field_names_the_current_paste_last_shortcut() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.hotkeys.paste_last = "Ctrl+K".into();
    rig.engine.set_settings(settings).unwrap();
    rig.fake.world().selection = "helo".into();
    rig.fake.world().switch_to = Some("Mail".into());
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains("Ctrl+K")));
}

#[test]
fn k4_readable_field_supplies_prompt_context_and_smart_spacing() {
    let rig = Rig::new();
    rig.fake.world().before = "Intro".into();
    rig.dictate();
    let w = rig.fake.world();
    assert!(w.requests[0].input.contains("Intro"));
    assert_eq!(w.pastes[0].1, " Hello, world!");
}

#[test]
fn failed_spell_check_never_touches_selection() {
    let rig = Rig::new();
    rig.fake.world().selection = "unchanged".into();
    rig.fake.world().model_failure = true;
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
    assert_eq!(rig.runs()[0]["run"]["outcome"]["stage"], "spell_check");
    assert_eq!(w.pastes.len(), 0);
}

#[test]
fn service_errors_give_recovery_steps_and_keep_raw_evidence() {
    for (status, advice) in [(401, "change it"), (429, "credit")] {
        let rig = Rig::new();
        rig.fake.world().selection = "helo".into();
        rig.fake.world().model_failure = true;
        rig.fake.world().model_status = Some(status);
        rig.press(Action::SpellCheck);
        assert!(
            matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains(advice) && !text.contains("model failed"))
        );
        assert_eq!(
            rig.runs()[0]["evidence"]["model"]["outcome"]["error"],
            "model failed"
        );
    }
    for (raw, advice) in [("offline", "internet"), ("Timeout: transport", "try again")] {
        let rig = Rig::new();
        rig.fake.world().live.error = Some("disconnected".into());
        rig.fake.world().fallback.error = Some(raw.into());
        assert!(matches!(rig.dictate(), UiEvent::Message { text, .. } if text.contains(advice)));
        assert_eq!(rig.runs()[0]["evidence"]["fallback"]["error"], raw);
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
}

#[test]
fn k1_user_key_round_trips_through_keychain_and_stays_out_of_logs_and_settings() {
    let rig = Rig::new();
    assert_eq!(
        rig.engine.status().unwrap().api_key.as_deref(),
        Some("••••")
    );
    rig.engine
        .set_api_key("  fake-replacement-key-0001  ")
        .unwrap();
    assert_eq!(rig.fake.key().as_deref(), Some("fake-replacement-key-0001"));
    assert_eq!(
        rig.engine.status().unwrap().api_key.as_deref(),
        Some("fak…0001")
    );
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    rig.engine.log.flush();
    let settings = std::fs::read_to_string(rig.dir.path().join("settings.json")).unwrap();
    for entry in std::fs::read_dir(rig.dir.path().join("logs")).unwrap() {
        let lines = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        for key in ["fake-credential", "fake-replacement-key-0001"] {
            assert!(!settings.contains(key) && !lines.contains(key));
        }
    }
}

#[test]
fn check_each_replacement_once_and_preserve_the_old_key_on_rejection() {
    let rig = Rig::new();
    rig.fake.world().check = Some(KeyCheck::Rejected);
    assert_eq!(
        rig.engine.set_api_key(" bad ").unwrap_err().to_string(),
        "OpenAI rejected this key"
    );
    assert_eq!(rig.fake.key().as_deref(), Some("fake-credential"));
    rig.fake.world().check = Some(KeyCheck::Unavailable);
    assert!(
        rig.engine
            .set_api_key("offline")
            .unwrap()
            .contains("couldn’t check")
    );
    assert_eq!(rig.fake.key().as_deref(), Some("offline"));
    rig.fake.world().check = Some(KeyCheck::Accepted);
    assert_eq!(rig.engine.set_api_key(" good ").unwrap(), "Key works");
    assert_eq!(rig.fake.key().as_deref(), Some("good"));
    assert_eq!(rig.fake.world().checked, ["bad", "offline", "good"]);
}

#[test]
fn missing_key_opens_settings_only_for_actions_that_need_it() {
    let rig = Rig::new();
    rig.engine.set_api_key("").unwrap();
    for action in [Action::Dictate, Action::SpellCheck] {
        rig.press(action);
        assert!(matches!(rig.next(), UiEvent::ShowSettings));
        assert!(matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains("API key")));
    }
    rig.press(Action::PasteLast);
    assert!(
        matches!(rig.finish(), UiEvent::Message { text, .. } if text.contains("Nothing to paste"))
    );
}

#[test]
fn old_settings_json_is_applied_by_engine() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("settings.json"),r#"{"hotkeys":{"dictate":"Alt+D","edit":"Alt+E"},"presets":[],"capture":{"save_audio":false}}"#).unwrap();
    let rig = Rig::start(dir);
    assert_eq!(rig.engine.settings().unwrap().hotkeys.dictate, "Alt+D");
    assert!(
        rig.fake
            .world()
            .bindings
            .contains(&("dictate".into(), "Alt+D".into()))
    );
    rig.dictate();
    assert_eq!(
        std::fs::read_dir(rig.dir.path().join("audio"))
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

#[test]
fn g20_both_requests_use_luna_with_no_reasoning() {
    let rig = Rig::new();
    rig.dictate();
    rig.fake.world().selection = "helo".into();
    rig.press(Action::SpellCheck);
    rig.finish();
    let w = rig.fake.world();
    assert_eq!(w.requests.len(), 2);
    for request in &w.requests {
        assert_eq!(request.body()["model"], "gpt-6-luna");
        assert_eq!(request.body()["reasoning"]["effort"], "none");
    }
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
fn press_made_before_the_previous_run_finished_is_dropped() {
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
fn failed_polish_still_delivers_the_spoken_words() {
    let rig = Rig::new();
    rig.fake.world().model_failure = true;
    let spoken = rig.fake.world().live.text.clone();
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    let pasted = rig.fake.world().pastes[0].1.clone();
    assert_eq!(pasted.trim(), crate::text::rules_cleanup(&spoken));
    rig.press(Action::PasteLast);
    assert!(matches!(rig.finish(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().pastes[1].1, pasted);
}

impl Rig {
    fn runs(&self) -> Vec<Value> {
        self.engine.log.flush();
        let mut rows = Vec::new();
        for entry in std::fs::read_dir(self.dir.path().join("logs")).unwrap() {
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
fn a6_live_partial_and_failed_fallback_end_without_polish_or_paste() {
    let rig = Rig::new();
    rig.fake.world().live.error = Some("disconnected".into());
    rig.fake.world().fallback.error = Some("offline".into());
    assert!(matches!(
        rig.dictate(),
        UiEvent::Message { level: Level::Error, text } if text.ends_with("The audio was saved.")
    ));
    assert_eq!(rig.fake.world().requests.len(), 0);
    assert_eq!(rig.fake.world().pastes.len(), 0);
    let rows = rig.runs();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["run"]["outcome"]["stage"], "fallback");
}

#[test]
fn a6_successful_fallback_is_the_only_text_sent_to_polish() {
    let rig = Rig::new();
    rig.fake.world().live.error = Some("disconnected".into());
    rig.fake.world().fallback.text = "complete sentence".into();
    rig.dictate();
    let w = rig.fake.world();
    assert!(w.requests[0].input.contains("complete sentence"));
    assert!(!w.requests[0].input.contains("hello world"));
}

#[test]
fn a7_excluded_dictation_and_paste_last_never_read_or_log_the_field() {
    let rig = Rig::new();
    rig.fake.world().app = "Bitwarden".into();
    rig.fake.world().before = "private-value".into();
    rig.dictate();
    rig.press(Action::PasteLast);
    rig.finish();
    let w = rig.fake.world();
    assert_eq!((w.reads, w.observed), (0, 0));
    assert_eq!(w.pastes.len(), 2);
    assert_eq!(w.pastes[0].1, "Hello, world!");
    for data in [w.requests[0].input.clone(), json!(rig.runs()).to_string()] {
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
    Fallback,
    Model,
}
impl Fake {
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
        std::fs::read_dir(rig.dir.path().join("audio"))
            .unwrap()
            .count(),
        1
    );
}

fn blocked(stage: Block, action: Action) -> Rig {
    let rig = Rig::new();
    let (tx, rx) = mpsc::channel();
    rig.fake.world().blocked = Some((stage, tx));
    if stage == Block::Fallback {
        rig.fake.world().live.error = Some("failed".into());
    }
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
fn a8_cancel_fallback() {
    cancel(&blocked(Block::Fallback, Action::Dictate));
}
#[test]
fn a8_cancel_polishing() {
    cancel(&blocked(Block::Model, Action::Dictate));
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
}

#[test]
fn a9_failed_audio_write_is_recorded_and_never_reported_saved() {
    let rig = Rig::new();
    let audio = rig.dir.path().join("audio");
    std::fs::rename(&audio, rig.dir.path().join("empty")).unwrap();
    std::fs::write(audio, []).unwrap();
    rig.fake.world().live.error = Some("offline".into());
    rig.fake.world().fallback.error = Some("offline".into());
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
    rig.fake.world().fallback.error = Some("offline".into());
    assert!(matches!(rig.dictate(),UiEvent::Message{text,..} if !text.contains("was saved")));
}

#[test]
fn a10_only_claim_observed_field_changes_and_record_clipboard_restoration() {
    for expected in ["Confirmed", "Unverified"] {
        let rig = Rig::new();
        rig.fake.world().unverified = expected == "Unverified";
        let ui = json!(rig.dictate());
        let report = &rig.runs()[0]["run"]["outcome"]["delivery"];
        assert_eq!(report["paste_outcome"], expected);
        assert_eq!(report["restored_clipboard"], true);
        assert_eq!(ui["paste_outcome"], expected);
    }
}

#[cfg(not(feature = "audio"))]
#[test]
fn a11_headless_build_only_disables_the_native_microphone() {
    let native = Native {
        hotkeys: None,
        client: duma_openai::responses::ResponsesClient::new().unwrap(),
    };
    let (tx, _rx) = unbounded_channel();
    assert!(native.record(None, tx).is_err());
    assert!(matches!(Rig::new().dictate(), UiEvent::Done { .. }));
}

#[test]
fn r12_invalid_settings_are_backed_up_and_warn_until_explicit_repair() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let bad = b"{broken";
    std::fs::write(&path, bad).unwrap();
    let rig = Rig::start(dir);
    let status = json!(rig.engine.status().unwrap());
    assert!(
        status["settings_warning"]
            .as_str()
            .is_some_and(|s| s.contains("settings.invalid.json"))
    );
    assert_eq!(std::fs::read(&path).unwrap(), bad);
    let mut edited = rig.engine.settings().unwrap();
    edited.hotkeys.dictate = "Ctrl+T".into();
    rig.engine.set_settings(edited).unwrap();
    assert!(json!(rig.engine.status().unwrap())["settings_warning"].is_null());
    assert_eq!(
        std::fs::read(path.with_extension("invalid.json")).unwrap(),
        bad
    );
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
fn recording_a_shortcut_releases_the_hook_but_never_interrupts_a_run() {
    let rig = Rig::new();
    rig.engine.set_shortcut_mode(ShortcutMode::Record).unwrap();
    assert_eq!(rig.fake.world().bindings.len(), 0);
    rig.engine.set_shortcut_mode(ShortcutMode::Global).unwrap();
    assert_eq!(rig.fake.world().bindings.len(), 3);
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
    let bindings = Settings::default().hotkeys.bindings(Mode::Active);
    let expected = [
        Action::Dictate,
        Action::SpellCheck,
        Action::PasteLast,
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
}

#[test]
fn commands_report_a_disconnected_engine() {
    let rig = Rig::new();
    let (events, rx) = unbounded_channel();
    drop(rx);
    let engine = Engine {
        events,
        log: rig.engine.log,
    };
    assert!(engine.status().is_err());
    assert!(engine.settings().is_err());
    assert!(engine.set_settings(Settings::default()).is_err());
    assert!(engine.set_api_key("fake").is_err());
}

#[test]
fn accepted_command_reports_a_lost_reply() {
    let rig = Rig::new();
    let (events, mut rx) = unbounded_channel();
    let engine = Engine {
        events,
        log: rig.engine.log,
    };
    let worker = std::thread::spawn(move || drop(rx.blocking_recv().unwrap()));
    assert!(
        engine
            .status()
            .unwrap_err()
            .to_string()
            .contains("before replying")
    );
    worker.join().unwrap();
}
