//! Shortcut to simulated editor, with the real engine, run log and History.
use super::*;

const CLIPBOARD: &str = "unrelated clipboard 📝";

fn editor() -> Rig {
    Rig::configure(tempfile::tempdir().unwrap(), |w| {
        w.clipboard = CLIPBOARD.into();
        w.before = "Notes:\n".into();
    })
}

fn check_editor(rig: &Rig, expected: &str, count: usize, clipboard: &str) {
    let w = rig.fake.world();
    assert_eq!(w.pastes.len(), count, "paste dispatch count");
    assert_eq!(
        format!("{}{}", w.before, w.selection),
        expected,
        "destination text"
    );
    assert_eq!(w.clipboard, clipboard, "clipboard after delivery");
}

fn completed(rig: &Rig) {
    let event = rig.finish();
    assert!(
        matches!(event, UiEvent::Done { .. }),
        "expected Done, observed {event:?}"
    );
}

fn formatted_selection(inserted_override: Option<String>) {
    let rig = editor();
    {
        let mut w = rig.fake.world();
        w.selection = "- helo\n  - world".into();
        w.answer = "- hello\n  - world".into();
        w.inserted_override = inserted_override;
    }
    rig.pulse(SPELL_CHECK, Instant::now());
    completed(&rig);
    let rows = rig.runs();
    assert_eq!(rows.len(), 1, "completed spell checks");
    let delivery = &rows[0]["run"]["outcome"]["delivery"];
    assert_eq!(delivery["paste_outcome"], "Confirmed");
    assert_eq!(delivery["restored_clipboard"], true);
    let items = history_of(&rig);
    assert_eq!(items.len(), 1, "History entries");
    assert_eq!(json!(items[0].id), rows[0]["run_id"]);
    assert_eq!(items[0].original.as_deref(), Some("- helo\n  - world"));
    assert_eq!(items[0].text, "- hello\n  - world");
    assert_eq!(items[0].outcome, "confirmed");
    check_editor(&rig, "Notes:\n- hello\n  - world", 1, CLIPBOARD);
}

#[test]
fn a_longer_reversal_never_reaches_the_editor() {
    let rig = editor();
    rig.fake.world().live.text = "please approve the plan".into();
    rig.fake.world().answer = "Please reject the plan now.".into();
    rig.dictate();
    check_editor(&rig, "Notes:\nPlease approve the plan", 1, CLIPBOARD);
    assert!(rig.runs()[0]["evidence"]["guard_rejected"].is_string());
    assert_eq!(history_of(&rig)[0].polish, Some("rejected"));
    assert_eq!(rig.fake.world().requests.len(), 1);
}

#[test]
fn selection_preserves_list_layout() {
    formatted_selection(None);
}

// Leave the request, delivery report and History correct. Only the editor lies.
#[test]
#[should_panic(expected = "destination text")]
fn wrong_insertion_fails_even_when_confirmed() {
    formatted_selection(Some("wrong insertion".into()));
}

#[test]
fn unreadable_field_never_claims_confirmation() {
    let rig = editor();
    {
        let mut w = rig.fake.world();
        w.read_error = Some("unavailable".into());
        w.unverified = true;
    }
    rig.pulse(SPELL_CHECK, Instant::now());
    let event = rig.finish();
    assert!(
        matches!(event, UiEvent::Message { .. }),
        "expected selection error, observed {event:?}"
    );
    assert!(
        rig.fake.world().requests.is_empty(),
        "unreadable selection reached polish"
    );
    check_editor(&rig, "Notes:\n", 0, CLIPBOARD);
    rig.dictate();
    let rows = rig.runs();
    let row = &rows[1];
    assert_eq!(
        row["evidence"]["target_at_paste"]["read_error"],
        "unavailable"
    );
    assert_eq!(
        row["run"]["outcome"]["delivery"]["paste_outcome"],
        "Unverified"
    );
    assert_eq!(history_of(&rig)[0].outcome, "unverified");
    check_editor(&rig, "Notes:\nHello, world!", 1, CLIPBOARD);
}

#[test]
fn changed_selection_blocks_replacement_and_preserves_recovery() {
    let rig = editor();
    rig.fake.world().selection = "helo world".into();
    rig.fake.world().reselect = Some("different text".into());
    rig.pulse(SPELL_CHECK, Instant::now());
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    let row = &rig.runs()[0];
    assert_eq!(row["evidence"]["spell_input"], "helo world");
    assert_eq!(
        row["evidence"]["target_at_paste"]["selection_utf16"],
        json!([7, 14])
    );
    assert_eq!(row["evidence"]["target_check"], "range_changed");
    assert_eq!(history_of(&rig)[0].outcome, "not_pasted");
    assert_eq!(history_of(&rig)[0].text, "Hello, world!");
    check_editor(&rig, "Notes:\ndifferent text", 0, CLIPBOARD);
}

