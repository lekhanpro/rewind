//! Model providers. Three wire formats, Anthropic messages, OpenAI responses and chat completions, share one
//! streaming and retry loop. `scripted` holds models that need no network.
//!
//! In every reply `Usage::input` counts all prompt tokens and `Usage::cached` the part of them read from a cache,
//! whichever way the server reports it.
//!
//! `connect` is enough for one model. `Server` is for switching: it makes providers for other models or effort levels
//! on the same connection. A conversation can move between any of them, since each only sends back the private data
//! that its server can use.

mod anthropic;
mod env;
pub mod fake;
mod http;
pub mod keys;
mod login;
mod media;
mod models;
mod ollama;
mod openai;
mod picture;
mod responses;
pub mod scripted;
mod sse;
mod textcalls;

use anyhow::bail;
use rw_core::Provider;
use serde_json::{Value, json};
use std::{fmt, sync::Arc};

pub use env::{from_env, from_lookup};
pub use http::{Interrupted, NO_LIST, Timing, TooLong};
pub use login::{Login, NoToken};
pub use models::{ModelInfo, Price, Rates, model_info};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Chat completions, as spoken by almost everyone. OpenAI itself (api.openai.com) is spoken to in `Responses`
    /// instead, because its current models only call tools there.
    OpenAi,
    /// The OpenAI responses API, for other servers that have it.
    Responses,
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

/// A provider for the model in `config`, at the model's own default effort.
pub fn connect(config: Config) -> anyhow::Result<Arc<dyn Provider>> {
    connect_with(config, Timing::default())
}

/// Like `connect`, with other timeouts and retry delays.
pub fn connect_with(config: Config, timing: Timing) -> anyhow::Result<Arc<dyn Provider>> {
    Server::with_timing(config, timing)?.provider(None, None)
}

/// The models that the server in `config` offers, in its order. Gives up after ten seconds and does not retry.
/// Some servers also list models that cannot chat.
pub async fn list_models(config: &Config) -> anyhow::Result<Vec<ModelInfo>> {
    Server::new(config.clone())?.list_models().await
}

/// One server and key, for any number of models. Cheap to clone; clones share connections.
#[derive(Clone)]
pub struct Server {
    config: Config,
    timing: Timing,
    shared: http::Shared,
}

impl Server {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        Self::with_timing(config, Timing::default())
    }

    pub fn with_timing(config: Config, timing: Timing) -> anyhow::Result<Self> {
        Ok(Self {
            shared: http::Shared::new(&config, None)?,
            config,
            timing,
        })
    }

    /// For an account that the user signed in to. `config` has no key: `login` gives a fresh token for each request.
    /// Requests keep to what a ChatGPT plan can be used for.
    pub fn with_login(
        config: Config,
        timing: Timing,
        login: Arc<dyn Login>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            shared: http::Shared::new(&config, Some(login))?,
            config,
            timing,
        })
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// A provider for `model`, or the one in the config. Sends nothing, so it is cheap enough for every change.
    ///
    /// `effort` is the provider's own name for a level, as in `ModelInfo::efforts`; None leaves it to the model. A level
    /// that the model is known not to have is an error here; for unknown models the server decides.
    pub fn provider(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> anyhow::Result<Arc<dyn Provider>> {
        let mut config = self.config.clone();
        if let Some(model) = model {
            config.model = model.trim().into();
        }
        if config.model.is_empty() {
            bail!("no model name given");
        }
        let effort = effort.map(str::trim).filter(|e| !e.is_empty());
        if let Some(effort) = effort {
            let known = model_info(&config).efforts;
            if !known.is_empty() && !known.iter().any(|e| e == effort) {
                bail!(
                    "{} has no effort level \"{effort}\". It has: {}",
                    config.model,
                    known.join(", ")
                );
            }
        }
        let effort = effort.map(str::to_string);
        let shared = self.shared.clone();
        Ok(Arc::new(http::Http::new(
            config,
            effort,
            self.timing,
            shared,
        )))
    }

    /// What the server says about `model`, or about the one in the config, such as its size, and what the user should
    /// know before starting: that Ollama gives it too little context, for example. Afterwards `model_info` knows it too.
    /// For models that the docs describe this asks nobody.
    pub async fn inspect(&self, model: Option<&str>) -> (ModelInfo, Vec<String>) {
        let mut config = self.config.clone();
        if let Some(model) = model {
            config.model = model.trim().into();
        }
        self.shared.inspect(&config).await
    }

    /// See the function `list_models`.
    pub async fn list_models(&self) -> anyhow::Result<Vec<ModelInfo>> {
        self.shared.list_models(&self.config).await
    }
}

/// The host of the server. Private data in a reply only goes back to where it came from.
fn host(config: &Config) -> String {
    let url = reqwest::Url::parse(&config.base_url).ok();
    url.and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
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

/// JSON readers, ours included, refuse to go deeper than about 128 levels. Arguments are stored and sent inside other
/// JSON, so they must stay well below that, or a session could be written that cannot be read again.
const MAX_DEPTH: usize = 64;

fn too_deep(v: &Value, left: usize) -> bool {
    match v {
        Value::Array(a) => left == 0 || a.iter().any(|v| too_deep(v, left - 1)),
        Value::Object(o) => left == 0 || o.values().any(|v| too_deep(v, left - 1)),
        _ => false,
    }
}

/// Tool arguments as the contract wants them: an object, or the raw text if the model got it wrong.
fn parse_args(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return json!({});
    }
    match serde_json::from_str(raw) {
        Ok(Value::Null) => json!({}),
        Ok(v @ Value::Object(_)) if !too_deep(&v, MAX_DEPTH) => v,
        _ => Value::String(raw.to_string()),
    }
}

/// Servers reject a history with arguments that are not an object, so broken ones go back wrapped.
fn args_object(args: &Value) -> Value {
    match args {
        Value::Object(_) if !too_deep(args, MAX_DEPTH) => args.clone(),
        Value::String(raw) => json!({ "INVALID_JSON": raw }),
        other => json!({ "INVALID_JSON": other.to_string() }),
    }
}

/// What a tool result says when the format has no flag for failure.
fn tool_output(output: &str, ok: bool) -> String {
    match (ok, output.trim().is_empty()) {
        (true, true) => "(no output)".into(),
        (true, false) => output.into(),
        (false, _) => format!("[failed]\n{output}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deep_arguments_stay_text() {
        let nested = |n: usize| format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n));
        assert!(parse_args(&nested(MAX_DEPTH)).is_object());
        for n in [MAX_DEPTH + 1, 120, 100_000] {
            let raw = nested(n);
            let args = parse_args(&raw);
            assert_eq!(args, Value::String(raw));
            assert_eq!(args_object(&args)["INVALID_JSON"], args);
        }
        // Lists count too, and so do arguments from an older session.
        let list = format!("{{\"a\":{}{}}}", "[".repeat(100), "]".repeat(100));
        assert!(parse_args(&list).is_string());
        let stored: Value = serde_json::from_str(&list).unwrap();
        assert!(args_object(&stored)["INVALID_JSON"].is_string());
    }
}
