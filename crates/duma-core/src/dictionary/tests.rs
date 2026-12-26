use super::*;
fn save(alias: &str, term: &str) -> Change {
    Change::Save {
        id: None,
        term: term.into(),
        alias: (!alias.is_empty()).then(|| alias.into()),
    }
}

#[test]
fn rules_use_earliest_longest_whole_phrases_and_skip_protected_tokens() {
    let mut book = Dictionary::default();
    for (alias, term) in [
        ("aky", "Aki"),
        ("aky flow", "Akiflow"),
        ("myemail", "jane@example.org"),
    ] {
        book.edit(save(alias, term)).unwrap();
    }
    let (result, ids) = book.apply("Aky flow, AKY flow! aky.\nmyemail");
    assert_eq!(result, "Akiflow, Akiflow! Aki.\njane@example.org");
    assert_eq!(ids.len(), 4);
    assert_eq!(ids[0], ids[1]);
    assert_eq!(book.apply(&result).1, Vec::<Uuid>::new());
    for (source, expected) in [
        ("(aky flow)", "(Akiflow)"),
        ("**aky flow**", "**Akiflow**"),
        ("- aky flow", "- Akiflow"),
        ("Hello - aky flow", "Hello - Akiflow"),
        ("HELLO - aky flow", "HELLO - Akiflow"),
        ("Please **aky flow** now", "Please **Akiflow** now"),
        (
            "Try (aky flow), then **aky flow**.",
            "Try (Akiflow), then **Akiflow**.",
        ),
        ("Heading\n  * aky flow", "Heading\n  * Akiflow"),
    ] {
        assert_eq!(book.apply(source).0, expected);
    }
    for source in [
        "snaky",
        "aky\u{301}",
        "a\u{301}ky",
        "https://example.org/aky",
        "[aky notes](https://example.org/path)",
        r#""C:\parent folder\some aky files""#,
        "aky@example.org",
        "myemail_name",
        "\x60aky flow\x60",
        "\x60\x60\x60\naky flow\n\x60\x60\x60",
        "aky*2=10",
        "aky-1",
        "arr[aky]",
        "aky > 3",
        "3 < aky",
        "aky()",
        "fn(aky)",
        "fn(aky flow)",
        "fn(a, aky flow, b)",
        "2 * (aky flow)",
        "x - aky flow",
        "12 - aky flow",
        "2**aky flow**3",
        "2 **aky flow** 3",
        "2 *aky flow* 3",
        "x **aky flow** y",
        "2 **aky flow** 3, ok",
        "aky-name",
        "foo-aky",
        "aky flow-bar",
        "a*aky*b",
        "<p>aky flow</p>",
        r#"<a title="use aky flow now">text</a>"#,
        "[aky flow](https://example.org/aky)",
        "2 * aky = 4",
        "foo.aky",
        "2+2= myemail",
    ] {
        assert_eq!(book.apply(source).0, source);
    }
    assert!(book.edit(save("AKY FLOW", "Duplicate")).is_err());
    assert!(book.edit(save("loop", "myemail")).is_err());
}

#[test]
fn cold_start_import_ranking_and_conflicting_edits() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    assert_eq!(
        Dictionary::load(root).unwrap().hints(""),
        Vec::<String>::new()
    );
    let text = (0..1000)
        .map(|i| format!("Project{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    Dictionary::change(root, 0, Change::Import { text }).unwrap();
    assert!(Dictionary::change(root, 0, save("x", "conflict")).is_err());
    let book = Dictionary::load(root).unwrap();
    assert_eq!(book.entries.len(), 1000);
    assert_eq!(book.hints("").len(), 32);
    assert_eq!(book.hints("Visit Project1.")[0], "Project1");
    book.record(root, "Project3").unwrap();
    let book = Dictionary::load(root).unwrap();
    assert_eq!(book.hints("")[0], "Project3");
    assert_eq!(book.hints("Visit Project1.")[0], "Project1");
    let book = Dictionary::change(root, 1, save("aky flow", "Akiflow")).unwrap();
    assert!(!book.hints("aky flow").contains(&"Akiflow".to_string()));
    assert_eq!(book.apply("aky flow").0, "Akiflow");
}

#[test]
fn only_two_matching_corrections_teach_a_reversible_hint() {
    let mut book = Dictionary::default();
    let correction = || Change::Correction {
        from: "Superbase".into(),
        term: "Supabase".into(),
    };
    book.edit(correction()).unwrap();
    assert!(book.entries.is_empty());
    book.edit(correction()).unwrap();
    assert_eq!(book.entries[0].learned_from.as_deref(), Some("superbase"));
    assert_eq!(book.hints("Superbase"), ["Supabase"]);
    assert_eq!(book.apply("Superbase").0, "Superbase");
    book.edit(Change::Save {
        id: Some(book.entries[0].id),
        term: "SupaBase".into(),
        alias: None,
    })
    .unwrap();
    assert_eq!(book.entries[0].learned_from.as_deref(), Some("superbase"));
    assert!(book.dismissed.is_empty());
    book.edit(Change::Remove {
        id: book.entries[0].id,
    })
    .unwrap();
    assert!(book.edit(correction()).is_err());
    assert_eq!(book.hints(""), Vec::<String>::new());
}

#[test]
fn sync_preserves_edits_and_tombstones() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let book = Dictionary::change(a.path(), 0, save("aky flow", "Akiflow")).unwrap();
    let (id, revision, data) = Dictionary::sync_changes(a.path()).unwrap().pop().unwrap();
    assert_eq!(
        data,
        json!({"alias":"aky flow","term":"Akiflow","learned_from":null})
    );
    Dictionary::apply_sync(b.path(), vec![(id, revision, data.clone())]).unwrap();
    assert_eq!(
        Dictionary::load(b.path()).unwrap().apply("AKY FLOW").0,
        "Akiflow"
    );
    Dictionary::change(a.path(), book.revision, Change::Remove { id }).unwrap();
    let (_, newer, removed) = Dictionary::sync_changes(a.path()).unwrap().pop().unwrap();
    Dictionary::apply_sync(b.path(), vec![(id, newer, removed)]).unwrap();
    Dictionary::apply_sync(b.path(), vec![(id, revision, data)]).unwrap();
    assert!(Dictionary::load(b.path()).unwrap().entries.is_empty());
}

