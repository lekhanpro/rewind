//! What both transports share: protocol versions, failures, and answering the server.

use serde_json::{Value, json};
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;

/// The stateless protocol: every request carries its version, and there is no handshake.
pub const MODERN: &str = "2026-07-28";
/// Versions that begin with `initialize`, newest first. Most servers in use today speak one of these.
pub const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// One JSON-RPC message, as large as we are willing to hold in memory.
pub const MAX_MESSAGE: usize = 16 << 20;

#[derive(Debug)]
pub enum Fail {
    /// The server answered with a JSON-RPC error.
    Rpc {
        code: i64,
        message: String,
        data: Value,
    },
    /// An HTTP reply that is not MCP. Old servers answer unknown requests this way.
    Http {
        status: u16,
        text: String,
    },
    /// The server forgot our HTTP session, so the request was not carried out.
    SessionLost,
    /// The server is gone. Holds the reason, ending with what it wrote to stderr.
    Closed(String),
    Other(String),
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fail::Rpc { code, message, .. } => write!(f, "{message} (error {code})"),
            Fail::Http { status, text } if text.is_empty() => write!(f, "HTTP status {status}"),
            Fail::Http { status, text } => write!(f, "HTTP status {status}: {text}"),
            Fail::SessionLost => f.write_str("the server ended the session"),
            Fail::Closed(why) | Fail::Other(why) => f.write_str(why),
        }
    }
}

/// The result in a JSON-RPC response.
pub fn outcome(mut msg: Value) -> Result<Value, Fail> {
    match msg.get_mut("error").map(Value::take) {
        Some(e) if !e.is_null() => Err(Fail::Rpc {
            code: e["code"].as_i64().unwrap_or(0),
            message: match e["message"].as_str() {
                Some(m) if !m.is_empty() => clean(head(m, 4000)),
                _ => "unknown error".into(),
            },
            data: e["data"].clone(),
        }),
        _ => Ok(msg
            .get_mut("result")
            .map(Value::take)
            .unwrap_or(Value::Null)),
    }
}

/// The id of a response to us. Some servers send numbers back as text.
pub fn response_id(msg: &Value) -> Option<u64> {
    if msg.get("method").is_some() || (msg.get("result").is_none() && msg.get("error").is_none()) {
        return None;
    }
    let id = &msg["id"];
    id.as_u64().or_else(|| id.as_str()?.parse().ok())
}

/// Things the server says without being asked.
#[derive(Default)]
pub struct Inbound {
    pub tools_changed: Notify,
}

impl Inbound {
    /// Returns what to send back. Servers of the older versions may send requests; ones we do not support must
    /// still be answered, or the server waits forever.
    pub fn take(&self, msg: &Value) -> Option<Value> {
        let method = msg.get("method")?.as_str()?;
        match msg.get("id") {
            None | Some(Value::Null) => {
                if method == "notifications/tools/list_changed" {
                    self.tools_changed.notify_one();
                }
                None
            }
            Some(id) if method == "ping" => Some(json!({"jsonrpc": "2.0", "id": id, "result": {}})),
            Some(id) => Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {"code": -32601, "message": "Rewind does not support this request"},
            })),
        }
    }
}

/// One message, or a batch of them, which one of the older versions allowed.
pub fn messages(v: Value) -> Vec<Value> {
    match v {
        Value::Array(all) => all,
        one => vec![one],
    }
}

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub async fn within<T>(
    limit: Duration,
    what: &str,
    f: impl Future<Output = Result<T, Fail>>,
) -> Result<T, Fail> {
    match tokio::time::timeout(limit, f).await {
        Ok(r) => r,
        Err(_) => Err(Fail::Other(format!(
            "{what} within {} seconds",
            limit.as_secs_f32()
        ))),
    }
}

pub fn head(s: &str, max: usize) -> &str {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

pub fn tail(s: &str, max: usize) -> &str {
    let mut start = s.len().saturating_sub(max);
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

/// Server text ends up in a terminal, so escape sequences must not get through.
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}
