#![expect(
    clippy::panic_in_result_fn,
    reason = "fixture setup propagates I/O failures and test conditions use assertions"
)]
use super::{
    Backend, Page, Paths, RPC, Result, Session, Settings, Uuid, Value, exchange, fs, json, receive,
    restore, settings,
};
use crate::{
    backend::Error,
    history::{self, Attachment, Feedback, FeedbackSave, Version},
};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Default)]
struct Store {
    rows: Vec<Value>,
    reject: Option<(Uuid, Error)>,
    lose_reply: bool,
    expired: bool,
    seq: u64,
}

#[derive(Clone, Default)]
struct Service(Arc<Mutex<Store>>);

impl Backend for Service {
    fn load(&self) -> std::result::Result<Option<String>, Error> {
        Ok(None)
    }
    fn save(&self, _: Option<&str>) -> std::result::Result<(), Error> {
        Ok(())
    }
    async fn send(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> std::result::Result<Value, Error> {
        tokio::task::yield_now().await;
        let body = body.unwrap();
        let mut store = self.0.lock().unwrap();
        if path.starts_with("/auth/v1/token?") {
            if store.expired {
                return Err(Error::Unauthorized);
            }
            let owner = body["refresh_token"].as_str().unwrap();
            return Ok(
                json!({"refresh_token":owner,"access_token":owner,"expires_in":3600,"user":{"id":owner,"email":"fixture@example.invalid"}}),
            );
        }
        assert_eq!(path, RPC, "sync cannot call a provider");
        let owner = bearer.unwrap();
        assert_eq!(body["account"], owner);
        assert!(!body.to_string().contains("LOCAL_ONLY"));
        let changes = body["changes"].as_array().unwrap();
        if let Some((id, error)) = store.reject
            && changes.iter().any(|change| change["id"] == id.to_string())
        {
            return Err(error);
        }
        for change in changes {
            let mut row = change.clone();
            row["owner"] = json!(owner);
            let found = store.rows.iter().position(|r| {
                r["owner"] == owner && r["id"] == row["id"] && r["kind"] == row["kind"]
            });
            if found.is_some_and(|i| store.rows[i]["revision"].as_str() >= row["revision"].as_str())
            {
                continue;
            }
            store.seq += 1;
            row["seq"] = json!(store.seq);
            if let Some(index) = found {
                store.rows[index] = row;
            } else {
                store.rows.push(row);
            }
        }
        if store.lose_reply && body["changes"][0]["kind"] == "feedback" {
            store.lose_reply = false;
            return Err(Error::Offline);
        }
        let mut rows: Vec<_> = store
            .rows
            .iter()
            .filter(|r| r["owner"] == owner && r["seq"].as_u64() > body["since_seq"].as_u64())
            .collect();
        rows.sort_by_key(|r| r["seq"].as_u64());
        let more = rows.len() > 1;
        rows.truncate(1);
        Ok(json!({"owner":owner,"rows":rows,"more":more}))
    }
}

fn login(owner: Uuid) -> Arc<Session> {
    Session::new(Some(json!({"owner":owner,"refresh":owner}).to_string()))
}

fn pending(paths: &Paths) -> Result<(i64, Vec<super::Row>)> {
    let (cursor, batch, _) = super::pending(paths, super::Deferred::new())?;
    Ok((cursor, batch))
}

fn profile(root: &tempfile::TempDir, owner: Uuid) -> Paths {
    let p = Paths {
        root: root.path().to_path_buf(),
    }
    .scoped(Some(owner));
    p.ensure().unwrap();
    p
}

fn local(paths: &Paths) -> Result<Uuid> {
    let id = Uuid::now_v7();
    let data = json!({"event":"run_completed","run_id":id,"started_at":"2026-01-01T00:00:00Z",
        "run":{"action":"dictate","audio":{"saved":"LOCAL_ONLY"},"outcome":{"status":"completed","output_text":" 2+2=4 ","delivery":{"paste_outcome":"Confirmed"}}},
        "evidence":{"field_context":"LOCAL_ONLY","transcript":{"text":"two plus two","audio":"LOCAL_ONLY"},"cause":"LOCAL_ONLY","app":{"window_title":"LOCAL_ONLY"}}});
    crate::log::append(&paths.logs().join("duma-2026-01-01.jsonl"), &data)?;
    fs::write(paths.audio().join(format!("{id}.wav")), b"RIFFLOCAL_ONLY")?;
    Ok(id)
}

#[test]
fn paste_lookup_never_moves_the_sync_cursor_or_rewrites_a_cache_hit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = profile(&dir, Uuid::now_v7());
    let id = Uuid::now_v7();
    let row = json!({"kind":"run","id":id,"revision":id,"seq":999,
        "data":{"event":"run_completed","run_id":id,"started_at":"2026-01-01T00:00:00Z",
        "run":{"action":"dictate","outcome":{"status":"completed","output_text":"New."}},"evidence":{"transcript":{"text":"new"}}}});
    super::cache_latest(&paths, vec![row.clone()])?;
    let db = super::open(&paths)?;
    let cursor: i64 = db.query_row(
        "SELECT count(*) FROM offsets WHERE file='cursor'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(cursor, 0);
    let version = || db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0));
    let before = version()?;
    super::cache_latest(&paths, vec![row])?;
    assert_eq!(version()?, before);
    assert_eq!(history::require_run(&paths, id)?.text, "New.");
    Ok(())
}

fn png() -> Result<Vec<u8>> {
    let mut bytes = vec![];
    let mut writer = png::Encoder::new(&mut bytes, 1, 1).write_header()?;
    writer.write_image_data(&[145])?;
    writer.finish()?;
    Ok(bytes)
}

