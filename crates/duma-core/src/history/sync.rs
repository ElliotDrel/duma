//! Account-scoped text replication. No provider requests, clipboard or audio access.
use super::{Feedback, versions};
use crate::{
    backend::{Backend, Session},
    paths::{Channel, Paths},
    settings::Settings,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs, io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use uuid::Uuid;

mod files;
mod projection;

#[derive(Default)]
pub(crate) struct Signal {
    pub(crate) wake: Notify,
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

pub(super) fn submit(
    paths: &Paths,
    id: Uuid,
    feedback: &Feedback,
    version: Option<usize>,
) -> io::Result<()> {
    let data = json!({"feedback":feedback,"version":version});
    open(paths)
        .and_then(|db| stage(&db, "feedback", id, Uuid::now_v7(), &data))
        .map_err(io::Error::other)
}

pub(crate) fn settings(paths: &Paths, old: &Settings, new: &Settings) -> Result<()> {
    let mut db = open(paths)?;
    let tx = db.transaction()?;
    for (id, before, after) in [
        (1, old.math_dictation, new.math_dictation),
        (2, old.math_spell_check, new.math_spell_check),
    ] {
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
    tx.commit()?;
    Ok(())
}

pub(crate) fn restore(paths: &Paths, current: &mut Settings) -> Result<()> {
    let db = open(paths)?;
    for (id, field) in [
        (1, &mut current.math_dictation),
        (2, &mut current.math_spell_check),
    ] {
        if let Some(value) = db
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
    Ok(())
}

pub(super) fn remote(paths: &Paths, wanted: Option<Uuid>, limit: usize) -> Result<Vec<Vec<u8>>> {
    if !paths.root.join("history.sqlite3").try_exists()? {
        return Ok(vec![]);
    }
    let db = open(paths)?;
    let mut q = db.prepare(
        "SELECT data FROM writing WHERE kind='run' AND dirty=0 AND data IS NOT NULL
        AND (?1 IS NULL OR id=?1) ORDER BY id DESC LIMIT ?2",
    )?;
    Ok(q.query_map(
        params![
            wanted.map(|id| id.to_string()),
            i64::try_from(limit).unwrap_or(i64::MAX)
        ],
        |r| Ok(r.get::<_, String>(0)?.into_bytes()),
    )?
    .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn ratings(paths: &Paths, items: &mut [super::HistoryItem]) -> Result<()> {
    if !paths.root.join("history.sqlite3").try_exists()? {
        return Ok(());
    }
    let db = open(paths)?;
    let mut q = db.prepare(
        "SELECT json_extract(data,'$.feedback') FROM writing WHERE kind='feedback' AND id=?1",
    )?;
    for item in items {
        if let Some(text) = q
            .query_row([item.id.to_string()], |r| r.get::<_, String>(0))
            .optional()?
        {
            item.feedback = Some(serde_json::from_str(&text)?);
        }
    }
    Ok(())
}

fn pending(paths: &Paths) -> Result<(i64, Vec<Row>)> {
    let mut db = open(paths)?;
    projection::scan(paths, &mut db)?;
    db.execute_batch("INSERT INTO writing SELECT 'choice',root,revision,json_object('run',run,'edits',edits),1 FROM choices WHERE true
       ON CONFLICT(kind,id) DO UPDATE SET revision=excluded.revision,data=excluded.data,dirty=1
       WHERE excluded.revision>writing.revision;")?;
    let cursor = db.query_row(
        "SELECT coalesce((SELECT pos FROM offsets WHERE file='cursor'),0)",
        [],
        |r| r.get(0),
    )?;
    let mut q = db.prepare(
        "SELECT kind,id,revision,data FROM writing WHERE dirty=1
        ORDER BY kind IN ('event','feedback'),revision DESC LIMIT 64",
    )?;
    let mut batch = vec![];
    let mut size = 0;
    for record in q.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        let (kind, id, revision, data) = record?;
        let mut change = Row {
            kind,
            id: Uuid::parse_str(&id)?,
            revision: Uuid::parse_str(&revision)?,
            data: serde_json::from_str(&data)?,
            seq: 0,
        };
        if change.kind == "feedback" {
            if !batch.is_empty() {
                break;
            }
            files::pack(paths, &mut change)?;
        }
        size += change.data.to_string().len();
        batch.push(change);
        if size > 512 * 1024 {
            break;
        }
    }
    Ok((cursor, batch))
}

fn receive(paths: &Paths, sent: &[Row], rows: &[Row]) -> Result<bool> {
    let mut db = open(paths)?;
    let tx = db.transaction()?;
    for r in sent {
        // A concurrently edited value stays pending. Local runs still live in the log.
        tx.execute("UPDATE writing SET dirty=0,data=CASE WHEN kind IN ('run','event') THEN NULL ELSE data END
            WHERE kind=?1 AND id=?2 AND revision=?3",params![r.kind,r.id.to_string(),r.revision.to_string()])?;
    }
    let mut changed = false;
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
            "run" => ensure!(
                data["run_id"] == id && data["event"] == "run_completed",
                "invalid record"
            ),
            "choice" => {
                let run: Uuid = serde_json::from_value(data["run"].clone())?;
                let mask: u8 = serde_json::from_value(data["edits"].clone())?;
                tx.execute("INSERT INTO choices VALUES(?1,?2,?3,?4)
                    ON CONFLICT(root) DO UPDATE SET run=excluded.run,edits=excluded.edits,revision=excluded.revision
                    WHERE excluded.revision>choices.revision",params![id,run.to_string(),mask,revision])?;
            }
            "feedback" => files::unpack(paths, row.id, &mut data)?,
            "setting" => ensure!(data["enabled"].is_boolean(), "invalid preference"),
            "dictionary" => {}
            _ => continue,
        }
        tx.execute(
            "INSERT OR REPLACE INTO writing VALUES(?1,?2,?3,?4,0)",
            params![row.kind, id, revision, data.to_string()],
        )?;
        changed = true;
    }
    if let Some(seq) = rows.iter().map(|r| r.seq).max() {
        tx.execute("INSERT INTO offsets VALUES('cursor',?1) ON CONFLICT(file) DO UPDATE SET pos=max(pos,excluded.pos)",[seq])?;
    }
    tx.commit()?;
    Ok(changed)
}

const RPC: &str = "/rest/v1/rpc/sync_writing";

async fn exchange(
    paths: &Paths,
    owner: Uuid,
    session: &Arc<Session>,
    backend: &impl Backend,
) -> Result<()> {
    let mut fetch = true;
    loop {
        let _ = session.lease(Some(owner))?;
        let root = paths.clone();
        let (cursor, batch) = tokio::task::spawn_blocking(move || pending(&root)).await??;
        if !fetch && batch.is_empty() {
            return Ok(());
        }
        let body =
            json!({"account":owner,"scope":Channel::current(),"changes":batch,"since_seq":cursor});
        let response = session
            .request(backend, RPC, Some(body), || {})
            .await
            .map_err(|_| anyhow::anyhow!("sync unavailable"))?;
        ensure!(response["owner"] == owner.to_string(), "wrong owner");
        let rows: Vec<Row> = serde_json::from_value(response["rows"].clone())?;
        fetch = !rows.is_empty();
        if !fetch && batch.is_empty() {
            return Ok(());
        }
        let root = paths.clone();
        let active = Arc::clone(session);
        if tokio::task::spawn_blocking(move || {
            let _lease = active.lease(Some(owner))?;
            receive(&root, &batch, &rows)
        })
        .await??
        {
            session.sync.changed.notify_one();
        }
    }
}

pub(crate) fn start(paths: Paths, owner: Uuid, session: Arc<Session>, backend: impl Backend) {
    tokio::spawn(async move {
        let mut failures = 0u32;
        loop {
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