#[test]
fn blocked_delivery_survives_restart_without_automatic_replay() {
    let rig = editor();
    rig.fake.world().backup_failure = true;
    rig.dictate();
    check_editor(&rig, "Notes:\n", 0, CLIPBOARD);
    let id = history_of(&rig)[0].id;
    drop(rig.engine);
    let rig = Rig::start(rig.dir);
    let items = history_of(&rig);
    assert_eq!(items.len(), 1, "History after restart");
    assert_eq!(items[0].id, id);
    assert_eq!(items[0].outcome, "not_pasted");
    assert_eq!(items[0].original.as_deref(), Some("hello world"));
    assert_eq!(items[0].text, "Hello, world!");
    check_editor(&rig, "", 0, "");
    // Paste last after restart currently needs a controlled cloud result.
    rig.fake.world().newest = Some(Ok(cloud_dictation(id, "hello world", &items[0].text)));
    rig.pulse(PASTE_LAST, Instant::now());
    completed(&rig);
    assert_eq!(rig.runs()[1]["evidence"]["source_run_id"], json!(id));
    assert_eq!(
        rig.fake.world().requests.len(),
        0,
        "recovery repeated polish"
    );
    check_editor(&rig, "Hello, world!", 1, "Hello, world!");
}

// Rendezvous at the model boundary. No sleeps or timing guesses about which
// dictation reached polish first. A dropped receiver rejects a late answer.
pub(super) struct Gate {
    started: mpsc::Sender<()>,
    answer: oneshot::Receiver<String>,
    received: mpsc::Sender<()>,
}

impl Gate {
    pub(super) async fn respond(self) -> String {
        self.started.send(()).unwrap();
        let text = self.answer.await.unwrap();
        self.received.send(()).unwrap();
        text
    }
}

struct Pending {
    answer: oneshot::Sender<String>,
    received: mpsc::Receiver<()>,
}

fn hold(rig: &Rig, transcript: &str) -> Pending {
    let (started, ready) = mpsc::channel();
    let (send, answer) = oneshot::channel();
    let (received, ack) = mpsc::channel();
    {
        let mut w = rig.fake.world();
        w.live.text = transcript.into();
        w.polish_gate = Some(Gate {
            started,
            answer,
            received,
        });
    }
    rig.pulse(DICTATE, Instant::now());
    let event = rig.finish();
    assert!(
        matches!(event, UiEvent::Listening),
        "expected Listening, observed {event:?}"
    );
    rig.release();
    ready
        .recv_timeout(Duration::from_secs(3))
        .expect("polish never started");
    Pending {
        answer: send,
        received: ack,
    }
}

impl Pending {
    fn reply(self, text: &str) {
        self.answer.send(text.into()).expect("polish abandoned");
        self.received
            .recv_timeout(Duration::from_secs(3))
            .expect("model answer never consumed");
    }
}

#[test]
fn cancel_keeps_the_recording_without_a_result_or_paste() {
    let rig = editor();
    let pending = hold(&rig, "hello world");
    cancel(&rig);
    assert!(
        pending.answer.send("Late answer".into()).is_err(),
        "cancelled polish still listening"
    );
    let history = history_of(&rig);
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].outcome, "cancelled");
    assert!(history[0].has_audio);
    assert_eq!(history[0].text, "");
    check_editor(&rig, "Notes:\n", 0, CLIPBOARD);
}

#[test]
fn timeout_keeps_fallback_despite_late_answer() {
    let rig = editor();
    // Distinguish three valid versions, including the server's late punctuation.
    let original = "this is complete.";
    let late = "This is complete!";
    let pending = hold(&rig, original);
    // Wait for the model receiver to close before starting the UI event watchdog.
    assert_eq!(
        pending.received.recv_timeout(Duration::from_secs(6)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    completed(&rig);
    assert!(
        pending.answer.send(late.into()).is_err(),
        "timed out polish still listening"
    );
    assert!(
        rig.runs()[0]["timings"]["polish_timeout"].is_number(),
        "missing polish timeout"
    );
    let items = history_of(&rig);
    assert_eq!(items.len(), 1, "fallback History entries");
    assert_eq!(items[0].text, "This is complete.");
    assert_eq!(items[0].polish, Some("timeout"));
    check_editor(&rig, "Notes:\nThis is complete.", 1, CLIPBOARD);
    let id = items[0].id;
    assert_eq!(items[0].original.as_deref(), Some(original));
    rig.fake.world().newest = Some(Ok(cloud_dictation(id, original, late)));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "This is complete.");
    let paths = Paths {
        root: rig.profile(),
    };
    for (version, expected) in [
        (Version::Raw, original),
        (Version::Polished, "This is complete."),
    ] {
        history::set_version(&paths, id, version).unwrap();
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), expected);
    }
    rig.press(Action::PasteRaw);
    rig.assert_pasted(&rig.finish(), original);
    assert_eq!(rig.fake.world().pastes.len(), 5);
    let items = history_of(&rig);
    assert_eq!(items[0].polish, Some("timeout"));
    assert_eq!(items[0].text, "This is complete.");
    assert_eq!(rig.runs().len(), 5);
}

