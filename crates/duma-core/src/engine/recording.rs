//! Local-only recording checkpoints. All paths are relative to the job's storage root.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread,
};

use anyhow::{Result, ensure};
use duma_openai::transcribe::SAMPLE_RATE;
use serde_json::json;
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;

use super::{Level, UiEvent, UiSink};
use crate::{history, log::EventLog, paths::Paths};

enum Update {
    Samples(Vec<i16>),
    Transcript(String),
    Finish,
}

pub(super) struct Chunks {
    live: UnboundedSender<Vec<i16>>,
    local: Option<Sender<Update>>,
}

impl Chunks {
    pub(super) fn live(live: UnboundedSender<Vec<i16>>) -> Self {
        Self { live, local: None }
    }

    pub(super) fn send(&self, samples: Vec<i16>) {
        if let Some(local) = &self.local
            && !samples.is_empty()
        {
            let _ = local.send(Update::Samples(samples.clone()));
        }
        let _ = self.live.send(samples);
    }
}

pub(super) struct Capture {
    tx: Sender<Update>,
    stop_waiting: Option<Sender<Option<bool>>>,
    finished: tokio::sync::oneshot::Receiver<()>,
    worker: Option<thread::JoinHandle<Result<Option<PathBuf>>>>,
}

fn pending(paths: &Paths) -> PathBuf {
    paths.root.join("pending-recordings")
}

pub(super) fn marker(paths: &Paths, id: Uuid) -> PathBuf {
    pending(paths).join(id.to_string())
}

impl Capture {
    pub(super) fn start(
        paths: Paths,
        id: Uuid,
        started: String,
        ui: UiSink,
        (stop_waiting, permission): (Sender<Option<bool>>, mpsc::Receiver<Option<bool>>),
        chunks: &mut Chunks,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (on_exit, finished) = tokio::sync::oneshot::channel();
        let worker = thread::Builder::new()
            .name("duma-audio".into())
            .spawn(move || {
                // Dropping this sender wakes the engine on success, error or panic.
                let _on_exit = on_exit;
                let Some(Update::Samples(first)) = rx.iter().next() else {
                    return Ok(None);
                };
                let permitted = match permission.recv()? {
                    Some(decision) => decision,
                    // AX and UIA can each take several 500 ms calls. Only bound
                    // the wait after stop, when a hung editor would block cleanup.
                    None => permission
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .ok()
                        .flatten()
                        .ok_or_else(|| {
                            anyhow::anyhow!(
                                "Could not verify that recording was permitted before capture ended."
                            )
                        })?,
                };
                if !permitted {
                    return Ok(None);
                }
                let path = paths.audio().join(format!("{id}.wav"));
                fs::create_dir_all(pending(&paths))?;
                let marker = marker(&paths, id);
                let mut checkpoint = File::create_new(&marker)?;
                writeln!(checkpoint, "{started}")?;
                let file = File::create_new(&path).inspect_err(|_| {
                    // A collision must not associate a prior WAV with this attempt.
                    let _ = fs::remove_file(marker);
                })?;
                let mut wav = hound::WavWriter::new(BufWriter::new(file), super::job::wav_spec())?;
                let mut check_at = 0;
                for update in std::iter::once(Update::Samples(first)).chain(rx) {
                    match update {
                        Update::Samples(samples) => {
                            append_pcm(&mut wav, &samples)?;
                            if wav.len() >= check_at {
                                check_at = if low_space(available(&path)) {
                                    ui(UiEvent::message(
                                        Level::Warning,
                                        "Low disk space. Free space to keep saving recordings.",
                                    ));
                                    u32::MAX
                                } else {
                                    wav.len().saturating_add(30 * SAMPLE_RATE)
                                };
                            }
                        }
                        Update::Finish => break,
                        Update::Transcript(text) => {
                            serde_json::to_writer(&mut checkpoint, &json!({"text":text,"complete":true}))?;
                        }
                    }
                }
                wav.finalize()?;
                Ok(Some(path))
            })?;
        chunks.local = Some(tx.clone());
        Ok(Self {
            tx,
            stop_waiting: Some(stop_waiting),
            finished,
            worker: Some(worker),
        })
    }

    pub(super) fn complete_transcript(&self, text: &str) {
        let _ = self.tx.send(Update::Transcript(text.to_owned()));
    }

    pub(super) async fn finish(mut self) -> Result<Option<PathBuf>> {
        self.stop();
        let _ = (&mut self.finished).await;
        self.join()
    }

    fn stop(&mut self) {
        if let Some(stop) = self.stop_waiting.take() {
            let _ = stop.send(None);
            let _ = self.tx.send(Update::Finish);
        }
    }

