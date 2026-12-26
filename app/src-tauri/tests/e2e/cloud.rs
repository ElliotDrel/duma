//! Supabase and OpenAI on localhost: the same requests and socket events, with scripted answers.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::Engine as _;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, Message};

#[derive(Default)]
pub(crate) struct Script {
    /// What the next recording is transcribed as.
    pub transcript: String,
    /// The model's next answer. `None` never answers.
    pub answer: Option<String>,
    /// Every sample received over the realtime socket in the last session.
    pub heard: Vec<i16>,
    /// The last request to the `polish` function.
    pub polish: Value,
}

#[derive(Clone)]
pub(crate) struct Cloud {
    pub api: String,
    pub realtime: String,
    script: Arc<Mutex<Script>>,
}

impl Cloud {
    pub(crate) fn start() -> Result<Self> {
        let api = TcpListener::bind("127.0.0.1:0")?;
        let realtime = TcpListener::bind("127.0.0.1:0")?;
        let cloud = Self {
            api: format!("http://{}", api.local_addr()?),
            realtime: format!("ws://{}", realtime.local_addr()?),
            script: Arc::default(),
        };
        cloud.serve(api, Self::answer);
        cloud.serve(realtime, Self::transcribe);
        Ok(cloud)
    }

    pub(crate) fn script(&self) -> MutexGuard<'_, Script> {
        self.script.lock().expect("a service thread panicked")
    }

    fn serve(&self, listener: TcpListener, handle: fn(&Self, TcpStream) -> Result<()>) {
        let cloud = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let cloud = cloud.clone();
                std::thread::spawn(move || {
                    // Duma hangs up on cancelled requests, so a broken connection is not a failure.
                    let _ = handle(&cloud, stream);
                });
            }
        });
    }

    fn answer(&self, mut stream: TcpStream) -> Result<()> {
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut request = String::new();
        reader.read_line(&mut request)?;
        let path = request.split(' ').nth(1).context("malformed request")?;
        let mut length = 0;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header)?;
            let Some((name, value)) = header.split_once(':') else {
                break;
            };
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse()?;
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        let reply = match path.split('?').next().unwrap_or_default() {
            "/auth/v1/token" => json!({"access_token": "e2e", "refresh_token": "e2e",
                "expires_in": 3600, "user": {"email": "e2e@duma.test"}}),
            "/functions/v1/token" => json!({"value": "e2e", "expires_at": i64::MAX}),
            "/functions/v1/polish" => {
                let mut script = self.script();
                script.polish = serde_json::from_slice(&body)?;
                let Some(text) = script.answer.clone() else {
                    drop(script);
                    // Longer than Duma waits before it falls back to the transcript.
                    std::thread::sleep(Duration::from_secs(5));
                    return Ok(());
                };
                json!({"text": text, "model": "e2e"})
            }
            // The newest saved run, which Paste last asks for after a restart.
            "/rest/v1/runs" => {
                let script = self.script();
                json!([{"id": script.polish["run_id"], "mode": "dictate",
                    "input": script.polish["text"], "output": script.answer}])
            }
            _ => json!({}),
        }
        .to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
            reply.len()
        )?;
        Ok(())
    }

    fn transcribe(&self, stream: TcpStream) -> Result<()> {
        let mut socket = tungstenite::accept(stream)?;
        let mut heard = Vec::new();
        loop {
            let Message::Text(text) = socket.read()? else {
                continue;
            };
            let event: Value = serde_json::from_str(&text)?;
            let replies = match event["type"].as_str().unwrap_or_default() {
                "session.update" => vec![json!({"type": "session.updated"})],
                "input_audio_buffer.append" => {
                    let audio = event["audio"].as_str().context("append without audio")?;
                    let bytes = base64::engine::general_purpose::STANDARD.decode(audio)?;
                    let samples = bytes.as_chunks::<2>().0;
                    heard.extend(samples.iter().map(|pair| i16::from_le_bytes(*pair)));
                    vec![]
                }
                "input_audio_buffer.commit" => {
                    let mut script = self.script();
                    script.heard = std::mem::take(&mut heard);
                    vec![
                        json!({"type": "input_audio_buffer.committed", "item_id": "e2e"}),
                        json!({"type": "conversation.item.input_audio_transcription.completed",
                            "item_id": "e2e", "transcript": script.transcript}),
                    ]
                }
                _ => vec![],
            };
            for reply in replies {
                socket.send(Message::text(reply.to_string()))?;
            }
        }
    }
}
