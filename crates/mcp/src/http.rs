//! A server behind a URL: every message is a POST, answered with JSON or an event stream.

use crate::stdio::too_large;
use crate::wire::*;
use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode, Url};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

const SIDE_TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_ERROR_BODY: usize = 64 << 10;
/// Times one broken stream is picked up again.
const MAX_RESUMES: u32 = 20;

#[derive(Clone)]
pub struct Http(Arc<Shared>);

struct Shared {
    client: Client,
    url: Url,
    headers: HeaderMap,
    inbound: Arc<Inbound>,
    /// Only the older versions have these.
    session: Mutex<Option<HeaderValue>>,
    legacy_version: Mutex<Option<String>>,
    /// Replies to the server's own requests that are under way.
    replies: Arc<Semaphore>,
    closed: CancellationToken,
}

/// Whether the message is in the stateless protocol, which says so inside each request.
fn is_modern(msg: &Value) -> bool {
    msg["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] == MODERN
}

impl Http {
    pub fn new(
        url: &str,
        headers: &BTreeMap<String, String>,
        inbound: Arc<Inbound>,
    ) -> Result<Self, Fail> {
        let bad = |what: String| Fail::Other(what);
        let url = Url::parse(url).map_err(|e| bad(format!("the URL is not valid: {e}")))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(bad("the URL must begin with http:// or https://".into()));
        }
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            let key = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| bad(format!("{name:?} is not a valid header name")))?;
            let mut value = HeaderValue::from_str(value)
                .map_err(|_| bad(format!("the value of the {name} header is not valid")))?;
            value.set_sensitive(true);
            map.insert(key, value);
        }
        let mut client = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            // Following one could hand the user's headers to someone else.
            .redirect(reqwest::redirect::Policy::none());
        if crate::is_local(&url) {
            client = client.no_proxy();
        }
        let client = client.build().map_err(|e| bad(e.to_string()))?;
        Ok(Self(Arc::new(Shared {
            client,
            url,
            headers: map,
            inbound,
            session: Mutex::default(),
            legacy_version: Mutex::default(),
            replies: Arc::new(Semaphore::new(4)),
            closed: CancellationToken::new(),
        })))
    }

    pub fn closed(&self) -> &CancellationToken {
        &self.0.closed
    }

    pub fn set_legacy_version(&self, version: &str) {
        *lock(&self.0.legacy_version) = Some(version.into());
    }

    /// `extra` are the headers that repeat tool arguments.
    pub async fn request(
        &self,
        id: u64,
        msg: &Value,
        extra: &[(String, String)],
    ) -> Result<Value, Fail> {
        let mut abandoned = Abandoned {
            http: self,
            id: (!is_modern(msg) && msg["method"] != "initialize").then_some(id),
        };
        let r = self.talk(id, msg, extra).await;
        abandoned.id = None;
        r
    }

    async fn talk(&self, id: u64, msg: &Value, extra: &[(String, String)]) -> Result<Value, Fail> {
        let resp = self.0.send_in_session(self.0.post(msg, extra)).await?;
        if msg["method"] == "initialize" {
            *lock(&self.0.session) = resp.headers().get("mcp-session-id").cloned();
        }
        let status = resp.status().as_u16();
        let kind = content_type(&resp);
        if kind == "text/event-stream" {
            return self.stream(id, resp, is_modern(msg)).await;
        }
        let body = body(resp, MAX_MESSAGE).await?.ok_or_else(too_large)?;
        let not_mcp = |text: &str| Fail::Http {
            status,
            text: text.into(),
        };
        if body.is_empty() {
            return Err(not_mcp("the reply was empty"));
        }
        let Ok(v) = serde_json::from_slice::<Value>(&body) else {
            return Err(not_mcp("the reply is not JSON. Is this the right URL?"));
        };
        // An error may come without an id, when the server could not even read the request.
        let ours =
            |m: &Value| response_id(m) == Some(id) || (m["error"].is_object() && m["id"].is_null());
        let found = messages(v).into_iter().find(ours);
        found.map_or_else(|| Err(not_mcp("the reply is not an answer")), outcome)
    }

    /// Reads until the answer comes. The older versions let a server hang up and have us come back for the rest.
    async fn stream(&self, id: u64, first: Response, modern: bool) -> Result<Value, Fail> {
        let mut events = Events::default();
        let mut resp = Some(first);
        for attempt in 0.. {
            if let Some(resp) = resp.take()
                && let Some(answer) = self.listen_to(resp, &mut events, Some(id)).await?
            {
                return outcome(answer);
            }
            let Some(last) = events.last_id.clone().filter(|_| !modern) else {
                break;
            };
            if attempt == MAX_RESUMES {
                break;
            }
            let wait = events.retry_ms.unwrap_or(1000).clamp(50, 30_000);
            tokio::time::sleep(Duration::from_millis(wait)).await;
            let get = self.0.get().header("last-event-id", last);
            resp = match self.0.send(get).await {
                Ok(r) if content_type(&r) == "text/event-stream" => Some(r),
                Ok(_) => break,
                Err(Fail::Other(_)) => None,
                Err(e) => return Err(e),
            };
        }
        Err(Fail::Other(
            "the connection ended before the answer came. The call may or may not have taken effect".into(),
        ))
    }

    /// None when the stream ended without the answer to `id`.
    async fn listen_to(
        &self,
        mut resp: Response,
        events: &mut Events,
        id: Option<u64>,
    ) -> Result<Option<Value>, Fail> {
        events.restart();
        while let Ok(Some(chunk)) = resp.chunk().await {
            for data in events.feed(&chunk)? {
                let Ok(v) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                for msg in messages(v) {
                    if let Some(reply) = self.0.inbound.take(&msg) {
                        self.reply(reply);
                    } else if id.is_some() && response_id(&msg) == id {
                        return Ok(Some(msg));
                    }
                }
            }
        }
        Ok(None)
    }

    fn reply(&self, msg: Value) {
        // Dropped when too many are waiting, so that a server cannot make us pile up connections.
        if let Ok(permit) = self.0.replies.clone().try_acquire_owned() {
            let http = self.clone();
            tokio::spawn(async move {
                http.notify(&msg).await;
                drop(permit);
            });
        }
    }

    pub async fn notify(&self, msg: &Value) {
        let post = self.0.post(msg, &[]).timeout(SIDE_TIMEOUT);
        let _ = self.0.send(post).await;
    }

    /// Waits for news on a stream of its own, until the server does not want us to. `listen` is the request that
    /// opens it in the stateless protocol; before that it was a plain GET.
    pub async fn listen(&self, listen: Option<Value>) {
        let mut wait = Duration::from_secs(1);
        loop {
            let started = tokio::time::Instant::now();
            let request = match &listen {
                Some(msg) => self.0.post(msg, &[]),
                None => self.0.get(),
            };
            match self.0.send(request).await {
                Ok(r) if content_type(&r) == "text/event-stream" => {
                    let _ = self.listen_to(r, &mut Events::default(), None).await;
                    // Whatever changed while nobody was listening.
                    self.0.inbound.tools_changed.notify_one();
                }
                Err(Fail::Other(_)) => {}
                _ => return,
            }
            if started.elapsed() > Duration::from_secs(60) {
                wait = Duration::from_secs(1);
            }
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(300));
        }
    }

    pub async fn close(&self) {
        self.0.closed.cancel();
        if lock(&self.0.session).is_some() {
            let delete = self.0.builder(Method::DELETE).timeout(EXIT_TIMEOUT);
            let _ = delete.send().await;
        }
    }
}

