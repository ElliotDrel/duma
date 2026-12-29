//! Supabase Auth, the two edge functions and the user's saved runs.
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::Url;
use ring::{
    digest,
    rand::{SecureRandom, SystemRandom},
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, oneshot, watch};

use crate::{config, secrets};

pub(crate) const SIGN_IN: &str = "Sign in to Duma in Settings first.";
const EXCHANGE: &str = "/auth/v1/token?grant_type=pkce";
const REFRESH: &str = "/auth/v1/token?grant_type=refresh_token";
const LOGOUT: &str = "/auth/v1/logout?scope=local";
const TOKEN: &str = "/functions/v1/token";
const POLISH: &str = "/functions/v1/polish";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Latest {
    Result,
    Dictation,
}

pub(crate) struct SavedRun {
    pub id: uuid::Uuid,
    pub text: String,
    pub transcript: Option<String>,
}
const MARGIN: i64 = 60;

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(digest::digest(&digest::SHA256, verifier.as_bytes()))
}

#[derive(Debug, Default)]
pub(crate) struct SignIn {
    cancel: Mutex<Option<oneshot::Sender<()>>>,
    port: Mutex<()>,
}

impl SignIn {
    pub(crate) async fn google(
        &self,
        address: &str,
        open: impl FnOnce(&str) -> anyhow::Result<()>,
    ) -> anyhow::Result<Option<(Option<String>, String, TcpStream)>> {
        let (cancel, cancelled) = oneshot::channel();
        // Dropping the previous sender cancels its wait. Let its listener drop before binding.
        *self.cancel.lock().await = Some(cancel);
        let _port = self.port.lock().await;
        tokio::select! {
            biased;
            _ = cancelled => Ok(None),
            result = authorize(address, open) => result.map(Some),
        }
    }
}

async fn authorize(
    address: &str,
    open: impl FnOnce(&str) -> anyhow::Result<()>,
) -> anyhow::Result<(Option<String>, String, TcpStream)> {
    let mut bytes = [0; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("Couldn’t start sign-in."))?;
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let url = format!(
        "{}/auth/v1/authorize?provider=google&redirect_to=http://{address}/callback&code_challenge={}&code_challenge_method=s256",
        config::URL,
        challenge(&verifier)
    );
    let listener = bind(address).await?;
    open(&url).context("Couldn’t open your browser. Try signing in again.")?;
    let (code, stream) = receive(listener, Duration::from_mins(5)).await?;
    Ok((code, verifier, stream))
}

async fn receive(
    listener: TcpListener,
    timeout: Duration,
) -> anyhow::Result<(Option<String>, TcpStream)> {
    tokio::time::timeout(timeout, callback(listener))
        .await
        .context("Sign-in timed out. Try again.")?
}

async fn bind(address: &str) -> anyhow::Result<TcpListener> {
    TcpListener::bind(address)
        .await
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::AddrInUse => anyhow::anyhow!(
                "Sign-in port 53682 is busy. Close the other sign-in window and try again."
            ),
            _ => anyhow::anyhow!("Duma couldn’t open the sign-in port. Try again."),
        })
}

async fn callback(listener: TcpListener) -> anyhow::Result<(Option<String>, TcpStream)> {
    // A speculative browser connection may never send a request.
    let (stream, request) = loop {
        let (mut stream, _) = listener.accept().await?;
        let mut request = String::new();
        let mut reader = BufReader::new((&mut stream).take(8192));
        if let Ok(Ok(_)) =
            tokio::time::timeout(Duration::from_secs(1), reader.read_line(&mut request)).await
            && (request.starts_with("GET /callback?") || request.starts_with("GET /callback "))
        {
            break (stream, request);
        }
    };
    let code = request
        .strip_prefix("GET /callback?")
        .and_then(|s| s.split_once(' '))
        .and_then(|(query, _)| Url::parse(&format!("http://127.0.0.1/?{query}")).ok())
        .and_then(|url| {
            url.query_pairs()
                .find(|(k, _)| k == "code")
                .map(|(_, v)| v.into_owned())
        })
        .filter(|s| !s.is_empty());
    Ok((code, stream))
}

