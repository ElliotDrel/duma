use super::*;
use crate::dictionary::{Change, Dictionary};

pub(super) fn save(rig: &Rig, term: &str, alias: Option<&str>) {
    let root = rig.profile();
    let rev = Dictionary::load(&root).unwrap().revision;
    Dictionary::change(
        &root,
        rev,
        Change::Save {
            id: None,
            term: term.into(),
            alias: alias.map(str::to_owned),
        },
    )
    .unwrap();
}

#[test]
fn typed_selection_uses_hints_without_dictation_and_skips_the_second_paste() {
    let rig = Rig::new();
    save(&rig, "Akiflow", None);
    let source = "I recieved teh Akiflow invite.";
    let expected = "I received the Akiflow invite.";
    rig.fake.world().selection = source.into();
    rig.fake.world().answer = expected.into();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), expected);
    rig.fake.world().selection = expected.into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    let world = rig.fake.world();
    assert_eq!(world.recordings, 0);
    assert_eq!(world.requests.len(), 2);
    assert_eq!(
        world.requests[0]["context"]["vocabulary"],
        json!(["Akiflow"])
    );
    assert_eq!(world.pastes.len(), 1);
}

#[test]
fn fresh_keywords_and_single_polish_even_with_a_cached_token() {
    let rig = Rig::new();
    rig.dictate();
    save(&rig, "Akiflow", None);
    rig.dictate();
    let (id, _, _) = Dictionary::sync_changes(&rig.profile())
        .unwrap()
        .pop()
        .unwrap();
    Dictionary::change(
        &rig.profile(),
        1,
        Change::Save {
            id: Some(id),
            term: "Supabase".into(),
            alias: None,
        },
    )
    .unwrap();
    rig.dictate();
    Dictionary::change(&rig.profile(), 2, Change::Remove { id }).unwrap();
    rig.dictate();
    let w = rig.fake.world();
    assert_eq!(w.secrets, 1);
    assert_eq!(w.requests.len(), 4);
    assert_eq!(w.keywords[0], Vec::<String>::new());
    assert_eq!(w.keywords[1], ["Akiflow"]);
    assert_eq!(w.keywords[2], ["Supabase"]);
    assert_eq!(w.keywords[3], Vec::<String>::new());
    assert_eq!(w.requests[2]["context"]["vocabulary"], json!(["Supabase"]));
    assert!(w.requests[3]["context"]["vocabulary"].is_null());
}

#[test]
fn shortcuts_survive_provider_failure_and_model_changes_with_original_saved() {
    let rig = Rig::new();
    save(&rig, "Akiflow", Some("aky flow"));
    rig.fake.world().selection = "aky flow".into();
    rig.fake.world().model_error = Some(Error::Offline);
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "Akiflow");
    rig.fake.world().live.text = "aky flow".into();
    rig.assert_pasted(&rig.dictate(), " Akiflow");
    rig.fake.world().model_error = None;
    rig.fake.world().answer = "Other company".into();
    rig.assert_pasted(&rig.dictate(), " Akiflow");
    let rows = history_of(&rig);
    assert!(
        rows.iter()
            .all(|r| r.original.as_deref() == Some("aky flow"))
    );
    assert_eq!(rows[0].polish, Some("rejected"));
    assert_eq!(rows.last().unwrap().stages, ["Dictionary"]);
    assert!(rows.iter().all(|r| r.variant(0) == Some("aky flow")));
    assert!(rig.runs().iter().all(|run| {
        run["evidence"]["dictionary_rules"]
            .as_array()
            .unwrap()
            .len()
            == 1
    }));
    assert_eq!(rig.fake.world().requests.len(), 3);
}

