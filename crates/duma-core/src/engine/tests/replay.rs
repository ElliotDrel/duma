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
fn blocked_selection_points_to_history_even_if_paste_last_was_unbound_during_polish() {
    let rig = editor();
    let pending = hold_action(&rig, Action::SpellCheck, "helo world");
    let mut settings = rig.engine.settings().unwrap();
    settings.hotkeys.paste_last.clear();
    rig.engine.set_settings(settings).unwrap();
    rig.fake.world().backup_failure = true;
    pending.reply("Hello, world!");
    assert!(matches!(rig.finish(), UiEvent::Message { text, .. }
        if text.contains("Copy from History")));
    check_editor(&rig, "Notes:\nhelo world", 0, CLIPBOARD);
    let item = history_of(&rig).remove(0);
    assert_eq!(item.outcome, "not_pasted");
    assert_eq!(item.text, "Hello, world!");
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
    // Recover the prepared result directly from local History after restart.
    rig.fake.world().newest = Some(Err(Error::Offline));
    rig.pulse(PASTE_LAST, Instant::now());
    completed(&rig);
    let recovery = &rig.runs()[1];
    assert_eq!(recovery["evidence"]["source_run_id"], json!(id));
    assert!(recovery["timings"]["newest_started"].is_null());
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
    hold_action(rig, Action::Dictate, transcript)
}

