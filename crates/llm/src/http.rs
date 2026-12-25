//! One request: send, stream, retry. The wire formats plug in through `Wire` and `Decoder`.

use crate::{
    Config, Kind, ModelInfo, anthropic, host, models, openai, responses, sse, without_login,
};
use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use rw_core::{CancellationToken, Delta, Message, Provider, Reply, Request};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    hash::{BuildHasher, Hasher, RandomState},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::{sync::mpsc, time::timeout};

const MAX_EVENT: usize = 32 << 20;
const MAX_ERROR_BODY: usize = 64 << 10;
const MAX_LIST: usize = 32 << 20;
const LIST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// Give up on a connection that has been silent this long. Any byte counts as a sign of life.
    pub idle: Duration,
    /// Wait this long before the first retry, twice as long before the next, and so on.
    pub backoff: Duration,
    pub retries: u32,
    /// Fail right away if the server asks us to wait longer than this.
    pub longest_wait: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            // Local servers say nothing while they load a model and read a long prompt.
            idle: Duration::from_secs(300),
            backoff: Duration::from_secs(1),
            retries: 5,
            longest_wait: Duration::from_secs(60),
        }
    }
}

/// What we learned a server or a conversation cannot take.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Quirks {
    pub other_max_field: bool,
    pub no_stream_options: bool,
    pub no_thinking_field: bool,
    /// Cannot be told what to do with signed thinking that no longer fits.
    pub no_binding: bool,
    pub no_summary: bool,
    pub no_encrypted: bool,
    /// Insists on reasoning, or on a signature, for replies that came from elsewhere.
    pub fill_reasoning: bool,
    pub fill_signature: bool,
    pub old: Old,
}

/// What to do with the reasoning in earlier replies. It is tied to everything before it, so once the engine shortens
/// an old output, some servers refuse it on every later request. This is about one conversation, so it is remembered
/// there: the first reply after a decision carries it in its private data.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Old {
    /// Ask the server to drop what no longer fits.
    pub drop: bool,
    /// Leave the reasoning out of every message before this one.
    pub strip_before: usize,
}

const DECISION: &str = "old_thinking";

impl Old {
    pub const ALL: usize = usize::MAX;

    /// What was decided earlier in this conversation.
    fn recall(messages: &[Message], wire: &str) -> Self {
        let mut old = Self::default();
        for (i, message) in messages.iter().enumerate() {
            let Message::Assistant {
                opaque: Some(o), ..
            } = message
            else {
                continue;
            };
            match o[DECISION].as_str() {
                _ if o["kind"] != wire => {}
                Some("drop") => old.drop = true,
                Some("strip") => {
                    old = Self {
                        drop: false,
                        strip_before: i,
                    }
                }
                _ => {}
            }
        }
        old
    }

    fn remember(self, reply: &mut Reply, wire: &str) {
        let decision = if self.strip_before == Self::ALL {
            "strip"
        } else {
            "drop"
        };
        let opaque = reply.opaque.get_or_insert_with(|| json!({"kind": wire}));
        opaque[DECISION] = decision.into();
    }
}

/// Everything that goes into one request.
pub(crate) struct Ask<'a> {
    pub config: &'a Config,
    pub effort: Option<&'a str>,
    pub req: &'a Request,
    pub quirks: Quirks,
}

#[derive(Debug, Default)]
pub(crate) struct Failure {
    /// In full, as it may name what to change. Cut and cleaned before anyone sees it.
    pub message: String,
    /// Our advice, shown after the message.
    pub hint: &'static str,
    pub retry: bool,
    pub status: Option<StatusCode>,
    pub wait: Option<Duration>,
}

impl Failure {
    pub fn new(message: impl Into<String>, retry: bool) -> Self {
        Self {
            message: message.into(),
            retry,
            ..Self::default()
        }
    }

    pub fn cut_off() -> Self {
        Self::new("the connection closed before the reply was complete", true)
    }
}

pub(crate) enum Flow {
    More,
    /// The reply is complete, but usage numbers may still follow.
    Ending,
    Done,
}