#[tokio::test]
async fn two_devices_recover_an_interrupted_submission_but_never_audio_or_drafts() -> Result<()> {
    let service = Service::default();
    let a = Uuid::now_v7();
    let b = Uuid::now_v7();
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let writer = profile(&first, a);
    let reader = profile(&second, a);
    let other = profile(&first, b);
    let id = local(&writer)?;
    let image = png()?;
    let shot = history::attach(&writer, id, None, "capture.png", &image)?;
    let disguised = history::attach(&writer, id, None, "fake.png", b"RIFFLOCAL_ONLY")?;
    let mut trailing = image.clone();
    trailing.extend(b"RIFFLOCAL_ONLY");
    assert!(!super::files::permitted("fake.png", &trailing));
    let _ = history::attach(&writer, id, None, "abandoned.png", &image)?;
    let mut note = Feedback {
        version: Some(1),
        helpful: false,
        note: "LOCAL_ONLY".into(),
        attachments: vec![
            Attachment {
                id: shot,
                name: "capture.png".into(),
            },
            Attachment {
                id: disguised,
                name: "fake.png".into(),
            },
        ],
    };
    rate_with_draft(&writer, id, &note)?;
    let start = Instant::now();
    exchange(&writer, a, &login(a), &service).await?;
    exchange(&reader, a, &login(a), &service).await?;
    let remote = history::require_run(&reader, id)?;
    eprintln!(
        "Two-device synthetic result availability {:?}",
        start.elapsed()
    );
    assert_eq!(remote.text, " 2+2=4 ");
    assert!(!remote.has_audio && remote.draft.is_none());
    assert_eq!(remote.text_retry, Some(crate::engine::RetryMode::Polish));
    let rating = remote.feedback.unwrap();
    assert!(!rating.helpful && rating.note.is_empty() && rating.attachments.is_empty());
    assert_eq!(rating.version, Some(1));
    // The writer switches versions before finishing the original correction.
    history::set_version(&writer, id, Version::Raw)?;
    note.note = "Use four".into();
    history::submit_feedback(&writer, id, &note, history::Submission::Note, None)?;
    assert!(history::require_run(&writer, id)?.draft.is_none());
    let config = Settings {
        math_dictation: true,
        ..Settings::default()
    };
    settings(&writer, &Settings::default(), &config, || Ok(()), || Ok(()))?;
    service.0.lock().unwrap().lose_reply = true;
    let session = login(a);
    assert!(exchange(&writer, a, &session, &service).await.is_err());
    session.revoke();
    assert!(exchange(&writer, a, &session, &service).await.is_err());
    assert!(exchange(&writer, a, &login(b), &service).await.is_err());
    assert!(exchange(&writer, b, &login(b), &service).await.is_err());
    assert_eq!(pending(&writer)?.1.len(), 1);
    exchange(&other, b, &login(b), &service).await?;
    assert!(history::require_run(&other, id).is_err());
    assert!(history::attachment(&other, id, shot).is_err());
    service.0.lock().unwrap().expired = true;
    let expired = login(a);
    assert!(exchange(&writer, a, &expired, &service).await.is_err());
    assert!(expired.account().revoked);
    service.0.lock().unwrap().expired = false;
    exchange(&profile(&first, a), a, &login(a), &service).await?;
    exchange(&reader, a, &login(a), &service).await?;
    assert!(pending(&writer)?.1.is_empty());
    let item = history::require_run(&reader, id)?;
    assert_eq!(history::preferred(&reader, &item)?.1, "two plus two");
    let feedback = item.feedback.unwrap();
    assert_eq!(feedback.note, "Use four");
    assert_eq!(feedback.version, Some(1));
    assert_eq!(item.selected, Some(0));
    assert_eq!(feedback.attachments.len(), 1);
    assert_eq!(fs::read(history::attachment(&reader, id, shot)?)?, image);
    assert!(history::attachment(&reader, id, disguised).is_err());
    assert_eq!(fs::read_dir(reader.audio())?.count(), 0);
    assert_eq!(
        fs::read(writer.audio().join(format!("{id}.wav")))?,
        b"RIFFLOCAL_ONLY"
    );
    let mut actual = Settings::default();
    restore(&reader, &mut actual)?;
    assert!(actual.math_dictation);
    let store = service.0.lock().unwrap();
    let votes = store.rows.iter().filter(|r| r["kind"] == "feedback");
    assert_eq!(votes.count(), 1);
    Ok(())
}

#[test]
fn concurrent_edits_survive_old_ack_and_out_of_order_delivery() -> Result<()> {
    let root = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let p = profile(&root, owner);
    let original = Settings::default();
    let enabled = Settings {
        math_spell_check: true,
        ..Settings::default()
    };
    settings(&p, &original, &enabled, || Ok(()), || Ok(()))?;
    let older = pending(&p)?.1;
    settings(&p, &enabled, &original, || Ok(()), || Ok(()))?;
    receive(&p, &older, &older, Page::Complete)?;
    let newer = pending(&p)?.1;
    assert_eq!(newer.len(), 1);
    let other = tempfile::tempdir()?;
    let q = profile(&other, owner);
    receive(&q, &[], &newer, Page::Complete)?;
    assert!(!receive(&q, &[], &older, Page::Complete)?);
    assert!(!receive(&q, &[], &newer, Page::Complete)?);
    let mut actual = enabled;
    restore(&q, &mut actual)?;
    assert!(!actual.math_spell_check);
    Ok(())
}

#[test]
fn cancelled_and_private_fields_leave_no_available_text() -> Result<()> {
    let root = tempfile::tempdir()?;
    let paths = profile(&root, Uuid::now_v7());
    let log = paths.logs().join("duma-2026-01-02.jsonl");
    for field in [
        json!({"target":{"secure":true}}),
        json!({"target_at_paste":{"secure":true}}),
        json!({"excluded":true}),
        json!({}),
    ] {
        let mut row = json!({"event":"run_completed","run_id":Uuid::now_v7(),"started_at":"date",
           "run":{"action":"spell_check","outcome":{"status":"failed","stage":"delivery"}},"evidence":field});
        if field == json!({}) {
            row["run"]["outcome"]["status"] = json!("cancelled");
        }
        row["evidence"]["spell_input"] = json!("LOCAL_ONLY");
        row["evidence"]["prepared_text"] = json!("LOCAL_ONLY");
        crate::log::append(&log, &row)?;
    }
    let retry = Uuid::now_v7();
    crate::log::append(
        &log,
        &json!({
            "event":"run_completed","run_id":retry,"started_at":"date",
            "run":{"action":"spell_check","outcome":{"status":"retried","output_text":"LOCAL_ONLY"}},
            "evidence":{"excluded":true,"source_run_id":Uuid::now_v7(),"spell_input":"teh"}
        }),
    )?;
    let correction = Feedback {
        version: Some(1),
        helpful: false,
        note: "LOCAL_ONLY".into(),
        attachments: vec![],
    };
    history::submit_feedback(&paths, retry, &correction, history::Submission::Note, None)?;
    assert_eq!(
        history::require_run(&paths, retry)?.feedback,
        Some(correction)
    );
    let batch = pending(&paths)?.1;
    assert_eq!(batch.len(), 5);
    assert!(
        batch
            .iter()
            .all(|r| r.kind == "event" && !r.data.to_string().contains("LOCAL_ONLY"))
    );
    Ok(())
}

