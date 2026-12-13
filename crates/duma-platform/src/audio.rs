//! Microphone capture via `handy-recorder` (WASAPI / `CoreAudio`), delivered as mono f32 at the requested rate.

use std::fmt;
use std::time::{Duration, Instant};

use anyhow::Result;
use handy_recorder::{AudioChunk, Channels, EndReason, Permission, Recorder, RecorderConfig, Sink};
use serde::Serialize;

#[cfg(target_os = "macos")]
mod output;
#[cfg(target_os = "macos")]
pub use output::mute_output;

/// 50 ms chunks: small enough that little audio is pending when the user releases the key.
const CHUNK_MS: u32 = 50;

/// The recorder opens a device by ID, even when two inputs share a name.
#[derive(Debug, Serialize)]
pub struct InputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

impl From<handy_recorder::InputDevice> for InputDevice {
    fn from(device: handy_recorder::InputDevice) -> Self {
        Self {
            id: device.id,
            name: device.name,
            is_default: device.is_default,
        }
    }
}

/// Permission and device readiness are separate. Unknown platforms can still test capture.
pub fn permission() -> &'static str {
    match handy_recorder::permission_status() {
        Permission::Denied => "denied",
        Permission::NotDetermined => "prompt",
        Permission::Granted => "granted",
        _ => "unknown",
    }
}

/// Request access without opening a recorder or waiting for the system sheet.
#[cfg(target_os = "macos")]
pub fn request_microphone() {
    use objc2_av_foundation::{AVCaptureDevice, AVMediaTypeAudio};
    let done = block2::RcBlock::new(|_: objc2::runtime::Bool| {});
    // SAFETY: the framework supplies the audio media type and copies the capture-free block.
    unsafe {
        if let Some(audio) = AVMediaTypeAudio {
            AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &done);
        }
    }
}

/// Compress peaks for a tiny level meter without forwarding audio to the webview.
pub fn level(samples: &[f32]) -> f32 {
    let peak = samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
    // A sub-LSB peak is still zero in the PCM16 sent for transcription.
    if peak * f32::from(i16::MAX) < 1.0 {
        return 0.0;
    }
    (peak.sqrt() * 200.0).min(100.0)
}

/// End as soon as a non-silent chunk arrives. Never wait for a permission dialog here.
pub fn test_microphone(
    device: Option<String>,
    meter: impl Fn(f32) + Send + 'static,
) -> Result<InputDevice> {
    anyhow::ensure!(
        !matches!(permission(), "denied" | "prompt"),
        "microphone permission denied"
    );
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let recording = start(
        device,
        24_000,
        Box::new(move |samples| {
            let peak = level(samples);
            meter(peak);
            if peak > 0.0 {
                let _ = tx.try_send(());
            }
        }),
    )?;
    let heard = rx.recv_timeout(Duration::from_secs(2)).is_ok();
    let stopped = recording.recorder.stop()?;
    if let EndReason::RecorderFailed(error) = stopped.end_reason {
        return Err(error.into());
    }
    anyhow::ensure!(!stopped.sink.samples.is_empty(), "no input received");
    anyhow::ensure!(heard, "microphone silent");
    Ok(recording.recorder.info().device.clone().into())
}

/// Lists selectable inputs without starting a recording.
pub fn input_devices() -> Result<Vec<InputDevice>> {
    Ok(handy_recorder::list_input_devices()?
        .into_iter()
        .map(InputDevice::from)
        .collect())
}

/// Receives each chunk of mono samples on the capture thread.
pub type ChunkHandler = Box<dyn FnMut(&[f32]) + Send>;

/// Delivers chunks to a callback and collects a full copy of the recording.
struct StreamSink {
    on_chunk: ChunkHandler,
    samples: Vec<f32>,
    first_audio: Option<Instant>,
}

impl Sink for StreamSink {
    fn process_chunk(&mut self, chunk: AudioChunk<'_>) {
        let real = &chunk.samples[..chunk.valid_frames * usize::from(chunk.channels)];
        if self.first_audio.is_none() {
            self.first_audio = Some(Instant::now());
        }
        self.samples.extend_from_slice(real);
        (self.on_chunk)(real);
    }
}

/// An active microphone recording.
pub struct Recording {
    recorder: Recorder<StreamSink>,
    started: Instant,
    device_name: String,
    open_ms: u64,
}

impl fmt::Debug for Recording {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Recording")
            .field("started", &self.started)
            .field("device_name", &self.device_name)
            .field("open_ms", &self.open_ms)
            .finish_non_exhaustive()
    }
}

/// Timing and device information collected during a recording.
#[derive(Debug, Serialize)]
pub struct RecordingStats {
    /// Name of the recording device.
    pub device_name: String,
    /// Sample rate in hertz.
    pub sample_rate: u32,
    /// Time to open the input device, in milliseconds.
    pub open_ms: u64,
    /// From start to the first audio chunk.
    pub first_audio_ms: Option<u64>,
    /// Time from the start request to the stopped recording.
    pub duration_ms: u64,
    /// Frames lost during capture.
    pub dropped_frames: u64,
    /// Recorder's reason for ending capture.
    pub end_reason: String,
}

/// Opens the microphone and streams mono audio at `sample_rate` into `on_chunk`.
pub fn start(
    device: Option<String>,
    sample_rate: u32,
    on_chunk: ChunkHandler,
) -> Result<Recording> {
    let started = Instant::now();
    let config = RecorderConfig {
        device,
        sample_rate: Some(sample_rate),
        channels: Channels::MixToMono,
        frames_per_chunk: Some(usize::try_from(
            u64::from(sample_rate) * u64::from(CHUNK_MS) / 1000,
        )?),
        take_headset: false,
    };
    let recorder = Recorder::open_with_failure_handler(config, |error| {
        log::error!("microphone failed: {error}");
    })?;
    let device_name = recorder.info().device.name.clone();
    let open_ms = crate::duration_ms(started.elapsed());
    recorder
        .start(StreamSink {
            on_chunk,
            samples: Vec::new(),
            first_audio: None,
        })
        .map_err(|e| anyhow::anyhow!("starting the microphone: {}", e.error))?;
    Ok(Recording {
        recorder,
        started,
        device_name,
        open_ms,
    })
}

impl Recording {
    /// Stops and returns every sample recorded.
    pub fn stop(self) -> Result<(Vec<f32>, RecordingStats)> {
        let sample_rate = self.recorder.info().format.sample_rate;
        let stopped = self.recorder.stop()?;
        let stats = RecordingStats {
            device_name: self.device_name,
            sample_rate,
            open_ms: self.open_ms,
            first_audio_ms: stopped
                .sink
                .first_audio
                .map(|t| crate::duration_ms(t.duration_since(self.started))),
            duration_ms: crate::duration_ms(self.started.elapsed()),
            dropped_frames: stopped.dropped_frames,
            end_reason: format!("{:?}", stopped.end_reason),
        };
        Ok((stopped.sink.samples, stats))
    }
}

#[cfg(test)]
mod tests {
    use super::level;

    #[test]
    fn meter_requires_a_representable_pcm16_sample() {
        let step = 1.0 / f32::from(i16::MAX);
        assert!(
            level(&[0.0, -0.0, step / 2.0]) <= 0.0,
            "silent after conversion"
        );
        assert!(level(&[-step]) > 0.0, "one negative PCM16 unit is signal");
    }
}