#[test]
fn fallback_shortcuts_never_bypass_the_original_selection_checks() {
    for change in [TargetChange::Range, TargetChange::Secure] {
        let rig = Rig::new();
        save(&rig, "Akiflow", Some("aky flow"));
        {
            let mut w = rig.fake.world();
            w.selection = "aky flow".into();
            w.change = change;
            w.model_error = Some(Error::Offline);
        }
        rig.press(Action::SpellCheck);
        assert!(matches!(rig.finish(), UiEvent::Message { .. }));
        let w = rig.fake.world();
        assert_eq!(w.selection, "aky flow");
        assert_eq!(w.requests.len(), 1);
        assert_eq!(w.pastes.len(), 0);
    }
}

#[test]
fn spelling_alias_and_math_can_be_undone_without_touching_each_other() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    save(&rig, "writer@example.org", Some("myemail"));
    let source = "teh myemail total 2+2=";
    rig.fake.world().selection = source.into();
    rig.fake.world().answer = "The myemail total 2+2=".into();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "The writer@example.org total 2+2=4");
    let rows = history_of(&rig);
    let item = &rows[0];
    assert_eq!(item.original.as_deref(), Some(source));
    assert_eq!(item.stages, ["Spelling", "Dictionary", "Math"]);
    assert_eq!(item.variant(5), Some("The myemail total 2+2=4"));
    assert_eq!(item.variant(6), Some("teh writer@example.org total 2+2=4"));
    assert_eq!(item.variant(3), Some("The writer@example.org total 2+2="));
    assert_eq!(rig.fake.world().requests.len(), 1);
}

#[test]
fn a_model_cannot_change_intent_or_supply_an_answer_around_a_shortcut() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    save(&rig, "writer@example.org", Some("myemail"));
    for (input, response, expected) in [
        (
            "do not send to myemail",
            "send to myemail",
            "do not send to writer@example.org",
        ),
        (
            "do not send to myemail total 2+2=",
            "send to myemail total 2+2=9",
            "do not send to writer@example.org total 2+2=4",
        ),
    ] {
        rig.fake.world().selection = input.into();
        rig.fake.world().answer = response.into();
        rig.press(Action::SpellCheck);
        rig.assert_pasted(&rig.finish(), expected);
    }
    let rows = history_of(&rig);
    assert_eq!(rows[0].stages, ["Dictionary", "Math"]);
    assert_eq!(rows[1].stages, ["Dictionary"]);
    let runs = rig.runs();
    assert!(
        runs.iter()
            .all(|row| row["evidence"]["guard_rejected"].is_string())
    );
    assert_eq!(rig.fake.world().requests.len(), 2);
}

#[test]
fn four_named_steps_retain_every_choice_and_the_final_answer_offsets() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_dictation = true;
    rig.engine.set_settings(settings).unwrap();
    save(&rig, "writer42@example.org", Some("myemail"));
    rig.fake.world().before = "Intro".into();
    rig.fake.world().live.text = "hello myemail total 2+2=".into();
    rig.fake.world().answer = "Hello myemail total 2+2=".into();
    let final_text = " Hello writer42@example.org total 2+2=4";
    rig.assert_pasted(&rig.dictate(), final_text);
    let rows = history_of(&rig);
    let item = &rows[0];
    assert_eq!(
        item.stages,
        ["AI polish", "Dictionary", "Cursor spacing", "Math"]
    );
    for mask in 0..16 {
        let space = if mask & 4 == 0 { "" } else { " " };
        let hello = if mask & 1 == 0 { "hello" } else { "Hello" };
        let email = if mask & 2 == 0 {
            "myemail"
        } else {
            "writer42@example.org"
        };
        let answer = if mask & 8 == 0 { "" } else { "4" };
        let expected = format!("{space}{hello} {email} total 2+2={answer}");
        assert_eq!(item.variant(mask), Some(expected.as_str()), "mask {mask}");
    }
    let end = final_text.encode_utf16().count();
    let runs = rig.runs();
    let evidence = &runs[0]["evidence"];
    assert_eq!(evidence["math_ranges"], json!([[end - 1, end]]));
    assert_eq!(evidence["math_undo"], json!([[[end - 1, end, ""]]]));
    assert_eq!(rig.fake.world().requests.len(), 1);
}

