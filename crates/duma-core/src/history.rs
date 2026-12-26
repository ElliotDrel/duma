//! Local dictation and spell check history with feedback stored separately by run ID.

use std::{collections::HashSet, fs, io, io::Write, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::paths::Paths;

const LIMIT: usize = 100;

// Only store exceptions. Both versions of the text already live in the run log.
fn preferences(paths: &Paths) -> rusqlite::Result<rusqlite::Connection> {
    let db = rusqlite::Connection::open(paths.root.join("history.sqlite3"))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS raw_dictations (id TEXT PRIMARY KEY)")?;
    Ok(db)
}

pub(crate) fn prefers_raw(paths: &Paths, id: Uuid) -> io::Result<bool> {
    if !paths.root.join("history.sqlite3").try_exists()? {
        return Ok(false);
    }
    preferences(paths)
        .and_then(|db| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM raw_dictations WHERE id = ?1)",
                [id.to_string()],
                |row| row.get(0),
            )
        })
        .map_err(io::Error::other)
}

fn raw_ids(paths: &Paths) -> io::Result<HashSet<String>> {
    if !paths.root.join("history.sqlite3").try_exists()? {
        return Ok(HashSet::new());
    }
    let db = preferences(paths).map_err(io::Error::other)?;
    db.prepare("SELECT id FROM raw_dictations")
        .and_then(|mut query| query.query_map([], |row| row.get(0))?.collect())
        .map_err(io::Error::other)
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Version {
    Raw,
    Polished,
}

pub fn set_version(paths: &Paths, id: Uuid, version: Version) -> io::Result<()> {
    if !find(paths, id)?.is_some_and(|item| {
        item.action == "dictate"
            && item.failure.is_none()
            && item
                .original
                .as_ref()
                .is_some_and(|s| !s.trim().is_empty() && s != &item.text)
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "No alternate transcript available",
        ));
    }
    let statement = match version {
        Version::Raw => "INSERT OR IGNORE INTO raw_dictations (id) VALUES (?1)",
        Version::Polished => "DELETE FROM raw_dictations WHERE id = ?1",
    };
    preferences(paths)
        .and_then(|db| db.execute(statement, [id.to_string()]))
        .map_err(io::Error::other)?;
    Ok(())
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Feedback {
    pub helpful: bool,
    pub note: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Attachment {
    pub id: Uuid,
    pub name: String,
}

pub fn require_run(paths: &Paths, id: Uuid) -> io::Result<HistoryItem> {
    find(paths, id)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Result unavailable"))
}

pub fn attachment(paths: &Paths, run: Uuid, id: Uuid) -> io::Result<PathBuf> {
    let file = fs::read_dir(attachment_dir(paths, run, id))?
        .next()
        .ok_or_else(|| io::Error::other("Missing file"))??;
    if !file.file_type()?.is_file() {
        return Err(io::Error::other("Invalid file"));
    }
    Ok(file.path())
}

/// Isolate files by run and attachment. The original name is never a path.
pub fn attach(paths: &Paths, run: Uuid, name: &str, bytes: &[u8]) -> io::Result<Uuid> {
    require_run(paths, run)?;
    if std::path::Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        != Some(name)
        || name.contains(['/', '\\', ':', '\0'])
    {
        return Err(io::Error::other("Invalid attachment name"));
    }
    let id = Uuid::now_v7();
    let dir = attachment_dir(paths, run, id);
    fs::create_dir_all(&dir)?;
    let path = dir.join(name);
    let result = (|| {
        let mut file = fs::File::create_new(&path)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir(dir);
    }
    result.map(|()| id)
}

fn attachment_dir(paths: &Paths, run: Uuid, id: Uuid) -> PathBuf {
    paths
        .root
        .join("feedback")
        .join(run.to_string())
        .join(id.to_string())
}

fn feedback_path(paths: &Paths, id: Uuid) -> PathBuf {
    paths.root.join("feedback").join(format!("{id}.json"))
}

/// Replace a rating atomically without copying the transcript or changing the log.
pub fn save_feedback(paths: &Paths, id: Uuid, feedback: &Feedback) -> io::Result<()> {
    require_run(paths, id)?;
    for file in &feedback.attachments {
        let path = attachment(paths, id, file.id)?;
        if path.file_name().and_then(|n| n.to_str()) != Some(file.name.as_str()) {
            return Err(io::Error::other("Invalid attachment"));
        }
    }
    let path = feedback_path(paths, id);
    let dir = paths.root.join("feedback");
    if !dir.try_exists()? {
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        fs::File::open(&paths.root)?.sync_all()?;
    }
    let tmp = path.with_extension(format!("{}.tmp", Uuid::now_v7()));
    let bytes = serde_json::to_vec(feedback)?;
    let mut file = fs::File::create_new(&tmp)?;
    let result = file.write_all(&bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = result.and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result?;
    // The file sync protects its contents. Persist the rename before reporting success.
    #[cfg(unix)]
    fs::File::open(dir)?.sync_all()?;
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct HistoryItem {
    pub id: Uuid,
    pub started_at: String,
    pub action: String,
    pub original: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub math_ranges: Vec<(usize, usize)>,
    pub raw: bool,
    pub polish: Option<&'static str>,
    pub text: String,
    pub outcome: String,
    pub duration_ms: u64,
    pub timings: Vec<(&'static str, u64)>,
    pub app: Option<String>,
    pub has_audio: bool,
    #[serde(skip)]
    pub(crate) recording_id: Uuid,
    pub failure: Option<String>,
    pub feedback: Option<Feedback>,
}

// Several pipeline stages overlap. Only compare timestamps within the same stage.
fn timings(row: &Value) -> Vec<(&'static str, u64)> {
    let t = &row["timings"];
    let elapsed = |start: &str, end: &str| t[end].as_u64()?.checked_sub(t[start].as_u64()?);
    let server = &row["evidence"]["server_timings"];
    let paste = &row["run"]["outcome"]["delivery"];
    let http = elapsed("http_started", "polish_done");
    let outside = http.and_then(|ms| ms.checked_sub(server["total_ms"].as_u64()?));
    [
        ("Release → observed", t["release_to_observed_ms"].as_u64()),
        ("Release → paste sent", t["release_to_paste_ms"].as_u64()),
        ("Press → observed", t["press_to_observed_ms"].as_u64()),
        ("Press → paste sent", t["press_to_paste_ms"].as_u64()),
        ("Dispatch", t["job_started"].as_u64()),
        ("Source field", elapsed("focus_started", "focus_ready")),
        ("Selection", elapsed("focus_ready", "selection_ready")),
        ("Mic startup", t["mic_started"].as_u64()),
        ("Mic stop", elapsed("mic_stopping", "mic_stopped")),
        (
            "Save audio",
            elapsed("audio_save_started", "audio_save_done"),
        ),
        ("Speech token", elapsed("live_started", "socket_started")),
        ("After mic stop", elapsed("mic_stopped", "transcript_done")),
        (
            "AI edit",
            elapsed("polish_sent", "polish_done")
                .or_else(|| elapsed("polish_sent", "polish_timeout")),
        ),
        ("Access token", elapsed("access_started", "http_started")),
        ("HTTP round trip", http),
        ("Outside handler", outside),
        ("Server auth", server["auth_ms"].as_u64()),
        ("Parse and prompt", server["parse_ms"].as_u64()),
        ("Save request", server["initial_db_ms"].as_u64()),
        ("OpenAI", server["provider_ms"].as_u64()),
        ("Save response", server["final_db_ms"].as_u64()),
        ("Delivery queue", elapsed("prepared", "delivery_started")),
        (
            "Destination field",
            elapsed("delivery_started", "target_ready"),
        ),
        ("Clipboard wait", paste["clipboard_wait_ms"].as_u64()),
        ("Modifiers", paste["modifier_wait_ms"].as_u64()),
        ("Clipboard backup", paste["backup_ms"].as_u64()),
        ("Clipboard write", paste["clipboard_write_ms"].as_u64()),
        ("Clipboard settle", paste["settle_ms"].as_u64()),
        ("Send shortcut", paste["send_shortcut_ms"].as_u64()),
        ("Clipboard restore", paste["restore_ms"].as_u64()),
        (
            "Paste incl. restore",
            elapsed("paste_started", "paste_finished"),
        ),
        ("Total", row["total_ms"].as_u64()),
    ]
    .into_iter()
    .filter_map(|(label, ms)| Some((label, ms?)))
    .collect()
}

// Keep old entries with no evidence unlabeled.
fn polish_label(row: &Value) -> Option<&'static str> {
    let evidence = &row["evidence"];
    if row["timings"]["polish_timeout"].is_number() || evidence["polish_error"] == "Timeout" {
        Some("timeout")
    } else if evidence["guard_rejected"].is_string() {
        Some("rejected")
    } else if evidence["polish_error"].is_string() {
        Some("failed")
    } else if evidence["model"].is_string() {
        Some("completed")
    } else {
        None
    }
}

fn history_item(paths: &Paths, line: &[u8]) -> Option<HistoryItem> {
    // A partial final line while the logger is writing must not hide older runs.
    let row: Value = serde_json::from_slice(line).ok()?;
    if row["event"] != "run_completed" {
        return None;
    }
    let run = &row["run"];
    let action = run["action"].as_str()?;
    let evidence = &row["evidence"];
    // Field context can include unrelated text and is not the selected input.
    let original = match action {
        "dictate" => evidence["transcript"]["text"].as_str(),
        "solve_math" => evidence["selection"].as_str(),
        "spell_check" => evidence["spell_input"].as_str(),
        _ => return None,
    };
    let result = &run["outcome"];
    let (outcome, text) = if action != "dictate" && result == "unchanged" {
        ("unchanged", original.unwrap_or_default())
    } else if result["status"] == "failed"
        && result["stage"] == "delivery"
        && evidence["prepared_text"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        ("not_pasted", evidence["prepared_text"].as_str()?)
    } else if result["status"] == "failed"
        && (action == "dictate" || original.is_some_and(|s| !s.trim().is_empty()))
    {
        // A spell check is only listed once it has a selection worth showing.
        ("failed", "")
    } else if result["status"] == "cancelled" {
        ("cancelled", "")
    } else if action == "dictate" && result["status"] == "interrupted" {
        ("interrupted", "")
    } else if action == "dictate" && result["status"] == "retried" {
        ("retried", result["output_text"].as_str()?.trim())
    } else if result["status"] == "completed" {
        let status = if result["delivery"]["paste_outcome"] == "Confirmed" {
            "confirmed"
        } else {
            "unverified"
        };
        (
            status,
            result["output_text"].as_str().filter(|s| !s.is_empty())?,
        )
    } else {
        return None;
    };
    let id = Uuid::parse_str(row["run_id"].as_str()?).ok()?;
    let failure = (outcome == "failed").then(|| {
        let error = result["error"].as_str().unwrap_or_default();
        match result["stage"].as_str() {
            Some("microphone") => crate::engine::microphone_message(error).to_owned(),
            Some("delivery") => "Duma couldn’t insert the text.".into(),
            _ if error.is_empty() && action == "spell_check" => "Spell check failed.".into(),
            _ if error.is_empty() => "Transcription failed.".into(),
            _ => error.to_owned(),
        }
    });
    // Each attempt has a separate run ID, but all retries share one WAV.
    let reused = run["audio"]["reused"]
        .as_str()
        .and_then(|s| Uuid::parse_str(s).ok());
    let recording_id = reused.unwrap_or(id);
    // Never use a path supplied by a log entry or the webview.
    let has_audio = action == "dictate"
        && (run["audio"]["saved"].is_string()
            || reused.is_some()
            || evidence["partial_audio_ms"].is_number())
        && paths
            .audio()
            .join(format!("{recording_id}.wav"))
            .symlink_metadata()
            .is_ok_and(|m| m.is_file());
    Some(HistoryItem {
        id,
        started_at: row["started_at"].as_str()?.to_owned(),
        action: action.to_owned(),
        original: original.map(str::to_owned),
        math_ranges: serde_json::from_value(evidence["math_ranges"].clone()).unwrap_or_default(),
        raw: false,
        polish: (action == "dictate" && !text.is_empty())
            .then(|| polish_label(&row))
            .flatten(),
        text: text.to_owned(),
        outcome: outcome.to_owned(),
        timings: timings(&row),
        duration_ms: evidence["partial_audio_ms"]
            .as_u64()
            .or_else(|| evidence["recording"]["duration_ms"].as_u64())
            .unwrap_or_default(),
        app: evidence["app"]["app_name"].as_str().map(str::to_owned),
        has_audio,
        recording_id,
        failure,
        feedback: fs::read(feedback_path(paths, id))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()),
    })
}

/// Newest first. Daily filenames sort chronologically and events append in order.
pub fn recent(paths: &Paths) -> io::Result<Vec<HistoryItem>> {
    list(paths, LIMIT)
}

pub(crate) fn find(paths: &Paths, id: Uuid) -> io::Result<Option<HistoryItem>> {
    Ok(read(paths, 1, Some(id))?.pop())
}

pub fn list(paths: &Paths, limit: usize) -> io::Result<Vec<HistoryItem>> {
    read(paths, limit.max(1), None)
}

fn read(paths: &Paths, limit: usize, wanted: Option<Uuid>) -> io::Result<Vec<HistoryItem>> {
    let mut logs = Vec::new();
    for entry in fs::read_dir(paths.logs())? {
        let entry = entry?;
        let name = entry.file_name();
        let date = name
            .to_str()
            .and_then(|s| s.strip_prefix("duma-")?.strip_suffix(".jsonl"));
        if date.is_some_and(|d| d.len() == "YYYY-MM-DD".len()) && entry.file_type()?.is_file() {
            logs.push(entry.path());
        }
    }
    logs.sort_unstable();
    let raw = raw_ids(paths)?;
    let mut history = Vec::new();
    for log in logs.into_iter().rev() {
        let bytes = fs::read(log)?;
        for line in bytes.rsplit(|b| *b == b'\n') {
            if let Some(mut item) = history_item(paths, line)
                // Cancelled selections are private, but lookup by run ID must
                // still block a late cloud result from becoming Paste last.
                && wanted.map_or(item.action == "dictate" || item.outcome != "cancelled", |id| id == item.id)
            {
                item.raw = item.action == "dictate" && raw.contains(&item.id.to_string());
                history.push(item);
                if history.len() == limit {
                    return Ok(history);
                }
            }
        }
    }
    Ok(history)
}

/// Allow playback only for a recording exposed by the history list.
pub fn audio(paths: &Paths, id: &str) -> io::Result<Vec<u8>> {
    let unavailable = || io::Error::new(io::ErrorKind::NotFound, "Recording unavailable");
    let id = Uuid::parse_str(id).map_err(|_| unavailable())?;
    recording(paths, id).map(|(_, bytes)| bytes)
}

pub(crate) fn recording(paths: &Paths, id: Uuid) -> io::Result<(HistoryItem, Vec<u8>)> {
    let item = find(paths, id)?
        .filter(|item| item.has_audio)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Recording unavailable"))?;
    let bytes = fs::read(paths.audio().join(format!("{}.wav", item.recording_id)))?;
    Ok((item, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn timing_details_skip_incomplete_or_reversed_stages() {
        let row = json!({"total_ms": 950, "timings": {
            "polish_sent": 10, "polish_done": 600, "paste_started": 900, "paste_finished": 899
        }});
        assert_eq!(timings(&row), [("AI edit", 590), ("Total", 950)]);
    }

    #[test]
    fn timings_keep_unconfirmed_pastes_and_server_overhead_distinct() {
        let row = json!({"timings":{"http_started": 7, "polish_done": 100, "press_to_paste_ms": 141},
            "evidence":{"server_timings":{"total_ms": 80, "provider_ms": 62}}});
        assert_eq!(
            timings(&row),
            [
                ("Press → paste sent", 141),
                ("HTTP round trip", 93),
                ("Outside handler", 13),
                ("OpenAI", 62),
            ]
        );
    }

    fn run(id: Uuid, text: &str) -> Value {
        json!({
            "event": "run_completed", "started_at": "2026-12-12T12:30:00Z", "run_id": id,
            "run": {"action": "dictate", "audio": {"saved": "/other/file.wav"},
                    "outcome": {"status": "completed", "output_text": text,
                                "delivery": {"paste_outcome": "Confirmed"}}},
            "evidence": {"recording": {"duration_ms": 2300},
                         "transcript": {"text": "hello"},
                         "app": {"app_name": "Notes", "window_title": "private"},
                         "field": {"text": "private"}}
        })
    }

    #[test]
    fn feedback_files_are_isolated_and_old_ratings_still_load() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        fs::write(
            paths.logs().join("duma-2026-12-12.jsonl"),
            run(id, "example").to_string(),
        )
        .unwrap();
        let run = id;
        let rating: Feedback = serde_json::from_str(r#"{"helpful":false,"note":"typo"}"#).unwrap();
        assert_eq!(rating.attachments, Vec::new());
        for name in ["../bad", "/", "a/b", ".", "..", ""] {
            assert!(attach(&paths, run, name, b"").is_err());
        }
        for bytes in [b"first", b"other"] {
            let id = attach(&paths, run, "é.png", bytes).unwrap();
            assert_eq!(
                fs::read(attachment_dir(&paths, run, id).join("é.png")).unwrap(),
                bytes
            );
            assert!(!attachment_dir(&paths, Uuid::now_v7(), id).exists());
        }
    }

    #[test]
    fn feedback_replaces_only_the_rating_and_bad_data_does_not_hide_history() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        let log = paths.logs().join("duma-2026-12-12.jsonl");
        let row = run(id, "private transcript").to_string();
        fs::write(&log, &row).unwrap();
        let mut feedback = Feedback {
            helpful: true,
            note: String::new(),
            attachments: vec![],
        };
        save_feedback(&paths, id, &feedback).unwrap();
        assert_eq!(
            recent(&paths).unwrap()[0].feedback.as_ref(),
            Some(&feedback)
        );
        feedback.helpful = false;
        save_feedback(&paths, id, &feedback).unwrap();
        assert_eq!(
            recent(&paths).unwrap()[0].feedback.as_ref(),
            Some(&feedback)
        );
        feedback.note = "Wrong spelling".into();
        save_feedback(&paths, id, &feedback).unwrap();
        assert_eq!(recent(&paths).unwrap()[0].feedback, Some(feedback));
        assert_eq!(
            fs::read_dir(paths.root.join("feedback")).unwrap().count(),
            1
        );
        assert_eq!(fs::read_to_string(log).unwrap(), row);
        let path = feedback_path(&paths, id);
        assert!(
            !fs::read_to_string(&path)
                .unwrap()
                .contains("private transcript")
        );
        fs::write(path, "{").unwrap();
        assert!(recent(&paths).unwrap()[0].feedback.is_none());
    }

    #[test]
    fn dictation_keeps_exact_output_and_cancelled_audio_but_omits_repeats() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        let other = Uuid::now_v7();
        let mut repeat = run(other, "private");
        repeat["run"]["action"] = json!("paste_last");
        let mut cancelled = run(other, "private");
        cancelled["run"]["outcome"]["status"] = json!("cancelled");
        let valid = run(id, " Hello!");
        let log = format!("{repeat}\n{valid}\n{cancelled}\n{{");
        fs::write(paths.logs().join("duma-2026-12-12.jsonl"), log).unwrap();
        fs::write(paths.audio().join(format!("{other}.wav")), b"other").unwrap();
        assert!(!recent(&paths).unwrap()[1].has_audio);
        assert!(audio(&paths, "../settings.json").is_err());
        assert_eq!(audio(&paths, &other.to_string()).unwrap(), b"other");
        fs::write(paths.audio().join(format!("{id}.wav")), b"voice").unwrap();
        let items = recent(&paths).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].outcome, "cancelled");
        assert_eq!(items[0].text, "");
        let items = &items[1..];
        assert_eq!(items[0].action, "dictate");
        assert_eq!(items[0].original.as_deref(), Some("hello"));
        assert_eq!(items[0].text, " Hello!");
        assert_eq!(items[0].outcome, "confirmed");
        assert_eq!(items[0].app.as_deref(), Some("Notes"));
        assert_eq!(items[0].duration_ms, 2300);
        assert!(!serde_json::to_string(&items).unwrap().contains("private"));
        assert_eq!(audio(&paths, &id.to_string()).unwrap(), b"voice");
    }

    #[test]
    fn missing_transcript_is_allowed_but_a_completed_paste_needs_output() {
        let paths = Paths {
            root: std::path::PathBuf::new(),
        };
        let mut row = run(Uuid::now_v7(), "Final.");
        row["evidence"] = Value::Null;
        row["run"]["audio"] = json!("skipped");
        let parse = |value: &Value| history_item(&paths, value.to_string().as_bytes());
        assert_eq!(parse(&row).unwrap().original, None);
        row["run"]["outcome"]["output_text"] = Value::Null;
        assert!(parse(&row).is_none());
        row["run"]["outcome"] = json!("unchanged");
        assert!(parse(&row).is_none());
    }

    #[test]
    fn spell_checks_use_only_the_selected_text_and_never_have_audio() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        fs::write(paths.audio().join(format!("{id}.wav")), b"other").unwrap();
        let mut spell = run(id, " The package.\n");
        spell["run"]["action"] = json!("spell_check");
        spell["run"]["outcome"]["delivery"]["paste_outcome"] = json!("Unverified");
        spell["evidence"]["field_context"] = json!("private");
        let parse = |row: &Value| history_item(&paths, row.to_string().as_bytes()).unwrap();
        let old = parse(&spell);
        assert_eq!(old.action, "spell_check");
        assert_eq!(old.original, None);
        assert_eq!(old.text, " The package.\n");
        assert_eq!(old.outcome, "unverified");
        assert!(!old.has_audio);

        spell["evidence"]["spell_input"] = json!(" Teh package.\n");
        let corrected = parse(&spell);
        assert_eq!(corrected.original.as_deref(), Some(" Teh package.\n"));
        assert_eq!(corrected.text, old.text);

        spell["run"]["outcome"] = json!("unchanged");
        spell["evidence"]["spell_input"] = json!(" Good.\n");
        let unchanged = parse(&spell);
        assert_eq!(unchanged.outcome, "unchanged");
        assert_eq!(unchanged.text, " Good.\n");
        spell["evidence"]["spell_input"] = Value::Null;
        let missing = parse(&spell);
        assert_eq!(missing.original, None);
        assert_eq!(missing.text, "");
    }

    #[test]
    fn failed_spell_checks_need_a_captured_selection() {
        let paths = Paths {
            root: std::path::PathBuf::new(),
        };
        let mut row = run(Uuid::now_v7(), "unused");
        row["run"] = json!({"action": "spell_check", "outcome":
            {"status": "failed", "stage": "spell_check", "error": "Spell check timed out."}});
        let parse = |row: &Value| history_item(&paths, row.to_string().as_bytes());
        for input in [Value::Null, json!(""), json!(" \n")] {
            row["evidence"] = json!({"spell_input": input});
            assert!(parse(&row).is_none());
        }
        row["evidence"] = json!({"spell_input": " Teh.\n"});
        let item = parse(&row).unwrap();
        assert_eq!(item.outcome, "failed");
        assert_eq!(item.original.as_deref(), Some(" Teh.\n"));
        assert_eq!(item.text, "");
        assert_eq!(item.failure.as_deref(), Some("Spell check timed out."));
        assert!(!item.has_audio);
    }

    #[test]
    fn newest_first_across_days_with_a_limit() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let rows: Vec<_> = (0..=LIMIT)
            .map(|i| run(Uuid::now_v7(), &i.to_string()).to_string())
            .collect();
        fs::write(
            paths.logs().join("duma-2026-12-12.jsonl"),
            rows[..LIMIT].join("\n"),
        )
        .unwrap();
        fs::write(paths.logs().join("duma-2026-12-13.jsonl"), &rows[LIMIT]).unwrap();
        let items = recent(&paths).unwrap();
        assert_eq!(items.len(), LIMIT);
        assert_eq!(items[0].text, LIMIT.to_string());
        assert_eq!(items[LIMIT - 1].text, "1");
        let older = list(&paths, LIMIT + 1).unwrap();
        assert_eq!(older.len(), LIMIT + 1);
        let id = older[LIMIT].id;
        fs::write(paths.audio().join(format!("{id}.wav")), b"older").unwrap();
        assert_eq!(audio(&paths, &id.to_string()).unwrap(), b"older");
    }
}
