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
    for source in [
        "snaky",
        "https://example.org/aky",
        "aky@example.org",
        "myemail_name",
        "\x60aky flow\x60",
        "\x60\x60\x60\naky flow\n\x60\x60\x60",
        "aky*2=10",
        "aky-1",
        "aky()",
        "fn(aky)",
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
    book.edit(Change::Remove {
        id: book.entries[0].id,
    })
    .unwrap();
    assert!(book.edit(correction()).is_err());
    assert_eq!(book.hints(""), Vec::<String>::new());
}

#[test]
fn sync_preserves_edits_and_tombstones_without_sending_usage_or_correction_logs() {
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
