//! Stand-ins for what a run otherwise needs a person, an account or the network for. The end-to-end
//! check (`app/src-tauri/tests/e2e`) uses them to drive the real app.
//!
//! `DUMA_REPLAY` points Duma at another server and accepts any sign-in, so release builds ignore it.

use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use duma_openai::transcribe::SAMPLE_RATE;
use duma_platform::hotkeys::HotkeyEvent;
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, serde::Deserialize)]
pub(crate) struct Replay {
    /// Replaces the Supabase URL.
    pub api: String,
    /// Replaces the realtime transcription URL.
    pub realtime: String,
    /// A mono 24 kHz PCM16 WAV file that replaces the microphone.
    pub microphone: PathBuf,
    /// The window handle of the text field that counts as focused.
    pub field: isize,
}

pub(crate) fn get() -> Option<&'static Replay> {
    static REPLAY: LazyLock<Option<Replay>> = LazyLock::new(|| {
        let replay = std::env::var("DUMA_REPLAY").ok()?;
        Some(serde_json::from_str(&replay).expect("DUMA_REPLAY is not a replay"))
    });
    if cfg!(debug_assertions) {
        REPLAY.as_ref()
    } else {
        None
    }
}

/// Reads shortcuts from stdin: `+dictate` presses one and `-dictate` releases it.
pub(crate) fn keys(events: mpsc::Sender<HotkeyEvent>) {
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let _ = events.send(HotkeyEvent {
                name: line.trim_start_matches(['+', '-']).to_owned(),
                pressed: line.starts_with('+'),
                at: Instant::now(),
            });
        }
    });
}

/// Plays the recording at the pace it was spoken. The returned function stops it and gives back
/// what was played.
pub(crate) fn play(
    recording: &Path,
    mut on_chunk: impl FnMut(&[f32]) + Send + 'static,
) -> Result<impl FnOnce() -> Vec<f32> + use<>> {
    const CHUNK: Duration = Duration::from_millis(50);
    let samples = hound::WavReader::open(recording)
        .context("opening the replay recording")?
        .samples::<i16>()
        .map(|sample| Ok(f32::from(sample?) / f32::from(i16::MAX)))
        .collect::<Result<Vec<_>>>()?;
    let size = usize::try_from(SAMPLE_RATE / 20)?;
    let stopped = Arc::new(AtomicBool::new(false));
    let stop = Arc::clone(&stopped);
    let player = std::thread::spawn(move || {
        let mut played = Vec::new();
        for chunk in samples.chunks(size) {
            if stopped.load(Ordering::SeqCst) {
                break;
            }
            on_chunk(chunk);
            played.extend_from_slice(chunk);
            std::thread::sleep(CHUNK);
        }
        played
    });
    Ok(move || {
        stop.store(true, Ordering::SeqCst);
        player.join().unwrap_or_default()
    })
}
