//! Only the operations that touch hardware, the desktop or the network.
use anyhow::Result;
use duma_openai::file_transcribe::FileTranscript;
use duma_openai::responses::{KeyCheck, ResponseOutcome, ResponseRequest, ResponsesClient};
#[cfg(feature = "audio")]
use duma_openai::transcribe;
use duma_openai::transcribe::{Connection, TranscribeConfig, Transcript};
use duma_platform::{Focus, InsertReport, hotkeys::Hotkeys};
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::config;

pub(super) type Stop = Box<dyn FnOnce() -> Result<(Vec<f32>, Value)>>;
pub(super) trait Ports: Clone + Send + 'static {
    fn record(&self, device: Option<String>, chunks: UnboundedSender<Vec<i16>>) -> Result<Stop>;
    fn live(
        &self,
        key: &str,
        audio: UnboundedReceiver<Vec<i16>>,
    ) -> impl Future<Output = Transcript> + Send;
    async fn fallback(&self, key: &str, wav: Vec<u8>) -> FileTranscript;
    async fn complete(&self, key: &str, request: &ResponseRequest) -> ResponseOutcome;
    fn key(&self) -> Option<String>;
    fn check_key(&self, key: &str) -> impl Future<Output = KeyCheck> + Send;
    fn store_key(&self, key: &str) -> Result<()>;
    fn bind(&self, bindings: &[(String, String)]) -> Vec<(String, String)>;
    fn trusted(&self) -> bool;
    fn focus(&self) -> Focus;
    fn read(&self, focus: &mut Focus);
    fn focused(&self, original: &Focus) -> bool;
    fn copy_selection(&self) -> Result<Option<String>>;
    fn clipboard(&self, text: &str) -> Result<()>;
    fn paste(&self, text: &str, target: Option<&Focus>) -> Result<InsertReport>;
}

#[derive(Clone)]
pub(super) struct Native {
    pub hotkeys: Option<Hotkeys>,
    pub client: ResponsesClient,
}

impl Ports for Native {
    #[cfg(not(feature = "audio"))]
    fn record(&self, _device: Option<String>, _chunks: UnboundedSender<Vec<i16>>) -> Result<Stop> {
        anyhow::bail!("microphone capture is disabled in this build")
    }

    #[cfg(feature = "audio")]
    fn record(&self, device: Option<String>, chunks: UnboundedSender<Vec<i16>>) -> Result<Stop> {
        let recording = duma_platform::audio::start(
            device,
            transcribe::SAMPLE_RATE,
            Box::new(move |samples| {
                let _ = chunks.send(transcribe::to_pcm16(samples));
            }),
        )?;
        Ok(Box::new(move || {
            let (samples, stats) = recording.stop()?;
            Ok((samples, serde_json::to_value(stats)?))
        }))
    }

    async fn live(&self, key: &str, mut audio: UnboundedReceiver<Vec<i16>>) -> Transcript {
        let client = self.client.clone();
        let warm_key = key.to_owned();
        tokio::spawn(async move { client.warm(&warm_key, config::POLISH.model).await });
        let connection = match Connection::open(key, &TranscribeConfig::default()).await {
            Ok(connection) => connection,
            Err(record) => return record,
        };
        let session = connection.start();
        while let Some(chunk) = audio.recv().await {
            if !session.send_audio(&chunk) {
                break;
            }
        }
        session.finish().await
    }
    async fn fallback(&self, key: &str, wav: Vec<u8>) -> FileTranscript {
        self.client
            .transcribe_wav(key, config::FALLBACK_TRANSCRIPTION_MODEL, wav, None)
            .await
    }

    async fn complete(&self, key: &str, request: &ResponseRequest) -> ResponseOutcome {
        self.client.create(key, request).await
    }

    async fn check_key(&self, key: &str) -> KeyCheck {
        self.client.check_key(key).await
    }

    fn key(&self) -> Option<String> {
        crate::secrets::api_key()
    }
    fn store_key(&self, key: &str) -> Result<()> {
        crate::secrets::set_api_key(key)
    }
    fn bind(&self, bindings: &[(String, String)]) -> Vec<(String, String)> {
        match &self.hotkeys {
            Some(keys) if keys.is_running() => keys.set_bindings(bindings),
            // Startup already reported that the listener could not start.
            None => Vec::new(),
            Some(_) => bindings
                .iter()
                .filter(|(_, binding)| !binding.trim().is_empty())
                .map(|(name, _)| (name.clone(), "the shortcut listener stopped".into()))
                .collect(),
        }
    }
    fn trusted(&self) -> bool {
        duma_platform::accessibility_trusted()
    }
    fn focus(&self) -> Focus {
        duma_platform::focus_without_text()
    }
    fn read(&self, focus: &mut Focus) {
        if let Some(field) = &focus.field {
            focus.state = field.read().unwrap_or_default();
        }
    }
    fn focused(&self, original: &Focus) -> bool {
        original
            .field
            .as_ref()
            .is_some_and(duma_platform::FieldHandle::is_focused)
    }
    fn copy_selection(&self) -> Result<Option<String>> {
        duma_platform::capture_selection_via_clipboard()
    }
    fn clipboard(&self, text: &str) -> Result<()> {
        duma_platform::set_clipboard_text(text)
    }
    fn paste(&self, text: &str, target: Option<&Focus>) -> Result<InsertReport> {
        duma_platform::insert_text(text, target.and_then(|f| f.field.as_ref()))
    }
}