fn hold_action(rig: &Rig, action: Action, input: &str) -> Pending {
    let (started, ready) = mpsc::channel();
    let (send, answer) = oneshot::channel();
    let (received, ack) = mpsc::channel();
    {
        let mut w = rig.fake.world();
        if action == Action::Dictate {
            w.live.text = input.into();
        } else {
            w.selection = input.into();
        }
        w.polish_gate = Some(Gate {
            started,
            answer,
            received,
        });
    }
    rig.press(action);
    if action == Action::Dictate {
        rig.until(|event| matches!(event, UiEvent::Listening));
        rig.release();
    }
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
        let events = rig.until(|event| matches!(event, UiEvent::Done { .. }));
        assert!(events.iter().any(|event| matches!(
            event,
            UiEvent::Secondary {
                run_id: Some(_),
                ..
            }
        )));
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
fn overlapping_dictations_apply_the_dictionary_from_each_press() {
    let rig = editor();
    let first = hold(&rig, "hello world");
    super::dictionary::save(&rig, "Greetings", Some("hello"));
    let second = hold(&rig, "hello world");
    second.reply("Hello world.");
    first.reply("Hello world.");
    rig.until(|event| matches!(event, UiEvent::Done { .. }));
    check_editor(&rig, "Notes:\nHello world. Greetings world.", 2, CLIPBOARD);
    assert_eq!(rig.fake.world().model_started, 2);
    let items = history_of(&rig);
    assert_eq!(items.len(), 2);
    assert!(
        items
            .iter()
            .all(|item| item.original.as_deref() == Some("hello world"))
    );
}

// Keep the first dictation pending while checks finish in reverse order.
// One has lost its range. The later result must still be rateable by its own ID.
fn mixed_checks(rig: &Rig) {
    let older = hold_action(rig, Action::SpellCheck, "helo world");
    rig.press(Action::SpellCheck);
    rig.until(|e| secondary(e) == Some("Spell check already requested"));
    let later = hold_action(rig, Action::SpellCheck, "helo there");
    later.reply("Hello there.");
    let shown = rig.until(secondary_result);
    let Some(UiEvent::Secondary {
        run_id: Some(id), ..
    }) = shown.last()
    else {
        panic!("no secondary rating ID: {shown:?}");
    };
    let latest = &history_of(rig)[0];
    assert_eq!(latest.id, *id);
    let feedback = history::Feedback {
        version: latest.variants.len().checked_sub(1),
        helpful: true,
        note: "Correct second selection".into(),
        attachments: Vec::new(),
    };
    history::save_feedback(
        &Paths {
            root: rig.profile(),
        },
        *id,
        &feedback,
    )
    .unwrap();
    older.reply("Hello world.");
    let stale = rig.until(secondary_result);
    assert!(matches!(
        stale.last(),
        Some(UiEvent::Secondary {
            level: Level::Error,
            ..
        })
    ));
    let items = history_of(rig);
    assert_eq!(items.len(), 2);
    let rated = items.iter().find(|row| row.id == *id).unwrap();
    assert_eq!(rated.text, "Hello there.");
    assert_eq!(rated.feedback.as_ref(), Some(&feedback));
    let blocked = items.iter().find(|row| row.id != *id).unwrap();
    assert_eq!(blocked.outcome, "not_pasted");
    assert!(blocked.feedback.is_none());
    check_editor(rig, "Notes:\nHello there.", 1, CLIPBOARD);
}

fn mic_p95_us(values: &mut [u128]) -> u128 {
    values.sort_unstable();
    values[(values.len() * 95).div_ceil(100) - 1]
}

#[test]
fn twenty_rapid_dictations_keep_order_across_distinct_and_repeated_checks() {
    let idle = editor();
    let mut baseline = vec![];
    for _ in 0..20 {
        let at = Instant::now();
        assert!(matches!(idle.dictate(), UiEvent::Done { .. }));
        baseline.push(
            idle.fake
                .world()
                .mic_starts
                .last()
                .unwrap()
                .duration_since(at)
                .as_micros(),
        );
    }
    assert_eq!(idle.runs().len(), 20);
    let rig = editor();
    let mut times = Vec::new();
    let mut capture = |input: &str| {
        let at = Instant::now();
        let pending = hold(&rig, input);
        times.push(
            rig.fake
                .world()
                .mic_starts
                .last()
                .unwrap()
                .duration_since(at)
                .as_micros(),
        );
        pending
    };
    let first = capture("sentence 1");
    mixed_checks(&rig);
    // The oldest delivery stays blocked as the next nineteen all finish polish.
    for number in 2..=20 {
        capture(&format!("sentence {number}")).reply(&format!("Sentence {number}."));
    }
    assert_eq!(rig.fake.world().pastes.len(), 1);
    // A separate cancellation behind those twenty must not cancel their
    // delivery chain, save a result, or accept the late provider response.
    let abandoned = hold(&rig, "discard this one");
    rig.press(Action::Cancel);
    assert!(rig.engine.status().unwrap().busy);
    assert!(abandoned.answer.send("Late answer".into()).is_err());
    first.reply("Sentence 1.");
    // Writers can finish in either order, independently of ordered pastes.
    let events = rig.until(|e| matches!(e, UiEvent::Idle | UiEvent::Done { .. }));
    let ids: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            UiEvent::Secondary { run_id, .. } | UiEvent::Done { run_id, .. } => *run_id,
            _ => None,
        })
        .collect();
    let runs = rig.runs();
    let mut dictations: Vec<_> = runs
        .iter()
        .filter(|row| row["run"]["action"] == "dictate")
        .collect();
    assert_eq!(dictations.len(), 21);
    dictations.sort_by_key(|row| row["evidence"]["pending_at_start"].as_u64());
    assert_eq!(dictations[20]["run"]["outcome"]["status"], "cancelled");
    assert_eq!(ids.len(), 20);
    for (index, row) in dictations.into_iter().take(20).enumerate() {
        assert!(ids.iter().any(|id| row["run_id"] == json!(id)));
        assert_eq!(row["evidence"]["pending_at_start"], index);
        assert_eq!(row["run"]["outcome"]["status"], "completed");
        assert!(row["timings"]["polish_admitted"].is_number());
    }
    assert_eq!(runs.len(), 23);
    assert_eq!(rig.fake.world().model_started, 23);
    assert_eq!(rig.fake.world().requests.len(), 22);
    assert_eq!(rig.fake.world().recordings, 21);
    let sentences = (1..=20)
        .map(|n| format!("Sentence {n}."))
        .collect::<Vec<_>>()
        .join(" ");
    check_editor(
        &rig,
        &format!("Notes:\nHello there. {sentences}"),
        21,
        CLIPBOARD,
    );
    eprintln!(
        "synthetic mic open p95 (20 each): idle {} us, overlap {} us. 20 ordered dictations, 23 model requests, 21 unique deliveries, 1 stale target blocked, 1 cancelled",
        mic_p95_us(&mut baseline),
        mic_p95_us(&mut times)
    );
}

