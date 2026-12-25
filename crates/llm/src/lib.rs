//! Model providers. Two wire formats, OpenAI chat completions and Anthropic messages, share one streaming and
//! retry loop. `scripted` holds models that need no network.
//!
//! In every reply `Usage::input` counts all prompt tokens and `Usage::cached` the part of them read from a cache,
//! whichever way the server reports it.

mod anthropic;
mod env;
mod http;
mod openai;
pub mod scripted;
mod sse;

use rw_core::Provider;
use serde_json::{Value, json};
use std::{fmt, sync::Arc};

pub use env::{from_env, from_lookup};
pub use http::Timing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Chat completions, as spoken by OpenAI and most others.
    OpenAi,
    /// The Anthropic messages API.
    Anthropic,
}

#[derive(Clone)]
pub struct Config {
    pub kind: Kind,
    /// For OpenAI this includes the version, as in `https://api.openai.com/v1`.
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// The most tokens per reply. With 0 the server decides, except for Anthropic, which needs a number.
    pub max_output: u32,
    /// Extra headers. These win over the ones we set.
    pub headers: Vec<(String, String)>,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let names: Vec<_> = self.headers.iter().map(|(name, _)| name).collect();
        f.debug_struct("Config")
            .field("kind", &self.kind)
            .field("base_url", &without_login(&self.base_url))
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "[hidden]"))
            .field("max_output", &self.max_output)
            .field("headers", &names)
            .finish()
    }
}

pub fn connect(config: Config) -> anyhow::Result<Arc<dyn Provider>> {
    connect_with(config, Timing::default())
}

/// Like `connect`, with other timeouts and retry delays.
pub fn connect_with(config: Config, timing: Timing) -> anyhow::Result<Arc<dyn Provider>> {
    Ok(match config.kind {
        Kind::OpenAi => Arc::new(http::Http::new(openai::OpenAi, config, timing)?),
        Kind::Anthropic => Arc::new(http::Http::new(anthropic::Anthropic, config, timing)?),
    })
}

/// A URL may hold a user name and password before the host.
fn without_login(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(mut u) if !u.username().is_empty() || u.password().is_some() => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.to_string()
        }
        Ok(_) => url.to_string(),
        Err(_) => "[not a valid URL]".into(),
    }
}

/// Tool arguments as the contract wants them: an object, or the raw text if the model got it wrong.
fn parse_args(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return json!({});
    }
    match serde_json::from_str(raw) {
        Ok(Value::Null) => json!({}),
        Ok(v @ Value::Object(_)) => v,
        _ => Value::String(raw.to_string()),
    }
}

/// Servers reject a history with arguments that are not an object, so broken ones go back wrapped.
fn args_object(args: &Value) -> Value {
    match args {
        Value::Object(_) => args.clone(),
        Value::String(raw) => json!({ "INVALID_JSON": raw }),
        other => json!({ "INVALID_JSON": other.to_string() }),
    }
}