#[test]
fn a_saved_hint_cannot_force_an_unrelated_substring_or_trigger_a_shortcut() {
    let mut book = Dictionary::default();
    book.edit(save("", "cat")).unwrap();
    book.edit(save("shortcut", "Expansion")).unwrap();
    assert!(book.preserves("catagory", "category"));
    assert!(!book.preserves("cat", "car"));
    assert!(!book.preserves("short cut", "shortcut"));
}

#[test]
fn snapshots_are_immutable_and_readable_during_a_write() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let profile = ProfileDictionary::open(root);
    let empty = profile.snapshot();
    let id = Uuid::now_v7();
    Dictionary::apply_sync(root, vec![(id, Uuid::now_v7(), json!({"term":"Akiflow"}))]).unwrap();
    let first = profile.snapshot();
    // A malformed later entry must not publish or persist the preceding removal.
    let invalid = vec![
        (id, Uuid::now_v7(), Value::Null),
        (Uuid::now_v7(), Uuid::now_v7(), json!({"term":false})),
    ];
    assert!(Dictionary::apply_sync(root, invalid).is_err());
    assert!(std::sync::Arc::ptr_eq(&first, &profile.snapshot()));
    assert_eq!(Dictionary::load(root).unwrap().entries[0].id, id);
    Dictionary::apply_sync(root, vec![(id, Uuid::now_v7(), Value::Null)]).unwrap();
    let writer = WRITER.lock().unwrap();
    let last = profile.snapshot();
    drop(writer);
    assert_eq!(empty.keywords.len(), 0);
    assert_eq!(first.keywords, ["Akiflow"]);
    assert_eq!(last.keywords.len(), 0);
}

#[test]
fn usage_and_unconfirmed_corrections_stay_out_of_sync() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let correction = || Change::Correction {
        from: "Super   base".into(),
        term: "Supabase".into(),
    };
    Dictionary::change(root, 0, correction()).unwrap();
    assert_eq!(Dictionary::sync_changes(root).unwrap().len(), 0);
    let book = Dictionary::change(root, 1, correction()).unwrap();
    book.record(root, "Supabase").unwrap();
    let saved = Dictionary::load(root).unwrap();
    assert_eq!(saved.entries[0].uses, 1);
    assert_eq!(saved.corrections["super base"], "Supabase");
    let changes = Dictionary::sync_changes(root).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes[0].2,
        json!({"term":"Supabase","alias":null,"learned_from":"super base"})
    );
}

#[test]
fn learned_phrases_and_punctuated_terms_compete_for_bounded_hints() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let correction = || Change::Correction {
        from: "Super base".into(),
        term: "Supabase".into(),
    };
    Dictionary::change(root, 0, correction()).unwrap();
    Dictionary::change(root, 1, correction()).unwrap();
    Dictionary::change(root, 2, save("", "Duma.Dev")).unwrap();
    let text = (0..40)
        .map(|i| format!("Project{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    let book = Dictionary::change(root, 3, Change::Import { text }).unwrap();
    assert!(!book.hints("").contains(&"Supabase".to_owned()));
    assert_eq!(book.hints("Open SUPER base.")[0], "Supabase");
    assert_eq!(book.hints("Try Duma.Dev.")[0], "Duma.Dev");
    book.record(root, "Try Duma.Dev.").unwrap();
    let latest = Dictionary::load(root).unwrap();
    assert_eq!(latest.hints("")[0], "Duma.Dev");
    latest.record(root, "Just Duma").unwrap();
    assert_eq!(Dictionary::load(root).unwrap().entries[1].uses, 1);
}

#[test]
fn old_files_cannot_send_invalid_terms_to_speech_or_polish() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut book = Dictionary::default();
    for term in [
        "Akiflow",
        "",
        " ",
        "a\nb",
        "a\u{2028}b",
        "<bad>",
        &"x".repeat(129),
    ] {
        book.entries.push(Entry::new(term.to_owned()));
    }
    std::fs::write(
        root.join("dictionary.json"),
        serde_json::to_vec(&book).unwrap(),
    )
    .unwrap();
    let snapshot = ProfileDictionary::open(root).snapshot();
    assert_eq!(snapshot.keywords, ["Akiflow"]);
    assert_eq!(snapshot.hints("bad"), ["Akiflow"]);
    assert_eq!(snapshot.entries.len(), 1);
    assert!(snapshot.preserves("Hello world.", "Hello world"));
    assert_eq!(
        Dictionary::load(root).unwrap().entries.len(),
        book.entries.len()
    );
}

#[test]
fn hints_cannot_include_unicode_line_or_paragraph_separators() {
    for term in ["one\u{2028}two", "one\u{2029}two"] {
        let mut book = Dictionary::default();
        assert!(book.edit(save("", term)).is_err());
        assert!(book.edit(Change::Import { text: term.into() }).is_err());
    }
}