#[test]
fn escape_cancels_only_the_latest_check() {
    let rig = editor();
    let first = hold_action(&rig, Action::SpellCheck, "helo there");
    let second = hold_action(&rig, Action::SpellCheck, "helo world");
    rig.press(Action::Cancel);
    rig.until(|e| secondary(e) == Some("Spelling cancelled"));
    assert!(second.answer.send("late".into()).is_err());
    rig.fake.world().selection = "helo there".into();
    first.reply("Hello there.");
    completed(&rig);
    check_editor(&rig, "Notes:\nHello there.", 1, CLIPBOARD);
    assert_eq!(rig.runs().len(), 2);
    assert_eq!(rig.fake.world().requests.len(), 1);
}

#[test]
fn math_shares_a_live_microphone_without_opening_a_second_one() {
    let rig = editor();
    rig.press(Action::Dictate);
    rig.until(|event| matches!(event, UiEvent::Listening));
    rig.press(Action::Dictate);
    rig.fake.world().selection = "2+2=".into();
    rig.press(Action::SolveMath);
    rig.until(|event| secondary(event) == Some("Math · Pasted"));
    check_editor(&rig, "Notes:\n2+2=4", 1, CLIPBOARD);
    assert_eq!(rig.fake.world().recordings, 1);
    rig.release();
    completed(&rig);
    assert_eq!(rig.fake.world().requests.len(), 1);
    assert_eq!(rig.runs().len(), 2);
}

#[test]
fn full_queue_rejects_before_starting_capture_and_all_accepted_jobs_drain() {
    let rig = editor();
    let first = hold(&rig, "sentence 1");
    for number in 2..=MAX_PENDING {
        hold(&rig, &format!("sentence {number}")).reply(&format!("Sentence {number}."));
    }
    rig.press(Action::Dictate);
    let events = rig.until(|event| {
        matches!(
            event,
            UiEvent::Secondary {
                level: Level::Warning,
                ..
            }
        )
    });
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, UiEvent::Listening))
    );
    assert_eq!(rig.fake.world().recordings, MAX_PENDING);
    first.reply("Sentence 1.");
    rig.until(|e| matches!(e, UiEvent::Done { .. }));
    assert_eq!(rig.runs().len(), MAX_PENDING);
    assert_eq!(rig.fake.world().pastes.len(), MAX_PENDING);
}

#[test]
fn four_pending_checks_leave_room_for_live_polish() {
    let rig = editor();
    let mut gates = Vec::new();
    for n in 1..=3 {
        gates.push(hold_action(&rig, Action::SpellCheck, &format!("helo {n}")));
    }
    // A duplicate confirms the fourth selection has been claimed and is waiting.
    rig.fake.world().selection = "helo 4".into();
    rig.press(Action::SpellCheck);
    assert!(rig.engine.status().unwrap().busy);
    rig.press(Action::SpellCheck);
    rig.until(|e| secondary(e) == Some("Spell check already requested"));
    assert_eq!(rig.fake.world().model_started, 3);

    hold(&rig, "hello there").reply("Hello there.");
    rig.until(|e| secondary(e) == Some("Dictation pasted"));
    check_editor(&rig, "Notes:\nHello there.", 1, CLIPBOARD);
    assert_eq!(rig.fake.world().model_started, 4);
    let speech = &rig.runs()[0];
    assert_eq!(speech["evidence"]["pending_at_start"], 4);
    assert!(speech["timings"]["polish_sent"].is_number());

    // Returning a spelling slot admits the waiting check. Both answers
    // leave the original spelling unchanged, so no second paste is needed.
    rig.fake.world().answer = "helo 4".into();
    gates.pop().unwrap().reply("helo 3");
    for _ in 0..2 {
        rig.until(|e| secondary(e) == Some("Spell check: no changes needed."));
    }
    assert_eq!(rig.fake.world().model_started, 5);
    for _ in &gates {
        rig.press(Action::Cancel);
    }
    rig.until(|e| matches!(e, UiEvent::Idle));
    for gate in gates {
        assert!(gate.answer.send("late".into()).is_err());
    }
    assert_eq!(rig.runs().len(), 5);
}

