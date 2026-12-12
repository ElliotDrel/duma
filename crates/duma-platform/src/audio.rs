//! Microphone capture via `handy-recorder` (WASAPI / `CoreAudio`), delivered as mono f32 at the requested rate.

use std::fmt;
use std::time::Instant;

use anyhow::Result;
use handy_recorder::{AudioChunk, Channels, Recorder, RecorderConfig, Sink};
use serde::Serialize;

/// 50 ms chunks: small enough that little audio is pending when the user releases the key.
const CHUNK_MS: u32 = 50;

/// Receives each chunk of mono samples on the capture thread.
pub type ChunkHandler = Box<dyn FnMut(&[f32]) + Send>;

/// Delivers chunks to a callback and collects a full copy of the recording.
pub struct StreamSink {
    on_chunk: ChunkHandler,
    samples: Vec<f32>,
    first_audio: Option<Instant>,
}

impl fmt::Debug for StreamSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamSink")
            .field("sample_count", &self.samples.len())
            .field("first_audio", &self.first_audio)
            .finish_non_exhaustive()
    }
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
    /// Name of the recording device.
    pub device_name: String,
    /// Time to open the input device, in milliseconds.
    pub open_ms: u64,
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
///
/// # Errors
/// Returns an error if the capture configuration, device, or stream cannot be started.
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
    ///
    /// # Errors
    /// Returns an error if the recorder fails to stop or return its samples.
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

/// Lists available input device names.
pub fn input_devices() -> Vec<String> {
    handy_recorder::list_input_devices()
        .map(|devices| devices.into_iter().map(|d| d.name).collect())
        .unwrap_or_default()
}