/// In the stateless protocol hanging up cancels the request. Before that, the server had to be told.
struct Abandoned<'a> {
    http: &'a Http,
    id: Option<u64>,
}

impl Drop for Abandoned<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id
            && tokio::runtime::Handle::try_current().is_ok()
        {
            self.http.reply(json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": id, "reason": "no longer needed"},
            }));
        }
    }
}

impl Shared {
    fn builder(&self, method: Method) -> RequestBuilder {
        let mut headers = self.headers.clone();
        if let Some(s) = &*lock(&self.session) {
            headers.insert("mcp-session-id", s.clone());
        }
        let version = lock(&self.legacy_version).clone();
        if let Some(v) = version.and_then(|v| HeaderValue::from_str(&v).ok()) {
            headers.insert("mcp-protocol-version", v);
        }
        self.client
            .request(method, self.url.clone())
            .headers(headers)
    }

    fn get(&self) -> RequestBuilder {
        self.builder(Method::GET)
            .header("accept", "text/event-stream")
    }

    fn post(&self, msg: &Value, extra: &[(String, String)]) -> RequestBuilder {
        let mut ours = HeaderMap::new();
        let mut set = |name: &str, value: &str| {
            let name = HeaderName::from_bytes(name.as_bytes());
            if let (Ok(name), Ok(value)) = (name, HeaderValue::from_str(value)) {
                ours.insert(name, value);
            }
        };
        set("accept", "application/json, text/event-stream");
        set("content-type", "application/json");
        if is_modern(msg) {
            set("mcp-protocol-version", MODERN);
            set("mcp-method", msg["method"].as_str().unwrap_or_default());
            if let Some(name) = msg["params"]["name"].as_str() {
                set("mcp-name", &header_value(name));
            }
            for (name, value) in extra {
                set(&format!("mcp-param-{name}"), &header_value(value));
            }
        }
        // `headers` replaces what is there, so these win over the ones in the config.
        self.builder(Method::POST)
            .headers(ours)
            .body(msg.to_string())
    }