#[tokio::test]
async fn history_spelling_shares_background_capacity_and_leaves_live_polish_free() {
    let rig = editor();
    let source = timed_out_model(&rig, "spell_check", "helo world");
    let (entered, started) = mpsc::channel();
    let (resume, release) = oneshot::channel();
    rig.fake.world().release_polish = Some((entered, release));
    let (reply, retried) = oneshot::channel();
    rig.client()
        .send(Event::Retry(source, RetryMode::SpellCheck, reply))
        .unwrap();
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(rig.fake.world().reads, 0);

    // The retry plus two checks fill the three background slots. A duplicate
    // confirms the next check has claimed its target without calling the model.
    let checks = [
        hold_action(&rig, Action::SpellCheck, "helo 1"),
        hold_action(&rig, Action::SpellCheck, "helo 2"),
    ];
    rig.fake.world().selection = "helo 3".into();
    rig.press(Action::SpellCheck);
    assert!(rig.engine.status().unwrap().busy);
    rig.press(Action::SpellCheck);
    rig.until(|e| secondary(e) == Some("Spell check already requested"));
    assert_eq!(rig.fake.world().model_started, 3);
    hold(&rig, "hello there").reply("Hello there.");
    rig.until(|e| secondary(e) == Some("Dictation pasted"));

    // Escape only cancels the live checks. History still finishes once.
    for _ in 0..3 {
        rig.press(Action::Cancel);
    }
    rig.until(|e| matches!(e, UiEvent::Idle));
    for check in checks {
        assert!(check.answer.send("late".into()).is_err());
    }
    resume.send(()).unwrap();
    let id = tokio::time::timeout(Duration::from_secs(3), retried)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    check_editor(&rig, "Notes:\nHello there.", 1, CLIPBOARD);
    let w = rig.fake.world();
    assert_eq!(w.model_started, 4);
    assert_eq!(w.requests.len(), 2);
    assert_eq!(w.requests[1]["run_id"], json!(id));
    assert_eq!(w.requests[1]["text"], "helo world");
    assert!(w.requests[1]["timings"]["polish_admitted"].is_number());
}

#[test]
fn each_polish_slot_returns_on_cancellation() {
    let rig = editor();
    let mut gates = Vec::new();
    for n in 1..=MAX_POLISH {
        gates.push(hold(&rig, &format!("sentence {n}")));
    }
    // A fifth call must wait without delaying a new capture. The status
    // reply is a barrier after the engine reached the polish queue.
    rig.press(Action::Dictate);
    rig.until(|e| matches!(e, UiEvent::Listening));
    rig.release();
    rig.until(|e| {
        matches!(
            e,
            UiEvent::Working {
                label: "Cleaning up"
            }
        )
    });
    assert!(rig.engine.status().unwrap().busy);
    assert_eq!(rig.fake.world().model_started, MAX_POLISH);
    rig.press(Action::Cancel);
    assert!(rig.engine.status().unwrap().busy);
    assert_eq!(rig.fake.world().model_started, MAX_POLISH);
    // Standalone math never needs a slot.
    rig.fake.world().selection = "4+5=".into();
    rig.press(Action::SolveMath);
    rig.until(|e| secondary(e) == Some("Math · Pasted"));
    assert_eq!(rig.fake.world().pastes.len(), 1);
    for _ in 0..MAX_POLISH {
        rig.press(Action::Cancel);
    }
    rig.until(|e| matches!(e, UiEvent::Idle));
    for gate in gates {
        assert!(gate.answer.send("late".into()).is_err());
    }
    assert_eq!(rig.fake.world().model_started, MAX_POLISH);
    assert!(matches!(rig.dictate(), UiEvent::Done { .. }));
    assert_eq!(rig.fake.world().model_started, MAX_POLISH + 1);
    assert_eq!(rig.runs().len(), MAX_POLISH + 3);
}

