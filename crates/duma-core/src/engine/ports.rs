//! Only the operations that touch hardware, the desktop or the network.
use super::Recording;
use super::recording::Chunks;
use anyhow::Result;
use duma_openai::transcribe::{self, Connection, Transcript};
use duma_platform::{Focus, InsertReport, hotkeys::Hotkeys};
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::backend::{Backend, Http};

pub(super) type Stop = Box<dyn FnOnce() -> Result<(Vec<f32>, Value)>>;

// A key release or Escape only requests a stop. Keep ownership through native
// teardown, even if the job future is dropped before it can collect the audio.
pub(super) struct Recorder {
    stop: Option<Stop>,
    _owner: tokio::sync::OwnedMutexGuard<()>,
}

impl Recorder {
    pub(super) async fn open(
        microphone: &Arc<tokio::sync::Mutex<()>>,
        ports: &impl Ports,
        device: Option<String>,
        chunks: Chunks,
        release: &tokio::sync::watch::Receiver<Recording>,
    ) -> Result<Self> {
        let owner = Arc::clone(microphone).lock_owned().await;
        // A waiting press may have ended during the previous native stop.
        anyhow::ensure!(
            !matches!(*release.borrow(), Recording::Stopped(_)),
            "shortcut released before microphone ready"
        );
        let stop = ports.record(device, chunks)?;
        Ok(Self {
            stop: Some(stop),
            _owner: owner,
        })
    }

    pub(super) fn stop(mut self) -> Result<(Vec<f32>, Value)> {
        self.stop.take().expect("the recorder stops once")()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop();
        }
    }
}