#[tokio::test]
async fn dictionary_conflicts_pause_both_rules_and_removals_converge() -> Result<()> {
    use crate::dictionary::{Change, Dictionary};
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    let service = Service::default();
    let owner = Uuid::now_v7();
    let first = profile(&a, owner);
    let second = profile(&b, owner);
    let profile = crate::dictionary::ProfileDictionary::open(&second.root);
    for (device, term) in [(&first, "Alpha"), (&second, "Bravo")] {
        Dictionary::change(
            &device.root,
            0,
            Change::Save {
                id: None,
                term: term.into(),
                alias: Some("localkey".into()),
            },
        )?;
        exchange(device, owner, &login(owner), &service).await?;
    }
    exchange(&first, owner, &login(owner), &service).await?;
    for device in [&first, &second] {
        assert_eq!(
            Dictionary::load(&device.root)?.apply("localkey").0,
            "localkey"
        );
        assert_eq!(Dictionary::sync_changes(&device.root)?.len(), 2);
    }
    let before_removal = profile.snapshot();
    assert_eq!(before_removal.apply("localkey").0, "localkey");
    let (id, _, _) = Dictionary::sync_changes(&first.root)?
        .into_iter()
        .find(|r| r.2["term"] == "Alpha")
        .unwrap();
    Dictionary::change(
        &first.root,
        Dictionary::load(&first.root)?.revision,
        Change::Remove { id },
    )?;
    exchange(&first, owner, &login(owner), &service).await?;
    exchange(&second, owner, &login(owner), &service).await?;
    assert_eq!(profile.snapshot().apply("localkey").0, "Bravo");
    assert_eq!(before_removal.apply("localkey").0, "localkey");
    for device in [&first, &second] {
        assert_eq!(Dictionary::load(&device.root)?.apply("localkey").0, "Bravo");
        assert!(pending(device)?.1.is_empty());
    }
    Ok(())
}

#[test]
fn sync_cannot_promote_a_run_with_unresolved_local_markers() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let p = profile(&dir, owner);
    let id = Uuid::now_v7();
    let data = json!({"event":"run_completed","run_id":id,"started_at":"2026-12-25T00:00:00Z",
        "run":{"action":"dictate","outcome":{"status":"completed","output_text":"cloud"}},
        "evidence":{"transcript":{"text":"spoken"}}});
    let row = super::Row {
        kind: "run".into(),
        id,
        revision: id,
        data,
        seq: 1,
    };
    let marker = p.root.join(format!("{id}.pending"));
    fs::write(&marker, [])?;
    receive(&p, &[], &[row], Page::Complete)?;
    let reopened = profile(&dir, owner);
    assert!(history::find(&reopened, id)?.is_none());
    assert!(history::latest(&reopened, crate::backend::Latest::Result)?.is_none());
    fs::remove_file(marker)?;
    assert_eq!(history::require_run(&reopened, id)?.text, "cloud");
    Ok(())
}

#[test]
fn restart_never_promotes_a_replicated_failure_or_cancellation() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let p = profile(&dir, owner);
    let mut rows = vec![];
    for (status, stage) in [
        ("failed", "polish"),
        ("failed", "delivery"),
        ("cancelled", "polish"),
        ("interrupted", "delivery"),
    ] {
        let id = Uuid::now_v7();
        let data = json!({"event":"run_completed","run_id":id,"started_at":"2026-12-25T00:00:00Z",
            "run":{"action":"dictate","outcome":{"status":status,"stage":stage}},
            "evidence":{"prepared_text":"cannot paste","transcript":{"text":"spoken"}}});
        rows.push(super::Row {
            kind: "run".into(),
            id,
            revision: id,
            data,
            seq: 0,
        });
        receive(&p, &[], &rows, Page::Complete)?;
        let reopened = profile(&dir, owner);
        let item = history::require_run(&reopened, id)?;
        assert!(!item.eligible());
        if status == "failed" && stage == "polish" {
            assert_eq!(item.failure.as_deref(), Some("AI polish failed."));
            assert_eq!(item.text_retry, Some(crate::engine::RetryMode::Polish));
        }
        if status == "failed" && stage == "delivery" {
            let original = tempfile::tempdir()?;
            let device = profile(&original, owner);
            crate::log::append(
                &device.logs().join("duma-2026-12-25.jsonl"),
                &rows.last().unwrap().data,
            )?;
            assert!(history::require_run(&device, id)?.eligible());
        }
        for latest in [
            crate::backend::Latest::Dictation,
            crate::backend::Latest::Result,
        ] {
            assert!(history::local_model_failure(&reopened, latest)?.is_none());
            assert!(history::latest(&reopened, latest)?.is_none());
        }
    }
    Ok(())
}

#[test]
fn legacy_synced_cancellation_keeps_text_without_authorizing_polish() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let paths = profile(&dir, owner);
    let id = Uuid::now_v7();
    // A previous sync client sent neither the failed stage nor the error.
    let row = super::Row {
        kind: "run".into(),
        id,
        revision: id,
        data: json!({"event":"run_completed","run_id":id,"started_at":"2026-01-01T00:00:00Z",
            "run":{"action":"dictate","outcome":{"status":"cancelled"}},
            "evidence":{"transcript":{"text":"partial"}}}),
        seq: 1,
    };
    receive(&paths, &[], &[row], Page::Complete)?;
    let item = history::require_run(&profile(&dir, owner), id)?;
    assert_eq!(item.original.as_deref(), Some("partial"));
    assert_eq!(item.text_retry, None);
    assert!(!item.eligible());
    Ok(())
}

#[tokio::test]
async fn cancelled_dictation_keeps_partial_text_copy_only_on_both_devices() -> Result<()> {
    check_polish_after_sync(
        "cancelled",
        json!({"text":"partial","error":"LOCAL_ONLY"}),
        json!({"text":"complete"}),
    )
    .await
}

#[tokio::test]
async fn interrupted_polish_requires_a_verified_checkpoint_on_both_devices() -> Result<()> {
    check_polish_after_sync(
        "interrupted",
        json!({"text":"partial"}),
        json!({"text":"complete", "complete":true}),
    )
    .await
}