pub(crate) trait Decoder: Send {
    fn event(&mut self, event: &sse::Event, out: &mut Vec<Delta>) -> Result<Flow, Failure>;
    /// Called once the stream is over. Fails if the reply was cut off.
    fn finish(self: Box<Self>) -> Result<Reply, Failure>;
}

pub(crate) trait Wire: Send + Sync {
    /// The "kind" of this wire's private data.
    fn name(&self) -> &'static str;
    fn url(&self, config: &Config) -> String;
    fn list_url(&self, config: &Config) -> String;
    fn headers(&self, config: &Config) -> Vec<(&'static str, String)>;
    /// A value to add to the `anthropic-beta` header of this request.
    fn beta(&self, _: &Ask) -> Option<&'static str> {
        None
    }
    fn body(&self, ask: &Ask) -> Value;
    fn decoder(&self, ask: &Ask) -> Box<dyn Decoder>;
    /// Note in `quirks` what this "bad request" message complains about, if we know how to do without it.
    fn learn(&self, message: &str, config: &Config, quirks: &mut Quirks);
}

fn wire(config: &Config) -> Box<dyn Wire> {
    match config.kind {
        Kind::Anthropic => Box::new(anthropic::Anthropic),
        Kind::Responses => Box::new(responses::Responses),
        Kind::OpenAi if host(config) == "api.openai.com" => Box::new(responses::Responses),
        Kind::OpenAi => Box::new(openai::OpenAi),
    }
}

pub(crate) fn bearer(config: &Config) -> Vec<(&'static str, String)> {
    let key = config.api_key.as_ref();
    key.map(|k| ("authorization", format!("Bearer {k}")))
        .into_iter()
        .collect()
}

/// What every model on one server has in common.
#[derive(Clone)]
pub(crate) struct Shared(Arc<Common>);

struct Common {
    wire: Box<dyn Wire>,
    client: Client,
    url: Url,
    list_url: Url,
    headers: HeaderMap,
    secrets: Vec<String>,
    /// By model, as models on one server differ.
    quirks: Mutex<HashMap<String, Quirks>>,
}

impl Shared {
    pub fn new(config: &Config) -> anyhow::Result<Self> {
        let wire = wire(config);
        let shown = without_login(&config.base_url);
        let parse =
            |url: String| Url::parse(&url).with_context(|| format!("bad base URL: {shown}"));
        let url = parse(wire.url(config))?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("the base URL must start with http:// or https://: {shown}");
        }
        let mut headers = HeaderMap::new();
        let own = wire.headers(config);
        let own = own.iter().map(|(n, v)| (*n, v.as_str()));
        let extra = config.headers.iter().map(|(n, v)| (n.as_str(), v.as_str()));
        for (name, value) in own.chain(extra) {
            let bad =
                || format!("the value for the {name:?} header (or the API key) has odd characters");
            let mut value = HeaderValue::from_str(value).ok().with_context(bad)?;
            value.set_sensitive(true);
            let name = HeaderName::from_bytes(name.as_bytes())
                .with_context(|| format!("bad header name {name:?}"))?;
            headers.insert(name, value);
        }
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(20))
            // A redirect would carry headers such as x-api-key to another host.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self(Arc::new(Common {
            list_url: parse(wire.list_url(config))?,
            secrets: secrets(config, &url),
            wire,
            client,
            url,
            headers,
            quirks: Mutex::default(),
        })))
    }

    pub async fn list_models(&self, config: &Config) -> anyhow::Result<Vec<ModelInfo>> {
        let get = async {
            let request = self.0.client.get(self.0.list_url.clone());
            let sent = request.headers(self.0.headers.clone()).send().await;
            let mut response = sent.map_err(broken)?;
            if !response.status().is_success() {
                return Err(refused(response).await);
            }
            let mut body = vec![];
            while let Some(bytes) = response.chunk().await.map_err(broken)? {
                body.extend_from_slice(&bytes);
                if body.len() > MAX_LIST {
                    return Err(Failure::new("the answer is too large", false));
                }
            }
            let body: Option<Value> = serde_json::from_slice(&body).ok();
            body.and_then(|v| models::parse_list(config, &v))
                .ok_or_else(|| Failure::new("the server sent something else", false))
        };
        match timeout(LIST_TIMEOUT, get).await {
            Ok(Ok(list)) => Ok(list),
            Ok(Err(f)) => bail!("could not list the models: {}", self.0.say(&f)),
            Err(_) => bail!(
                "could not list the models: no answer for {} s",
                LIST_TIMEOUT.as_secs()
            ),
        }
    }
}

