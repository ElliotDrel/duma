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

// The stable Core Audio UID on this Mac. A Bluetooth output change can also
// move the system input to the headset, switching it to call-quality audio.
#[cfg(target_os = "macos")]
const BUILT_IN: &str = "coreaudio:BuiltInMicrophoneDevice";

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
    let devices = handy_recorder::list_input_devices()?
        .into_iter()
        .map(InputDevice::from)
        .collect();
    #[cfg(target_os = "macos")]
    let devices = preferred_first(devices);
    Ok(devices)
}

#[cfg(target_os = "macos")]
fn preferred_first(mut inputs: Vec<InputDevice>) -> Vec<InputDevice> {
    inputs.sort_by_key(|d| (d.id != BUILT_IN, !d.is_default));
    // Settings uses this flag to show what automatic selection will use.
    for (i, input) in inputs.iter_mut().enumerate() {
        input.is_default = i == 0;
    }
    inputs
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
    #[cfg(target_os = "macos")]
    let device = Some(device.unwrap_or_else(|| BUILT_IN.to_owned()));
    let config = RecorderConfig {
        device,
        sample_rate: Some(sample_rate),
        channels: Channels::MixToMono,
        frames_per_chunk: Some(usize::try_from(
            u64::from(sample_rate) * u64::from(CHUNK_MS) / 1000,
        )?),
        take_headset: false,
    };
    let open = |config| {
        Recorder::open_with_failure_handler(config, |error| {
            log::error!("microphone failed: {error}");
        })
    };
    // Don't enumerate every device on every key-down. Re-resolve only on
    // failure, and never overwrite the user's saved ID when falling back.
    #[cfg(target_os = "macos")]
    let recorder = open(config.clone()).or_else(|mut error| {
        if error.kind() == handy_recorder::ErrorKind::PermissionDenied {
            return Err(error);
        }
        let inputs = input_devices().unwrap_or_default();
        for input in inputs {
            if config.device.as_deref() == Some(&input.id) {
                continue;
            }
            log::warn!("microphone open failed ({error}), trying {}", input.name);
            match open(RecorderConfig {
                device: Some(input.id),
                ..config.clone()
            }) {
                Ok(recorder) => return Ok(recorder),
                Err(e) => error = e,
            }
            if error.kind() == handy_recorder::ErrorKind::PermissionDenied {
                break;
            }
        }
        Err(error)
    })?;
    #[cfg(not(target_os = "macos"))]
    let recorder = open(config)?;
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
    pub fn stop(&self) -> Result<(Vec<f32>, RecordingStats)> {
        let sample_rate = self.recorder.info().format.sample_rate;
        let stopped = self.recorder.stop()?;
        let stats = RecordingStats {
            device_name: self.device_name.clone(),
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

    #[cfg(target_os = "macos")]
    #[test]
    fn automatic_input_prefers_mac_then_default_then_any_available_device() {
        use super::{BUILT_IN, InputDevice, preferred_first};
        let mic = |id: &str, default| InputDevice {
            id: id.into(),
            name: String::new(),
            is_default: default,
        };
        let inputs = preferred_first(vec![
            mic("usb", false),
            mic("beats", true),
            mic(BUILT_IN, false),
        ]);
        assert_eq!(
            inputs.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            [BUILT_IN, "beats", "usb"]
        );
        assert!(inputs[0].is_default);
        assert!(!inputs[1].is_default);
        assert_eq!(
            preferred_first(vec![mic("usb", false), mic("beats", true)])[0].id,
            "beats"
        );
        assert!(preferred_first(vec![mic("usb", false)])[0].is_default);
    }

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