async fn check_polish_after_sync(status: &str, copy_only: Value, retryable: Value) -> Result<()> {
    let owner = Uuid::now_v7();
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    let writer = profile(&a, owner);
    let reader = profile(&b, owner);
    let service = Service::default();
    let partial = Uuid::now_v7();
    let finished = Uuid::now_v7();
    for (id, transcript) in [(partial, copy_only), (finished, retryable)] {
        let data = json!({"event":"run_completed","run_id":id,"started_at":"2026-01-01T00:00:00Z",
            "run":{"action":"dictate","outcome":{"status":status}},
            "evidence":{"transcript":transcript}});
        crate::log::append(&writer.logs().join("duma-2026-01-01.jsonl"), &data)?;
    }
    exchange(&writer, owner, &login(owner), &service).await?;
    exchange(&reader, owner, &login(owner), &service).await?;
    for device in [&writer, &reader] {
        let item = history::require_run(device, partial)?;
        assert_eq!(item.original.as_deref(), Some("partial"));
        assert_eq!(item.text_retry, None);
        let item = history::require_run(device, finished)?;
        assert_eq!(item.text_retry, Some(crate::engine::RetryMode::Polish));
        assert!(!item.has_audio);
        assert!(!item.eligible());
    }
    Ok(())
}

#[tokio::test]
async fn independent_dictionary_and_math_versions_survive_sync() -> Result<()> {
    let owner = Uuid::now_v7();
    let a = tempfile::tempdir()?;
    let b = tempfile::tempdir()?;
    let writer = profile(&a, owner);
    let reader = profile(&b, owner);
    let service = Service::default();
    let id = Uuid::now_v7();
    let data = json!({"event":"run_completed","run_id":id,"started_at":"2026-01-01T00:00:00Z",
      "run":{"action":"dictate","outcome":{"status":"completed","output_text":" Hello Kay 1+1=2","delivery":{"paste_outcome":"Confirmed"}}},
      "evidence":{"transcript":{"text":"helo K 1+1="},"raw_math":"helo K 1+1=2",
          "dictionary_raw":"helo Kay 1+1=","dictionary_math":"helo Kay 1+1=2","clean_math":"Hello K 1+1=2",
          "steps":[["Polish","Hello K 1+1="],["Dictionary","Hello Kay 1+1="],["Cursor spacing"," Hello Kay 1+1="],["Math"," Hello Kay 1+1=2"]]}});
    crate::log::append(&writer.logs().join("duma-2026-01-01.jsonl"), &data)?;
    let local = history::require_run(&writer, id)?;
    assert_eq!(local.variants.len(), 16);
    assert!(local.variants.iter().all(Option::is_some));
    for mask in 0..local.variants.len() {
        history::set_version(&writer, id, Version::Edits(mask))?;
        exchange(&writer, owner, &login(owner), &service).await?;
        exchange(&reader, owner, &login(owner), &service).await?;
        let synced = history::require_run(&reader, id)?;
        assert_eq!(synced.variants, local.variants);
        assert_eq!(
            history::preferred(&reader, &synced)?.1,
            local.variant(mask).unwrap()
        );
    }
    Ok(())
}

#[test]
fn reject_incomplete_attachment_set_without_leaving_an_orphan() -> Result<()> {
    let first = tempfile::tempdir()?;
    let paths = profile(&first, Uuid::now_v7());
    let run = Uuid::now_v7();
    let id = Uuid::now_v7();
    let missing = Uuid::now_v7();
    let row = super::Row {
        id: run,
        revision: run,
        seq: 1,
        kind: "feedback".into(),
        data: json!({"feedback":{"helpful":true,"note":"","attachments":[{"id":id,"name":"a.txt"},{"id":missing,"name":"b.txt"}]},"files":{(id.to_string()):"YQ=="}}),
    };
    assert!(!receive(&paths, &[], &[row], Page::Complete)?);
    assert_eq!(pending(&paths)?.0, 1);
    assert!(history::attachment(&paths, run, id).is_err());
    assert!(super::submitted(&paths, run)?.is_none());
    Ok(())
}

#[test]
fn a_pill_rates_delivery_and_a_preview_cannot_steal_its_draft() -> Result<()> {
    let root = tempfile::tempdir()?;
    let p = profile(&root, Uuid::now_v7());
    let id = local(&p)?;
    history::set_version(&p, id, Version::Raw)?;
    let mut vote = Feedback {
        version: None,
        helpful: false,
        note: String::new(),
        attachments: vec![],
    };
    let FeedbackSave::Saved(saved) =
        history::submit_feedback(&p, id, &vote, history::Submission::Rating, None)?
    else {
        panic!("First rating must save immediately");
    };
    assert_eq!(saved.version, Some(1));
    vote.note = "Use four".into();
    history::backup_feedback(&p, id, &vote)?;
    let mut preview = Feedback {
        version: Some(0),
        helpful: true,
        note: String::new(),
        attachments: vec![],
    };
    history::submit_feedback(&p, id, &preview, history::Submission::Rating, None)?;
    assert!(history::backup_feedback(&p, id, &preview).is_err());
    assert!(history::attach(&p, id, preview.version, "blocked.txt", b"blocked").is_err());
    assert!(!p.root.join("feedback").join(id.to_string()).exists());
    assert!(history::submit_feedback(&p, id, &preview, history::Submission::Note, None).is_err());
    let item = history::require_run(&p, id)?;
    assert_eq!(item.feedback, Some(preview.clone()));
    assert_eq!(item.draft.as_ref().unwrap().version, Some(1));
    assert_eq!(item.draft.unwrap().note, "Use four");
    preview.version = Some(15);
    assert!(history::submit_feedback(&p, id, &preview, history::Submission::Rating, None).is_err());
    history::discard_draft(&p, id, Some(&vote))?;
    assert!(history::require_run(&p, id)?.draft.is_none());
    preview.version = Some(0);
    history::backup_feedback(&p, id, &preview)?;
    assert!(history::attach(&p, id, None, "blocked.txt", b"blocked").is_err());
    assert!(history::attach(&p, id, Some(0), "allowed.txt", b"allowed").is_ok());
    assert_eq!(history::require_run(&p, id)?.draft, Some(preview));
    Ok(())
}

