//! Streaming transcription through `wss://api.openai.com/v1/realtime?intent=transcription`.
//!
//! Audio is mono PCM16 at 24 kHz. The socket is opened and configured (waiting for
//! `session.updated`) while the user starts speaking; audio is streamed as it arrives and committed
//! once at the end. The final transcript is `conversation.item.input_audio_transcription.completed`.
//! Docs: <https://developers.openai.com/api/docs/guides/realtime-transcription>

use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

pub const SAMPLE_RATE: u32 = 24_000;
const URL: &str = "wss://api.openai.com/v1/realtime?intent=transcription";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
/// After commit, how long to wait for the final transcript.
const COMPLETION_TIMEOUT: Duration = Duration::from_secs(3);

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

fn session_update() -> Value {
    json!({
        "type": "session.update",
        "session": {
            "type": "transcription",
            "audio": { "input": {
                "format": { "type": "audio/pcm", "rate": SAMPLE_RATE },
                "transcription": {"model":"gpt-live-transcribe", "delay":"low"},
                "turn_detection": Value::Null
            }}
        }
    })
}

/// An open socket whose transcription session has been configured and acknowledged.
#[derive(Debug)]
pub struct Connection {
    ws: Ws,
    record: Transcript,
    started: Instant,
}

impl Connection {
    /// Connects, sends `session.update` and waits for `session.updated`, so a bad configuration fails here
    /// rather than mid-dictation.
    #[expect(
        clippy::result_large_err,
        reason = "the caller logs the full failed session, including timings"
    )]
    pub async fn open(client_secret: &str) -> Result<Self, Transcript> {
        let started = Instant::now();
        let mut record = Transcript::default();
        match timeout(
            CONNECT_TIMEOUT,
            open_inner(client_secret, &mut record, started),
        )
        .await
        {
            Ok(Ok(ws)) => Ok(Self {
                ws,
                record,
                started,
            }),
            Ok(Err(error)) => Err(record.failed(error.to_string())),
            Err(_) => Err(record.failed("timed out opening the transcription session".into())),
        }
    }

    /// Starts streaming.
    pub fn start(self) -> LiveSession {
        let (tx, rx) = mpsc::unbounded_channel();
        let (mut done_tx, done_rx) = oneshot::channel();
        tokio::spawn(async move {
            let mut record = self.record;
            let result = tokio::select! {
                () = done_tx.closed() => return,
                result = run(self.ws, rx, &mut record, self.started) => result,
            };
            if let Err(error) = result {
                record.error.get_or_insert(error.to_string());
            }
            let _ = done_tx.send(record);
        });
        LiveSession { tx, done: done_rx }
    }
}

fn handshake(client_secret: &str) -> Result<tokio_tungstenite::tungstenite::http::Request<()>> {
    let mut request = URL.into_client_request()?;
    let mut bearer = format!("Bearer {client_secret}")
        .parse::<tokio_tungstenite::tungstenite::http::HeaderValue>()?;
    bearer.set_sensitive(true);
    request.headers_mut().insert("Authorization", bearer);
    Ok(request)
}

async fn open_inner(client_secret: &str, record: &mut Transcript, started: Instant) -> Result<Ws> {
    let request = handshake(client_secret)?;
    let (mut ws, _response) = tokio_tungstenite::connect_async_with_config(request, None, true)
        .await
        .context("connecting to the realtime transcription socket")?;
    record.connect_ms = ms(started);
    let update = session_update();
    ws.send(Message::text(update.to_string())).await?;
    while let Some(message) = ws.next().await {
        let event = parse(message?)?;
        match event["type"].as_str() {
            Some("session.updated") => {
                record.session_ready_ms = Some(ms(started));
                return Ok(ws);
            }
            Some("error") => bail!("transcription session rejected"),
            _ => {}
        }
    }
    bail!("socket closed before the session was ready")
}

fn ms(started: Instant) -> u128 {
    started.elapsed().as_millis()
}

fn parse(message: Message) -> Result<Value> {
    match message {
        Message::Text(text) => Ok(serde_json::from_str(&text)?),
        Message::Close(_) => bail!("server closed the socket"),
        _ => Ok(Value::Null),
    }
}

enum Command {
    Audio(Vec<u8>),
    Commit,
}

#[derive(Debug)]
pub struct LiveSession {
    tx: mpsc::UnboundedSender<Command>,
    done: oneshot::Receiver<Transcript>,
}