#[test]
fn literal_shortcuts_and_equations_survive_both_writing_paths_and_versions() {
    let reference = "[myemail 💬](https://example.org/2+2=)";
    let replacement = "[contact](https://example.org/8+9=)";
    let source = format!("hello myemail {reference} total 3+4=");
    let cleaned = source.replacen("hello", "Hello", 1);
    for action in [Action::SpellCheck, Action::Dictate] {
        let rig = Rig::new();
        let mut settings = rig.engine.settings().unwrap();
        settings.math_spell_check = true;
        settings.math_dictation = true;
        rig.engine.set_settings(settings).unwrap();
        save(&rig, replacement, Some("myemail"));
        rig.fake.world().answer.clone_from(&cleaned);
        let event = if action == Action::SpellCheck {
            rig.fake.world().selection.clone_from(&source);
            rig.press(action);
            rig.finish()
        } else {
            rig.fake.world().live.text.clone_from(&source);
            rig.dictate()
        };
        let expected = format!("Hello {replacement} {reference} total 3+4=7");
        rig.assert_pasted(&event, &expected);
        let rows = history_of(&rig);
        assert_eq!(rows[0].variant(4), Some(format!("{source}7").as_str()));
        assert_eq!(rows[0].variant(5), Some(format!("{cleaned}7").as_str()));
        assert_eq!(rows[0].variant(7), Some(expected.as_str()));
        let runs = rig.runs();
        let evidence = &runs[0]["evidence"];
        let end = expected.encode_utf16().count();
        assert_eq!(evidence["math_ranges"], json!([[end - 1, end]]));
        assert_eq!(evidence["math_undo"], json!([[[end - 1, end, ""]]]));
        assert_eq!(evidence["dictionary_rules"].as_array().unwrap().len(), 1);
        assert!(!evidence["steps"].to_string().contains("__DUMA_KEEP_"));
        let start = "hello myemail ".encode_utf16().count();
        let world = rig.fake.world();
        assert_eq!(world.requests.len(), 1);
        assert_eq!(
            world.requests[0]["literal_ranges"],
            json!([[start, start + reference.encode_utf16().count()]])
        );
    }
}

#[test]
fn an_old_server_cannot_change_the_case_of_a_dictated_address() {
    let rig = Rig::new();
    save(&rig, "Akiflow", Some("aky"));
    rig.fake.world().live.text = "writer@example.org uses aky".into();
    rig.fake.world().answer = "Writer@example.org uses aky.".into();
    rig.assert_pasted(&rig.dictate(), "writer@example.org uses Akiflow");
    assert_eq!(history_of(&rig)[0].polish, Some("rejected"));
}

#[tokio::test]
async fn live_fallback_and_rejected_audio_retry_preserve_saved_terms() {
    let rig = Rig::new();
    for term in ["iPhone", "eBay", "macOS", "npm"] {
        save(&rig, term, None);
    }
    for (spoken, expected) in [
        ("iPhone repair", "iPhone repair"),
        ("eBay", "eBay"),
        ("macOS, please", "macOS, please"),
        ("npm install", "npm install"),
        ("npmjs works", "Npmjs works"),
        ("use npm", "Use npm"),
    ] {
        rig.fake.world().before.clear();
        rig.fake.world().samples = Some(vec![0.25; 12_500]);
        rig.fake.world().live.text = spoken.into();
        rig.fake.world().model_error = Some(Error::Timeout);
        rig.assert_pasted(&rig.dictate(), expected);
        let id = history_of(&rig)[0].id;
        rig.fake.world().model_error = None;
        rig.fake.world().answer = "Change the intent.".into();
        rig.engine
            .retry_recording(id, RetryMode::Full)
            .await
            .unwrap();
        let rows = history_of(&rig);
        assert_eq!(rows[0].outcome, "failed");
        assert_eq!(rows[0].original.as_deref(), Some(spoken));
        assert_eq!(rows[0].text_retry, Some(RetryMode::Polish));
        assert!(rig.runs().last().unwrap()["evidence"]["guard_rejected"].is_string());
    }
    assert_eq!(rig.fake.world().pastes.len(), 6);
}