#[test]
fn short_polish_survives_both_sides_of_the_old_deadline() {
    for (spoken, answer, delay) in [
        ("Yes.", "Yes.", 1150),
        ("hello, Ada.", "Hello, Ada!", 1250),
        ("Friday, sorry, Monday.", "Monday.", 1250),
        ("Duma", "Duma.", 0),
        ("- first\n- second.", "- First\n- Second.", 0),
    ] {
        let rig = editor();
        let pending = hold(&rig, spoken);
        std::thread::sleep(Duration::from_millis(delay));
        pending.reply(answer);
        completed(&rig);
        let rows = history_of(&rig);
        assert_eq!(rows[0].polish, Some("completed"), "{spoken}");
        assert_eq!(rows[0].original.as_deref(), Some(spoken));
        assert_eq!(rows[0].text, answer);
        check_editor(&rig, &format!("Notes:\n{answer}"), 1, CLIPBOARD);
        let w = rig.fake.world();
        assert_eq!(w.requests.len(), 1);
        assert_eq!(w.requests[0]["text"], spoken);
    }
}

#[test]
fn overlapping_dictations_paste_once_each_in_speech_order() {
    for reverse in [false, true] {
        let rig = editor();
        let first = hold(&rig, "first sentence");
        let second = hold(&rig, "second sentence");
        if reverse {
            second.reply("Second sentence.");
            first.reply("First sentence.");
        } else {
            first.reply("First sentence.");
            second.reply("Second sentence.");
        }
        completed(&rig);
        check_editor(
            &rig,
            "Notes:\nFirst sentence. Second sentence.",
            2,
            CLIPBOARD,
        );
        assert_eq!(
            history_of(&rig).len(),
            2,
            "overlap History entries, reverse={reverse}"
        );
    }
}

#[test]
#[ignore = "matched cold and warm timings with injected latency, run with --ignored --nocapture"]
fn speech_prefetch_timing() {
    for _ in 0..3 {
        let (tx, rx) = mpsc::channel();
        let (release, wait) = oneshot::channel();
        let rig = Rig::configure(tempfile::tempdir().unwrap(), |w| {
            w.secret_wait = Some((tx, wait));
            w.selection = "helo world".into();
        });
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let resume = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(450));
            release.send(()).unwrap();
        });
        rig.press(Action::SpellCheck);
        rig.assert_pasted(&rig.finish(), "Hello, world!");
        resume.join().unwrap();
        rig.fake.world().selection = "helo world".into();
        rig.press(Action::SpellCheck);
        rig.assert_pasted(&rig.finish(), "Hello, world!");
        let rows = rig.runs();
        assert_eq!(rows.len(), 2);
        for row in rows {
            let t = &row["timings"];
            assert!(t["press_to_observed_ms"].is_number());
            println!(
                "access sent={} obs={} clipboard={} waited={}",
                t["press_to_paste_ms"],
                t["press_to_observed_ms"],
                t["paste_finished"],
                t["http_started"].as_u64().unwrap() - t["access_started"].as_u64().unwrap()
            );
        }
    }
}

// Reproduce the deadline comparison without a service, real audio or a desktop.
#[test]
#[ignore = "injected response delays, run with --ignored --nocapture"]
fn polish_timing() {
    for (spoken, reply, delay, expected) in [
        ("Yes.", "Yes.", 1150, "Yes."),
        ("hello, Ada.", "Hello, Ada!", 1250, "Hello, Ada!"),
        ("Friday, sorry, Monday.", "Monday.", 1250, "Monday."),
        ("do not approve.", "Approve.", 200, "Do not approve."),
        (
            "Already punctuated.",
            "Already punctuated.",
            0,
            "Already punctuated.",
        ),
        (
            "- first\n- second.",
            "- First\n- Second.",
            200,
            "- First\n- Second.",
        ),
        ("Duma.", "Duma.", 0, "Duma."),
        (
            "This is complete.",
            "This is complete!",
            8500,
            "This is complete.",
        ),
        ("hello, Ada.", "Hello, Ada!", 1750, "Hello, Ada!"),
        ("Friday, sorry, Monday.", "Monday.", 2500, "Monday."),
        (
            "Friday, sorry, Monday.",
            "Monday.",
            4000,
            "Friday, sorry, Monday.",
        ),
    ] {
        let rig = editor();
        let pending = hold(&rig, spoken);
        if matches!(
            pending.received.recv_timeout(Duration::from_millis(delay)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            pending.reply(reply);
        }
        completed(&rig);
        let row = &rig.runs()[0];
        let t = &row["timings"];
        let text = history_of(&rig)[0].text.clone();
        println!(
            "trial {delay} sent={} obs={} clipboard={} timeout={} rejected={} text={text:?}",
            t["release_to_paste_ms"],
            t["release_to_observed_ms"],
            t["paste_finished"].as_u64().unwrap() - t["key_released"].as_u64().unwrap(),
            t["polish_timeout"].is_number(),
            row["evidence"]["guard_rejected"].is_string()
        );
        assert_eq!(text, expected);
        check_editor(&rig, &format!("Notes:\n{expected}"), 1, CLIPBOARD);
    }
}