pub(crate) enum LoginResult {
    SignedIn,
    Failed,
}

pub(crate) async fn finish_browser(stream: &mut TcpStream, result: LoginResult) {
    let (heading, detail) = if matches!(result, LoginResult::SignedIn) {
        (
            "You’re signed in",
            "Continue in Duma. You can close this tab.",
        )
    } else {
        ("Sign-in didn’t finish", "Switch back to Duma to try again.")
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n\
         <!doctype html><meta charset=utf-8><title>Duma</title>\
         <script>history.replaceState(null,'','/')</script>\
         <body style='margin:0;background:#18161e;color:#fffaf0;font:16px system-ui;text-align:center;padding-top:30vh'>\
         <strong style='color:#ff996b'>Duma</strong><h1>{heading}</h1><p>{detail}</p>"
    );
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        stream.write_all(response.as_bytes()),
    )
    .await;
}

// Neither server error bodies nor transport diagnostics belong in logs or the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Error {
    SignedOut,
    Unauthorized,
    Rejected(u16),
    Limited,
    Timeout,
    Offline,
    Store,
    Other,
}
impl Error {
    pub(crate) fn message(self, fallback: &'static str) -> &'static str {
        match self {
            Self::SignedOut => SIGN_IN,
            Self::Unauthorized => "Sign in again in Settings.",
            Self::Limited => "Duma hit a usage limit. Try again later.",
            Self::Timeout => "Duma timed out, so try again.",
            Self::Offline => "Check your internet connection and try again.",
            Self::Store => "Duma couldn’t access your system credential store.",
            Self::Rejected(_) | Self::Other => fallback,
        }
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_connect() {
            Self::Offline
        } else {
            Self::Other
        }
    }
}

pub(crate) trait Backend: Clone + Send + Sync + 'static {
    fn sync_enabled(&self) -> bool {
        true
    }
    fn load(&self) -> Result<Option<String>, Error>;
    fn save(&self, token: Option<&str>) -> Result<(), Error>;
    fn send(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> impl Future<Output = Result<Value, Error>> + Send;
}

#[derive(Clone)]
pub(crate) struct Http {
    client: reqwest::Client,
    url: String,
    key: String,
}

impl Http {
    pub(crate) fn new(url: &str, key: &str) -> reqwest::Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(35))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            url: url.trim_end_matches('/').into(),
            key: key.into(),
        })
    }
}

impl Backend for Http {
    fn load(&self) -> Result<Option<String>, Error> {
        secrets::load().map_err(|_| Error::Store)
    }

    fn save(&self, token: Option<&str>) -> Result<(), Error> {
        secrets::save(token).map_err(|_| Error::Store)
    }