#[test]
fn a_press_during_delivery_survives_the_transition_to_idle() {
    let rig = editor();
    let first = hold(&rig, "hello world");
    let (entered, pasting) = mpsc::channel();
    let (resume, held) = mpsc::channel();
    rig.fake.world().held_paste = Some((entered, held));
    first.reply("Hello, world!");
    pasting.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.pulse(PASTE_LAST, Instant::now());
    // The engine acknowledged the press while the first delivery held the clipboard.
    assert!(rig.engine.status().unwrap().busy);
    resume.send(()).unwrap();
    let events = rig.until(|e| matches!(e, UiEvent::Done { .. }));
    assert_eq!(events.iter().filter(|e| secondary_result(e)).count(), 1);
    let rows = rig.runs();
    assert_eq!(rows.len(), 2);
    let replay = rows
        .iter()
        .find(|row| row["run"]["action"] == "paste_last")
        .unwrap();
    assert_eq!(replay["evidence"]["pending_at_start"], 1);
    assert_eq!(rig.fake.world().pastes.len(), 2);
    assert_eq!(rig.fake.world().model_started, 1);
}

fn compare_next_selection(rig: &Rig) -> mpsc::Sender<Option<bool>> {
    let (entered, waiting) = mpsc::channel();
    let (resume, answer) = mpsc::channel();
    rig.fake.world().held_identity = Some((entered, answer));
    rig.press(Action::SpellCheck);
    waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    resume
}

#[test]
fn ambiguous_field_warning_survives_the_original_completion() {
    let rig = editor();
    let first = hold_action(&rig, Action::SpellCheck, "helo world");
    let identity = compare_next_selection(&rig);
    identity.send(None).unwrap();
    let seen = rig.until(secondary_result);
    assert!(matches!(seen.last(), Some(UiEvent::Secondary {
        level: Level::Warning, label, run_id: None, ..
    }) if label.contains("Try again after the other check finishes")));
    first.reply("Hello world.");
    completed(&rig);
    let warning = rig.ui.recv_timeout(Duration::from_secs(6)).unwrap();
    assert!(
        matches!(&warning,UiEvent::Message {level:Level::Warning,text}
        if text.contains("Try again after the other check finishes")),
        "{warning:?}"
    );
    assert_eq!(rig.fake.world().model_started, 1);
    assert_eq!(rig.runs().len(), 1);
}

#[test]
fn completion_before_uncertain_identity_rechecks_the_changed_selection() {
    let rig = editor();
    let first = hold_action(&rig, Action::SpellCheck, "helo world");
    let identity = compare_next_selection(&rig);
    first.reply("Hello world.");
    rig.until(|e| secondary(e) == Some("Spelling pasted"));
    identity.send(None).unwrap();
    assert!(
        matches!(rig.finish(), UiEvent::Message {level: Level::Warning, text}
        if text.contains("Check the selected text and try again"))
    );
    assert_eq!(rig.fake.world().model_started, 1);
    assert_eq!(rig.runs().len(), 1);
    check_editor(&rig, "Notes:\nHello world.", 1, CLIPBOARD);
}

#[test]
fn a_slow_identity_check_cannot_keep_a_completed_claim_alive() {
    for comparison in [None, Some(true)] {
        let rig = editor();
        let first = hold_action(&rig, Action::SpellCheck, "helo world");
        let identity = compare_next_selection(&rig);
        // End the earlier check without changing the selected text.
        first.reply("helo world");
        rig.until(|e| secondary(e) == Some("Spell check: no changes needed."));
        // Native identity comparisons must not hold the claims lock.
        rig.press(Action::SolveMath);
        rig.until(|e| secondary(e) == Some("No unfinished equations found."));
        identity.send(comparison).unwrap();
        completed(&rig);
        assert_eq!(rig.fake.world().model_started, 2);
        assert_eq!(rig.runs().len(), 3);
        check_editor(&rig, "Notes:\nHello, world!", 1, CLIPBOARD);
    }
}

