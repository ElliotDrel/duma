//! Streaming transcription through `wss://api.openai.com/v1/realtime?intent=transcription`.
//!
//! Audio is mono PCM16 at 24 kHz. The socket is opened and configured (waiting for
//! `session.updated`) while the user starts speaking; audio is streamed as it arrives and committed
//! once at the end. The final transcript is `conversation.item.input_audio_transcription.completed`.
//! Docs: <https://developers.openai.com/api/docs/guides/realtime-transcription>

use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error as SocketError, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

pub const SAMPLE_RATE: u32 = 24_000;
/// Minimum audio length for a commit (100 ms).
pub const MIN_SAMPLES: usize = 2_400;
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

    pub fn start(self) -> LiveSession {
        let (tx, rx) = mpsc::unbounded_channel();
        let (mut done_tx, done_rx) = oneshot::channel();
        let session_ready_ms = self.record.session_ready_ms;
        tokio::spawn(async move {
            let mut record = self.record;
            let result = tokio::select! {
                () = done_tx.closed() => return,
                result = run(self.ws, rx, &mut record, self.started) => result,
            };
            if let Err(error) = result {
                // The alternate form keeps the cause of a dropped socket.
                record.error.get_or_insert(format!("{error:#}"));
            }
            let _ = done_tx.send(record);
        });
        LiveSession {
            tx,
            done: done_rx,
            session_ready_ms,
        }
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

fn connection_error(error: &SocketError) -> anyhow::Error {
    match error {
        SocketError::Http(response) => {
            anyhow!("realtime connection failed: HTTP {}", response.status())
        }
        _ => anyhow!("realtime connection failed: {error}"),
    }
}

/// One TLS setup for every connection. Reconnecting resumes the previous session, which skips the
/// certificate chain and the reload of the system roots.
fn tls() -> Result<Connector> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    if let Some(config) = CONFIG.get() {
        return Ok(Connector::Rustls(Arc::clone(config)));
    }
    let mut roots = rustls::RootCertStore::empty();
    let found = rustls_native_certs::load_native_certs();
    let (added, _) = roots.add_parsable_certificates(found.certs);
    // Not cached, so a failed read is retried on the next dictation.
    ensure!(added > 0, "no system root certificates: {:?}", found.errors);
    let config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::clone(
        CONFIG.get_or_init(|| Arc::new(config)),
    )))
}

async fn open_inner(client_secret: &str, record: &mut Transcript, started: Instant) -> Result<Ws> {
    let request = handshake(client_secret)?;
    let (mut ws, _response) =
        tokio_tungstenite::connect_async_tls_with_config(request, None, true, Some(tls()?))
            .await
            .map_err(|error| connection_error(&error))?;
    record.connect_ms = ms(started);
    let update = session_update();
    ws.send(Message::text(update.to_string())).await?;
    while let Some(message) = ws.next().await {
        let event = parse(message?)?;
        if event["type"] == "session.updated" {
            record.session_ready_ms = Some(ms(started));
            return Ok(ws);
        }
    }
    bail!("socket closed before the session was ready")
}

fn ms(started: Instant) -> u128 {
    started.elapsed().as_millis()
}

fn parse(message: Message) -> Result<Value> {
    let event: Value = match message {
        Message::Text(text) => serde_json::from_str(&text)?,
        Message::Close(Some(frame)) => bail!(
            "server closed the socket ({}): {}",
            u16::from(frame.code),
            frame.reason
        ),
        Message::Close(None) => bail!("server closed the socket"),
        _ => return Ok(Value::Null),
    };
    if matches!(
        event["type"].as_str(),
        Some("error" | "conversation.item.input_audio_transcription.failed")
    ) {
        let error = &event["error"];
        bail!(
            "transcription failed: type={}, code={}, message={}",
            error["type"].as_str().unwrap_or("unknown"),
            error["code"].as_str().unwrap_or("unknown"),
            error["message"].as_str().unwrap_or("unknown")
        );
    }
    Ok(event)
}