    async fn send(
        &self,
        path: &str,
        bearer: Option<&str>,
        body: Option<Value>,
    ) -> Result<Value, Error> {
        let url = format!("{}{path}", self.url);
        let mut request = if path.starts_with("/rest/v1/runs?") {
            self.client.get(url)
        } else {
            self.client.post(url)
        };
        if let Some(token) = bearer {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.header("apikey", &self.key).send().await?;
        if !response.status().is_success() {
            return Err(match response.status().as_u16() {
                401 => Error::Unauthorized,
                status @ (400 | 403 | 422) => Error::Rejected(status),
                413 if path == crate::history::sync::RPC => Error::Rejected(413),
                429 => Error::Limited,
                408 | 504 => Error::Timeout,
                _ => Error::Other,
            });
        }
        if path == LOGOUT {
            return Ok(Value::Null);
        }
        Ok(response.json().await?)
    }
}

#[derive(Deserialize)]
struct Auth {
    access_token: String,
    refresh_token: String,
    expires_in: i64,
    user: User,
}
#[derive(Deserialize)]
struct User {
    id: uuid::Uuid,
    email: String,
}
#[derive(Deserialize)]
struct Token {
    value: String,
    expires_at: i64,
}

#[derive(Deserialize)]
pub(crate) struct Polished {
    pub text: String,
    pub model: String,
    // Older functions return only text and model.
    #[serde(default)]
    pub server_timings: Option<Value>,
}

fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

#[derive(Default)]
struct Cache {
    refresh: Option<String>,
    access: Option<Token>,
    secret: Option<Token>,
}

impl Cache {
    // A late 401 must not discard credentials refreshed by a concurrent request.
    fn invalidate(&mut self, access: &str) {
        if self
            .access
            .as_ref()
            .is_some_and(|token| token.value == access)
        {
            self.access = None;
        }
    }
}

#[derive(serde::Serialize, Deserialize)]
struct Stored {
    owner: uuid::Uuid,
    refresh: String,
}

#[derive(Clone, Default)]
pub(crate) struct Account {
    pub owner: Option<uuid::Uuid>,
    pub revoked: bool,
    pub email: Option<String>,
}

pub(crate) struct Session {
    // Status must stay responsive while a token request is in flight.
    account: watch::Sender<Account>,
    cache: Mutex<Cache>,
    pub(crate) sync: crate::history::sync::Signal,
    realtime: Mutex<()>,
}
impl Session {
    pub(crate) fn new(refresh: Option<String>) -> Arc<Self> {
        // Only the secure store may restore an offline identity. A legacy bare
        // token must first be exchanged for an authenticated user ID.
        let mut owner = None;
        let refresh = refresh.and_then(|value| {
            if value.starts_with('{') {
                let saved: Stored = serde_json::from_str(&value).ok()?;
                if saved.owner.is_nil() || saved.refresh.is_empty() {
                    return None;
                }
                owner = Some(saved.owner);
                Some(saved.refresh)
            } else {
                Some(value)
            }
        });
        Arc::new(Self {
            account: watch::Sender::new(Account {
                owner,
                revoked: false,
                email: None,
            }),
            sync: crate::history::sync::Signal::default(),
            realtime: Mutex::new(()),
            cache: Mutex::new(Cache {
                refresh,
                ..Cache::default()
            }),
        })
    }

    pub(crate) fn account(&self) -> Account {
        self.account.borrow().clone()
    }

    /// Keep revocation serialized with a single synchronous local effect.
    /// Never hold this across an await, engine request or another session lookup.
    pub(crate) fn lease(
        &self,
        owner: Option<uuid::Uuid>,
    ) -> anyhow::Result<watch::Ref<'_, Account>> {
        let account = self.account.borrow();
        anyhow::ensure!(!account.revoked && account.owner == owner, SIGN_IN);
        Ok(account)
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<Account> {
        self.account.subscribe()
    }

    pub(crate) async fn revoked(&self) {
        let mut account = self.subscribe();
        let _ = account.wait_for(|a| a.revoked).await;
    }

    fn clear(&self, backend: &impl Backend, cache: &mut Cache) -> Result<(), Error> {
        *cache = Cache::default();
        let mut result = Ok(());
        self.account.send_if_modified(|account| {
            if account.revoked {
                return false;
            }
            *account = Account {
                revoked: true,
                ..Account::default()
            };
            result = backend.save(None);
            true
        });
        result
    }

    fn install(
        &self,
        backend: &impl Backend,
        cache: &mut Cache,
        response: Value,
    ) -> Result<String, Error> {
        let Ok(auth) = serde_json::from_value::<Auth>(response) else {
            self.clear(backend, cache)?;
            return Err(Error::Unauthorized);
        };
        let owner = auth.user.id;
        if owner.is_nil()
            || auth.refresh_token.is_empty()
            || auth.access_token.is_empty()
            || self.account().owner.is_some_and(|current| current != owner)
        {
            self.clear(backend, cache)?;
            return Err(Error::Unauthorized);
        }
        let saved = Stored {
            owner,
            refresh: auth.refresh_token,
        };
        let value = serde_json::to_string(&saved).map_err(|_| Error::Store)?;
        // Serialize credential commits with local revocation, never network I/O.
        let mut result = Err(Error::SignedOut);
        self.account.send_if_modified(|account| {
            if account.revoked {
                return false;
            }
            result = backend.save(Some(&value));
            if result.is_err() {
                return false;
            }
            account.owner = Some(owner);
            account.email = Some(auth.user.email);
            true
        });
        result?;
        cache.refresh = Some(saved.refresh);
        cache.access = Some(Token {
            value: auth.access_token.clone(),
            expires_at: now() + auth.expires_in,
        });
        Ok(auth.access_token)
    }

