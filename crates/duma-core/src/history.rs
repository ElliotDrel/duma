//! Local dictation and spell check history with feedback stored separately by run ID.

use std::{collections::HashMap, fs, io, io::Write, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::backend::Latest;
use crate::engine::RetryMode;
use crate::paths::Paths;

const LIMIT: usize = 100;

pub(crate) mod sync;
mod versions;
pub(crate) use versions::preferred;
pub use versions::{Version, set_version};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Feedback {
    /// Which immutable combination the writer was looking at, independent of Paste last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<usize>,
    pub helpful: bool,
    pub note: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Attachment {
    pub id: Uuid,
    pub name: String,
}

// Choices and replica rows share a file. Install the whole schema in one
// commit, including upgrades from profiles that only have raw preferences.
fn open(paths: &Paths) -> rusqlite::Result<rusqlite::Connection> {
    let db = rusqlite::Connection::open(paths.root.join("history.sqlite3"))?;
    if db.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? == 0 {
        db.execute_batch(
            "BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS raw_dictations (id TEXT PRIMARY KEY);
        CREATE TABLE IF NOT EXISTS choices (root TEXT PRIMARY KEY, run TEXT NOT NULL, edits INTEGER NOT NULL, revision TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS writing (
        kind TEXT, id TEXT, revision TEXT NOT NULL, data TEXT, dirty INTEGER NOT NULL,
        PRIMARY KEY(kind,id));
        CREATE INDEX IF NOT EXISTS waiting ON writing(dirty,kind);
        CREATE TABLE IF NOT EXISTS drafts(id TEXT PRIMARY KEY,data TEXT NOT NULL,submitted INTEGER DEFAULT 0);
        CREATE TABLE IF NOT EXISTS offsets(file TEXT PRIMARY KEY, pos INTEGER NOT NULL);
        PRAGMA user_version = 1;
        COMMIT;",
        )?;
    }
    Ok(db)
}

pub fn require_run(paths: &Paths, id: Uuid) -> io::Result<HistoryItem> {
    find(paths, id)?.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Result unavailable"))
}

pub fn attachment(paths: &Paths, run: Uuid, id: Uuid) -> io::Result<PathBuf> {
    let dir = attachment_dir(paths, run, id);
    let mut entries = attachment_files(&dir)?;
    let file = entries
        .next()
        .ok_or_else(|| io::Error::other("Missing file"))??;
    if !file.file_type()?.is_file() || entries.next().is_some() {
        return Err(io::Error::other("Invalid attachment"));
    }
    Ok(file.path())
}

fn desktop_index(name: &std::ffi::OsStr) -> bool {
    name == ".DS_Store" || name == "Thumbs.db"
}

fn attachment_files(
    dir: &std::path::Path,
) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    // Finder and Explorer can add thumbnails after a file has been saved.
    Ok(fs::read_dir(dir)?
        .filter(|entry| !entry.as_ref().is_ok_and(|e| desktop_index(&e.file_name()))))
}

fn named_attachment(paths: &Paths, run: Uuid, file: &Attachment) -> io::Result<PathBuf> {
    let path = attachment(paths, run, file.id)?;
    if path.file_name().and_then(|n| n.to_str()) != Some(file.name.as_str()) {
        return Err(io::Error::other("Invalid attachment"));
    }
    Ok(path)
}

/// Isolate files by run and attachment. The original name is never a path.
pub fn attach(
    paths: &Paths,
    run: Uuid,
    version: Option<usize>,
    name: &str,
    bytes: &[u8],
) -> io::Result<Uuid> {
    let item = require_run(paths, run)?;
    protect_draft(&item, rated_version(&item, version)?)?;
    if desktop_index(name.as_ref())
        || std::path::Path::new(name)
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
        named_attachment(paths, id, file)?;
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

#[derive(Debug, PartialEq, Eq)]
enum PasteSource {
    Synced,
    Local,
    Private,
    ServerAfterTimeout,
}

// A retry has no live field. Inherit the source's History sync policy.
fn private_source(evidence: &Value) -> bool {
    evidence["target"]["secure"] == true
        || evidence["target_at_paste"]["secure"] == true
        || evidence["field"]["is_secure"] == true
        || evidence["excluded"] == true
}

fn paste_source(outcome: &str, stage: &Value, evidence: &Value) -> PasteSource {
    // A model request may finish after a client timeout. Never resurrect
    // failed delivery (including secure fields) or an unselected retry.
    if private_source(evidence) {
        PasteSource::Private
    } else if outcome == "failed"
        && evidence["source_run_id"].is_null()
        && matches!(stage.as_str(), Some("polish" | "spell_check"))
    {
        PasteSource::ServerAfterTimeout
    } else {
        PasteSource::Local
    }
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
    pub can_choose_retry: bool,
    pub text_retry: Option<RetryMode>,
    #[serde(skip)]
    paste_source: PasteSource,
    pub source_run_id: Option<Uuid>,
    pub(crate) root: Uuid,
    pub stages: Vec<String>,
    pub variants: Vec<Option<String>>,
    pub selected: Option<usize>,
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
    pub draft: Option<Feedback>,
}

impl HistoryItem {
    pub(crate) fn excluded_from_sync(&self) -> bool {
        self.paste_source == PasteSource::Private
    }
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

fn failure_message(action: &str, outcome: &str, result: &Value) -> Option<String> {
    (outcome == "failed").then(|| {
        let error = result["error"].as_str().unwrap_or_default();
        match result["stage"].as_str() {
            Some("microphone") => crate::engine::microphone_message(error).to_owned(),
            Some("delivery") => "Duma couldn’t insert the text.".into(),
            Some("polish") if error.is_empty() => "AI polish failed.".into(),
            _ if error.is_empty() && action == "spell_check" => "Spell check failed.".into(),
            _ if error.is_empty() => "Transcription failed.".into(),
            _ => error.to_owned(),
        }
    })
}

fn linked_run(evidence: &Value, key: &str) -> Option<Uuid> {
    Uuid::parse_str(evidence[key].as_str()?).ok()
}

fn prior_feedback(paths: &Paths, id: Uuid) -> Option<Feedback> {
    serde_json::from_slice(&fs::read(feedback_path(paths, id)).ok()?).ok()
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

fn recording_info(paths: &Paths, row: &Value, id: Uuid) -> (Uuid, bool) {
    let run = &row["run"];
    // Each attempt has a separate run ID, but all retries share one WAV.
    let reused = linked_run(&run["audio"], "reused");
    let recording_id = reused.unwrap_or(id);
    // Never use a path supplied by a log entry or the webview.
    let has_audio = run["action"] == "dictate"
        && (run["audio"]["saved"].is_string()
            || reused.is_some()
            || row["evidence"]["partial_audio_ms"].is_number())
        && paths
            .audio()
            .join(format!("{recording_id}.wav"))
            .symlink_metadata()
            .is_ok_and(|m| m.is_file());
    (recording_id, has_audio)
}

#[derive(Clone, Copy)]
enum Origin {
    Local,
    Synced,
}

fn complete_transcript(result: &Value, transcript: &Value, origin: Origin) -> bool {
    if result["stage"] == "transcription" || !transcript["error"].is_null() {
        return false;
    }
    // Local cancellations retain any transcription error. Older sync payloads
    // stripped that evidence, so only the originating device can vouch for them.
    if !transcript["complete"].is_null() {
        return transcript["complete"] == true;
    }
    match result["status"].as_str() {
        Some("interrupted") => false,
        Some("cancelled") => matches!(origin, Origin::Local),
        _ => true,
    }
}

// Both the command and its button use the same input policy. A failed
// transcription can include incomplete speech, unlike a failed cleanup.
fn text_retry(
    action: &str,
    input: Option<&str>,
    result: &Value,
    evidence: &Value,
    origin: Origin,
) -> Option<RetryMode> {
    if input.is_some_and(|s| s.trim().is_empty() || s.chars().count() > 20_000) {
        return None;
    }
    match action {
        "dictate"
            if input.is_some() && complete_transcript(result, &evidence["transcript"], origin) =>
        {
            Some(RetryMode::Polish)
        }
        // The signed-in service may hold the exact selection for older checks.
        "spell_check" if result["status"] != "cancelled" => Some(RetryMode::SpellCheck),
        _ => None,
    }
}

fn output<'a>(
    action: &str,
    result: &'a Value,
    evidence: &'a Value,
    original: Option<&'a str>,
) -> Option<(&'static str, &'a str)> {
    Some(if action != "dictate" && result == "unchanged" {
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
    } else if matches!(action, "dictate" | "spell_check") && result["status"] == "retried" {
        (
            "retried",
            result["output_text"]
                .as_str()
                .filter(|s| !s.trim().is_empty())?,
        )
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
    })
}

fn history_item(paths: &Paths, line: &[u8], origin: Origin) -> Option<HistoryItem> {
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
    let (outcome, text) = output(action, result, evidence, original)?;
    let id = Uuid::parse_str(row["run_id"].as_str()?).ok()?;
    let failure = failure_message(action, outcome, result);
    let (recording_id, has_audio) = recording_info(paths, &row, id);
    let source_run_id = linked_run(evidence, "source_run_id");
    let root = linked_run(evidence, "root_run_id")
        .or(source_run_id)
        .unwrap_or(id);
    let (stages, variants) = versions::variants(original, text, evidence);
    Some(HistoryItem {
        can_choose_retry: evidence["can_choose_retry"] == true,
        text_retry: text_retry(action, original, result, evidence, origin),
        paste_source: match origin {
            Origin::Synced => PasteSource::Synced,
            Origin::Local => paste_source(outcome, &result["stage"], evidence),
        },
        source_run_id,
        root,
        stages,
        variants,
        selected: None,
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
        draft: None,
        feedback: prior_feedback(paths, id),
    })
}

/// Newest first. Daily filenames sort chronologically and events append in order.
pub fn recent(paths: &Paths) -> io::Result<Vec<HistoryItem>> {
    list(paths, LIMIT)
}

pub(crate) fn find(paths: &Paths, id: Uuid) -> io::Result<Option<HistoryItem>> {
    Ok(read(paths, 1, Some(id), |_| true)?.pop())
}

pub(crate) fn local_paste(paths: &Paths, id: Uuid) -> io::Result<Option<HistoryItem>> {
    Ok(find(paths, id)?.filter(|item| item.paste_source != PasteSource::ServerAfterTimeout))
}

/// Only a previously eligible, in-memory result can survive a log read failure.
/// Never substitute the cached final text for a version the writer selected.
pub(crate) fn cached_paste(
    paths: &Paths,
    id: Uuid,
    latest: Latest,
) -> io::Result<Option<HistoryItem>> {
    match local_paste(paths, id) {
        Err(_)
            if latest == Latest::Dictation
                || !versions::choices(paths)?.contains_key(&id.to_string()) =>
        {
            Ok(None)
        }
        result => result,
    }
}

pub fn list(paths: &Paths, limit: usize) -> io::Result<Vec<HistoryItem>> {
    // Count only displayable rows. Exact lookups still need the original record.
    read(paths, limit.max(1), None, |item| {
        (item.action == "dictate" || item.outcome != "cancelled")
            && OffsetDateTime::parse(&item.started_at, &Rfc3339).is_ok()
    })
}

/// Sync can move an open row beyond the page since the webview last read it.
/// Check exact IDs in this profile without loading ratings or version preferences.
pub(crate) fn missing_selections(paths: &Paths, ids: Vec<Uuid>) -> io::Result<Vec<Uuid>> {
    let mut wanted: std::collections::HashSet<_> = ids.into_iter().collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }
    let mut rows = read_local(paths, wanted.len(), None, &|item| wanted.contains(&item.id))?;
    for row in &rows {
        wanted.remove(&row.id);
    }
    if !wanted.is_empty() {
        sync::remote(paths, None, |line| {
            if let Some(item) = history_item(paths, line, Origin::Synced)
                && wanted.remove(&item.id)
                && !crate::engine::unresolved(paths, item.id)
            {
                rows.push(item);
            }
            !wanted.is_empty()
        })
        .map_err(io::Error::other)?;
    }
    Ok(rows
        .into_iter()
        .filter(|item| {
            item.action == "spell_check"
                && item.outcome != "cancelled"
                && !item.excluded_from_sync()
                && item.original.is_none()
        })
        .map(|item| item.id)
        .collect())
}

/// A late provider answer needs evidence from this device, not a replicated failure.
pub(crate) fn local_model_failure(paths: &Paths, latest: Latest) -> io::Result<Option<Uuid>> {
    Ok(read_local(paths, 1, None, &|item| {
        latest != Latest::Dictation || item.action == "dictate"
    })?
    .pop()
    .filter(|item| item.paste_source == PasteSource::ServerAfterTimeout)
    .map(|i| i.id))
}

pub(crate) fn latest(paths: &Paths, latest: Latest) -> io::Result<Option<HistoryItem>> {
    Ok(read(paths, 1, None, |item| paste_candidate(item, latest))?.pop())
}

fn paste_candidate(item: &HistoryItem, latest: Latest) -> bool {
    item.eligible()
        && (latest != Latest::Dictation || (item.action == "dictate" && item.original.is_some()))
        && (item.paste_source != PasteSource::Synced
            || item.source_run_id.is_none()
                && (item.action != "dictate"
                    || item.original.as_ref().is_some_and(|s| !s.trim().is_empty())))
}

/// Sync can commit while a warm shortcut is waiting for the server. Only look
/// above local work, stopping as soon as the descending replica reaches it.
pub(crate) fn synced_paste(
    paths: &Paths,
    latest: Latest,
    current: Uuid,
    started: Uuid,
) -> io::Result<Option<HistoryItem>> {
    let mut found = None;
    sync::remote(paths, None, |line| {
        let Some(item) = history_item(paths, line, Origin::Synced) else {
            return true;
        };
        if item.id <= started || item.id < current {
            return false;
        }
        if paste_candidate(&item, latest) && !crate::engine::unresolved(paths, item.id) {
            found = Some(item);
            return false;
        }
        true
    })
    .map_err(io::Error::other)?;
    if let Some(item) = &mut found {
        item.select(&versions::choices(paths)?);
    }
    Ok(found)
}

fn read_local(
    paths: &Paths,
    limit: usize,
    wanted: Option<Uuid>,
    include: &impl Fn(&HistoryItem) -> bool,
) -> io::Result<Vec<HistoryItem>> {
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
    let needle = wanted.map(|id| id.to_string());
    let mut history = Vec::new();
    'local: for log in logs.into_iter().rev() {
        let bytes = fs::read(log)?;
        for line in bytes.rsplit(|b| *b == b'\n') {
            if needle
                .as_ref()
                .is_some_and(|id| !std::str::from_utf8(line).is_ok_and(|s| s.contains(id)))
            {
                continue;
            }
            if let Some(item) = history_item(paths, line, Origin::Local)
                && wanted.is_none_or(|id| id == item.id)
                && include(&item)
            {
                history.push(item);
                if history.len() == limit {
                    break 'local;
                }
            }
        }
    }
    Ok(history)
}

fn read(
    paths: &Paths,
    limit: usize,
    wanted: Option<Uuid>,
    include: impl Fn(&HistoryItem) -> bool,
) -> io::Result<Vec<HistoryItem>> {
    let mut history = read_local(paths, limit, wanted, &include)?;
    let choices = versions::choices(paths)?;
    for item in &mut history {
        item.select(&choices);
    }
    let mut remote = 0;
    sync::remote(paths, wanted, |line| {
        if let Some(mut item) = history_item(paths, line, Origin::Synced)
            && wanted.is_none_or(|id| id == item.id)
            && !history.iter().any(|local| local.id == item.id)
            && !crate::engine::unresolved(paths, item.id)
            && include(&item)
        {
            item.select(&choices);
            history.push(item);
            remote += 1;
        }
        remote < limit
    })
    .map_err(io::Error::other)?;
    if remote > 0 {
        history.sort_by_key(|item| std::cmp::Reverse(item.id));
        history.truncate(limit);
    }
    sync::ratings(paths, &mut history).map_err(io::Error::other)?;
    Ok(history)
}

pub fn discard_draft(
    paths: &Paths,
    id: Uuid,
    expected: Option<&Feedback>,
) -> io::Result<Option<Feedback>> {
    let mut expected = expected.cloned();
    if let Some(draft) = &mut expected {
        let item = require_run(paths, id)?;
        // New pill drafts acquire their exact final mask on the native side.
        if draft.version.is_none() && item.draft.as_ref().is_some_and(|f| f.version.is_some()) {
            draft.version = rated_version(&item, None)?;
        }
    }
    sync::discard(paths, id, expected.as_ref()).map_err(io::Error::other)
}

pub fn backup_feedback(paths: &Paths, id: Uuid, feedback: &Feedback) -> io::Result<()> {
    let item = require_run(paths, id)?;
    let mut draft = feedback.clone();
    draft.version = rated_version(&item, feedback.version)?;
    protect_draft(&item, draft.version)?;
    sync::backup(paths, id, &draft).map_err(io::Error::other)
}

fn protect_draft(item: &HistoryItem, version: Option<usize>) -> io::Result<()> {
    if let Some(draft) = &item.draft
        && rated_version(item, draft.version)? != version
    {
        return Err(io::Error::other(
            "Finish the draft on its original version first.",
        ));
    }
    Ok(())
}

// The pill rates the delivered text. Never infer its target from the current
// History preference, which another window or device can change mid-note.
fn rated_version(item: &HistoryItem, preview: Option<usize>) -> io::Result<Option<usize>> {
    let mask = preview.or_else(|| item.variants.len().checked_sub(1));
    if mask.is_some_and(|i| item.variant(i).is_none_or(|text| text.trim().is_empty())) {
        return Err(io::Error::other("Rated version unavailable"));
    }
    Ok(mask)
}

#[derive(Debug, Clone, Copy)]
pub enum Submission {
    Rating,
    Note,
}

#[derive(Debug)]
pub enum FeedbackSave {
    Saved(Feedback),
    ConfirmReplacement(Feedback),
}

pub fn submit_feedback(
    paths: &Paths,
    id: Uuid,
    feedback: &Feedback,
    purpose: Submission,
    expected: Option<&Feedback>,
) -> io::Result<FeedbackSave> {
    let item = require_run(paths, id)?;
    let version = rated_version(&item, feedback.version)?;
    if matches!(purpose, Submission::Note) {
        protect_draft(&item, version)?;
    }
    let feedback = &Feedback {
        version,
        ..feedback.clone()
    };
    let committed = sync::submitted(paths, id).map_err(io::Error::other)?;
    // Older clients backed up unfinished notes to the same file as votes.
    let legacy = if committed.is_none() {
        item.feedback.as_ref()
    } else {
        None
    };
    // One revision per run. A stale editor or a different preview must not
    // silently erase an existing correction, even when it has only files.
    if let Some(previous) = committed.as_ref().or(legacy)
        && (!previous.note.is_empty() || !previous.attachments.is_empty())
        && (previous.version != version || matches!(purpose, Submission::Note))
        && Some(previous) != expected
    {
        return Ok(FeedbackSave::ConfirmReplacement(previous.clone()));
    }
    let mut prior = committed
        .as_ref()
        .filter(|rating| rating.version == version)
        .cloned()
        .unwrap_or(Feedback {
            version,
            helpful: feedback.helpful,
            note: String::new(),
            attachments: vec![],
        });
    prior.helpful = feedback.helpful;
    let submitted = if matches!(purpose, Submission::Rating) {
        &prior
    } else {
        feedback
    };
    for file in &submitted.attachments {
        named_attachment(paths, id, file)?;
    }
    let draft = if !matches!(purpose, Submission::Rating) {
        None
    } else if submitted != feedback
        && (!feedback.note.is_empty() || !feedback.attachments.is_empty())
    {
        protect_draft(&item, version)?;
        Some(feedback)
    } else {
        item.draft
            .as_ref()
            .or(legacy)
            .filter(|f| !f.note.is_empty() || !f.attachments.is_empty())
    };
    sync::submit(paths, id, submitted, draft, purpose, committed.as_ref())
        .map_err(io::Error::other)?;
    Ok(FeedbackSave::Saved(submitted.clone()))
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
    fn upgrade_preserves_raw_choices_and_subsequent_reads_need_no_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        let legacy = rusqlite::Connection::open(paths.root.join("history.sqlite3")).unwrap();
        legacy
            .execute_batch(
                "CREATE TABLE raw_dictations (id TEXT PRIMARY KEY);
            INSERT INTO raw_dictations VALUES ('legacy');",
            )
            .unwrap();
        let saved = versions::choices(&paths).unwrap();
        assert_eq!(saved["legacy"].1, Some(0));
        // Simulate a sync writer. Reopening a migrated database remains read-only.
        legacy
            .execute_batch("BEGIN IMMEDIATE; DELETE FROM writing;")
            .unwrap();
        assert_eq!(versions::choices(&paths).unwrap(), saved);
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
        for name in [
            "../bad",
            "/",
            "a/b",
            ".",
            "..",
            "",
            ".DS_Store",
            "Thumbs.db",
        ] {
            assert!(attach(&paths, run, None, name, b"").is_err());
        }
        for bytes in [b"first", b"other"] {
            let id = attach(&paths, run, None, "é.png", bytes).unwrap();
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
            version: None,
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
        let parse =
            |value: &Value| history_item(&paths, value.to_string().as_bytes(), Origin::Local);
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
        let parse =
            |row: &Value| history_item(&paths, row.to_string().as_bytes(), Origin::Local).unwrap();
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
        let parse = |row: &Value| history_item(&paths, row.to_string().as_bytes(), Origin::Local);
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
    fn lookup_includes_synced_spell_checks_but_respects_local_exclusions() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let synced = Uuid::now_v7();
        let excluded = Uuid::now_v7();
        let mut rows = vec![];
        for id in [synced, excluded] {
            let mut row = run(id, "The package.");
            row["run"]["action"] = json!("spell_check");
            row["run"]["audio"] = Value::Null;
            rows.push(json!({"kind":"run","id":id,"revision":id,"seq":1,"data":row}));
            if id == excluded {
                row["evidence"]["excluded"] = json!(true);
                crate::log::append(&paths.logs().join("duma-2026-12-12.jsonl"), &row).unwrap();
            }
        }
        sync::cache_latest(&paths, rows).unwrap();
        assert_eq!(
            missing_selections(&paths, vec![synced, excluded]).unwrap(),
            [synced]
        );
    }

    #[test]
    fn invalid_dates_do_not_take_a_page_slot_or_signal_an_older_page() {
        for synced in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let paths = Paths {
                root: dir.path().into(),
            };
            paths.ensure().unwrap();
            let add = |id: Uuid, date: &str| {
                let row = json!({"event":"run_completed","run_id":id,"started_at":date,
                    "run":{"action":"dictate","outcome":{"status":"completed","output_text":"Result."}},
                    "evidence":{"transcript":{"text":"result"}}});
                if synced {
                    sync::cache_latest(
                        &paths,
                        vec![json!({
                            "kind":"run","id":id,"revision":id,"seq":1,"data":row
                        })],
                    )
                    .unwrap();
                } else {
                    crate::log::append(&paths.logs().join("duma-2026-12-12.jsonl"), &row).unwrap();
                }
            };
            let bad = Uuid::now_v7();
            add(bad, "");
            let first = Uuid::now_v7();
            add(first, "2026-12-12T12:30:00-05:00");
            assert_eq!(list(&paths, 2).unwrap().len(), 1);
            assert_eq!(require_run(&paths, bad).unwrap().id, bad);
            add(Uuid::now_v7(), "not a date");
            let last = Uuid::now_v7();
            add(last, "2026-12-12T17:31:00.125Z");
            let rows = list(&paths, 2).unwrap();
            assert_eq!([rows[0].id, rows[1].id], [last, first]);
        }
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