    /// For requests only: a 404 there means the session is over, but for a GET it is how some servers say they
    /// have no such stream.
    async fn send_in_session(&self, request: RequestBuilder) -> Result<Response, Fail> {
        let resp = request
            .send()
            .await
            .map_err(|e| Fail::Other(describe(&e)))?;
        if resp.status() == StatusCode::NOT_FOUND && lock(&self.session).is_some() {
            self.closed.cancel();
            return Err(Fail::SessionLost);
        }
        self.check(resp).await
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response, Fail> {
        let resp = request
            .send()
            .await
            .map_err(|e| Fail::Other(describe(&e)))?;
        self.check(resp).await
    }

    /// Turns every reply that is not a success into a failure.
    async fn check(&self, resp: Response) -> Result<Response, Fail> {
        let status = resp.status();
        if status.is_success() {
            return Ok(resp);
        }
        if status.is_redirection() {
            let to = resp.headers().get("location").and_then(|l| l.to_str().ok());
            let to = to.map_or("another address".into(), |t| clean(head(t, 300)));
            return Err(Fail::Other(format!(
                "the server redirects to {to}. Put the final URL in the config"
            )));
        }
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            return Err(Fail::Other(format!(
                "the server refused access ({status}). Rewind cannot sign in through a browser; set an Authorization \
                 header for this server in the config"
            )));
        }
        let text = body(resp, MAX_ERROR_BODY).await?.unwrap_or_default();
        if let Ok(v) = serde_json::from_slice::<Value>(&text)
            && v["error"].is_object()
        {
            return outcome(v).and(Err(Fail::Other("unknown error".into())));
        }
        let text = String::from_utf8_lossy(&text);
        Err(Fail::Http {
            status: status.as_u16(),
            text: clean(head(text.trim(), 300)),
        })
    }
}