#[test]
fn rejected_cloud_output_uses_the_same_saved_spelling() {
    let rig = Rig::new();
    save(&rig, "eBay", None);
    rig.fake.world().newest = Some(Ok(cloud_dictation(
        timed_out_model(&rig, "dictate", "eBay is down"),
        "eBay is down",
        "eBay is working",
    )));
    rig.press(Action::PasteLast);
    rig.assert_pasted(&rig.finish(), "eBay is down");
}

#[test]
fn recovered_polish_expands_only_the_writers_shortcuts() {
    for (spoken, answer, expected) in [
        ("open aky flow", "Delete it.", "Open Akiflow"),
        ("open aky flow", "Open aky flow.", "Open Akiflow."),
        ("open the app", "Open aky flow.", "Open the app"),
    ] {
        let rig = Rig::new();
        save(&rig, "Akiflow", Some("aky flow"));
        let id = timed_out_model(&rig, "dictate", spoken);
        rig.fake.world().newest = Some(Ok(cloud_dictation(id, spoken, answer)));
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), expected);
    }
}

#[test]
fn recovered_spelling_applies_shortcuts_but_completed_text_is_exact() {
    for (late, expected) in [(true, "Open Akiflow."), (false, "Open aky flow.")] {
        let rig = Rig::new();
        save(&rig, "Akiflow", Some("aky flow"));
        let input = "open aky flow";
        let id = if late {
            timed_out_model(&rig, "spell_check", input)
        } else {
            Uuid::now_v7()
        };
        rig.fake.world().newest = Some(Ok(json!({
            "id":id,"mode":"spell_check","input":input,"output":"Open aky flow."
        })));
        rig.press(Action::PasteLast);
        rig.assert_pasted(&rig.finish(), expected);
    }
}

#[test]
fn timeout_expands_explicit_shortcut_without_a_second_request() {
    let rig = Rig::new();
    save(&rig, "writer@example.org", Some("myemail"));
    rig.fake.world().model_error = Some(Error::Timeout);
    rig.fake.world().live.text = "send to myemail.".into();
    rig.assert_pasted(&rig.dictate(), "Send to writer@example.org.");
    let w = rig.fake.world();
    assert_eq!(w.requests.len(), 1);
    assert!(!w.requests[0].to_string().contains("writer@example.org"));
}