    fn join(&mut self) -> Result<Option<PathBuf>> {
        let Some(worker) = self.worker.take() else {
            return Ok(None);
        };
        worker
            .join()
            .map_err(|_| anyhow::anyhow!("Audio writer stopped"))?
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // An earlier job can still be awaiting its transcript at sign-out.
        // Drain queued samples before its owner can return and repair the WAV.
        self.stop();
        let _ = self.join();
    }
}

fn append_pcm(wav: &mut hound::WavWriter<impl Write + Seek>, samples: &[i16]) -> hound::Result<()> {
    for sample in samples {
        wav.write_sample(*sample)?;
    }
    // Flush user-space buffers for process crashes. No fsync on the capture path.
    wav.flush()
}

fn low_space(bytes: Option<u64>) -> bool {
    bytes.is_some_and(|n| n < 64 * 1024 * 1024)
}

#[cfg(windows)]
fn available(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir: Vec<_> = path
        .parent()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let mut free = 0;
    // SAFETY: dir is NUL terminated and free is writable for this synchronous call.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            dir.as_ptr(),
            &raw mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(unix)]
fn available(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::uninit();
    // SAFETY: path is NUL terminated and stat points to writable storage.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs initialized the structure on success.
    let stat = unsafe { stat.assume_init() };
    u64::try_from(u128::from(stat.f_bavail) * u128::from(stat.f_frsize)).ok()
}

// Only repair the two length fields of our own unfinished mono PCM16 files.
// A process can die between a sample write and hound's next header update.
pub(super) fn repair(path: &Path) -> Result<u64> {
    ensure!(path.symlink_metadata()?.is_file(), "Invalid recording");
    let mut file = OpenOptions::new().read(true).write(true).open(path)?;
    let mut header = [0; 44];
    file.read_exact(&mut header)?;
    ensure!(
        &header[..4] == b"RIFF" && &header[8..16] == b"WAVEfmt " && &header[36..40] == b"data",
        "Invalid recording header"
    );
    let bytes = u32::try_from(file.metadata()?.len() - 44)? & !1;
    ensure!(bytes > 0, "Empty recording");
    let size = bytes
        .checked_add(36)
        .ok_or_else(|| anyhow::anyhow!("Recording too long"))?;
    if header[4..8] != size.to_le_bytes() || header[40..44] != bytes.to_le_bytes() {
        for (offset, value) in [(4, size), (40, bytes)] {
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(&value.to_le_bytes())?;
        }
    }
    Ok(u64::from(bytes) * 500 / u64::from(SAMPLE_RATE))
}