    pub(crate) async fn sign_in(
        self: &Arc<Self>,
        backend: &impl Backend,
        code: String,
        verifier: String,
    ) -> Result<(), Error> {
        let body = json!({"auth_code":code, "code_verifier":verifier});
        let mut cache = self.cache.lock().await;
        let response = backend.send(EXCHANGE, None, Some(body)).await?;
        cache.secret = None;
        self.install(backend, &mut cache, response)?;
        self.prefetch(backend);
        Ok(())
    }

    async fn access(&self, backend: &impl Backend, cache: &mut Cache) -> Result<String, Error> {
        if let Some(token) = &cache.access
            && token.expires_at > now() + MARGIN
        {
            return Ok(token.value.clone());
        }
        let token = cache.refresh.as_deref().ok_or(Error::SignedOut)?;
        let body = json!({"refresh_token":token});
        let response = tokio::select! {
            biased;
            () = self.revoked() => return Err(Error::SignedOut),
            result = backend.send(REFRESH, None, Some(body)) => result,
        };
        match response {
            Ok(auth) => self.install(backend, cache, auth),
            Err(Error::Rejected(_) | Error::Unauthorized) => {
                self.clear(backend, cache)?;
                Err(Error::Unauthorized)
            }
            Err(error) => Err(error),
        }
    }

    pub(crate) fn revoke(&self) {
        self.account.send_replace(Account {
            revoked: true,
            ..Account::default()
        });
    }

    pub(crate) async fn sign_out(&self, backend: &impl Backend) -> Result<(), Error> {
        backend.save(None)?;
        let cache = std::mem::take(&mut *self.cache.lock().await);
        if let Some(token) = cache.access {
            let backend = backend.clone();
            tokio::spawn(async move {
                let _ = backend.send(LOGOUT, Some(&token.value), None).await;
            });
        }
        Ok(())
    }

    pub(crate) fn prefetch(self: &Arc<Self>, backend: &impl Backend) {
        let session = Arc::clone(self);
        let backend = backend.clone();
        tokio::spawn(async move {
            let _ = session.secret(&backend).await;
        });
    }

    // A cancelled run must still finish saving a rotated refresh token. Serialize
    // prefetch and key-down so they never spend the same refresh token twice.
    async fn credential(
        self: &Arc<Self>,
        backend: &impl Backend,
        kind: Credential,
    ) -> Result<String, Error> {
        let session = Arc::clone(self);
        let backend = backend.clone();
        tokio::spawn(async move {
            // Only another microphone needs the pending realtime token.
            // Spell check and recovery can use access as soon as it is valid.
            let _realtime = match kind {
                Credential::Realtime => Some(session.realtime.lock().await),
                Credential::Access => None,
            };
            let mut cache = session.cache.lock().await;
            if session.account().revoked {
                return Err(Error::SignedOut);
            }
            if kind == Credential::Realtime
                && let Some(token) = &cache.secret
                && token.expires_at > now() + MARGIN
            {
                return Ok(token.value.clone());
            }
            let access = session.access(&backend, &mut cache).await?;
            if kind == Credential::Access {
                return Ok(access);
            }
            drop(cache);
            let response = tokio::select! {
                biased;
                () = session.revoked() => return Err(Error::SignedOut),
                result = backend.send(TOKEN, Some(&access), None) => result,
            };
            let mut cache = session.cache.lock().await;
            // Refresh can rotate access while this request is in flight. The
            // session is bound to one owner and revoked on an account switch.
            if session.account().revoked || cache.refresh.is_none() {
                return Err(Error::SignedOut);
            }
            let response = response.inspect_err(|error| {
                if *error == Error::Unauthorized {
                    cache.invalidate(&access);
                }
            })?;
            let secret: Token = serde_json::from_value(response).map_err(|_| Error::Other)?;
            let value = secret.value.clone();
            cache.secret = Some(secret);
            Ok(value)
        })
        .await
        .map_err(|_| Error::Other)?
    }