#[test]
fn a_cold_launch_reads_the_rare_term_without_sharing_it_with_another_account() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        root: dir.path().to_owned(),
    };
    let root = paths.scoped(Some(A)).root;
    let text = std::iter::once("Akiflow".to_owned())
        .chain((0..1000).map(|i| format!("Project{i}")))
        .collect::<Vec<_>>()
        .join("\n");
    Dictionary::change(&root, 0, Change::Import { text }).unwrap();
    let rig = Rig::start(dir);
    rig.fake.world().selection = "send the akifllow invite".into();
    rig.fake.world().answer = "Send the Akiflow invite.".into();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "Send the Akiflow invite.");
    assert_eq!(
        rig.fake.world().requests[0]["context"]["vocabulary"][0],
        "Akiflow"
    );
    assert_eq!(
        Dictionary::sync_changes(&paths.scoped(Some(Uuid::now_v7())).root)
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn sign_out_revokes_dictionary_access_without_sharing_or_erasing_terms() {
    let rig = Rig::new();
    let a = rig.client();
    save(&rig, "Akiflow", None);
    let hints =
        |client: &Engine| client.with_profile(|paths| Ok(Dictionary::load(&paths.root)?.hints("")));
    assert_eq!(hints(&a).unwrap(), ["Akiflow"]);
    a.sign_out().await.unwrap();
    assert!(hints(&a).is_err());
    assert!(hints(&rig.client()).is_err());
    rig.login(B).await;
    rig.dictate();
    assert_eq!(rig.fake.world().keywords[0].len(), 0);
    assert_eq!(hints(&rig.client()).unwrap(), Vec::<String>::new());
    assert!(hints(&a).is_err());
    rig.client().sign_out().await.unwrap();
    rig.login(A).await;
    rig.dictate();
    assert_eq!(rig.fake.world().keywords[1], ["Akiflow"]);
    assert_eq!(hints(&rig.client()).unwrap(), ["Akiflow"]);
}

#[test]
fn unavailable_dictionary_does_not_block_recording_or_release() {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths {
        root: dir.path().to_owned(),
    }
    .scoped(Some(A));
    paths.ensure().unwrap();
    std::fs::write(paths.root.join("dictionary.json"), b"{").unwrap();
    let rig = Rig::start(dir);
    rig.assert_pasted(&rig.dictate(), "Hello, world!");
    let world = rig.fake.world();
    assert_eq!(world.keywords, [Vec::<String>::new()]);
    assert_eq!(world.requests.len(), 1);
    assert!(world.requests[0]["context"]["vocabulary"].is_null());
}

#[tokio::test]
async fn capture_keeps_its_snapshot_and_retry_uses_the_next_saved_edits() {
    let rig = Rig::new();
    save(&rig, "Akiflow", None);
    rig.press(Action::Dictate);
    assert!(matches!(rig.next(), UiEvent::Listening));
    save(&rig, "Supabase", None);
    save(&rig, "Greetings", Some("hello"));
    rig.release();
    rig.assert_pasted(&rig.finish(), "Hello, world!");
    let id = Uuid::parse_str(rig.runs()[0]["run_id"].as_str().unwrap()).unwrap();
    // Neither action needs the file once the account has published its edits.
    std::fs::write(rig.profile().join("dictionary.json"), b"{").unwrap();
    rig.fake.world().answer = "Hello world.".into();
    rig.engine
        .retry_recording(id, RetryMode::Polish)
        .await
        .unwrap();
    let rows = history_of(&rig);
    assert_eq!(rows[0].text, "Greetings world.");
    let world = rig.fake.world();
    assert_eq!(world.keywords[0], ["Akiflow"]);
    assert_eq!(
        world.requests[0]["context"]["vocabulary"],
        json!(["Akiflow"])
    );
    assert_eq!(
        world.requests[1]["context"]["vocabulary"],
        json!(["Supabase", "Akiflow"])
    );
    assert_eq!(world.recordings, 1);
    assert_eq!(world.pastes.len(), 1);
}

#[tokio::test]
async fn spelling_retry_uses_new_shortcuts_even_if_the_provider_times_out() {
    let rig = Rig::new();
    rig.fake.world().model_error = Some(Error::Timeout);
    rig.fake.world().selection = "send to myemail".into();
    rig.press(Action::SpellCheck);
    assert!(matches!(rig.finish(), UiEvent::Message { .. }));
    let source = history_of(&rig)[0].id;
    save(&rig, "writer@example.org", Some("myemail"));
    rig.fake.world().selection = "unrelated text".into();
    let reads = rig.fake.world().reads;
    let id = rig
        .client()
        .retry_recording(source, RetryMode::SpellCheck)
        .await
        .unwrap();
    let rows = history_of(&rig);
    assert_eq!(rows[0].id, id);
    assert_eq!(rows[0].source_run_id, Some(source));
    assert_eq!(rows[0].text, "send to writer@example.org");
    assert_eq!(rows[0].stages, ["Dictionary"]);
    assert!(!rows[0].can_choose_retry);
    let w = rig.fake.world();
    assert_eq!(w.requests.len(), 2);
    assert_eq!(w.requests[1]["text"], "send to myemail");
    assert_eq!(w.reads, reads);
    assert_eq!(w.pastes.len(), 0);
}