pub(super) trait Ports: Clone + Send + 'static {
    fn record(&self, device: Option<String>, chunks: Chunks) -> Result<Stop>;
    fn live(
        &self,
        secret: &str,
        keywords: &[String],
        audio: UnboundedReceiver<Vec<i16>>,
        source: duma_openai::transcribe::AudioSource,
    ) -> impl Future<Output = Transcript> + Send;
    fn backend(&self) -> &impl Backend;
    fn bind(&self, bindings: &[(String, String)]) -> Vec<(String, String)>;
    fn connect_keys(&mut self) {}
    fn disconnect_keys(&mut self) {}
    fn running(&self) -> bool;
    fn trusted(&self) -> bool;
    fn focus(&self) -> Focus;
    fn same_field(
        &self,
        prior: Option<&duma_platform::FieldHandle>,
        current: Option<&duma_platform::FieldHandle>,
    ) -> Option<bool> {
        prior?.same_field(current?).ok()
    }
    fn read(&self, focus: &mut Focus);
    fn copy_selection(
        &self,
        target: &Focus,
        trace: &mut duma_platform::CopyTrace,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<Option<String>>;
    fn clipboard(&self, text: &str) -> Result<()>;
    fn preserves_format(&self, _focus: &mut Focus, _source: &str, _output: &str) -> bool {
        true
    }
    fn replace(
        &self,
        text: &str,
        original: &Focus,
        source: &str,
        pressed_at: Instant,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<InsertReport>;
    fn paste(
        &self,
        text: &str,
        target: &Focus,
        after: duma_platform::ClipboardAfter,
        pressed_at: Instant,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<InsertReport>;
}

#[derive(Clone)]
pub(super) struct Native {
    pub hotkeys: Option<Hotkeys>,
    pub client: Http,
    pub events: std::sync::mpsc::Sender<duma_platform::hotkeys::HotkeyEvent>,
    pub key_error: Option<String>,
    #[cfg(feature = "audio")]
    pub ui: super::UiSink,
}

impl Ports for Native {
    #[cfg(not(feature = "audio"))]
    fn record(&self, _device: Option<String>, _chunks: Chunks) -> Result<Stop> {
        anyhow::bail!("microphone capture is disabled in this build")
    }

    #[cfg(feature = "audio")]
    fn record(&self, device: Option<String>, chunks: Chunks) -> Result<Stop> {
        let ui = Arc::clone(&self.ui);
        ui(super::UiEvent::Working { label: "Starting" });
        // Bracket input with mute. Opening or closing a Bluetooth mic can
        // change which output device Core Audio exposes.
        #[cfg(target_os = "macos")]
        let mute = duma_platform::audio::mute_output();
        let recording = duma_platform::audio::start(
            device,
            transcribe::SAMPLE_RATE,
            Box::new(move |samples| {
                ui(super::UiEvent::Level {
                    peak: duma_platform::audio::level(samples),
                });
                chunks.send(transcribe::pcm16(samples).collect());
            }),
        )?;
        Ok(Box::new(move || {
            let stopped = recording.stop();
            #[cfg(target_os = "macos")]
            drop(mute);
            drop(recording);
            let (samples, stats) = stopped?;
            Ok((samples, serde_json::to_value(stats)?))
        }))
    }

    async fn live(
        &self,
        secret: &str,
        keywords: &[String],
        audio: UnboundedReceiver<Vec<i16>>,
        source: duma_openai::transcribe::AudioSource,
    ) -> Transcript {
        let connection = match Connection::open(secret, keywords).await {
            Ok(connection) => connection,
            Err(record) => return record,
        };
        let session = connection.start();
        if !stream_audio(audio, |chunk| session.send_audio(chunk)).await {
            return Transcript::default();
        }
        session.finish(source).await
    }

    fn backend(&self) -> &impl Backend {
        &self.client
    }
    fn bind(&self, bindings: &[(String, String)]) -> Vec<(String, String)> {
        let errors = self
            .hotkeys
            .as_ref()
            .map_or_default(|keys| keys.set_bindings(bindings));
        #[cfg(target_os = "macos")]
        if crate::paths::Channel::current() == crate::paths::Channel::Prod {
            if self.running()
                && bindings
                    .iter()
                    .any(|(name, key)| name == super::DICTATE && key == "Fn")
                && !errors.iter().any(|(name, _)| name == super::DICTATE)
            {
                duma_platform::globe::acquire();
            } else {
                duma_platform::globe::release();
            }
        }
        errors
    }
    fn connect_keys(&mut self) {
        match Hotkeys::start(self.events.clone()) {
            Ok(keys) => {
                self.key_error = None;
                self.hotkeys = Some(keys);
            }
            Err(error) => {
                let message = format!("{error:#}");
                if self.key_error.as_ref() != Some(&message) {
                    log::error!("starting shortcuts: {message}");
                    self.key_error = Some(message);
                }
            }
        }
    }
    fn disconnect_keys(&mut self) {
        #[cfg(target_os = "macos")]
        duma_platform::globe::release();
        self.hotkeys = None;
    }
    fn running(&self) -> bool {
        self.hotkeys.as_ref().is_some_and(Hotkeys::is_running)
    }
    fn trusted(&self) -> bool {
        duma_platform::accessibility_trusted()
    }
    fn focus(&self) -> Focus {
        duma_platform::focus_without_text()
    }
    fn read(&self, focus: &mut Focus) {
        if let Some(field) = &focus.field {
            match field.read() {
                Ok(state) => focus.state = state,
                Err(error) => focus.read_error = Some(error.to_string()),
            }
        }
    }
    fn copy_selection(
        &self,
        target: &Focus,
        trace: &mut duma_platform::CopyTrace,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<Option<String>> {
        duma_platform::capture_selection_via_clipboard(target, trace, steps)
    }
    #[cfg(target_os = "macos")]
    fn preserves_format(&self, focus: &mut Focus, source: &str, output: &str) -> bool {
        focus.prepare_formatting(source, output)
    }
    fn replace(
        &self,
        text: &str,
        original: &Focus,
        source: &str,
        pressed_at: Instant,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<InsertReport> {
        duma_platform::replace_selection(text, original, source, pressed_at, steps)
    }
    fn clipboard(&self, text: &str) -> Result<()> {
        duma_platform::set_clipboard_text(text)
    }
    fn paste(
        &self,
        text: &str,
        target: &Focus,
        after: duma_platform::ClipboardAfter,
        pressed_at: Instant,
        steps: &mut duma_platform::ClipboardTimings,
    ) -> Result<InsertReport> {
        duma_platform::insert_text(text, target, after, pressed_at, steps)
    }
}

// Keep opening the socket in parallel with capture, but never append or commit
// an all-zero stream. Retain up to the API's 100 ms minimum before late speech.
pub(super) async fn stream_audio(
    mut audio: UnboundedReceiver<Vec<i16>>,
    mut send: impl FnMut(&[i16]) -> bool,
) -> bool {
    let mut started = false;
    let mut leading = 0;
    while let Some(chunk) = audio.recv().await {
        if !started {
            if chunk.iter().all(|&s| s == 0) {
                leading = (leading + chunk.len()).min(transcribe::MIN_SAMPLES);
                continue;
            }
            started = true;
            if leading > 0 && !send(&[0; transcribe::MIN_SAMPLES][..leading]) {
                break;
            }
        }
        if !send(&chunk) {
            break;
        }
    }
    started
}
