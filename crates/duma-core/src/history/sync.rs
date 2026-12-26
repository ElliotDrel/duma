//! Account-scoped text replication. No provider requests, clipboard or audio access.
use super::{Feedback, versions};
use crate::dictionary::Dictionary;
use crate::{
    backend::{Backend, Error, Session},
    paths::{Channel, Paths},
    settings::Settings,
};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use uuid::Uuid;

mod files;
mod projection;
#[cfg(test)]
mod tests;

#[derive(Default)]
pub(crate) struct Signal {
    pub(crate) wake: Notify,
    pub(crate) demand: AtomicUsize,
    pub(crate) changed: Notify,
    pub(crate) failed: AtomicBool,
}

#[derive(Debug, Deserialize, Serialize)]
struct Row {
    kind: String,
    id: Uuid,
    revision: Uuid,
    data: Value,
    #[serde(default)]
    seq: i64,
}

fn open(paths: &Paths) -> Result<Connection> {
    let db = versions::preferences(paths)?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS writing (
        kind TEXT, id TEXT, revision TEXT NOT NULL, data TEXT, dirty INTEGER NOT NULL,
        PRIMARY KEY(kind,id));
        CREATE INDEX IF NOT EXISTS waiting ON writing(dirty,kind);
        CREATE TABLE IF NOT EXISTS drafts(id TEXT PRIMARY KEY,data TEXT NOT NULL,submitted INTEGER DEFAULT 0);
        CREATE TABLE IF NOT EXISTS offsets(file TEXT PRIMARY KEY, pos INTEGER NOT NULL);",
    )?;
    Ok(db)
}

fn stage(db: &Connection, kind: &str, id: Uuid, revision: Uuid, data: &Value) -> Result<()> {
    db.execute(
        "INSERT INTO writing VALUES(?1,?2,?3,?4,1)
        ON CONFLICT(kind,id) DO UPDATE SET revision=excluded.revision,data=excluded.data,dirty=1
        WHERE excluded.revision>writing.revision",
        params![kind, id.to_string(), revision.to_string(), data.to_string()],
    )?;
    Ok(())
}

pub(super) fn submitted(paths: &Paths, id: Uuid) -> Result<Option<Feedback>> {
    submitted_in(&open(paths)?, id)
}

// The existing wire format carries the version alongside the feedback object.
const READ_RATING: &str =
    "SELECT json_set(json_extract(data,'$.feedback'),'$.version',json_extract(data,'$.version'))
    FROM writing WHERE kind='feedback' AND id=?1";

fn submitted_in(db: &Connection, id: Uuid) -> Result<Option<Feedback>> {
    let previous: Option<String> = db
        .query_row(READ_RATING, [id.to_string()], |r| r.get(0))
        .optional()?;
    Ok(previous
        .map(|text| serde_json::from_str(&text))
        .transpose()?)
}

pub(super) fn discard(
    paths: &Paths,
    id: Uuid,
    expected: Option<&Feedback>,
) -> Result<Option<Feedback>> {
    let mut db = open(paths)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let stored: Option<String> = tx
        .query_row(
            "SELECT data FROM drafts WHERE id=?1 AND submitted=0",
            [id.to_string()],
            |r| r.get(0),
        )
        .optional()?;
    let draft: Option<Feedback> = stored.map(|s| serde_json::from_str(&s)).transpose()?;
    ensure!(
        draft.as_ref() == expected,
        "The draft changed in another window. Reopen History."
    );
    let legacy = super::prior_feedback(paths, id);
    let committed = submitted_in(&tx, id)?;
    if draft.is_some() {
        tx.execute(
            "DELETE FROM drafts WHERE id=?1 AND submitted=0",
            [id.to_string()],
        )?;
    }
    tx.commit()?;
    if let Some(draft) = draft {
        for file in draft.attachments {
            if committed
                .iter()
                .chain(legacy.iter())
                .any(|f| f.attachments.iter().any(|saved| saved.id == file.id))
            {
                continue;
            }
            // Remove only the exact file owned by this discarded local backup.
            if let Ok(path) = super::attachment(paths, id, file.id)
                && path.file_name().and_then(|n| n.to_str()) == Some(file.name.as_str())
                && fs::remove_file(path).is_ok()
            {
                let _ = fs::remove_dir(super::attachment_dir(paths, id, file.id));
            }
        }
    }
    Ok(committed.or(legacy))
}

