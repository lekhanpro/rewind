//! One request: send, stream, retry. The wire formats plug in through `Wire` and `Decoder`.

use crate::{Config, sse, without_login};
use anyhow::{Context, bail};
use async_trait::async_trait;
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use rw_core::{CancellationToken, Delta, Provider, Reply, Request};
use serde_json::Value;
use std::{
    sync::Mutex,
    time::{Duration, SystemTime},
};
use tokio::{sync::mpsc, time::timeout};

const MAX_EVENT: usize = 32 << 20;
const MAX_ERROR_BODY: usize = 64 << 10;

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
    /// About one conversation, so never remembered.
    pub drop_old_thinking: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Failure {
    pub message: String,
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
    fn url(&self, config: &Config) -> String;
    fn headers(&self, config: &Config) -> Vec<(&'static str, String)>;
    fn body(&self, config: &Config, req: &Request, quirks: &Quirks) -> Value;
    fn decoder(&self, config: &Config, req: &Request) -> Box<dyn Decoder>;
    /// Note in `quirks` what this "bad request" message complains about, if we know how to do without it.
    fn learn(&self, message: &str, quirks: &mut Quirks);
}

pub(crate) struct Http<W> {
    wire: W,
    config: Config,
    timing: Timing,
    client: Client,
    url: Url,
    headers: HeaderMap,
    quirks: Mutex<Quirks>,
}

impl<W: Wire> Http<W> {
    pub fn new(wire: W, config: Config, timing: Timing) -> anyhow::Result<Self> {
        let shown = without_login(&config.base_url);
        let url =
            Url::parse(&wire.url(&config)).with_context(|| format!("bad base URL: {shown}"))?;
        if !matches!(url.scheme(), "http" | "https") {
            bail!("the base URL must start with http:// or https://: {shown}");
        }
        if config.model.is_empty() {
            bail!("no model name given");
        }
        let mut headers = HeaderMap::new();
        let own = wire.headers(&config);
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
        Ok(Self {
            wire,
            config,
            timing,
            client,
            url,
            headers,
            quirks: Mutex::default(),
        })
    }

    async fn run(&self, req: &Request, out: &mpsc::Sender<Delta>) -> anyhow::Result<Reply> {
        let mut quirks = *self.quirks.lock().unwrap_or_else(|e| e.into_inner());
        let mut tried = 0;
        loop {
            let mut sent = false;
            let failure = match self.attempt(req, out, &quirks, &mut sent).await {
                Ok(reply) => {
                    quirks.drop_old_thinking = false;
                    *self.quirks.lock().unwrap_or_else(|e| e.into_inner()) = quirks;
                    return Ok(reply);
                }
                Err(f) => f,
            };
            if failure.status == Some(StatusCode::BAD_REQUEST) {
                let before = quirks;
                self.wire.learn(&failure.message, &mut quirks);
                if quirks != before {
                    continue;
                }
            }
            let message = self.scrub(&failure.message);
            if sent || !failure.retry {
                bail!(message);
            }
            if tried == self.timing.retries {
                bail!("{message} (gave up after {} tries)", tried + 1);
            }
            let wait = failure.wait.unwrap_or_else(|| self.backoff(tried));
            if wait > self.timing.longest_wait {
                bail!("{message} (the server asks to wait {} s)", wait.as_secs());
            }
            tried += 1;
            tokio::time::sleep(wait).await;
        }
    }

    async fn attempt(
        &self,
        req: &Request,
        out: &mpsc::Sender<Delta>,
        quirks: &Quirks,
        sent: &mut bool,
    ) -> Result<Reply, Failure> {
        let idle = self.timing.idle;
        let silent = || {
            Failure::new(
                format!("no answer from the server for {} s", idle.as_secs()),
                true,
            )
        };
        let sending = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .json(&self.wire.body(&self.config, req, quirks))
            .send();
        let mut response = timeout(idle, sending)
            .await
            .map_err(|_| silent())?
            .map_err(broken)?;
        if !response.status().is_success() {
            return Err(self.refused(response).await);
        }

        let mut parser = sse::Parser::default();
        let mut decoder = self.wire.decoder(&self.config, req);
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
                    let (Delta::Text(text) | Delta::Thinking(text)) = &delta;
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

    /// Turns an error response into a failure.
    async fn refused(&self, mut response: Response) -> Failure {
        let status = response.status();
        let header = |name: &str| {
            response
                .headers()
                .get(name)?
                .to_str()
                .ok()
                .map(str::to_string)
        };
        let wait = header("retry-after-ms")
            .and_then(|v| v.parse().ok().map(Duration::from_millis))
            .or_else(|| retry_after(&header("retry-after")?));
        let never = header("x-should-retry").as_deref() == Some("false");

        let mut body = vec![];
        while body.len() < MAX_ERROR_BODY
            && let Ok(Ok(Some(bytes))) = timeout(Duration::from_secs(10), response.chunk()).await
        {
            body.extend_from_slice(&bytes);
        }
        let body = String::from_utf8_lossy(&body);
        let said = match serde_json::from_str::<Value>(&body) {
            Ok(v) => error_text(&v).unwrap_or_else(|| short(&body)),
            Err(_) => short(&body),
        };
        let hint = match status.as_u16() {
            401 | 403 => " (check the API key)",
            404 => " (check the model name and base URL)",
            300..=399 => " (the base URL redirects; use the final one)",
            _ => "",
        };
        let out_of_credit = body.contains("insufficient_quota");
        Failure {
            message: format!("{}: {said}{hint}", status.as_u16()),
            retry: !never
                && !out_of_credit
                && (matches!(status.as_u16(), 408 | 429) || status.is_server_error()),
            status: Some(status),
            wait,
        }
    }

    fn backoff(&self, tried: u32) -> Duration {
        let full = self.timing.backoff.saturating_mul(1 << tried.min(10));
        // Racing lanes fail together; spread them so they do not come back together.
        let noise = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos() % 1000);
        full.min(self.timing.longest_wait.min(Duration::from_secs(30)))
            .mul_f64(0.75 + f64::from(noise) / 4000.0)
    }

    /// Some servers repeat the key in their error.
    fn scrub(&self, message: &str) -> String {
        let secrets = self
            .config
            .api_key
            .iter()
            .chain(self.config.headers.iter().map(|(_, v)| v));
        secrets
            .filter(|s| s.len() >= 6)
            .fold(message.to_string(), |m, s| {
                m.replace(s.as_str(), "[hidden]")
            })
    }
}

#[async_trait]
impl<W: Wire> Provider for Http<W> {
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
    if let Ok(seconds) = value.trim().parse::<f64>() {
        return Duration::try_from_secs_f64(seconds).ok();
    }
    let at = httpdate::parse_http_date(value).ok()?;
    Some(at.duration_since(SystemTime::now()).unwrap_or_default())
}

/// The message inside the many shapes of JSON error.
pub(crate) fn error_text(v: &Value) -> Option<String> {
    let v = v.get(0).unwrap_or(v);
    let e = v.get("error").unwrap_or(v);
    let text = e.as_str().or_else(|| {
        ["message", "detail", "error"]
            .iter()
            .find_map(|k| e.get(k)?.as_str())
    })?;
    // Aggregators put what the real provider said one level down.
    match e.pointer("/metadata/raw").and_then(Value::as_str) {
        Some(raw) => Some(short(&format!("{text}: {raw}"))),
        None => Some(short(text)),
    }
}

/// A failure reported inside a stream that had started well.
pub(crate) fn stream_error(v: &Value) -> Failure {
    let e = v.get("error").unwrap_or(v);
    let code = e
        .get("code")
        .and_then(|c| c.as_u64().or_else(|| c.as_str()?.parse().ok()));
    let kind = ["type", "code", "status"]
        .iter()
        .find_map(|k| e.get(k)?.as_str())
        .unwrap_or_default();
    let temporary = matches!(code, Some(408 | 429 | 500..=599))
        || [
            "overloaded",
            "api_error",
            "rate_limit",
            "timeout",
            "server_error",
            "unavailable",
        ]
        .iter()
        .any(|t| kind.contains(t));
    let text = error_text(v).unwrap_or_else(|| short(&v.to_string()));
    let message = match kind {
        "" => text,
        kind => format!("{kind}: {text}"),
    };
    Failure::new(message, temporary)
}

fn short(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(600) {
        Some((i, _)) => format!("{}...", &text[..i]),
        None if text.is_empty() => "no details given".into(),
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
}