#[test]
fn identical_text_at_the_same_offset_in_another_verified_field_is_a_new_check() {
    let rig = editor();
    let first = hold_action(&rig, Action::SpellCheck, "helo world");
    let identity = compare_next_selection(&rig);
    identity.send(Some(false)).unwrap();
    rig.until(|e| secondary(e) == Some("Spelling pasted"));
    first.reply("Hello world.");
    assert!(matches!(
        rig.finish(),
        UiEvent::Message {
            level: Level::Error,
            ..
        }
    ));
    assert_eq!(rig.fake.world().model_started, 2);
    assert_eq!(rig.fake.world().pastes.len(), 1);
    assert_eq!(rig.runs().len(), 2);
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

fn open_two_checks(rig: &Rig) -> Uuid {
    rig.fake.world().change = TargetChange::NeedsPlain;
    hold_action(rig, Action::SpellCheck, "helo world").reply("Hello world.");
    let UiEvent::Formatting {
        run_id: first,
        open: true,
    } = rig.finish()
    else {
        panic!("missing first formatting choice");
    };

    // The next check can finish polish and reject a duplicate while the
    // first prompt is open. Its own prompt (and timer) must still wait.
    hold_action(rig, Action::SpellCheck, "helo there").reply("Hello there.");
    rig.press(Action::SpellCheck);
    assert_eq!(
        secondary(&rig.next()),
        Some("Spell check already requested")
    );
    assert_eq!(rig.fake.world().model_started, 2);
    first
}

fn next_prompt(rig: &Rig, first: Uuid) -> (Uuid, UiEvent) {
    // Delivery and the next prompt can race. Both follow the first close.
    assert!(matches!(rig.finish(),UiEvent::Formatting{run_id,open:false} if run_id==first));
    let (one, two) = (rig.finish(), rig.finish());
    let (prompt, result) = if secondary_result(&one) {
        (two, one)
    } else {
        (one, two)
    };
    let UiEvent::Formatting {
        run_id: second,
        open: true,
    } = prompt
    else {
        panic!("missing second formatting choice")
    };
    assert_ne!(first, second);
    (second, result)
}

#[test]
fn escape_cancels_the_visible_prompt_before_a_waiting_check_or_dictation() {
    for dictate in [false, true] {
        let rig = editor();
        let first = open_two_checks(&rig);
        let pending = dictate.then(|| hold(&rig, "another sentence"));
        rig.press(Action::Cancel);
        let (second, result) = next_prompt(&rig, first);
        assert_eq!(secondary(&result), Some("Spelling cancelled"));
        answer_formatting(second, FormattingChoice::Plain);
        assert!(matches!(rig.next(),UiEvent::Formatting{run_id,open:false} if run_id==second));
        if let Some(speech) = pending {
            rig.until(|e| secondary(e) == Some("Spelling pasted"));
            speech.reply("Another sentence.");
            completed(&rig);
            check_editor(&rig, "Notes:\nHello there. Another sentence.", 2, CLIPBOARD);
        } else {
            completed(&rig);
            check_editor(&rig, "Notes:\nHello there.", 1, CLIPBOARD);
        }
    }
}

#[test]
fn overlapping_formatting_answers_only_authorize_their_own_selection() {
    let rig = editor();
    let first = open_two_checks(&rig);
    // Editing the selection invalidates the first approval.
    answer_formatting(first, FormattingChoice::Plain);
    let (second, result) = next_prompt(&rig, first);
    assert!(matches!(
        result,
        UiEvent::Secondary {
            level: Level::Error,
            ..
        }
    ));
    assert_eq!(rig.fake.world().pastes.len(), 0);
    // A stale click must not answer the currently visible prompt.
    answer_formatting(first, FormattingChoice::Cancel);
    answer_formatting(second, FormattingChoice::Plain);
    assert!(matches!(rig.next(),UiEvent::Formatting{run_id,open:false} if run_id==second));
    assert!(matches!(rig.finish(),UiEvent::Done {run_id:Some(id),..} if id==second));
    assert_eq!(rig.runs().len(), 2);
    check_editor(&rig, "Notes:\nHello there.", 1, CLIPBOARD);
}

#[test]
fn cancelled_recording_waits_for_permission_without_blocking_the_next_dictation() {
    let rig = editor();
    let (entered, started) = mpsc::channel();
    let (release, held) = mpsc::channel();
    rig.fake.world().held_focus = Some((entered, held));
    rig.press(Action::Dictate);
    rig.until(|e| matches!(e, UiEvent::Listening));
    started.recv_timeout(Duration::from_secs(3)).unwrap();
    rig.press(Action::Cancel);
    hold(&rig, "hello there").reply("Hello there.");
    let events = rig.until(secondary_result);
    let Some(UiEvent::Secondary {
        run_id: Some(id), ..
    }) = events.last()
    else {
        panic!("expected the later dictation to finish first: {events:?}");
    };
    check_editor(&rig, "Notes:\nHello there.", 1, CLIPBOARD);
    release.send(()).unwrap();
    assert!(matches!(rig.finish(), UiEvent::Idle));
    let items = history_of(&rig);
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|row| row.has_audio));
    assert!(
        items
            .iter()
            .any(|row| row.id == *id && row.text == "Hello there.")
    );
    assert!(
        items
            .iter()
            .any(|row| row.id != *id && row.outcome == "cancelled")
    );
    assert_eq!(rig.fake.world().model_started, 1);
}