impl Common {
    /// The failure as the user may see it. Some servers repeat the key in their error, so this is cleaned first:
    /// cutting first could leave half a key that is no longer recognised.
    fn say(&self, failure: &Failure) -> String {
        let message = failure.message.clone();
        let message = self
            .secrets
            .iter()
            .fold(message, |m, s| m.replace(s.as_str(), "[hidden]"));
        short(&message) + failure.hint
    }

    fn quirks(&self) -> std::sync::MutexGuard<'_, HashMap<String, Quirks>> {
        self.quirks.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Everything that must not show up in an error, longest first, as one may be part of another.
fn secrets(config: &Config, url: &Url) -> Vec<String> {
    let mut all: Vec<String> = vec![];
    all.extend(config.api_key.clone());
    all.extend(url.password().map(str::to_string));
    for (_, value) in &config.headers {
        all.push(value.clone());
        // The key in "Bearer <key>" may be repeated alone.
        all.extend(value.split_whitespace().map(str::to_string));
    }
    all.retain(|s| s.len() >= 6 && !s.eq_ignore_ascii_case("bearer"));
    // Inside JSON that is shown as it came.
    let escaped = all.iter().map(|s| json!(s).to_string());
    let escaped: Vec<_> = escaped.map(|s| s[1..s.len() - 1].to_string()).collect();
    all.extend(escaped);
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    all.dedup();
    all
}

pub(crate) struct Http {
    config: Config,
    effort: Option<String>,
    timing: Timing,
    shared: Shared,
}

impl Http {
    pub fn new(config: Config, effort: Option<String>, timing: Timing, shared: Shared) -> Self {
        Self {
            config,
            effort,
            timing,
            shared,
        }
    }

    async fn run(&self, req: &Request, out: &mpsc::Sender<Delta>) -> anyhow::Result<Reply> {
        let common = &*self.shared.0;
        let wire = common.wire.name();
        let model = &self.config.model;
        let mut quirks = common.quirks().get(model).copied().unwrap_or_default();
        quirks.old = Old::recall(&req.messages, wire);
        let recalled = quirks.old;
        let mut tried = 0;
        loop {
            let ask = Ask {
                config: &self.config,
                effort: self.effort.as_deref(),
                req,
                quirks,
            };
            let mut sent = false;
            let failure = match self.attempt(&ask, out, &mut sent).await {
                Ok(mut reply) => {
                    if quirks.old != recalled {
                        quirks.old.remember(&mut reply, wire);
                    }
                    quirks.old = Old::default();
                    common.quirks().insert(model.clone(), quirks);
                    return Ok(reply);
                }
                Err(f) => f,
            };
            if failure.status == Some(StatusCode::BAD_REQUEST) {
                let before = quirks;
                common
                    .wire
                    .learn(&failure.message, &self.config, &mut quirks);
                if quirks != before {
                    continue;
                }
            }
            let message = common.say(&failure);
            if sent || !failure.retry {
                bail!(message);
            }
            if tried == self.timing.retries {
                bail!("{message} (gave up after {} tries)", tried + 1);
            }
            let asked = failure.wait.unwrap_or_default();
            if asked > self.timing.longest_wait {
                bail!("{message} (the server asks to wait {} s)", asked.as_secs());
            }
            tokio::time::sleep(self.pause(asked, tried)).await;
            tried += 1;
        }
    }