#[test]
fn blank_versions_cannot_receive_feedback_but_failed_attempts_can() -> Result<()> {
    use history::Submission::{Note, Rating};
    let root = tempfile::tempdir()?;
    let p = profile(&root, Uuid::now_v7());
    let log = p.logs().join("duma-2026-01-01.jsonl");
    let id = Uuid::now_v7();
    let mut row = json!({"event":"run_completed","run_id":id,"started_at":"2026-01-01T00:00:00Z",
        "run":{"action":"dictate","outcome":{"status":"completed","output_text":"Hello."}},
        "evidence":{"transcript":{"text":"   "}}});
    crate::log::append(&log, &row)?;
    let mut vote = Feedback {
        version: Some(0),
        helpful: false,
        note: String::new(),
        attachments: vec![],
    };
    assert_eq!(history::require_run(&p, id)?.variant(0), Some("   "));
    assert!(history::backup_feedback(&p, id, &vote).is_err());
    assert!(history::attach(&p, id, vote.version, "note.txt", b"test").is_err());
    for purpose in [Rating, Note] {
        assert!(history::submit_feedback(&p, id, &vote, purpose, None).is_err());
    }
    assert!(super::submitted(&p, id)?.is_none());

    let failed = Uuid::now_v7();
    row["run_id"] = json!(failed);
    row["run"]["outcome"] = json!({"status":"failed","stage":"transcription"});
    crate::log::append(&log, &row)?;
    vote.version = None;
    history::submit_feedback(&p, failed, &vote, Rating, None)?;
    assert_eq!(super::submitted(&p, failed)?, Some(vote));
    Ok(())
}

#[test]
fn legacy_corrections_need_confirmation_and_a_thumb_only_uploads_the_vote() -> Result<()> {
    use history::Submission::{Note, Rating};
    let root = tempfile::tempdir()?;
    let p = profile(&root, Uuid::now_v7());
    let id = local(&p)?;
    let attachment = history::attach(&p, id, None, "old.txt", b"LOCAL_ONLY")?;
    let mut legacy = Feedback {
        version: None,
        helpful: false,
        note: "LOCAL_ONLY".into(),
        attachments: vec![Attachment {
            id: attachment,
            name: "old.txt".into(),
        }],
    };
    history::save_feedback(&p, id, &legacy)?;
    let vote = Feedback {
        version: Some(0),
        helpful: true,
        note: String::new(),
        attachments: vec![],
    };
    for purpose in [Rating, Note] {
        assert!(matches!(
            history::submit_feedback(&p, id, &vote, purpose, None)?,
            FeedbackSave::ConfirmReplacement(previous) if previous == legacy
        ));
    }
    assert!(super::submitted(&p, id)?.is_none());
    let stale = legacy.clone();
    legacy.note.clear();
    history::save_feedback(&p, id, &legacy)?;
    assert!(matches!(
        history::submit_feedback(&p, id, &vote, Note, Some(&stale))?,
        FeedbackSave::ConfirmReplacement(previous) if previous == legacy
    ));
    history::submit_feedback(&p, id, &vote, Rating, Some(&legacy))?;
    assert_eq!(super::submitted(&p, id)?, Some(vote));
    assert_eq!(history::require_run(&p, id)?.draft, Some(legacy));
    Ok(())
}

#[test]
fn replacing_another_version_requires_consent_for_the_exact_saved_note() -> Result<()> {
    use history::Submission::{Note, Rating};
    let root = tempfile::tempdir()?;
    let p = profile(&root, Uuid::now_v7());
    let id = local(&p)?;
    let original = Feedback {
        version: Some(1),
        helpful: false,
        note: "Review this correction".into(),
        attachments: vec![],
    };
    history::submit_feedback(&p, id, &original, Note, None)?;
    let other = Feedback {
        version: Some(0),
        helpful: true,
        note: String::new(),
        attachments: vec![],
    };
    assert!(matches!(
        history::submit_feedback(&p, id, &other, Rating, None)?,
        FeedbackSave::ConfirmReplacement(ref previous) if previous == &original
    ));
    assert_eq!(
        history::require_run(&p, id)?.feedback.as_ref(),
        Some(&original)
    );
    // Another window edits the note while the first prompt is still open.
    let updated = Feedback {
        note: "Newer correction".into(),
        ..original.clone()
    };
    history::submit_feedback(&p, id, &updated, Note, Some(&original))?;
    assert!(matches!(
        history::submit_feedback(&p, id, &other, Rating, Some(&original))?,
        FeedbackSave::ConfirmReplacement(ref previous) if previous == &updated
    ));
    assert!(matches!(
        history::submit_feedback(&p, id, &original, Note, Some(&original))?,
        FeedbackSave::ConfirmReplacement(ref previous) if previous == &updated
    ));
    assert!(super::submit(&p, id, &other, None, Rating, Some(&original)).is_err());
    assert_eq!(
        history::require_run(&p, id)?.feedback.as_ref(),
        Some(&updated)
    );
    history::submit_feedback(&p, id, &other, Rating, Some(&updated))?;
    assert_eq!(history::require_run(&p, id)?.feedback, Some(other));
    Ok(())
}

fn rate_with_draft(writer: &Paths, id: Uuid, note: &Feedback) -> Result<()> {
    // The thumb can change before the first timer backup.
    history::backup_feedback(
        writer,
        id,
        &Feedback {
            version: Some(1),
            helpful: true,
            note: "prior backup".into(),
            attachments: vec![],
        },
    )?;
    history::submit_feedback(writer, id, note, history::Submission::Rating, None)?;
    assert_eq!(history::require_run(writer, id)?.draft.as_ref(), Some(note));
    Ok(())
}

#[test]
fn interrupted_dictionary_pages_never_enable_partial_rules() -> Result<()> {
    use crate::dictionary::Dictionary;
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let paths = profile(&dir, owner);
    let entry = |term: &str, seq| super::Row {
        kind: "dictionary".into(),
        id: Uuid::now_v7(),
        revision: Uuid::now_v7(),
        seq,
        data: json!({"entry":{"term":term,"alias":"localkey","learned_from":null}}),
    };
    receive(&paths, &[], &[entry("Alpha", 1)], Page::Partial)?;
    let reopened = profile(&dir, owner);
    assert_eq!(
        Dictionary::load(&reopened.root)?.apply("localkey").0,
        "localkey"
    );
    assert!(pending(&reopened)?.1.is_empty());
    receive(&reopened, &[], &[entry("Bravo", 2)], Page::Complete)?;
    assert_eq!(
        Dictionary::load(&reopened.root)?.apply("localkey").0,
        "localkey"
    );
    assert_eq!(Dictionary::sync_changes(&reopened.root)?.len(), 2);
    Ok(())
}

