//! Positive schema. Never copy log blobs, device paths, credentials or raw field context.
use super::{Connection, Paths, Result, Uuid, Value, fs, json, params, stage};
use std::io::{BufRead, BufReader, Seek, SeekFrom};

fn numeric(obj: &Value) -> Value {
    Value::Object(
        obj.as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| v.is_number())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

fn project_transcript(outcome: &Value, transcript: &Value) -> Option<Value> {
    let text = transcript["text"].as_str()?;
    let mut data = json!({"text":text});
    // Only the originating log can distinguish a completed cancellation from
    // partial speech. Never send the provider's error message.
    if !transcript["error"].is_null() {
        data["error"] = json!(true);
    } else if matches!(
        outcome["status"].as_str(),
        Some("cancelled" | "interrupted")
    ) && !text.trim().is_empty()
        && crate::history::complete_transcript(outcome, transcript, crate::history::Origin::Local)
    {
        data["complete"] = json!(true);
    }
    Some(data)
}

fn project(row: &Value) -> Option<(Uuid, &'static str, Value)> {
    let event = row["event"].as_str()?;
    if matches!(event, "history_copy" | "history_version") {
        let source: Uuid = serde_json::from_value(row["source_run_id"].clone()).ok()?;
        let digest = ring::digest::digest(&ring::digest::SHA256, row.to_string().as_bytes());
        let id = Uuid::from_slice(&digest.as_ref()[..16]).ok()?;
        return Some((
            id,
            "event",
            json!({"event":event,"source_run_id":source,"ts":row["ts"],"side":row["side"].as_str(),"success":row["success"].as_bool()}),
        ));
    }
    if event != "run_completed" {
        return None;
    }
    let id: Uuid = serde_json::from_value(row["run_id"].clone()).ok()?;
    let evidence = &row["evidence"];
    let run = &row["run"];
    let action = run["action"].as_str()?;
    let kind = match action {
        "dictate" | "spell_check" | "solve_math" => "run",
        "paste_last" | "paste_raw" => "event",
        _ => return None,
    };
    let out = &run["outcome"];
    let mut outcome = if out == "unchanged" {
        json!("unchanged")
    } else {
        json!({"status":out["status"],"stage":out["stage"]})
    };
    if let Some(delivery) = out["delivery"].as_object() {
        for (k, v) in delivery {
            if v.is_boolean()
                || v.is_number()
                || matches!(k.as_str(), "method" | "paste_outcome" | "observation") && v.is_string()
            {
                outcome["delivery"][k] = v.clone();
            }
        }
    }

    let mut data = json!({"event":event,"run_id":id,"started_at":row["started_at"],"app_version":row["app_version"],
        "writing_preferences":{"dictation":row["writing_preferences"]["dictation"].as_bool(),"spelling":row["writing_preferences"]["spelling"].as_bool()},
        "total_ms":row["total_ms"],"timings":numeric(&row["timings"]),
        "run":{"action":action,"outcome":outcome},
        "evidence":{"server_timings":numeric(&evidence["server_timings"]),"recording":{"duration_ms":evidence["recording"]["duration_ms"]}}});
    if crate::history::private_source(evidence)
        || (action != "dictate" && out["status"] == "cancelled")
    {
        return Some((id, "event", data));
    }
    {
        if let Some(s) = out["output_text"].as_str() {
            data["run"]["outcome"]["output_text"] = json!(s);
        }
        for key in [
            "source_run_id",
            "root_run_id",
            "can_choose_retry",
            "side",
            "retry_mode",
            "model",
            "spell_input",
            "selection",
            "prepared_text",
            "raw_math",
            "dictionary_raw",
            "dictionary_math",
            "clean_math",
            "selection_source",
        ] {
            if evidence[key].is_string() || evidence[key].is_boolean() {
                data["evidence"][key] = evidence[key].clone();
            }
        }
        if let Some(transcript) = project_transcript(out, &evidence["transcript"]) {
            data["evidence"]["transcript"] = transcript;
        }
        if let Some(app) = evidence["app"]["app_name"].as_str() {
            data["evidence"]["app"]["app_name"] = json!(app);
        }
        if let Ok(ids) = serde_json::from_value::<Vec<Uuid>>(evidence["dictionary_rules"].clone()) {
            data["evidence"]["dictionary_rules"] = json!(ids);
        }
        if let Ok(steps) =
            serde_json::from_value::<Vec<(String, String)>>(evidence["steps"].clone())
        {
            data["evidence"]["steps"] = json!(steps);
        }
        if let Ok(ranges) =
            serde_json::from_value::<Vec<(usize, usize)>>(evidence["math_ranges"].clone())
        {
            data["evidence"]["math_ranges"] = json!(ranges);
        }
    }
    Some((id, kind, data))
}

// Only complete, newline-terminated records advance the transactional cursor.
pub(super) fn scan(paths: &Paths, db: &mut Connection) -> Result<()> {
    for entry in fs::read_dir(paths.logs())? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("duma-")
            || entry.path().extension() != Some(std::ffi::OsStr::new("jsonl"))
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        let start: i64 = db.query_row(
            "SELECT coalesce((SELECT pos FROM offsets WHERE file=?1),0)",
            [&name],
            |r| r.get(0),
        )?;
        let start = u64::try_from(start)?;
        if entry.metadata()?.len() <= start {
            continue;
        }
        let mut reader = BufReader::new(fs::File::open(entry.path())?);
        reader.seek(SeekFrom::Start(start))?;
        let mut line = Vec::new();
        let mut pos = start;
        let mut entries = vec![];
        loop {
            line.clear();
            let count = reader.read_until(b'\n', &mut line)?;
            if line.last() != Some(&b'\n') {
                break;
            }
            pos += u64::try_from(count)?;
            if let Ok(row) = serde_json::from_slice(&line)
                && let Some(item) = project(&row)
            {
                entries.push(item);
            }
        }
        let tx = db.transaction()?;
        for (id, kind, data) in entries {
            stage(&tx, kind, id, id, &data)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO offsets VALUES(?1,?2)",
            params![name, i64::try_from(pos)?],
        )?;
        tx.commit()?;
    }
    Ok(())
}