enum Command {
    Audio(Vec<u8>),
    Commit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioSource {
    Microphone,
    Recording,
}

#[derive(Debug)]
pub struct LiveSession {
    tx: mpsc::UnboundedSender<Command>,
    done: oneshot::Receiver<Transcript>,
    session_ready_ms: Option<u128>,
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
    pub async fn finish(self, source: AudioSource) -> Transcript {
        let _ = self.tx.send(Command::Commit);
        let failure = Transcript {
            session_ready_ms: self.session_ready_ms,
            ..Transcript::default()
        };
        // On replay the entire recording may still be queued. The socket task
        // still limits each send and starts its final-response timer at commit.
        let limit = if source == AudioSource::Recording {
            Duration::from_mins(3)
        } else {
            COMPLETION_TIMEOUT + SEND_TIMEOUT * 2
        };
        match timeout(limit, self.done).await {
            Ok(Ok(record)) => record,
            Ok(Err(_)) => failure.failed("transcription task ended unexpectedly".into()),
            Err(_) => failure.failed("timed out waiting for the transcription task".into()),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Transcript {
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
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
                    if out.audio_bytes_sent < MIN_SAMPLES * 2 {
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
pub fn pcm16(samples: &[f32]) -> impl Iterator<Item = i16> {
    samples
        .iter()
        .map(|s| (s.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)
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
    fn connection_failure_preserves_the_transport_cause() {
        let error = SocketError::Io(std::io::Error::new(
            std::io::ErrorKind::ConnectionRefused,
            "test connection refused",
        ));
        let message = connection_error(&error).to_string();
        assert!(message.contains("test connection refused"));
    }

    #[test]
    fn secret_is_only_in_the_sensitive_authorization_header() {
        let request = handshake("test-secret").unwrap();
        assert_eq!(request.uri(), URL);
        let bearer = &request.headers()["Authorization"];
        assert_eq!(bearer, "Bearer test-secret");
        assert!(bearer.is_sensitive());
        assert!(!format!("{request:?}").contains("test-secret"));
        let response = tokio_tungstenite::tungstenite::http::Response::builder()
            .status(401)
            .header("Authorization", bearer)
            .header("X-Private", "private-header")
            .body(Some(b"private-body".to_vec()))
            .unwrap();
        let error = connection_error(&SocketError::Http(Box::new(response)));
        let record = Transcript::default().failed(error.to_string());
        let log = json!(record).to_string();
        assert!(log.contains("HTTP 401"));
        for private in [
            "test-secret",
            "Authorization",
            "private-header",
            "private-body",
        ] {
            assert!(!log.contains(private));
        }
    }

    #[test]
    fn server_errors_and_close_frames_explain_transcription_failures() {
        use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
        for kind in [
            "error",
            "conversation.item.input_audio_transcription.failed",
        ] {
            let event = json!({"type":kind,"error":{"type":"invalid_request_error",
                "code":"invalid_value","message":"Unsupported format","other":"private"}});
            let error = parse(Message::text(event.to_string())).unwrap_err();
            assert_eq!(
                error.to_string(),
                "transcription failed: type=invalid_request_error, code=invalid_value, message=Unsupported format"
            );
        }
        let frame = CloseFrame {
            code: CloseCode::Policy,
            reason: "session expired".into(),
        };
        let error = parse(Message::Close(Some(frame))).unwrap_err();
        assert_eq!(
            error.to_string(),
            "server closed the socket (1008): session expired"
        );
    }

    /// A live session against a local socket, plus the server's end of it.
    async fn local_session() -> (LiveSession, WebSocketStream<TcpStream>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let client = async {
            let tcp = TcpStream::connect(address).await.unwrap();
            let url = format!("ws://{address}");
            tokio_tungstenite::client_async(url, MaybeTlsStream::Plain(tcp))
                .await
                .unwrap()
                .0
        };
        let server = async {
            let (tcp, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(tcp).await.unwrap()
        };
        let (ws, server) = tokio::join!(client, server);
        let session = Connection {
            ws,
            record: Transcript::default(),
            started: Instant::now(),
        }
        .start();
        (session, server)
    }

    #[tokio::test]
    async fn a_dropped_socket_keeps_its_cause() {
        let (session, server) = local_session().await;
        drop(server);
        let error = session.done.await.unwrap().error.unwrap();
        let cause = error.strip_prefix("realtime socket error: ");
        assert!(cause.is_some_and(|cause| !cause.is_empty()), "{error}");
    }

    // SCRATCH: counts handshake bytes through a local relay. The bearer is a placeholder, so the API answers 401.
    #[tokio::test]
    #[ignore = "network"]
    async fn scratch_handshake_bytes() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        crate::install_crypto_provider();
        async fn once(connector: Option<Connector>) -> (u64, u64, u128) {
            let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = relay.local_addr().unwrap();
            let count = tokio::spawn(async move {
                let (mut near, _) = relay.accept().await.unwrap();
                let mut far = TcpStream::connect("api.openai.com:443").await.unwrap();
                let (mut up, mut down) = (0, 0);
                let (mut a, mut b) = (vec![0; 65536], vec![0; 65536]);
                loop {
                    tokio::select! {
                        n = near.read(&mut a) => { let n = n.unwrap_or(0); if n == 0 { break } up += n as u64; far.write_all(&a[..n]).await.unwrap(); }
                        n = far.read(&mut b) => { let n = n.unwrap_or(0); if n == 0 { break } down += n as u64; if near.write_all(&b[..n]).await.is_err() { break } }
                    }
                }
                (up, down)
            });
            let tcp = TcpStream::connect(address).await.unwrap();
            let started = Instant::now();
            let result = tokio_tungstenite::client_async_tls_with_config(handshake("placeholder").unwrap(), tcp, None, connector).await;
            let took = ms(started);
            println!("{}", result.err().map(|e| connection_error(&e).to_string()).unwrap_or_default());
            let (up, down) = count.await.unwrap();
            (up, down, took)
        }
        for _ in 0..3 { println!("before {:?}", once(None).await); }
        for _ in 0..4 { println!("after  {:?}", once(Some(tls().unwrap())).await); }
    }

    #[test]
    fn pcm16_clamps() {
        assert_eq!(
            pcm16(&[2.0, -2.0, 0.0]).collect::<Vec<_>>(),
            vec![i16::MAX, -i16::MAX, 0]
        );
    }
}