#[test]
fn discard_requires_the_same_draft_and_keeps_submitted_attachments() -> Result<()> {
    let root = tempfile::tempdir()?;
    let p = profile(&root, Uuid::now_v7());
    let id = local(&p)?;
    let keep = history::attach(&p, id, None, "saved.txt", b"saved")?;
    let drop_id = history::attach(&p, id, None, "draft.txt", b"draft")?;
    let saved = Feedback {
        version: Some(1),
        helpful: true,
        note: "submitted".into(),
        attachments: vec![Attachment {
            id: keep,
            name: "saved.txt".into(),
        }],
    };
    history::submit_feedback(&p, id, &saved, history::Submission::Note, None)?;
    let mut draft = saved.clone();
    draft.attachments.push(Attachment {
        id: drop_id,
        name: "draft.txt".into(),
    });
    history::backup_feedback(&p, id, &draft)?;
    assert!(history::discard_draft(&p, id, Some(&saved)).is_err());
    assert!(history::attachment(&p, id, drop_id).is_ok());
    assert_eq!(history::require_run(&p, id)?.draft.as_ref(), Some(&draft));
    assert_eq!(history::discard_draft(&p, id, Some(&draft))?, Some(saved));
    assert!(history::attachment(&p, id, drop_id).is_err());
    assert!(history::attachment(&p, id, keep).is_ok());
    assert!(history::require_run(&p, id)?.draft.is_none());
    Ok(())
}

#[tokio::test]
async fn invalid_downloads_do_not_block_later_pages_or_local_acknowledgements() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let paths = profile(&dir, owner);
    let local_id = local(&paths)?;
    let service = Service::default();
    let id = Uuid::now_v7();
    let term = Uuid::now_v7();
    {
        let mut store = service.0.lock().unwrap();
        for (kind, key, data) in [
            ("choice", id, json!({"run":id,"edits":16})),
            ("choice", id, json!({"run":"broken","edits":1})),
            (
                "feedback",
                local_id,
                json!({"feedback":{"helpful":true,"note":"misattributed"},"version":"invalid"}),
            ),
            ("dictionary", id, json!({"entry":{"term":false}})),
            ("setting", id, json!({"enabled":"yes"})),
            (
                "run",
                id,
                json!({"event":"run_completed","run_id":id,"run":{"action":"dictate","outcome":{"status":"completed","output_text":"hidden"}},"evidence":{"target":{"secure":true}}}),
            ),
            (
                "dictionary",
                term,
                json!({"entry":{"term":"Akiflow","future":42}}),
            ),
            ("setting", Uuid::from_u128(1), json!({"enabled":true})),
        ] {
            store.seq += 1;
            let seq = store.seq;
            store.rows.push(json!({"kind":kind,"id":key,"owner":owner,"revision":Uuid::now_v7(),"data":data,"seq":seq}));
        }
    }
    exchange(&paths, owner, &login(owner), &service).await?;
    let reopened = profile(&dir, owner);
    let (cursor, batch) = pending(&reopened)?;
    assert!(batch.is_empty());
    assert_eq!(cursor, i64::try_from(service.0.lock().unwrap().seq)?);
    assert!(history::find(&reopened, id)?.is_none());
    assert!(history::versions::choices(&reopened)?.is_empty());
    assert!(
        history::require_run(&reopened, local_id)?
            .feedback
            .is_none()
    );
    assert_eq!(super::Dictionary::sync_changes(&reopened.root)?.len(), 1);
    let mut config = Settings::default();
    restore(&reopened, &mut config)?;
    assert!(config.math_dictation);
    Ok(())
}

#[tokio::test]
async fn rejected_revision_stays_pending_while_other_uploads_and_pages_finish() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let paths = profile(&dir, owner);
    let service = Service::default();
    let older = local(&paths)?;
    let rejected = local(&paths)?;
    let newer = local(&paths)?;
    for error in [
        Error::Unauthorized,
        Error::Rejected(403),
        Error::Limited,
        Error::Offline,
    ] {
        service.0.lock().unwrap().reject = Some((rejected, error));
        assert!(
            exchange(&paths, owner, &login(owner), &service)
                .await
                .is_err()
        );
        assert_eq!(service.0.lock().unwrap().rows.len(), 0);
        assert_eq!(pending(&paths)?.1.len(), 3);
    }

    let second = tempfile::tempdir()?;
    let writer = profile(&second, owner);
    let incoming = [local(&writer)?, local(&writer)?];
    exchange(&writer, owner, &login(owner), &service).await?;
    service.0.lock().unwrap().reject = Some((rejected, Error::Rejected(400)));
    let session = login(owner);
    assert!(exchange(&paths, owner, &session, &service).await.is_err());
    let (cursor, batch) = pending(&paths)?;
    assert_eq!(cursor, 4);
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].id, rejected);
    for id in incoming {
        history::require_run(&paths, id)?;
    }
    exchange(&writer, owner, &login(owner), &service).await?;
    for id in [older, newer] {
        history::require_run(&writer, id)?;
    }
    assert!(history::find(&writer, rejected)?.is_none());
    service.0.lock().unwrap().reject = None;
    exchange(&profile(&dir, owner), owner, &login(owner), &service).await?;
    assert!(pending(&paths)?.1.is_empty());
    Ok(())
}

