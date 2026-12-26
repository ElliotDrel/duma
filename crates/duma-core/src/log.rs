//! Append-only JSONL event log: `logs/duma-YYYY-MM-DD.jsonl`, one JSON object per line.
//!
//! Writes run on a background thread. Every line carries `ts`, `event`, `schema`, `channel`, `app_version`, `pid`.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};

use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::paths::Channel;

pub const SCHEMA_VERSION: u32 = 4;

enum WriteRequest {
    Line(Value),
    Flush(Sender<()>),
}

#[derive(Clone, Debug)]
pub struct EventLog {
    tx: Sender<WriteRequest>,
}

pub fn now_rfc3339() -> String {
    OffsetDateTime::now_local()
        .unwrap_or_else(|_| OffsetDateTime::now_utc())
        .format(&Rfc3339)
        .unwrap_or_default()
}

impl EventLog {
    pub fn open(dir: PathBuf, channel: Channel) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<WriteRequest>();
        std::thread::Builder::new()
            .name("duma-log".into())
            .spawn(move || {
                for request in rx {
                    match request {
                        WriteRequest::Flush(done) => {
                            let _ = done.send(());
                        }
                        WriteRequest::Line(line) => {
                            let date = line["ts"]
                                .as_str()
                                .and_then(|t| t.get(..10))
                                .unwrap_or("unknown");
                            let path = dir.join(format!("duma-{date}.jsonl"));
                            let written = OpenOptions::new()
                                .create(true)
                                .append(true)
                                .open(&path)
                                // Formatting into the file directly exposes partial JSON to
                                // History readers and interleaves writers across a restart.
                                .and_then(|mut file| {
                                    file.write_all(format!("{line}\n").as_bytes())
                                });
                            if let Err(error) = written {
                                // Not log::error!: the logger writes through this thread.
                                eprintln!("writing {}: {error}", path.display());
                            }
                        }
                    }
                }
            })?;
        let log = Self { tx };
        log.event("log_opened", json!({ "channel_name": channel }));
        Ok(log)
    }

    /// The worker acknowledges after all earlier write attempts, including failed ones.
    pub(crate) fn flush(&self) -> mpsc::Receiver<()> {
        let (tx, rx) = mpsc::channel();
        let _ = self.tx.send(WriteRequest::Flush(tx));
        rx
    }

    /// Writes one event. `data` must be a JSON object; its fields are merged into the line.
    pub fn event(&self, event: &str, data: Value) {
        let mut line = Map::new();
        line.insert("ts".into(), json!(now_rfc3339()));
        line.insert("event".into(), json!(event));
        line.insert("schema".into(), json!(SCHEMA_VERSION));
        line.insert("channel".into(), json!(Channel::current()));
        line.insert("app_version".into(), json!(crate::APP_VERSION));
        line.insert("pid".into(), json!(std::process::id()));
        if let Value::Object(fields) = data {
            line.extend(fields);
        } else if !data.is_null() {
            line.insert("data".into(), data);
        }
        let _ = self.tx.send(WriteRequest::Line(Value::Object(line)));
    }
}

/// Backend for the `log` macros, so diagnostics from every crate reach the event log.
impl log::Log for EventLog {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        self.event(
            "diagnostic",
            json!({
                "level": record.level().as_str(),
                "target": record.target(),
                "message": record.args().to_string(),
            }),
        );
    }

    fn flush(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_one_line_per_event() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path().to_path_buf(), Channel::Dev).unwrap();
        log.event("test", json!({ "a": 1 }));
        log.flush().recv().unwrap();
        let mut lines = Vec::new();
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            lines.extend(
                text.lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap()),
            );
        }
        lines.sort_by_key(|line| line["event"] == "test");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["event"], "test");
        assert_eq!(lines[1]["a"], 1);
        assert_eq!(lines[0]["channel_name"], "dev");
        assert_eq!(lines[1]["schema"], SCHEMA_VERSION);
    }

    #[test]
    fn overlapping_log_workers_append_complete_records() {
        let dir = tempfile::tempdir().unwrap();
        let open = || EventLog::open(dir.path().to_path_buf(), Channel::Dev).unwrap();
        let (old, new) = (open(), open());
        for index in 0..32 {
            old.event("old", json!({"index":index, "text":"first\\nline"}));
            new.event("new", json!({"index":index, "text":"second"}));
        }
        old.flush().recv().unwrap();
        new.flush().recv().unwrap();
        let mut counts = [0; 2];
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            assert!(text.ends_with('\n'));
            for line in text.lines() {
                let row: Value = serde_json::from_str(line).unwrap();
                match row["event"].as_str().unwrap() {
                    "old" => counts[0] += 1,
                    "new" => counts[1] += 1,
                    "log_opened" => (),
                    event => panic!("unexpected event {event}"),
                }
            }
        }
        assert_eq!(counts, [32, 32]);
    }

    #[test]
    fn a_log_record_becomes_a_diagnostic_event() {
        let dir = tempfile::tempdir().unwrap();
        let log = EventLog::open(dir.path().to_path_buf(), Channel::Dev).unwrap();
        log::Log::log(
            &log,
            &log::Record::builder()
                .level(log::Level::Error)
                .target("duma_platform::audio")
                .args(format_args!("microphone failed"))
                .build(),
        );
        log.flush().recv().unwrap();
        let entry = std::fs::read_dir(dir.path()).unwrap().next().unwrap();
        let text = std::fs::read_to_string(entry.unwrap().path()).unwrap();
        let line: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        assert_eq!(line["event"], "diagnostic");
        assert_eq!(line["level"], "ERROR");
        assert_eq!(line["target"], "duma_platform::audio");
        assert_eq!(line["message"], "microphone failed");
    }
}