    async fn attempt(
        &self,
        ask: &Ask<'_>,
        out: &mpsc::Sender<Delta>,
        sent: &mut bool,
    ) -> Result<Reply, Failure> {
        let idle = self.timing.idle;
        let silent = || {
            Failure::new(
                format!("no answer from the server for {} s", idle.as_secs()),
                true,
            )
        };
        let common = &*self.shared.0;
        let mut headers = common.headers.clone();
        if let Some(beta) = common.wire.beta(ask) {
            // The user may have asked for others.
            let value = match headers.get("anthropic-beta").map(|v| v.to_str()) {
                Some(Ok(set)) => HeaderValue::from_str(&format!("{set},{beta}")).ok(),
                _ => None,
            };
            let value = value.unwrap_or(HeaderValue::from_static(beta));
            headers.insert("anthropic-beta", value);
        }
        let sending = common
            .client
            .post(common.url.clone())
            .headers(headers)
            .json(&common.wire.body(ask))
            .send();
        let mut response = timeout(idle, sending)
            .await
            .map_err(|_| silent())?
            .map_err(broken)?;
        if !response.status().is_success() {
            return Err(refused(response).await);
        }

        let mut parser = sse::Parser::default();
        let mut decoder = common.wire.decoder(ask);
        let mut ending = false;
        loop {
            // Some servers keep the connection open after the last event.
            let wait = if ending {
                idle.min(Duration::from_secs(3))
            } else {
                idle
            };
            let (events, last) = match timeout(wait, response.chunk()).await {
                Ok(Ok(Some(bytes))) => (parser.push(&bytes), false),
                Ok(Ok(None)) => (parser.finish().into_iter().collect(), true),
                _ if ending => return decoder.finish(),
                Ok(Err(e)) => return Err(broken(e)),
                Err(_) => return Err(silent()),
            };
            if parser.pending() > MAX_EVENT {
                return Err(Failure::new("the server sent an endless event", false));
            }
            for event in events {
                let mut deltas = vec![];
                let flow = decoder.event(&event, &mut deltas);
                for delta in deltas {
                    let (Delta::Text(text) | Delta::Thinking(text)) = &delta else {
                        continue;
                    };
                    if !text.is_empty() {
                        *sent = true;
                        // Nobody listening is fine: the full reply is still returned.
                        let _ = out.send(delta).await;
                    }
                }
                match flow? {
                    Flow::More => {}
                    Flow::Ending => ending = true,
                    Flow::Done => return decoder.finish(),
                }
            }
            if last {
                return decoder.finish();
            }
        }
    }

    /// How long to wait before the next try. Never less than the server asks for, never nothing, and never the same
    /// for everyone: lanes of a race fail together and should not come back together.
    fn pause(&self, asked: Duration, tried: u32) -> Duration {
        let random = RandomState::new().build_hasher().finish() % 1000;
        let random = random as f64 / 1000.0;
        if asked > Duration::ZERO {
            return asked + self.timing.backoff.mul_f64(0.1 + random * 0.9);
        }
        let full = self.timing.backoff.saturating_mul(1 << tried.min(10));
        full.min(self.timing.longest_wait.min(Duration::from_secs(30)))
            .mul_f64(0.75 + random / 4.0)
    }
}

/// Turns an error response into a failure.
async fn refused(mut response: Response) -> Failure {
    let status = response.status();
    let headers = response.headers().clone();
    let mut body = vec![];
    while body.len() < MAX_ERROR_BODY
        && let Ok(Ok(Some(bytes))) = timeout(Duration::from_secs(10), response.chunk()).await
    {
        body.extend_from_slice(&bytes);
    }
    let body = String::from_utf8_lossy(&body);
    let said = match serde_json::from_str::<Value>(&body) {
        Ok(v) => error_text(&v).unwrap_or_else(|| body.to_string()),
        Err(_) => body.to_string(),
    };
    let hint = match status.as_u16() {
        401 | 403 => " (check the API key)",
        404 => " (check the model name and base URL)",
        300..=399 => " (the base URL redirects; use the final one)",
        _ => "",
    };
    let (retry, wait) = retry_hints(status.as_u16(), &headers);
    let said = if said.trim().is_empty() {
        "no details given"
    } else {
        said.trim()
    };
    Failure {
        message: format!("{}: {said}", status.as_u16()),
        hint,
        retry: retry && !needs_payment(&body),
        status: Some(status),
        wait,
    }
}

/// Whether to try again, and how long the server wants us to wait first.
fn retry_hints(status: u16, headers: &HeaderMap) -> (bool, Option<Duration>) {
    let header = |name: &str| headers.get(name)?.to_str().ok().map(str::trim);
    let ms = header("retry-after-ms").and_then(|v| v.parse().ok());
    let after = ms
        .map(Duration::from_millis)
        .or_else(|| retry_after(header("retry-after")?));
    // OpenRouter sends this one where it leaves out the usual one. The headers of OpenAI and others that end in
    // -requests or -tokens are not meant for this.
    let reset = || match status {
        429 | 503 => reset_at(header("x-ratelimit-reset")?),
        _ => None,
    };
    let retry = match header("x-should-retry") {
        Some("true") => true,
        Some("false") => false,
        // OpenRouter: wait for requests under way to be paid. Without the header the account is out of credit.
        _ if status == 402 => after.is_some(),
        _ => matches!(status, 408 | 409 | 429 | 500..),
    };
    (retry, after.or_else(reset))
}

/// Limits that only the user can lift, though some look like a rate limit.
fn needs_payment(error: &str) -> bool {
    [
        "insufficient_quota",
        "credit_balance_exhausted",
        "spend_limit",
        "organization_usage_limit_exceeded",
    ]
    .iter()
    .any(|code| error.contains(code))
}

#[async_trait]
impl Provider for Http {
    fn name(&self) -> String {
        self.config.model.clone()
    }

    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> anyhow::Result<Reply> {
        // Dropping `run` closes the connection, whatever it was waiting for.
        tokio::select! {
            biased;
            _ = cancel.cancelled() => bail!("cancelled"),
            reply = self.run(&req, &out) => reply,
        }
    }
}

fn broken(e: reqwest::Error) -> Failure {
    let retry = !e.is_builder();
    // The URL may hold a login.
    let e = e.without_url();
    let mut message = format!("connection failed: {e}");
    let mut source = std::error::Error::source(&e);
    while let Some(s) = source {
        message += &format!(": {s}");
        source = s.source();
    }
    Failure::new(message, retry)
}

fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.parse::<f64>() {
        // Too many to count is still a reason to wait.
        return (seconds >= 0.0)
            .then(|| Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX));
    }
    let at = httpdate::parse_http_date(value).ok()?;
    Some(at.duration_since(SystemTime::now()).unwrap_or_default())
}