pub(super) fn recover(paths: &Paths) -> Result<()> {
    if !pending(paths).try_exists()? {
        return Ok(());
    }
    let mut failure = None;
    for entry in fs::read_dir(pending(paths))? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && let Ok(id) = Uuid::parse_str(&entry.file_name().to_string_lossy())
            && let Err(error) = reconcile(paths, id)
        {
            failure = Some(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

fn reconcile(paths: &Paths, id: Uuid) -> Result<()> {
    let checkpoint = marker(paths, id);
    if history::find(paths, id)?.is_none() {
        // A process can die in the middle of a UTF-8 transcript character.
        // Keep the WAV and timestamp even if the JSON is incomplete.
        let contents = fs::read(&checkpoint)?;
        let mut fields = contents.splitn(2, |b| *b == b'\n');
        let started = std::str::from_utf8(fields.next().unwrap_or_default()).unwrap_or_default();
        // Older versions wrote a bare string before checking for a live error.
        // Keep it available to copy, but only trust a verified checkpoint for polish.
        let saved = fields
            .next()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(bytes).ok())
            .unwrap_or_default();
        let transcript = saved["text"].as_str().or_else(|| saved.as_str());
        let path = paths.audio().join(format!("{id}.wav"));
        let duration = repair(&path);
        let audio = match &duration {
            Ok(_) => json!({"saved":path}),
            Err(_) => json!({"failed":"Recording unavailable"}),
        };
        let line = EventLog::line(
            "run_completed",
            json!({
                "run_id":id, "started_at":if started.is_empty() { crate::log::now_rfc3339() } else { started.to_owned() },
                "run":{"action":"dictate","outcome":{"status":"interrupted"},"audio":audio},
                "evidence":{"transcript":{"text":transcript,"complete":saved["complete"] == true},
                    "recording":{"duration_ms":duration.as_ref().ok()}}
            }),
        );
        let date = line["ts"]
            .as_str()
            .and_then(|ts| ts.get(..10))
            .ok_or_else(|| anyhow::anyhow!("Invalid event time"))?;
        crate::log::append(&paths.logs().join(format!("duma-{date}.jsonl")), &line)?.sync_data()?;
        // The interrupted outcome now guards both paste shortcuts after a crash.
        let _ = fs::remove_file(super::job::pending_result(paths, id));
        if let Err(error) = duration {
            fs::remove_file(checkpoint)?;
            return Err(error);
        }
    }
    fs::remove_file(checkpoint)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
        sync::Arc,
        time::{Duration, Instant},
    };

    fn start(paths: &Paths, id: Uuid) -> (Capture, Chunks) {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut chunks = Chunks::live(tx);
        let (allow, permission) = mpsc::channel();
        allow.send(Some(true)).unwrap();
        let capture = Capture::start(
            paths.clone(),
            id,
            crate::log::now_rfc3339(),
            Arc::new(|_| {}),
            (allow, permission),
            &mut chunks,
        )
        .unwrap();
        (capture, chunks)
    }

    #[test]
    fn disposable_recorder() {
        let Some(root) = std::env::var_os("DUMA_TEST_CRASH_ROOT") else {
            return;
        };
        let paths = Paths { root: root.into() };
        let (_capture, chunks) = start(&paths, Uuid::now_v7());
        for n in 1..=100 {
            chunks.send(vec![123; 1200]);
            println!("chunk {n}");
            io::stdout().flush().unwrap();
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn kill_during_capture_then_restart_twice() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let mut originals = Vec::new();
        for attempt in 1..=4 {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "engine::recording::tests::disposable_recorder",
                    "--nocapture",
                ])
                .env("DUMA_TEST_CRASH_ROOT", dir.path())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            // Coarse Windows clock ticks have identical low bits. Vary the
            // crash within four disjoint windows using the UUID random tail.
            let target = 6
                + 5 * u32::try_from(attempt - 1).unwrap()
                + u32::from(Uuid::now_v7().as_bytes()[15] % 5);
            let lines = BufReader::new(child.stdout.take().unwrap()).lines();
            for line in lines {
                if line.unwrap().ends_with(&format!("chunk {target}")) {
                    child.kill().unwrap();
                    break;
                }
            }
            assert!(!child.wait().unwrap().success());
            recover(&paths).unwrap();
            recover(&paths).unwrap();
            let rows = history::recent(&paths).unwrap();
            assert_eq!(rows.len(), attempt);
            let row = &rows[0];
            assert_eq!(row.outcome, "interrupted");
            let bytes = history::audio(&paths, &row.id.to_string()).unwrap();
            let wav = hound::WavReader::new(bytes.as_slice()).unwrap();
            assert_eq!(wav.spec(), super::super::job::wav_spec());
            assert!(wav.into_samples::<i16>().all(|s| s.unwrap() == 123));
            let lost = (u64::from(target) * 50).saturating_sub(row.duration_ms);
            eprintln!(
                "kill {attempt}: {} ms sent, {} ms recovered, {lost} ms lost, {} bytes",
                target * 50,
                row.duration_ms,
                bytes.len()
            );
            assert!(lost < 1000);
            originals.push((row.id, bytes));
            for (id, original) in &originals {
                assert_eq!(&history::audio(&paths, &id.to_string()).unwrap(), original);
            }
        }
    }

    #[tokio::test]
    async fn transcript_survives_a_torn_log_and_text_only_device() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        let (capture, chunks) = start(&paths, id);
        let at = Instant::now();
        for _ in 0..1200 {
            chunks.send(vec![1; 1200]);
        }
        let queued = at.elapsed();
        capture.complete_transcript("synthetic\ntext");
        drop(chunks);
        let path = capture.finish().await.unwrap().unwrap();
        eprintln!(
            "60 s synthetic: queued in {queued:?}, saved in {:?}, {} bytes",
            at.elapsed(),
            path.metadata().unwrap().len()
        );
        assert_eq!(path.metadata().unwrap().len(), 2_880_044);
        let checkpoint = marker(&paths, id);
        let saved = fs::read(&checkpoint).unwrap();
        let date = crate::log::now_rfc3339();
        let log = paths.logs().join(format!("duma-{}.jsonl", &date[..10]));
        fs::write(&log, b"{").unwrap();
        recover(&paths).unwrap();
        // Death between appending the terminal record and retiring its marker.
        fs::write(checkpoint, saved).unwrap();
        recover(&paths).unwrap();
        assert_eq!(history::recent(&paths).unwrap().len(), 1);
        let device = Paths {
            root: dir.path().join("second"),
        };
        device.ensure().unwrap();
        fs::copy(&log, device.logs().join(log.file_name().unwrap())).unwrap();
        let item = history::find(&device, id).unwrap().unwrap();
        assert_eq!(item.original.as_deref(), Some("synthetic\ntext"));
        assert_eq!(item.text_retry, Some(crate::engine::RetryMode::Polish));
        assert!(!item.has_audio);
        assert!(history::audio(&device, &id.to_string()).is_err());
    }

    #[tokio::test]
    async fn legacy_checkpoint_keeps_text_and_audio_without_authorizing_polish() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        let (capture, chunks) = start(&paths, id);
        chunks.send(vec![1; 1200]);
        drop(chunks);
        capture.finish().await.unwrap().unwrap();
        let legacy = format!("{}\n\"partial speech\"", crate::log::now_rfc3339());
        fs::write(marker(&paths, id), legacy).unwrap();

        recover(&paths).unwrap();
        let item = history::require_run(&paths, id).unwrap();
        assert_eq!(item.original.as_deref(), Some("partial speech"));
        assert_eq!(item.text_retry, None);
        assert!(item.has_audio);
    }

    #[test]
    fn exhausted_storage_and_torn_transcript_preserve_the_complete_audio_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        fs::create_dir_all(pending(&paths)).unwrap();
        let id = Uuid::now_v7();
        let mut checkpoint = crate::log::now_rfc3339().into_bytes();
        checkpoint.extend_from_slice(b"\n\"speech \xf0\x9f");
        fs::write(marker(&paths, id), checkpoint).unwrap();

        // A fixed-capacity backing store accepts one chunk, then refuses more.
        let mut bytes = vec![0; 44 + 2400];
        let mut wav = hound::WavWriter::new(
            io::Cursor::new(bytes.as_mut_slice()),
            super::super::job::wav_spec(),
        )
        .unwrap();
        append_pcm(&mut wav, &[123; 1200]).unwrap();
        assert!(append_pcm(&mut wav, &[456; 1200]).is_err());
        drop(wav);
        // Simulate a crash between writing data and updating the two lengths.
        bytes[4..8].fill(0);
        bytes[40..44].fill(0);
        fs::write(paths.audio().join(format!("{id}.wav")), bytes).unwrap();
        recover(&paths).unwrap();
        let item = history::require_run(&paths, id).unwrap();
        assert_eq!(item.duration_ms, 50);
        assert_eq!(item.original, None);
        let saved = history::audio(&paths, &id.to_string()).unwrap();
        let reader = hound::WavReader::new(saved.as_slice()).unwrap();
        assert_eq!(reader.duration(), 1200);
        assert!(reader.into_samples::<i16>().all(|s| s.unwrap() == 123));
    }

    #[tokio::test]
    async fn closing_while_focus_is_stalled_never_writes_private_samples() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut chunks = Chunks::live(tx);
        let (allow, permission) = mpsc::channel();
        let capture = Capture::start(
            paths.clone(),
            id,
            crate::log::now_rfc3339(),
            Arc::new(|_| {}),
            (allow.clone(), permission),
            &mut chunks,
        )
        .unwrap();
        chunks.send(vec![1; 1200]);
        let error = tokio::time::timeout(Duration::from_secs(8), capture.finish())
            .await
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("recording was permitted"));
        assert!(allow.send(Some(true)).is_err());
        assert!(!marker(&paths, id).exists());
        assert!(!paths.audio().join(format!("{id}.wav")).exists());
    }

    #[tokio::test]
    async fn marker_creation_failure_does_not_orphan_audio() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        fs::create_dir_all(marker(&paths, id)).unwrap();
        let (capture, chunks) = start(&paths, id);
        chunks.send(vec![1; 1200]);
        assert!(capture.finish().await.is_err());
        assert!(!paths.audio().join(format!("{id}.wav")).exists());
    }

    #[tokio::test]
    async fn existing_files_are_never_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            root: dir.path().into(),
        };
        paths.ensure().unwrap();
        let id = Uuid::now_v7();
        let path = paths.audio().join(format!("{id}.wav"));
        fs::write(&path, b"earlier recording").unwrap();
        let (capture, chunks) = start(&paths, id);
        chunks.send(vec![1; 1200]);
        drop(chunks);
        assert!(capture.finish().await.is_err());
        recover(&paths).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"earlier recording");
        assert!(low_space(Some(0)) && low_space(Some(1024)));
        assert!(!low_space(Some(100_000_000)));
    }
}