/// The error with its causes, without the URL, which may hold a key.
fn describe(e: &reqwest::Error) -> String {
    let mut out = if e.is_connect() {
        "cannot connect".to_string()
    } else if e.is_timeout() {
        "the server took too long".into()
    } else {
        "the request failed".into()
    };
    let mut cause = std::error::Error::source(e);
    while let Some(c) = cause {
        out.push_str(&format!(": {c}"));
        cause = c.source();
    }
    out
}

fn content_type(r: &Response) -> String {
    let v = r
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok());
    let v = v.unwrap_or_default().split(';').next().unwrap_or_default();
    v.trim().to_ascii_lowercase()
}

/// None when larger than `max`.
async fn body(mut r: Response, max: usize) -> Result<Option<Vec<u8>>, Fail> {
    let mut out = vec![];
    while let Some(chunk) = r.chunk().await.map_err(|e| Fail::Other(describe(&e)))? {
        if out.len() + chunk.len() > max {
            return Ok(None);
        }
        out.extend_from_slice(&chunk);
    }
    Ok(Some(out))
}

/// Plain when it can be, else in the encoding the protocol defines.
fn header_value(s: &str) -> String {
    let plain = s.bytes().all(|b| matches!(b, b'\t' | b' '..=b'~'))
        && s.trim() == s
        && !(s.starts_with("=?base64?") && s.ends_with("?="));
    if plain {
        s.into()
    } else {
        format!("=?base64?{}?=", BASE64_STANDARD.encode(s))
    }
}

/// Splits an event stream into the data of each event.
#[derive(Default)]
struct Events {
    line: Vec<u8>,
    data: Option<String>,
    last_id: Option<String>,
    retry_ms: Option<u64>,
}

impl Events {
    fn restart(&mut self) {
        self.line.clear();
        self.data = None;
    }

    fn feed(&mut self, mut chunk: &[u8]) -> Result<Vec<String>, Fail> {
        let mut out = vec![];
        while let Some(end) = chunk.iter().position(|b| *b == b'\n') {
            self.line.extend_from_slice(&chunk[..end]);
            chunk = &chunk[end + 1..];
            let line = std::mem::take(&mut self.line);
            let line = String::from_utf8_lossy(&line);
            out.extend(self.take(line.strip_suffix('\r').unwrap_or(&line)));
        }
        self.line.extend_from_slice(chunk);
        if self.line.len() + self.data.as_ref().map_or(0, String::len) > MAX_MESSAGE {
            return Err(too_large());
        }
        Ok(out)
    }

    fn take(&mut self, line: &str) -> Option<String> {
        if line.is_empty() {
            return self.data.take();
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "data" => match &mut self.data {
                Some(d) => {
                    d.push('\n');
                    d.push_str(value);
                }
                None => self.data = Some(value.into()),
            },
            "id" if !value.contains('\0') => {
                self.last_id = Some(value.to_string()).filter(|v| !v.is_empty())
            }
            "retry" => self.retry_ms = value.parse().ok(),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_any_split() {
        let text = b": hi\r\nid: 7\r\nretry: 20\r\ndata: {\"a\":\r\ndata: \"\xc3\xa9\"}\r\n\r\nevent: x\ndata:b\n\n";
        for size in 1..text.len() {
            let mut e = Events::default();
            let got: Vec<String> = text.chunks(size).flat_map(|c| e.feed(c).unwrap()).collect();
            assert_eq!(got, ["{\"a\":\n\"é\"}", "b"]);
            assert_eq!((e.last_id.as_deref(), e.retry_ms), (Some("7"), Some(20)));
        }
    }

    #[test]
    fn header_values_as_in_the_spec() {
        for (raw, want) in [
            ("us-west1", "us-west1"),
            ("Hello, 世界", "=?base64?SGVsbG8sIOS4lueVjA==?="),
            (" padded ", "=?base64?IHBhZGRlZCA=?="),
            ("line1\nline2", "=?base64?bGluZTEKbGluZTI=?="),
            ("=?base64?literal?=", "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="),
        ] {
            assert_eq!(header_value(raw), want);
        }
    }
}