#[tokio::test]
async fn the_next_capture_waits_for_cancellation_to_stop_the_recorder() {
    let mic = Arc::default();
    let fake = Fake::default();
    let (send, mut audio) = tokio::sync::mpsc::unbounded_channel();
    let (_control, release) = watch::channel(Recording::Held);
    let first = ports::Recorder::open(
        &mic,
        &fake,
        None,
        recording::Chunks::live(send.clone()),
        &release,
    )
    .await
    .unwrap();
    let mut second = std::pin::pin!(ports::Recorder::open(
        &mic,
        &fake,
        None,
        recording::Chunks::live(send),
        &release,
    ));
    assert!(futures_util::poll!(second.as_mut()).is_pending());
    assert_eq!(fake.world().recordings, 1);
    // Dropping the cancelled future must invoke Stop and flush its samples.
    drop(first);
    let recorder = tokio::time::timeout(Duration::from_secs(3), second)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fake.world().recordings, 2);
    assert_eq!(audio.try_recv().unwrap().len(), 2);
    recorder.stop().unwrap();
    assert_eq!(audio.try_recv().unwrap().len(), 2);
    assert!(audio.try_recv().is_err());
}

#[tokio::test]
async fn release_during_microphone_handoff_never_starts_a_late_recording() {
    let mic = Arc::new(tokio::sync::Mutex::new(()));
    let fake = Fake::default();
    for released in [Some(Instant::now()), None] {
        let owner = mic.lock().await;
        let (control, release) = watch::channel(Recording::Held);
        let (send, _audio) = tokio::sync::mpsc::unbounded_channel();
        let mut opening = std::pin::pin!(ports::Recorder::open(
            &mic,
            &fake,
            None,
            recording::Chunks::live(send),
            &release,
        ));
        assert!(futures_util::poll!(opening.as_mut()).is_pending());
        control.send_replace(Recording::Stopped(released));
        drop(owner);
        let Err(error) = opening.await else {
            panic!("recorded after release");
        };
        assert_eq!(fake.world().recordings, 0);
        if released.is_some() {
            assert!(microphone_message(&error.to_string()).contains("until you see Listening"));
        }
    }
}