    pub(crate) async fn secret(self: &Arc<Self>, backend: &impl Backend) -> Result<String, Error> {
        self.credential(backend, Credential::Realtime).await
    }

    pub(crate) async fn forget_secret(&self) {
        self.cache.lock().await.secret = None;
    }

    pub(crate) async fn request(
        self: &Arc<Self>,
        backend: &impl Backend,
        path: &str,
        body: Option<Value>,
        on_access: impl FnOnce(),
    ) -> Result<Value, Error> {
        let access = self.credential(backend, Credential::Access).await?;
        on_access();
        let result = tokio::select! {
            biased;
            () = self.revoked() => return Err(Error::SignedOut),
            result = backend.send(path, Some(&access), body) => result,
        };
        if matches!(result, Err(Error::Unauthorized)) {
            self.cache.lock().await.invalidate(&access);
        }
        result
    }

    pub(crate) async fn polish(
        self: &Arc<Self>,
        backend: &impl Backend,
        body: Value,
        on_access: impl FnOnce(),
    ) -> Result<Polished, Error> {
        let response = self.request(backend, POLISH, Some(body), on_access).await?;
        serde_json::from_value(response).map_err(|_| Error::Other)
    }

    pub(crate) async fn spell_inputs(
        self: &Arc<Self>,
        backend: &impl Backend,
        ids: &[uuid::Uuid],
    ) -> Result<std::collections::HashMap<String, String>, Error> {
        let mut inputs = std::collections::HashMap::new();
        // Keep each query URL under 4 KiB even after loading older History.
        for batch in ids.chunks(100) {
            let list = batch
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let path = format!("/rest/v1/runs?select=id,input&mode=eq.spellcheck&id=in.({list})");
            let rows = self.request(backend, &path, None, || {}).await?;
            for row in rows.as_array().ok_or(Error::Other)? {
                let id = row["id"].as_str().ok_or(Error::Other)?;
                let input = row["input"].as_str().ok_or(Error::Other)?;
                inputs.insert(id.to_owned(), input.to_owned());
            }
        }
        Ok(inputs)
    }