#[tokio::test]
async fn missing_file_and_nul_stay_local_until_repaired_without_blocking_feedback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let paths = profile(&dir, owner);
    let service = Service::default();
    let good = local(&paths)?;
    let missing = local(&paths)?;
    let nul = local(&paths)?;
    let mut note = Feedback {
        version: Some(1),
        helpful: true,
        note: r"literal \u0000".into(),
        attachments: vec![],
    };
    history::submit_feedback(&paths, good, &note, history::Submission::Note, None)?;
    note.note = "LOCAL_ONLY\0".into();
    history::submit_feedback(&paths, nul, &note, history::Submission::Note, None)?;
    let original = note.clone();
    let file = history::attach(&paths, missing, note.version, "note.txt", b"saved")?;
    note.note = "With file".into();
    note.attachments.push(Attachment {
        id: file,
        name: "note.txt".into(),
    });
    history::submit_feedback(&paths, missing, &note, history::Submission::Note, None)?;
    let path = history::attachment(&paths, missing, file)?;
    fs::remove_file(&path)?;

    assert!(
        exchange(&paths, owner, &login(owner), &service)
            .await
            .is_err()
    );
    assert_eq!(super::submitted(&paths, missing)?.as_ref(), Some(&note));
    let (_, batch, deferred) = super::pending(&paths, super::Deferred::new())?;
    assert!(batch.is_empty());
    assert_eq!(deferred.len(), 2);
    {
        let store = service.0.lock().unwrap();
        assert_eq!(store.rows.len(), 4);
        assert!(
            store
                .rows
                .iter()
                .any(|row| row["kind"] == "feedback" && row["id"] == good.to_string())
        );
    }
    fs::write(path, b"saved")?;
    note.attachments.clear();
    note.note = "repaired".into();
    history::submit_feedback(
        &paths,
        nul,
        &note,
        history::Submission::Note,
        Some(&original),
    )?;
    exchange(&paths, owner, &login(owner), &service).await?;
    assert!(pending(&paths)?.1.is_empty());
    assert_eq!(service.0.lock().unwrap().rows.len(), 6);
    Ok(())
}

#[tokio::test]
async fn damaged_choices_never_block_an_upload_or_force_a_different_paste() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let owner = Uuid::now_v7();
    let paths = profile(&dir, owner);
    let service = Service::default();
    let good = local(&paths)?;
    let broken = local(&paths)?;
    let db = super::open(&paths)?;
    history::set_version(&paths, good, Version::Raw)?;
    history::set_version(&paths, broken, Version::Raw)?;
    // Old builds could leave an invalid copy pending alongside its source.
    db.execute(
        "INSERT INTO writing SELECT 'choice',root,revision,json_object('run',run,'edits',256),1
        FROM choices WHERE root=?1",
        [broken.to_string()],
    )?;
    for mask in [256, -1] {
        db.execute(
            "UPDATE choices SET edits=?1 WHERE root=?2",
            rusqlite::params![mask, broken.to_string()],
        )?;
        let item = history::require_run(&paths, broken)?;
        assert!(history::preferred(&paths, &item).is_err());
        let (_, batch) = pending(&paths)?;
        assert_eq!(batch.iter().filter(|r| r.kind == "choice").count(), 1);
        assert!(batch.iter().any(|r| r.kind == "choice" && r.id == good));
    }
    // More than a page of malformed IDs cannot starve a valid edit.
    for i in 0..65 {
        let id = Uuid::now_v7().to_string();
        let invalid = String::from("not-an-id");
        let row = match i % 3 {
            0 => [format!("invalid-{i}"), id.clone(), id],
            1 => [id.clone(), invalid, id],
            _ => [id.clone(), id, invalid],
        };
        db.execute("INSERT INTO choices VALUES(?1,?2,1,?3)", row)?;
    }
    exchange(&paths, owner, &login(owner), &service).await?;
    assert!(pending(&paths)?.1.is_empty());
    assert_eq!(
        db.query_row("SELECT count(*) FROM choices", [], |r| r.get::<_, i64>(0))?,
        67
    );
    {
        let store = service.0.lock().unwrap();
        assert_eq!(store.rows.len(), 3);
        assert!(
            store
                .rows
                .iter()
                .any(|r| r["kind"] == "choice" && r["id"] == good.to_string())
        );
    }
    history::set_version(&paths, broken, Version::Polished)?;
    let repaired = history::require_run(&paths, broken)?;
    assert_eq!(history::preferred(&paths, &repaired)?.1, " 2+2=4 ");
    let (_, edits) = pending(&paths)?;
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].id, broken);
    assert_eq!(edits[0].data["edits"], 1);
    history::set_version(&paths, broken, Version::Raw)?;
    receive(&paths, &edits, &[], Page::Complete)?;
    let (_, latest) = pending(&paths)?;
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].data["edits"], 0);
    exchange(&paths, owner, &login(owner), &service).await?;
    assert!(pending(&paths)?.1.is_empty());
    Ok(())
}

#[test]
fn old_invalid_dictionary_buffer_does_not_block_atomic_publication() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = profile(&dir, Uuid::now_v7());
    let db = super::open(&paths)?;
    db.execute(
        "INSERT INTO writing VALUES('dictionary',?1,?1,?2,2)",
        [
            Uuid::now_v7().to_string(),
            json!({"entry":{"term":""}}).to_string(),
        ],
    )?;
    let row = super::Row {
        id: Uuid::now_v7(),
        revision: Uuid::now_v7(),
        seq: 7,
        kind: "dictionary".into(),
        data: json!({"entry":{"term":"Bravo"}}),
    };
    assert!(receive(&paths, &[], &[row], Page::Complete)?);
    assert_eq!(super::Dictionary::sync_changes(&paths.root)?.len(), 1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM writing WHERE dirty=2", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    Ok(())
}

fn attachment_page(id: Uuid, first: Uuid, second: Uuid) -> [super::Row; 1] {
    [super::Row {
        id,
        revision: Uuid::now_v7(),
        seq: 4,
        kind: "feedback".into(),
        data: json!({"feedback":{"helpful":true,"note":"","attachments":[
            {"id":first,"name":"a.txt"},{"id":second,"name":"b.txt"}
        ]},"files":{(first.to_string()):"YQ==",(second.to_string()):"Yg=="}}),
    }]
}

#[test]
fn storage_failure_rolls_back_files_cursor_and_sent_ack_until_retry() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = profile(&dir, Uuid::now_v7());
    let id = local(&paths)?;
    let file = Uuid::now_v7();
    let second = Uuid::now_v7();
    let empty = history::attachment_dir(&paths, id, second);
    fs::create_dir_all(&empty)?;
    let rows = attachment_page(id, file, second);
    let db = super::open(&paths)?;
    let (_, batch) = pending(&paths)?;
    assert!(!batch.is_empty());
    db.execute_batch("CREATE TRIGGER fail_store BEFORE INSERT ON writing WHEN NEW.kind='feedback' BEGIN SELECT RAISE(ABORT,'blocked'); END;")?;
    assert!(receive(&paths, &batch, &rows, Page::Complete).is_err());
    assert!(!history::attachment_dir(&paths, id, file).try_exists()?);
    assert_eq!(fs::read_dir(&empty)?.count(), 0);
    let (cursor, retry) = pending(&paths)?;
    assert_eq!(cursor, 0);
    assert_eq!(retry.len(), batch.len());
    db.execute_batch("DROP TRIGGER fail_store;")?;
    assert!(receive(&paths, &retry, &rows, Page::Complete)?);
    assert_eq!(pending(&paths)?.0, 4);
    assert_eq!(fs::read(history::attachment(&paths, id, file)?)?, b"a");
    assert_eq!(fs::read(history::attachment(&paths, id, second)?)?, b"b");
    Ok(())
}