impl LiveSession {
    /// Queues mono PCM16 samples at 24 kHz. Returns false once the session has failed.
    pub fn send_audio(&self, samples: &[i16]) -> bool {
        let mut bytes = Vec::with_capacity(samples.len() * 2);
        for s in samples {
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        self.tx.send(Command::Audio(bytes)).is_ok()
    }

    /// Commits the audio and waits for the final transcript (bounded). Check `error` on the result.
    pub async fn finish(self) -> Transcript {
        let _ = self.tx.send(Command::Commit);
        match timeout(COMPLETION_TIMEOUT + SEND_TIMEOUT * 2, self.done).await {
            Ok(Ok(record)) => record,
            Ok(Err(_)) => {
                Transcript::default().failed("transcription task ended unexpectedly".into())
            }
            Err(_) => {
                Transcript::default().failed("timed out waiting for the transcription task".into())
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Transcript {
    pub text: String,
    #[serde(skip)]
    pub error: Option<String>,
    pub item_id: Option<String>,
    pub connect_ms: u128,
    pub session_ready_ms: Option<u128>,
    pub first_delta_ms: Option<u128>,
    pub commit_sent_ms: Option<u128>,
    pub committed_ms: Option<u128>,
    pub final_ms: Option<u128>,
    /// From commit to the final transcript: what the user waits for after releasing the key.
    pub commit_to_final_ms: Option<u128>,
    pub audio_chunks_sent: usize,
    pub audio_bytes_sent: usize,
    /// The audio was too short to commit (< 100 ms), so no request was made.
    pub too_short: bool,
}

impl Transcript {
    fn failed(mut self, error: String) -> Self {
        self.error = Some(error);
        self
    }
}

async fn send(
    sink: &mut futures_util::stream::SplitSink<Ws, Message>,
    event: &Value,
) -> Result<()> {
    timeout(SEND_TIMEOUT, sink.send(Message::text(event.to_string())))
        .await
        .map_err(|_| anyhow!("timed out sending to the transcription socket"))??;
    Ok(())
}

async fn run(
    ws: Ws,
    mut rx: mpsc::UnboundedReceiver<Command>,
    out: &mut Transcript,
    started: Instant,
) -> Result<()> {
    let (mut sink, mut stream) = ws.split();
    let mut committed_at: Option<Instant> = None;
    let mut input_open = true;
    let deadline = tokio::time::sleep(Duration::from_mins(30));
    tokio::pin!(deadline);

    loop {
        tokio::select! {
            command = rx.recv(), if input_open => match command {
                Some(Command::Audio(bytes)) => {
                    out.audio_chunks_sent += 1;
                    out.audio_bytes_sent += bytes.len();
                    let audio = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    send(&mut sink, &json!({ "type": "input_audio_buffer.append", "audio": audio })).await?;
                }
                Some(Command::Commit) => {
                    input_open = false;
                    // The API rejects commits under ~100 ms of audio; treat that as silence.
                    if out.audio_bytes_sent < usize::try_from(SAMPLE_RATE / 10)? * 2 {
                        out.too_short = true;
                        let _ = sink.close().await;
                        return Ok(());
                    }
                    let commit = json!({ "type": "input_audio_buffer.commit" });
                    committed_at = Some(Instant::now());
                    out.commit_sent_ms = Some(ms(started));
                    deadline.as_mut().reset(tokio::time::Instant::now() + COMPLETION_TIMEOUT);
                    send(&mut sink, &commit).await?;
                }
                None => {
                    let _ = sink.close().await;
                    bail!("transcription cancelled");
                }
            },
            message = stream.next() => {
                let message = match message {
                    Some(Ok(m)) => m,
                    Some(Err(e)) => return Err(e).context("realtime socket error"),
                    None => bail!("realtime socket closed before the final transcript"),
                };
                let event = parse(message)?;
                match event["type"].as_str().unwrap_or_default() {
                    "conversation.item.input_audio_transcription.delta" => {
                        out.first_delta_ms.get_or_insert(ms(started));
                    }
                    "input_audio_buffer.committed" => {
                        out.committed_ms = Some(ms(started));
                        out.item_id = event["item_id"].as_str().map(str::to_string);
                    }
                    "conversation.item.input_audio_transcription.completed" => {
                        let item = event["item_id"].as_str();
                        if committed_at.is_some() && (out.item_id.is_none() || item == out.item_id.as_deref()) {
                            out.text = event["transcript"].as_str().unwrap_or_default().to_string();
                            out.final_ms = Some(ms(started));
                            out.commit_to_final_ms = committed_at.map(ms);
                            let _ = sink.close().await;
                            return Ok(());
                        }
                    }
                    "conversation.item.input_audio_transcription.failed" | "error" => bail!("transcription failed"),
                    _ => {}
                }
            }
            () = &mut deadline => bail!("timed out waiting for the final transcript"),
        }
    }
}

/// Converts f32 samples in [-1, 1] to PCM16.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "PCM16 intentionally discards fractional samples after clamping"
)]
pub fn to_pcm16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_update_matches_documented_shape() {
        let update = session_update();
        assert_eq!(update["session"]["type"], "transcription");
        let input = &update["session"]["audio"]["input"];
        assert_eq!(input["format"]["rate"], 24_000);
        assert_eq!(input["transcription"]["model"], "gpt-live-transcribe");
        assert_eq!(input["transcription"]["delay"], "low");
        assert!(input["turn_detection"].is_null());
        assert!(input["transcription"].get("prompt").is_none());
    }

    #[test]
    fn secret_is_only_in_the_sensitive_authorization_header() {
        let request = handshake("test-secret").unwrap();
        assert_eq!(request.uri(), URL);
        let bearer = &request.headers()["Authorization"];
        assert_eq!(bearer, "Bearer test-secret");
        assert!(bearer.is_sensitive());
        assert!(!format!("{request:?}").contains("test-secret"));
    }

    #[test]
    fn pcm16_clamps() {
        assert_eq!(to_pcm16(&[2.0, -2.0, 0.0]), vec![i16::MAX, -i16::MAX, 0]);
    }
}