    pub(crate) async fn newest(
        self: &Arc<Self>,
        backend: &impl Backend,
        latest: Latest,
        paths: &crate::paths::Paths,
        log: &crate::log::EventLog,
        dictionary: &crate::dictionary::Dictionary,
    ) -> Result<Option<SavedRun>, Error> {
        let owner = self.account().owner.ok_or(Error::SignedOut)?;
        let root = paths.clone();
        let local_timeout =
            tokio::task::spawn_blocking(move || crate::history::local_model_failure(&root, latest))
                .await
                .map_err(|_| Error::Other)?
                .map_err(|_| Error::Other)?;
        let body = json!({"scope":crate::paths::Channel::current(),"dictation": latest==Latest::Dictation,"local_timeout":local_timeout});
        let rows = self
            .request(backend, "/rest/v1/rpc/latest_writing", Some(body), || {})
            .await?;
        let Some(output) = rows[0]["output"].as_str() else {
            return Ok(None);
        };
        let id = uuid::Uuid::try_parse(rows[0]["id"].as_str().ok_or(Error::Other)?)
            .map_err(|_| Error::Other)?;
        let exact = rows[0]["exact"] == true;
        let records = rows[0]["records"].as_array().ok_or(Error::Other)?;
        let Some(source) = records
            .iter()
            .find(|r| r["kind"] == "run" && r["id"] == rows[0]["id"])
            .map(|r| &r["data"])
        else {
            return Ok(None);
        };
        let outcome = &source["run"]["outcome"];
        if source["event"] != "run_completed"
            || source["run_id"] != rows[0]["id"]
            || source["run"]["action"] != rows[0]["mode"]
            || source["evidence"]["target"]["secure"] == true
            || source["evidence"]["field"]["is_secure"] == true
            || source["evidence"]["excluded"] == true
            || source["evidence"]["target_at_paste"]["secure"] == true
            || !source["evidence"]["source_run_id"].is_null()
        {
            return Ok(None);
        }
        let (text, transcript) = recovered_text(source, output, dictionary)?;
        if latest == Latest::Dictation && transcript.is_none() {
            return Ok(None);
        }
        if exact {
            if outcome["status"] != "completed" || outcome["output_text"] != output {
                return Ok(None);
            }
            let active = Arc::clone(self);
            let records = records.clone();
            let log = log.clone();
            let paths = paths.clone();
            tokio::task::spawn_blocking(move || {
                let _lease = active.lease(Some(owner))?;
                // A cancelled or lost terminal must not become a durable success on restart.
                if log.flush().recv().is_err()
                    || crate::engine::unresolved(&paths, id)
                    || crate::history::find(&paths, id)?.is_some_and(|item| !item.eligible())
                {
                    anyhow::bail!("conflicting terminal");
                }
                crate::history::sync::cache_latest(&paths, records)
            })
            .await
            .map_err(|_| Error::Other)?
            .map_err(|_| Error::Other)?;
        } else if local_timeout != Some(id)
            || outcome["status"] != "failed"
            || !matches!(outcome["stage"].as_str(), Some("polish" | "spell_check"))
        {
            return Ok(None);
        }
        Ok((!text.trim().is_empty()).then_some(SavedRun {
            id,
            text,
            transcript,
        }))
    }
}

// Completed rows already include approved local edits. Only late provider
// responses need the same meaning checks as a live model reply.
fn recovered_text(
    source: &Value,
    output: &str,
    dictionary: &crate::dictionary::Dictionary,
) -> Result<(String, Option<String>), Error> {
    let exact = source["run"]["outcome"]["status"] == "completed";
    let input = |v: &Value| {
        v.as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .ok_or(Error::Other)
    };
    let evidence = &source["evidence"];
    let mut text = if exact {
        output.to_owned()
    } else {
        crate::text::strip_wrapping(output)
    };
    match source["run"]["action"].as_str() {
        Some("dictate") => {
            let spoken = input(&evidence["transcript"]["text"])?;
            if !exact {
                if !dictionary.preserves(&spoken, &text)
                    || crate::text::dictation_guard(&spoken, &text).is_err()
                {
                    text = dictionary.cleanup(&spoken);
                }
                text = dictionary.apply(&text).0;
            }
            Ok((text, Some(spoken)))
        }
        Some("spell_check") => {
            if !exact {
                let original = input(&evidence["spell_input"])?;
                if !dictionary.preserves(&original, &text)
                    || crate::text::spell_guard(&original, &text).is_err()
                {
                    text = original;
                }
                text = dictionary.apply(&text).0;
            }
            Ok((text, None))
        }
        Some("solve_math") if exact => Ok((text, None)),
        _ => Err(Error::Other),
    }
}

#[derive(PartialEq, Eq)]
enum Credential {
    Access,
    Realtime,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc_7636_appendix_b() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[tokio::test]
    async fn retry_sign_in_rebinds_while_the_first_attempt_is_waiting() {
        let address = bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .to_string();
        let sign_in = SignIn::default();
        let (opened, waiting) = oneshot::channel();
        let first = sign_in.google(&address, |_| {
            opened.send(()).unwrap();
            Ok(())
        });
        let retry = async {
            waiting.await.unwrap();
            let (opened, waiting) = oneshot::channel();
            let second = sign_in.google(&address, |_| {
                opened.send(()).unwrap();
                Ok(())
            });
            let browser = async {
                waiting.await.unwrap();
                let mut socket = TcpStream::connect(&address).await.unwrap();
                socket
                    .write_all(b"GET /callback?code=retry HTTP/1.1\r\n\r\n")
                    .await
                    .unwrap();
            };
            tokio::join!(second, browser).0
        };
        let (first, second) =
            tokio::time::timeout(Duration::from_secs(3), async { tokio::join!(first, retry) })
                .await
                .unwrap();
        assert!(first.unwrap().is_none());
        assert_eq!(second.unwrap().unwrap().0.as_deref(), Some("retry"));
    }