/// A moment in milliseconds since the Unix epoch, or for some servers in seconds, or seconds from now.
fn reset_at(value: &str) -> Option<Duration> {
    let n: f64 = value.parse().ok().filter(|n| *n >= 0.0)?;
    let seconds = match n {
        1e11.. => n / 1000.0,
        1e9.. => n,
        _ => return retry_after(value),
    };
    let at = Duration::try_from_secs_f64(seconds).ok()?;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    Some(at.saturating_sub(now.unwrap_or_default()))
}

/// The message inside the many shapes of JSON error, with its code when the message does not say it.
fn error_text(v: &Value) -> Option<String> {
    let v = v.get(0).unwrap_or(v);
    let e = v.get("error").filter(|e| !e.is_null()).unwrap_or(v);
    let text = e.as_str().or_else(|| {
        ["message", "detail", "error"]
            .iter()
            .find_map(|k| e.get(k)?.as_str())
    })?;
    let mut text = text.to_string();
    // Aggregators put what the real provider said one level down.
    if let Some(raw) = e.pointer("/metadata/raw").and_then(Value::as_str) {
        text += &format!(": {raw}");
    }
    let code = e.get("code").and_then(Value::as_str);
    if let Some(code) = code.filter(|c| !text.contains(c)) {
        text += &format!(" ({code})");
    }
    Some(text)
}

/// A failure reported inside a stream that had started well.
pub(crate) fn stream_error(v: &Value) -> Failure {
    let e = v.get("error").filter(|e| !e.is_null()).unwrap_or(v);
    let code = e
        .get("code")
        .and_then(|c| c.as_u64().or_else(|| c.as_str()?.parse().ok()));
    let kinds = ["type", "code", "status"];
    let kinds = kinds.iter().filter_map(|k| e.get(k)?.as_str());
    let kinds: Vec<_> = kinds.filter(|k| *k != "error").collect();
    let temporary = [
        "overloaded",
        "api_error",
        "rate_limit",
        "timeout",
        "server_error",
        "unavailable",
        "slow_down",
    ];
    let temporary = matches!(code, Some(408 | 409 | 429 | 500..=599))
        || kinds
            .iter()
            .any(|k| temporary.iter().any(|t| k.contains(t)));
    let broke = kinds.iter().any(|k| needs_payment(k));
    let text = error_text(v).unwrap_or_else(|| v.to_string());
    let message = match kinds.first() {
        Some(kind) if !text.contains(kind) => format!("{kind}: {text}"),
        _ => text,
    };
    Failure::new(message, temporary && !broke)
}

