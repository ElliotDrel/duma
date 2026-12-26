//! Only submitted feedback can reference files. Never enumerate the feedback tree.
use super::{Feedback, Paths, Result, Row, Uuid, Value, ensure, fs, json};
use crate::history::{attachment, attachment_dir};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use std::{
    io::{Cursor, ErrorKind, Write},
    path::{Path, PathBuf},
};

const MAX: usize = 8 * 1024 * 1024;

// Check the container, not just a suffix or the PNG signature. Reject trailing
// streams, arbitrary private chunks, text payloads and animation.
pub(super) fn permitted(name: &str, bytes: &[u8]) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "AUX" | "NUL" | "PRN")
        || matches!(
            stem.as_bytes(),
            [b'C', b'O', b'M', b'0'..=b'9'] | [b'L', b'P', b'T', b'0'..=b'9']
        );
    if reserved
        || name.len() > 255
        || name.contains(char::is_control)
        || name.contains(['<', '>', '"', '|', '?', '*'])
        || name.contains(['/', '\\', ':', '\0'])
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

// Own only the files and directories created by this page until SQLite commits.
#[derive(Default)]
pub(super) struct Incoming {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

impl Incoming {
    pub(super) fn commit(mut self) {
        self.files.clear();
        self.dirs.clear();
    }

    // False means this local ID is occupied by another file. I/O errors retry the page.
    fn install(&mut self, paths: &Paths, dir: &Path, name: &str, bytes: &[u8]) -> Result<bool> {
        // Check each component before descending. An interrupted import can
        // leave an empty directory, but a link must never redirect a write.
        let mut current = paths.root.clone();
        ensure!(
            current.symlink_metadata()?.is_dir(),
            "invalid profile directory"
        );
        for part in dir.strip_prefix(&paths.root)? {
            current.push(part);
            match fs::create_dir(&current) {
                Ok(()) => self.dirs.push(current.clone()),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    ensure!(
                        current.symlink_metadata()?.is_dir(),
                        "invalid attachment directory"
                    );
                }
                Err(e) => return Err(e.into()),
            }
        }
        // History opens the first directory entry. Reuse only an exact match.
        let mut entries = fs::read_dir(dir)?;
        if let Some(entry) = entries.next().transpose()? {
            return Ok(entries.next().transpose()?.is_none()
                && entry.file_name() == name
                && entry.file_type()?.is_file()
                && entry.metadata()?.len() == u64::try_from(bytes.len())?
                && fs::read(entry.path())? == bytes);
        }

        // Stage beside the directory so even a crash cannot expose a partial
        // attachment. A hard link publishes atomically without replacing a file.
        let tmp = dir.with_file_name(format!("{}.tmp", Uuid::now_v7()));
        let mut staging = Self::default();
        let mut file = fs::File::create_new(&tmp)?;
        staging.files.push(tmp.clone());
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let path = dir.join(name);
        fs::hard_link(tmp, &path)?;
        self.files.push(path);
        Ok(true)
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        for path in &self.files {
            let _ = fs::remove_file(path);
        }
        for dir in self.dirs.iter().rev() {
            let _ = fs::remove_dir(dir);
        }
    }
}

// Invalid remote bytes are skippable. Local read and write failures must retry.
pub(super) fn unpack(
    paths: &Paths,
    run: Uuid,
    data: &mut Value,
    incoming: &mut Incoming,
) -> Result<bool> {
    let Ok(mut feedback) = serde_json::from_value::<Feedback>(data["feedback"].clone()) else {
        return Ok(false);
    };
    let mut remaining = MAX;
    let mut seen = std::collections::HashSet::new();
    let mut pending = Vec::new();
    for file in &mut feedback.attachments {
        let Some(encoded) = data["files"][file.id.to_string()].as_str() else {
            return Ok(false);
        };
        let Ok(bytes) = STANDARD.decode(encoded) else {
            return Ok(false);
        };
        if !seen.insert(file.id) || bytes.len() > remaining || !permitted(&file.name, &bytes) {
            return Ok(false);
        }
        remaining -= bytes.len();
        pending.push((file, bytes));
    }
    for (file, bytes) in pending {
        // An edited file must neither be overwritten nor block unrelated rows.
        // The same remote file gets the same alternate ID on subsequent revisions.
        while !incoming.install(
            paths,
            &attachment_dir(paths, run, file.id),
            &file.name,
            &bytes,
        )? {
            let mut key = ring::digest::Context::new(&ring::digest::SHA256);
            key.update(file.id.as_bytes());
            key.update(file.name.as_bytes());
            key.update(&bytes);
            file.id = Uuid::from_slice(&key.finish().as_ref()[..16])?;
            ensure!(seen.insert(file.id), "duplicate attachment ID");
        }
    }
    data["feedback"] = json!(feedback);
    data.as_object_mut().map(|map| map.remove("files"));
    Ok(true)
}
