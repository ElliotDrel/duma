//! Only submitted feedback can reference files. Never enumerate the feedback tree.
use super::{Feedback, Paths, Result, Row, Uuid, Value, ensure, fs, json};
use crate::history::{attachment, attachment_dir};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{io::Cursor, path::Path};

const MAX: usize = 8 * 1024 * 1024;

// Check the container, not just a suffix or the PNG signature. Reject trailing
// streams, arbitrary private chunks, text payloads and animation.
pub(super) fn permitted(name: &str, bytes: &[u8]) -> bool {
    if name.contains(['/', '\\', ':', '\0'])
        || Path::new(name).file_name().and_then(|n| n.to_str()) != Some(name)
        || bytes.len() > MAX
    {
        return false;
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if matches!(extension.as_str(), "txt" | "md") {
        return std::str::from_utf8(bytes)
            .is_ok_and(|s| s.chars().all(|c| !c.is_control() || c.is_whitespace()))
            && !bytes.starts_with(b"RIFF")
            && !bytes.starts_with(b"ID3")
            && !bytes.starts_with(b"OggS")
            && !bytes.starts_with(b"fLaC");
    }
    if extension != "png" || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return false;
    }
    let mut rest = &bytes[8..];
    while let Some(header) = rest.get(..8) {
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let Some(next) = usize::try_from(len)
            .ok()
            .and_then(|n| n.checked_add(12))
            .and_then(|n| rest.get(n..))
        else {
            return false;
        };
        match &header[4..] {
            b"IEND" if next.is_empty() && len == 0 => break,
            b"IHDR" | b"PLTE" | b"IDAT" | b"tRNS" | b"gAMA" | b"pHYs" | b"sRGB" | b"cHRM"
            | b"iCCP" | b"sBIT" | b"bKGD" => rest = next,
            _ => return false,
        }
    }
    let Ok(mut reader) = png::Decoder::new(Cursor::new(bytes)).read_info() else {
        return false;
    };
    let Some(size) = reader
        .output_buffer_size()
        .filter(|n| *n <= 128 * 1024 * 1024)
    else {
        return false;
    };
    reader.next_frame(&mut vec![0; size]).is_ok() && reader.finish().is_ok()
}

pub(super) fn pack(paths: &Paths, row: &mut Row) -> Result<()> {
    let mut feedback: Feedback = serde_json::from_value(row.data["feedback"].clone())?;
    let mut used = 0;
    let mut kept = vec![];
    let mut files = json!({});
    for file in feedback.attachments {
        let path = attachment(paths, row.id, file.id)?;
        ensure!(
            path.file_name().and_then(|s| s.to_str()) == Some(file.name.as_str()),
            "invalid attachment"
        );
        if path.metadata()?.len() > u64::try_from(MAX - used)? {
            continue;
        }
        let bytes = fs::read(path)?;
        if permitted(&file.name, &bytes) && bytes.len() <= MAX - used {
            used += bytes.len();
            files[file.id.to_string()] = json!(STANDARD.encode(bytes));
            kept.push(file);
        }
    }
    feedback.attachments = kept;
    row.data["feedback"] = json!(feedback);
    row.data["files"] = files;
    Ok(())
}

// Own only newly created files until SQLite commits. Never remove an existing file.
#[derive(Default)]
pub(super) struct Incoming(Vec<std::path::PathBuf>);

impl Incoming {
    pub(super) fn commit(mut self) {
        self.0.clear();
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = fs::remove_file(path);
            if let Some(parent) = path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }
}

pub(super) fn unpack(
    paths: &Paths,
    run: Uuid,
    data: &mut Value,
    incoming: &mut Incoming,
) -> Result<()> {
    let feedback: Feedback = serde_json::from_value(data["feedback"].clone())?;
    let mut remaining = MAX;
    for file in &feedback.attachments {
        let bytes = STANDARD.decode(
            data["files"][file.id.to_string()]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("missing attachment"))?,
        )?;
        ensure!(
            bytes.len() <= remaining && permitted(&file.name, &bytes),
            "unsafe attachment"
        );
        remaining -= bytes.len();
        let dir = attachment_dir(paths, run, file.id);
        let path = dir.join(&file.name);
        if path.try_exists()? {
            ensure!(
                fs::read(attachment(paths, run, file.id)?)? == bytes,
                "different existing attachment"
            );
        } else {
            // A partial transfer never publishes an attachment.
            let tmp = dir.with_extension(format!("{}.tmp", Uuid::now_v7()));
            fs::create_dir_all(&tmp)?;
            let part = tmp.join(&file.name);
            incoming.0.push(part.clone());
            fs::write(&part, bytes)?;
            fs::File::options().write(true).open(part)?.sync_all()?;
            fs::rename(tmp, dir)?;
            incoming.0.pop();
            incoming.0.push(path);
        }
    }
    data.as_object_mut().map(|map| map.remove("files"));
    Ok(())
}
