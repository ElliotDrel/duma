//! Reads the app's own window through WebView2's debugging port. Works on a hidden desktop.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use base64::Engine as _;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, Message, WebSocket};

pub(crate) struct Page(WebSocket<TcpStream>);

/// The debugging port WebView2 chose, once it has started.
pub(crate) fn port(data: &Path) -> Result<u16> {
    let chosen = std::fs::read_to_string(data.join("webview/EBWebView/DevToolsActivePort"))?;
    Ok(chosen.lines().next().context("no port yet")?.parse()?)
}

impl Page {
    pub(crate) fn open(port: u16, file: &str) -> Result<Self> {
        let mut http = TcpStream::connect(("127.0.0.1", port))?;
        write!(
            http,
            "GET /json/list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )?;
        let mut reply = String::new();
        http.read_to_string(&mut reply)?;
        let (_, body) = reply.split_once("\r\n\r\n").context("no page list")?;
        let pages: Vec<Value> = serde_json::from_str(body)?;
        let url = pages
            .iter()
            .find(|page| page["url"].as_str().is_some_and(|url| url.ends_with(file)))
            .and_then(|page| page["webSocketDebuggerUrl"].as_str())
            .with_context(|| format!("no page for {file:?} in {body}"))?;
        let stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        Ok(Self(tungstenite::client(url, stream)?.0))
    }

    fn call(&mut self, method: &str, params: &Value) -> Result<Value> {
        let request = json!({"id": 1, "method": method, "params": params});
        self.0.send(Message::text(request.to_string()))?;
        loop {
            if let Message::Text(text) = self.0.read()? {
                let mut reply: Value = serde_json::from_str(&text)?;
                if reply["id"] == 1 {
                    ensure!(reply["error"].is_null(), "{method}: {}", reply["error"]);
                    return Ok(reply["result"].take());
                }
            }
        }
    }

    pub(crate) fn text(&mut self) -> Result<String> {
        let script = json!({"expression": "document.body.innerText", "returnByValue": true});
        let reply = self.call("Runtime.evaluate", &script)?;
        Ok(reply["result"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    pub(crate) fn screenshot(&mut self, path: &Path) -> Result<()> {
        let reply = self.call("Page.captureScreenshot", &json!({}))?;
        let image = reply["data"].as_str().context("no image")?;
        std::fs::write(
            path,
            base64::engine::general_purpose::STANDARD.decode(image)?,
        )?;
        Ok(())
    }
}