fn short(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(600) {
        Some((i, _)) => format!("{}...", &text[..i]),
        None => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_errors_and_dates() {
        for v in [
            json!({"error": {"message": "no"}}),
            json!([{"error": {"message": "no"}}]),
            json!({"error": "no"}),
            json!({"detail": "no"}),
        ] {
            assert_eq!(error_text(&v).as_deref(), Some("no"));
        }
        assert_eq!(retry_after("2"), Some(Duration::from_secs(2)));
        assert_eq!(retry_after("-1"), None);
        assert_eq!(retry_after("NaN"), None);
        assert_eq!(retry_after("1e99"), Some(Duration::MAX));
        assert_eq!(
            retry_after("Wed, 21 Oct 2015 07:28:00 GMT"),
            Some(Duration::ZERO)
        );
        let soon = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(50));
        assert!(retry_after(&soon).unwrap() > Duration::from_secs(40));
        assert!(
            stream_error(&json!({"error": {"type": "overloaded_error", "message": "x"}})).retry
        );
        assert!(stream_error(&json!({"error": {"code": 502, "message": "x"}})).retry);
        assert!(
            !stream_error(&json!({"error": {"type": "invalid_request_error", "message": "x"}}))
                .retry
        );
    }

    #[test]
    fn follows_retry_hints() {
        let hints = |status, headers: &[(&'static str, &str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                map.insert(*name, HeaderValue::from_str(value).unwrap());
            }
            retry_hints(status, &map)
        };
        let secs = |n| Some(Duration::from_secs(n));
        for status in [408, 409, 429, 500, 503, 529] {
            assert_eq!(hints(status, &[]), (true, None), "{status}");
        }
        for status in [400, 401, 402, 404, 422, 307] {
            assert_eq!(hints(status, &[]), (false, None), "{status}");
        }
        assert_eq!(hints(402, &[("retry-after", "3")]), (true, secs(3)));
        assert_eq!(
            hints(429, &[("x-should-retry", "false"), ("retry-after", "3")]),
            (false, secs(3))
        );
        assert!(hints(400, &[("x-should-retry", "true")]).0);
        assert_eq!(
            hints(429, &[("retry-after-ms", "1500"), ("retry-after", "9")]).1,
            Some(Duration::from_millis(1500))
        );
        let ms = rw_core::now_ms() + 40_000;
        for reset in [ms.to_string(), (ms / 1000).to_string(), "40".into()] {
            let wait = hints(429, &[("x-ratelimit-reset", &reset)]).1.unwrap();
            assert!(
                (38..=40).contains(&wait.as_secs()),
                "{reset} gives {wait:?}"
            );
            assert_eq!(
                hints(429, &[("x-ratelimit-reset", &reset), ("retry-after", "2")]).1,
                secs(2)
            );
        }
        assert_eq!(
            hints(429, &[("x-ratelimit-reset", "1000000000000")]).1,
            Some(Duration::ZERO)
        );
        assert!(needs_payment("{\"code\":\"project_spend_limit_exceeded\"}"));
    }

    #[test]
    fn never_comes_back_at_once() {
        let config = Config {
            kind: Kind::OpenAi,
            base_url: "http://localhost".into(),
            model: "m".into(),
            api_key: None,
            max_output: 0,
            headers: vec![],
        };
        let shared = Shared::new(&config).unwrap();
        let http = Http::new(config, None, Timing::default(), shared);
        for tried in [0, 1, 5, 40] {
            let waits: Vec<_> = (0..20).map(|_| http.pause(Duration::ZERO, tried)).collect();
            assert!(waits.iter().all(|w| *w >= Duration::from_millis(750)));
            assert!(waits.iter().any(|w| *w != waits[0]));
            let asked = Duration::from_secs(7);
            assert!(http.pause(asked, tried) > asked);
        }
    }
}