    #[tokio::test]
    async fn callback_accepts_one_code_and_handles_denial() {
        for (query, success) in [
            ("?code=a%2Bb", true),
            ("?error=access_denied", false),
            ("", false),
        ] {
            let listener = bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let browser = async {
                drop(TcpStream::connect(address).await.unwrap());
                let mut socket = TcpStream::connect(address).await.unwrap();
                let request = format!("GET /callback{query} HTTP/1.1\r\nHost: {address}\r\n\r\n");
                socket.write_all(request.as_bytes()).await.unwrap();
                let mut page = String::new();
                socket.read_to_string(&mut page).await.unwrap();
                page
            };
            let callback = async {
                let (code, mut stream) = receive(listener, Duration::from_secs(2)).await.ok()?;
                finish_browser(
                    &mut stream,
                    if code.is_some() {
                        LoginResult::SignedIn
                    } else {
                        LoginResult::Failed
                    },
                )
                .await;
                code
            };
            let (code, page) = tokio::join!(callback, browser);
            assert_eq!(page.contains("You’re signed in"), success);
            assert_eq!(code.as_deref(), success.then_some("a+b"));
            assert_eq!(page.contains("Sign-in didn’t finish"), !success);
            assert!(query.is_empty() || !page.contains(query));
        }
    }

    #[tokio::test]
    async fn busy_port_and_timeout_explain_what_happened() {
        let listener = bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        assert!(
            bind(&address)
                .await
                .unwrap_err()
                .to_string()
                .contains("busy")
        );
        assert!(
            receive(listener, Duration::from_millis(1))
                .await
                .unwrap_err()
                .to_string()
                .contains("timed out")
        );
        assert!(bind(&address).await.is_ok());
    }

    #[tokio::test]
    #[ignore = "requires a deployed Supabase project and a disposable test session"]
    async fn hosted_backend() {
        let url = std::env::var("DUMA_TEST_SUPABASE_URL").expect("set DUMA_TEST_SUPABASE_URL");
        let key = std::env::var("DUMA_TEST_SUPABASE_KEY").expect("set DUMA_TEST_SUPABASE_KEY");
        let refresh =
            std::env::var("DUMA_TEST_REFRESH_TOKEN").expect("set DUMA_TEST_REFRESH_TOKEN");
        duma_openai::install_crypto_provider();
        let http = Http::new(&url, &key).unwrap();
        // Use the test session only. Never rotate the desktop credential.
        let auth: Auth = serde_json::from_value(
            http.send(REFRESH, None, Some(json!({"refresh_token":refresh})))
                .await
                .unwrap(),
        )
        .unwrap();
        let access = Some(auth.access_token.as_str());
        let token: Token =
            serde_json::from_value(http.send(TOKEN, access, None).await.unwrap()).unwrap();
        assert!(token.expires_at > now() && !token.value.is_empty());
        let id = uuid::Uuid::now_v7();
        let body = json!({"run_id":id,"mode":"dictate","text":"hello world","context":{}});
        let result: Polished =
            serde_json::from_value(http.send(POLISH, access, Some(body)).await.unwrap()).unwrap();
        assert!(!result.text.is_empty() && !result.model.is_empty());
        // Polish returns before the final write. Only retry the read for this run.
        let path = format!("/rest/v1/runs?select=id,output&id=eq.{id}");
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let rows = http.send(&path, access, None).await.unwrap();
                if !rows[0]["output"].is_null() {
                    assert_eq!(rows[0]["id"], json!(id));
                    assert_eq!(rows[0]["output"], result.text);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("polish result was not saved for this run within 10 seconds");
    }
}