#[test]
fn conflicting_local_attachment_keeps_both_files_and_sync_progress() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = profile(&dir, Uuid::now_v7());
    for name in ["other.txt", "b.txt"] {
        let id = Uuid::now_v7();
        let first = Uuid::now_v7();
        let second = Uuid::now_v7();
        let mut rows = attachment_page(id, first, second);
        let existing = history::attachment_dir(&paths, id, second);
        fs::create_dir_all(&existing)?;
        let conflict = existing.join(name);
        fs::write(&conflict, b"local")?;
        assert!(receive(&paths, &[], &rows, Page::Complete)?);
        let saved = super::submitted(&paths, id)?.unwrap();
        assert_eq!(saved.attachments[0].id, first);
        let alternate = saved.attachments[1].id;
        assert_ne!(alternate, second);
        assert_eq!(fs::read(history::attachment(&paths, id, alternate)?)?, b"b");
        rows[0].revision = Uuid::now_v7();
        rows[0].seq = 5;
        rows[0].data["feedback"]["note"] = json!("updated");
        assert!(receive(&paths, &[], &rows, Page::Complete)?);
        let updated = super::submitted(&paths, id)?.unwrap();
        assert_eq!(updated.note, "updated");
        assert_eq!(updated.attachments[1].id, alternate);
        assert_eq!(fs::read(&conflict)?, b"local");
        assert_eq!(fs::read_dir(&existing)?.count(), 1);
        assert_eq!(pending(&paths)?.0, 5);
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn attachment_recovery_never_follows_a_link() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let paths = profile(&dir, Uuid::now_v7());
    let outside = tempfile::tempdir()?;
    let rows = attachment_page(Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    std::os::unix::fs::symlink(outside.path(), paths.root.join("feedback"))?;
    assert!(receive(&paths, &[], &rows, Page::Complete).is_err());
    assert_eq!(pending(&paths)?.0, 0);
    assert_eq!(fs::read_dir(outside.path())?.count(), 0);
    Ok(())
}

#[test]
fn untrusted_envelope_stops_progress_but_an_unknown_record_advances() -> Result<()> {
    let owner = Uuid::now_v7();
    let page = json!({"owner":owner,"rows":[{"seq":2,"future":true}]});
    assert_eq!(super::page_rows(&page, 1)?[0].seq, 2);
    assert!(super::page_rows(&page, 2).is_err());
    let wrong = json!({"owner":owner,"rows":[{"seq":2,"owner":Uuid::now_v7()}]});
    assert!(super::page_rows(&wrong, 1).is_err());
    assert!(!super::files::permitted("NUL.txt", b"x"));
    assert!(!super::files::permitted("bad?.txt", b"x"));
    Ok(())
}

#[tokio::test]
async fn synced_spell_retry_keeps_its_source_and_waits_for_explicit_selection() -> Result<()> {
    let service = Service::default();
    let owner = Uuid::now_v7();
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let writer = profile(&first, owner);
    let reader = profile(&second, owner);
    let root = Uuid::now_v7();
    let retry = Uuid::now_v7();
    let input = "  teh original\r\n";
    let edited = "  The original.\r\n";
    let file = writer.logs().join("duma-2026-01-01.jsonl");
    for (id, status, output) in [
        (root, "completed", "the original"),
        (retry, "retried", edited),
    ] {
        let mut row = json!({"event":"run_completed","run_id":id,"started_at":"2026-01-01T00:00:00Z",
            "run":{"action":"spell_check","outcome":{"status":status,"output_text":output}},
            "evidence":{"spell_input":input}});
        if id == retry {
            row["evidence"]["source_run_id"] = json!(root);
            row["evidence"]["root_run_id"] = json!(root);
            row["evidence"]["can_choose_retry"] = json!(true);
        }
        crate::log::append(&file, &row)?;
    }
    exchange(&writer, owner, &login(owner), &service).await?;
    exchange(&reader, owner, &login(owner), &service).await?;
    let draft = Feedback {
        version: Some(1),
        helpful: false,
        note: "LOCAL_ONLY".into(),
        attachments: vec![],
    };
    history::backup_feedback(&writer, root, &draft)?;
    let alternative = history::require_run(&reader, retry)?;
    assert_eq!(alternative.source_run_id, Some(root));
    assert_eq!(alternative.original.as_deref(), Some(input));
    assert_eq!(
        alternative.text_retry,
        Some(crate::engine::RetryMode::SpellCheck)
    );
    assert!(alternative.can_choose_retry && !alternative.has_audio);
    assert_eq!(alternative.selected, None);
    let latest = history::latest(&reader, crate::backend::Latest::Result)?.unwrap();
    assert_eq!(latest.id, root);
    assert_eq!(history::preferred(&reader, &latest)?.0, root);

    // A vote on the retry's original selection stays there when its final
    // text becomes preferred. The source draft stays on the first device.
    let vote = Feedback {
        version: Some(0),
        helpful: true,
        note: String::new(),
        attachments: vec![],
    };
    history::submit_feedback(&reader, retry, &vote, history::Submission::Rating, None)?;
    history::set_version(&reader, retry, Version::Polished)?;
    exchange(&reader, owner, &login(owner), &service).await?;
    exchange(&writer, owner, &login(owner), &service).await?;
    let original = history::require_run(&writer, root)?;
    assert_eq!(
        history::preferred(&writer, &original)?,
        (retry, edited.to_owned())
    );
    assert_eq!(original.text, "the original");
    assert_eq!(original.draft, Some(draft));
    assert!(original.feedback.is_none());
    let chosen = history::require_run(&writer, retry)?;
    assert_eq!(chosen.feedback, Some(vote));
    assert_eq!(chosen.selected, Some(1));
    assert!(chosen.draft.is_none());
    assert!(history::require_run(&reader, root)?.draft.is_none());
    Ok(())
}
