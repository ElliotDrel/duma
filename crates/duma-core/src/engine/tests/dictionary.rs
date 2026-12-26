use super::*;
use crate::dictionary::{Change, Dictionary};

fn save(rig: &Rig, term: &str, alias: Option<&str>) {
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
fn spelling_alias_and_math_can_be_undone_without_touching_each_other() {
    let rig = Rig::new();
    let mut settings = rig.engine.settings().unwrap();
    settings.math_spell_check = true;
    rig.engine.set_settings(settings).unwrap();
    save(&rig, "Akiflow", Some("aky flow"));
    let source = "teh aky flow total 2+2=";
    rig.fake.world().selection = source.into();
    rig.fake.world().answer = "The aky flow total 2+2=".into();
    rig.press(Action::SpellCheck);
    rig.assert_pasted(&rig.finish(), "The Akiflow total 2+2=4");
    let rows = history_of(&rig);
    let item = &rows[0];
    assert_eq!(item.original.as_deref(), Some(source));
    assert_eq!(item.stages, ["Spelling", "Dictionary", "Math"]);
    assert_eq!(item.variant(5), Some("The aky flow total 2+2=4"));
    assert_eq!(item.variant(6), Some("teh Akiflow total 2+2=4"));
    assert_eq!(item.variant(3), Some("The Akiflow total 2+2="));
    assert_eq!(rig.fake.world().requests.len(), 1);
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
    assert_eq!(hints(&rig.client()).unwrap(), Vec::<String>::new());
    assert!(hints(&a).is_err());
    rig.client().sign_out().await.unwrap();
    rig.login(A).await;
    assert_eq!(hints(&rig.client()).unwrap(), ["Akiflow"]);
}