pub(super) fn backup(paths: &Paths, id: Uuid, feedback: &Feedback) -> Result<()> {
    backup_in(&open(paths)?, id, feedback)
}

fn backup_in(db: &Connection, id: Uuid, feedback: &Feedback) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO drafts(id,data) VALUES(?1,?2)",
        params![id.to_string(), serde_json::to_string(feedback)?],
    )?;
    Ok(())
}

pub(super) fn submit(
    paths: &Paths,
    id: Uuid,
    feedback: &Feedback,
    draft: Option<&Feedback>,
    purpose: super::Submission,
    previous: Option<&Feedback>,
) -> Result<()> {
    let mut vote = feedback.clone();
    let version = vote.version.take();
    let data = json!({"feedback":vote,"version":version});
    // Leave room for Base64, JSON escaping and the request envelope.
    ensure!(
        data.to_string().len() <= 1024 * 1024,
        "Feedback exceeds 1 MiB. Shorten the note, remove attachments or keep it local."
    );
    let mut db = open(paths)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    ensure!(
        submitted_in(&tx, id)?.as_ref() == previous,
        "Feedback changed during this save. Try again."
    );
    stage(&tx, "feedback", id, Uuid::now_v7(), &data)?;
    if let Some(draft) = draft {
        backup_in(&tx, id, draft)?;
    }
    if matches!(purpose, super::Submission::Note) {
        tx.execute(
            "UPDATE drafts SET submitted=1 WHERE id=?1",
            [id.to_string()],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn settings(
    paths: &Paths,
    old: &Settings,
    new: &Settings,
    save: impl FnOnce() -> Result<()>,
    rollback: impl FnOnce() -> Result<()>,
) -> Result<bool> {
    let fields = [
        (1, old.math_dictation, new.math_dictation),
        (2, old.math_spell_check, new.math_spell_check),
    ];
    if fields.iter().all(|(_, before, after)| before == after) {
        save()?;
        return Ok(false);
    }
    let mut db = open(paths)?;
    let tx = db.transaction()?;
    for (id, before, after) in fields {
        if before != after {
            stage(
                &tx,
                "setting",
                Uuid::from_u128(id),
                Uuid::now_v7(),
                &json!({"enabled":after}),
            )?;
        }
    }
    save()?;
    if let Err(error) = tx.commit() {
        rollback()?;
        return Err(error.into());
    }
    Ok(true)
}

pub(crate) fn restore(paths: &Paths, current: &mut Settings) -> Result<()> {
    let mut db = open(paths)?;
    let tx = db.transaction()?;
    // Publish both values from a single snapshot, or leave both unchanged.
    let mut settings = [current.math_dictation, current.math_spell_check];
    for (id, field) in [1, 2].into_iter().zip(&mut settings) {
        if let Some(value) = tx
            .query_row(
                "SELECT json_extract(data,'$.enabled') FROM writing WHERE kind='setting' AND id=?1",
                [Uuid::from_u128(id).to_string()],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
        {
            *field = value;
        }
    }
    [current.math_dictation, current.math_spell_check] = settings;
    Ok(())
}

pub(super) fn remote(
    paths: &Paths,
    wanted: Option<Uuid>,
    mut visit: impl FnMut(&[u8]) -> bool,
) -> Result<()> {
    if !paths.root.join("history.sqlite3").try_exists()? {
        return Ok(());
    }
    let db = open(paths)?;
    let mut q = db.prepare(
        "SELECT data FROM writing WHERE kind='run' AND dirty=0 AND data IS NOT NULL
        AND (?1 IS NULL OR id=?1) ORDER BY id DESC",
    )?;
    let mut rows = q.query([wanted.map(|id| id.to_string())])?;
    while let Some(row) = rows.next()? {
        if !visit(row.get_ref(0)?.as_bytes()?) {
            break;
        }
    }
    Ok(())
}

pub(super) fn ratings(paths: &Paths, items: &mut [super::HistoryItem]) -> Result<()> {
    if items.is_empty() || !paths.root.join("history.sqlite3").try_exists()? {
        return Ok(());
    }
    let db = open(paths)?;
    let mut q = db.prepare(READ_RATING)?;
    let mut drafts = db.prepare("SELECT data FROM drafts WHERE id=?1 AND submitted=0")?;
    for item in items {
        if let Some(text) = drafts
            .query_row([item.id.to_string()], |r| r.get::<_, String>(0))
            .optional()?
        {
            item.draft = Some(serde_json::from_str(&text)?);
        }
        if let Some(text) = q
            .query_row([item.id.to_string()], |r| r.get::<_, String>(0))
            .optional()?
        {
            item.feedback = Some(serde_json::from_str(&text)?);
        }
    }
    Ok(())
}

// Only skip the exact failed revision during this account's current exchange.
// It stays dirty across restarts and can be repaired or superseded at any time.
type Deferred = HashSet<(String, String, String)>;

// PostgreSQL jsonb cannot represent NUL, even as an escaped JSON string.
fn contains_nul(data: &Value) -> bool {
    match data {
        Value::String(text) => text.contains('\0'),
        Value::Array(items) => items.iter().any(contains_nul),
        Value::Object(fields) => fields
            .iter()
            .any(|(k, v)| k.contains('\0') || contains_nul(v)),
        _ => false,
    }
}

fn pending(paths: &Paths, mut deferred: Deferred) -> Result<(i64, Vec<Row>, Deferred)> {
    let mut db = open(paths)?;
    projection::scan(paths, &mut db)?;
    let changes = Dictionary::sync_changes(&paths.root)?;
    if !changes.is_empty() {
        let tx = db.transaction()?;
        for (id, revision, entry) in changes {
            stage(&tx, "dictionary", id, revision, &json!({"entry":entry}))?;
        }
        tx.commit()?;
    }
    let cursor = db.query_row(
        "SELECT coalesce((SELECT pos FROM offsets WHERE file='cursor'),0)",
        [],
        |r| r.get(0),
    )?;
    let mut q = db.prepare(
        // Choices already persist locally. Read the current value, never a stale
        // or malformed copy queued by an older build. Limit after validation.
        "SELECT kind,id,revision,data FROM (
            SELECT kind,id,revision,data FROM writing WHERE dirty=1 AND kind<>'choice'
            UNION ALL
            SELECT 'choice',c.root,c.revision,json_object('run',c.run,'edits',c.edits)
            FROM choices c LEFT JOIN writing w ON w.kind='choice' AND w.id=c.root
            WHERE (w.revision IS NULL OR w.dirty=1 OR c.revision>w.revision)
              AND typeof(c.root)='text' AND typeof(c.run)='text' AND typeof(c.revision)='text'
              AND typeof(c.edits)='integer' AND c.edits BETWEEN 0 AND 15
        ) WHERE kind NOT IN ('feedback','choice') OR id NOT IN (SELECT id FROM writing WHERE kind='event')
        ORDER BY kind IN ('event','feedback'),revision DESC",
    )?;
    let mut batch = vec![];
    let mut size = 0;
    for record in q.query_map([], |r| {
        Ok((
            (
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ),
            r.get::<_, Option<String>>(3)?,
        ))
    })? {
        let (key, raw) = record?;
        if deferred.contains(&key) {
            continue;
        }
        let (kind, id, revision) = &key;
        let canonical = |s: &str| Uuid::parse_str(s).ok().filter(|v| v.to_string() == s);
        let (Some(id), Some(revision), Some(data)) = (
            canonical(id),
            canonical(revision),
            raw.and_then(|s| serde_json::from_str(&s).ok()),
        ) else {
            if kind != "choice" {
                deferred.insert(key);
            }
            continue;
        };
        if kind == "choice" && !choice(&data).is_some_and(|(run, _)| data["run"] == run.to_string())
        {
            continue;
        }
        if contains_nul(&data) {
            deferred.insert(key);
            continue;
        }
        let mut change = Row {
            kind: kind.clone(),
            id,
            revision,
            data,
            seq: 0,
        };
        if change.kind == "feedback" {
            if !batch.is_empty() {
                break;
            }
            if files::pack(paths, &mut change).is_err() {
                deferred.insert(key);
                continue;
            }
        }
        size += change.data.to_string().len();
        batch.push(change);
        if batch.len() == 64 || size > 512 * 1024 {
            break;
        }
    }
    Ok((cursor, batch, deferred))
}

fn choice(data: &Value) -> Option<(Uuid, u8)> {
    let run = Uuid::parse_str(data["run"].as_str()?).ok()?;
    let mask = u8::try_from(data["edits"].as_u64()?).ok()?;
    (mask < 16).then_some((run, mask))
}

fn valid_run(row: &Row) -> bool {
    let data = &row.data;
    let evidence = &data["evidence"];
    let outcome = &data["run"]["outcome"];
    let known = match outcome["status"].as_str() {
        Some("completed" | "retried") => outcome["output_text"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && !crate::engine::has_placeholders(s)),
        Some("failed" | "interrupted" | "cancelled") => true,
        _ => outcome == "unchanged",
    };
    known
        && data["run"]["audio"].is_null()
        && evidence["partial_audio_ms"].is_null()
        && data["run_id"] == row.id.to_string()
        && data["event"] == "run_completed"
        && matches!(
            data["run"]["action"].as_str(),
            Some("dictate" | "spell_check" | "solve_math")
        )
        && !super::private_source(evidence)
        && (data["run"]["action"] == "dictate" || data["run"]["outcome"]["status"] != "cancelled")
}

fn valid_term(id: Uuid, revision: Uuid, data: &Value) -> bool {
    data.get("entry")
        .is_some_and(|entry| Dictionary::decode_entry(id, revision, entry.clone()).is_ok())
}

pub(crate) fn cache_latest(paths: &Paths, records: Vec<Value>) -> Result<()> {
    let rows: Vec<Row> = serde_json::from_value(Value::Array(records))?;
    // A partial latest response must never substitute the default version.
    ensure!(
        rows.iter().all(|row| match row.kind.as_str() {
            "choice" => choice(&row.data).is_some(),
            "run" => valid_run(row),
            _ => false,
        }),
        "invalid recovery response"
    );
    receive(paths, &[], &rows, Page::Latest)?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Page {
    Latest,
    Partial,
    Complete,
}

fn receive(paths: &Paths, sent: &[Row], rows: &[Row], page: Page) -> Result<bool> {
    let mut db = open(paths)?;
    let tx = db.transaction()?;
    for r in sent {
        if r.kind == "choice" {
            // Only acknowledge the sent revision. A later edit remains in choices.
            tx.execute(
                "INSERT INTO writing VALUES('choice',?1,?2,NULL,0)
                ON CONFLICT(kind,id) DO UPDATE SET revision=excluded.revision,data=NULL,dirty=0
                WHERE writing.dirty=1 OR excluded.revision>writing.revision",
                params![r.id.to_string(), r.revision.to_string()],
            )?;
            continue;
        }
        // A concurrently edited value stays pending. Local runs still live in the log.
        tx.execute("UPDATE writing SET dirty=0,data=CASE WHEN kind IN ('run','event') THEN NULL ELSE data END
            WHERE kind=?1 AND id=?2 AND revision=?3",params![r.kind,r.id.to_string(),r.revision.to_string()])?;
    }
    let mut changed = false;
    let mut incoming = files::Incoming::default();

    for row in rows {
        let id = row.id.to_string();
        let revision = row.revision.to_string();
        let prev = tx
            .query_row(
                "SELECT revision FROM writing WHERE kind=?1 AND id=?2",
                params![row.kind, id],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        if prev.as_ref().is_some_and(|old| old >= &revision) {
            continue;
        }
        let mut data = row.data.clone();
        match row.kind.as_str() {
            "run" if valid_run(row) => {}
            "choice" => {
                let Some((run, mask)) = choice(&data) else {
                    continue;
                };
                tx.execute("INSERT INTO choices VALUES(?1,?2,?3,?4)
                    ON CONFLICT(root) DO UPDATE SET run=excluded.run,edits=excluded.edits,revision=excluded.revision
                    WHERE excluded.revision>choices.revision",params![id,run.to_string(),mask,revision])?;
            }
            "feedback"
                if (data["version"].is_null()
                    || data["version"].as_u64().is_some_and(|v| v < 16))
                    && files::unpack(paths, row.id, &mut data, &mut incoming)? => {}
            "setting" if data["enabled"].is_boolean() => {}
            "dictionary" if valid_term(row.id, row.revision, &data) => {}
            _ => continue,
        }
        tx.execute(
            "INSERT OR REPLACE INTO writing VALUES(?1,?2,?3,?4,CASE WHEN ?1='dictionary' THEN 2 ELSE 0 END)",
            params![row.kind, id, revision, data.to_string()],
        )?;
        changed = true;
    }
    if matches!(page, Page::Complete) && publish_dictionary(paths, &tx)? {
        changed = true;
    }
    // A Paste last bundle is not a sync page. Leave the cursor alone, even
    // if a server adds a sequence to it. A cache hit requires no disk write.
    if !matches!(page, Page::Latest)
        && let Some(seq) = rows.iter().map(|r| r.seq).max()
    {
        tx.execute("INSERT INTO offsets VALUES('cursor',?1) ON CONFLICT(file) DO UPDATE SET pos=max(pos,excluded.pos)",[seq])?;
    }
    tx.commit()?;
    incoming.commit();
    Ok(changed)
}

// dirty=2 is a downloaded entry held until the last page. Survives a restart,
// never uploads, and cannot activate a shortcut ahead of a conflicting entry.
fn publish_dictionary(paths: &Paths, db: &Connection) -> Result<bool> {
    let mut q =
        db.prepare("SELECT id,revision,data FROM writing WHERE kind='dictionary' AND dirty=2")?;
    let mut rows = q.query([])?;
    let mut terms = vec![];
    while let Some(row) = rows.next()? {
        let (Ok(id), Ok(revision)) = (
            Uuid::parse_str(&row.get::<_, String>(0)?),
            Uuid::parse_str(&row.get::<_, String>(1)?),
        ) else {
            continue;
        };
        // Older clients could persist unvalidated entries between pages.
        if let Some(raw) = row.get::<_, Option<String>>(2)?
            && let Ok(data) = serde_json::from_str::<Value>(&raw)
            && valid_term(id, revision, &data)
        {
            terms.push((id, revision, data["entry"].clone()));
        }
    }
    let changed = !terms.is_empty();
    Dictionary::apply_sync(&paths.root, terms)?;
    db.execute(
        "UPDATE writing SET dirty=0 WHERE kind='dictionary' AND dirty=2",
        [],
    )?;
    Ok(changed)
}

// Sequence numbers belong to the RPC envelope. Only advance over an invalid
// record if the server supplied a trustworthy, strictly increasing position.
fn page_rows(response: &Value, mut since: i64) -> Result<Vec<Row>> {
    let raw = response["rows"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing sync page"))?;
    let mut rows = Vec::with_capacity(raw.len());
    for value in raw {
        ensure!(
            value
                .get("owner")
                .is_none_or(|owner| owner == &response["owner"]),
            "wrong owner"
        );
        let seq = value["seq"]
            .as_i64()
            .filter(|seq| *seq > since)
            .ok_or_else(|| anyhow::anyhow!("invalid sync cursor"))?;
        since = seq;
        rows.push(
            serde_json::from_value(value.clone()).unwrap_or_else(|_| Row {
                kind: String::new(),
                id: Uuid::nil(),
                revision: Uuid::nil(),
                data: Value::Null,
                seq,
            }),
        );
    }
    Ok(rows)
}

pub(crate) const RPC: &str = "/rest/v1/rpc/sync_writing";

async fn exchange(
    paths: &Paths,
    owner: Uuid,
    session: &Arc<Session>,
    backend: &impl Backend,
) -> Result<()> {
    drop(session.lease(Some(owner))?);
    ensure!(
        paths.root.file_name() == Some(std::ffi::OsStr::new(&owner.to_string()))
            && paths.root.parent().and_then(std::path::Path::file_name)
                == Some(std::ffi::OsStr::new("accounts")),
        "unverified profile"
    );
    let mut deferred = Deferred::new();
    let mut fetch = true;
    let mut demand = session.sync.demand.load(Ordering::Relaxed).max(101);
    let mut page = None;
    {
        let db = open(paths)?;
        let previous: i64 = db.query_row(
            "SELECT coalesce((SELECT pos FROM offsets WHERE file='limit'),101)",
            [],
            |r| r.get(0),
        )?;
        let previous = usize::try_from(previous)?;
        if demand > previous {
            page = Some(0);
        } else {
            demand = previous;
        }
    }
    loop {
        drop(session.lease(Some(owner))?);
        let root = paths.clone();
        let (cursor, mut batch, skipped) =
            tokio::task::spawn_blocking(move || pending(&root, deferred)).await??;
        deferred = skipped;
        if !fetch && batch.is_empty() {
            ensure!(deferred.is_empty(), "some changes could not sync");
            return Ok(());
        }
        // The RPC rejects a batch atomically. Retry smaller prefixes, leaving
        // the tail queued. After a rejected singleton, request a read-only page.
        let response = loop {
            let body = json!({"account":owner,"scope":Channel::current(),"changes":batch,"since_seq":page.unwrap_or(cursor),"history_limit":demand});
            match session.request(backend, RPC, Some(body), || {}).await {
                Ok(response) => break response,
                Err(Error::Rejected(400 | 413 | 422)) if !batch.is_empty() => {
                    if batch.len() == 1 {
                        let row = &batch[0];
                        deferred.insert((
                            row.kind.clone(),
                            row.id.to_string(),
                            row.revision.to_string(),
                        ));
                    }
                    batch.truncate(batch.len() / 2);
                }
                Err(_) => anyhow::bail!("sync unavailable"),
            }
        };
        ensure!(response["owner"] == owner.to_string(), "wrong owner");
        let rows = page_rows(&response, page.unwrap_or(cursor))?;
        fetch = response["more"].as_bool().unwrap_or(!rows.is_empty());
        let expanded = page.is_some() && !fetch;
        if page.is_some() {
            page = rows.last().map(|r| r.seq);
        }
        ensure!(!fetch || !rows.is_empty(), "empty sync page");
        let root = paths.clone();
        let active = Arc::clone(session);
        if tokio::task::spawn_blocking(move || {
            let _lease = active.lease(Some(owner))?;
            let page = if fetch { Page::Partial } else { Page::Complete };
            let changed = receive(&root, &batch, &rows, page)?;
            if expanded {
                open(&root)?.execute(
                    "INSERT OR REPLACE INTO offsets VALUES('limit',?1)",
                    [i64::try_from(demand)?],
                )?;
            }
            Ok::<_, anyhow::Error>(changed)
        })
        .await??
        {
            session.sync.changed.notify_one();
        }
    }
}

pub(crate) fn start(
    paths: Paths,
    owner: Uuid,
    session: Arc<Session>,
    backend: impl Backend,
    log: crate::log::EventLog,
) {
    tokio::spawn(async move {
        let mut failures = 0u32;
        loop {
            let flush = log.flush();
            let _ = tokio::task::spawn_blocking(move || flush.recv()).await;
            let result = tokio::select! {
                biased;
                ()=session.revoked()=>return,
                result=exchange(&paths,owner,&session,&backend)=>result,
            };
            failures = if result.is_ok() {
                0
            } else {
                failures.saturating_add(1)
            };
            session.sync.failed.store(failures >= 3, Ordering::Relaxed);
            tokio::select! {
                ()=session.revoked()=>return,
                ()=session.sync.wake.notified()=>{},
                ()=tokio::time::sleep(Duration::from_secs(1 << failures.min(6))),if failures>0=>{},
            }
        }
    });
}
