//! Ollama speaks chat completions, but keeps two things to itself there: how much context it gave a model, and that it
//! silently cuts off the start of a conversation that does not fit. By default that is 4,096 tokens on most machines,
//! less than the instructions and tools of a coding agent. So this asks through Ollama's own API.
//! See docs.ollama.com/context-length and the types in its source, api/types.go.

use crate::{Config, ModelInfo};
use reqwest::{Client, header::HeaderMap};
use rw_core::{Message, Request};
use serde_json::{Value, json};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(3);
/// What Ollama's docs advise for agents and coding tools.
const ADVISED: u64 = 64_000;

/// Whether the address is the usual one. Others are found out by what they answer.
pub(crate) fn usual(config: &Config) -> bool {
    let url = reqwest::Url::parse(&config.base_url);
    url.is_ok_and(|u| u.port() == Some(11434))
}

pub(crate) struct Found {
    pub info: ModelInfo,
    /// The most that the model was made for.
    most: Option<u64>,
}

/// None when it does not answer like Ollama. An error when it does not have the model.
pub(crate) async fn ask(
    client: &Client,
    headers: &HeaderMap,
    config: &Config,
) -> Option<Result<Found, String>> {
    let base = config.base_url.trim_end_matches('/');
    let root = base.strip_suffix("/v1").unwrap_or(base);
    let model = config.model.as_str();
    let show = client
        .post(format!("{root}/api/show"))
        .json(&json!({"model": model}));
    let show = show.headers(headers.clone()).timeout(PATIENCE).send().await;
    let show = show.ok()?;
    let missing = show.status() == reqwest::StatusCode::NOT_FOUND;
    let show: Value = show.json().await.ok()?;
    if missing {
        show["error"].as_str()?;
        return Some(Err(format!(
            "Ollama does not have the model {model}. Get it with: ollama pull {model}"
        )));
    }
    let details = show["model_info"].as_object()?;
    let most = details
        .iter()
        .find(|(k, _)| k.ends_with(".context_length"))
        .and_then(|(_, v)| v.as_u64());
    let loaded = client.get(format!("{root}/api/ps"));
    let loaded = loaded.headers(headers.clone()).timeout(PATIENCE).send();
    let loaded: Option<Value> = match loaded.await {
        Ok(answer) => answer.json().await.ok(),
        Err(_) => None,
    };
    let context = loaded
        .and_then(|l| in_memory(&l, model))
        .or(show["serving_context_length"].as_u64())
        .or(most.filter(|_| show["remote_host"].as_str().is_some_and(|h| !h.is_empty())))
        .filter(|n| *n > 0);
    let can = |what: &str| {
        let list = show["capabilities"].as_array()?;
        Some(list.iter().any(|c| c == what))
    };
    let info = ModelInfo {
        id: model.into(),
        context,
        pictures: can("vision"),
        pdfs: Some(false),
        tools: can("tools"),
        ..ModelInfo::default()
    };
    Some(Ok(Found { info, most }))
}

/// The context of a model that is running.
fn in_memory(list: &Value, model: &str) -> Option<u64> {
    let same = |m: &&Value| {
        let name = m["model"]
            .as_str()
            .or(m["name"].as_str())
            .unwrap_or_default();
        name == model || name.strip_suffix(":latest") == Some(model)
    };
    list["models"].as_array()?.iter().find(same)?["context_length"].as_u64()
}

impl Found {
    pub fn warnings(&self) -> Vec<String> {
        let mut all = vec![];
        let model = &self.info.id;
        if let Some(context) = self.info.context.filter(|c| *c < 32_000) {
            let most = self.most.filter(|m| *m > context);
            let could = most.map_or(String::new(), |m| {
                format!(" The model itself could take {}.", number(m))
            });
            all.push(format!(
                "Ollama gives {model} a context of only {} tokens, which is too little for coding.{could} {}",
                number(context),
                advice()
            ));
        }
        if self.info.tools == Some(false) {
            all.push(format!(
                "{model} cannot call tools in Ollama, so it cannot read or change files. Choose another model."
            ));
        }
        all
    }
}

fn advice() -> String {
    format!(
        "Start Ollama with OLLAMA_CONTEXT_LENGTH={ADVISED}, or raise the context length in its settings. More needs more memory."
    )
}

/// The error for a conversation that Ollama would cut off, if this is one.
pub(crate) fn too_small(context: u64, model: &str, req: &Request) -> Option<String> {
    let needed = at_least(req);
    (needed > context).then(|| {
        format!(
            "This needs at least {} tokens, but Ollama gives {model} a context of {}. It would drop the start of the \
             conversation without a word. {}",
            number(needed),
            number(context),
            advice()
        )
    })
}

/// Fewer tokens than any usual text of this length has.
fn at_least(req: &Request) -> u64 {
    let message = |m: &Message| match m {
        Message::User { text } => text.len(),
        Message::Assistant { text, calls, .. } => {
            let args = calls.iter().map(|c| c.args.to_string().len());
            text.len() + args.sum::<usize>()
        }
        Message::Tool { output, .. } => output.len(),
        Message::Files { .. } => 0,
    };
    let tools = req.tools.iter();
    let tools = tools.map(|t| t.name.len() + t.description.len() + t.schema.to_string().len());
    let all =
        req.system.len() + req.messages.iter().map(message).sum::<usize>() + tools.sum::<usize>();
    // Four and a half letters to a token, which is more than code and JSON have.
    all as u64 * 2 / 9
}

/// 65536 as "65,536".
fn number(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, d) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(d);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_running_model() {
        let list = json!({"models": [{"model": "a:7b", "context_length": 1}, {"name": "b:latest", "context_length": 2}]});
        assert_eq!(in_memory(&list, "a:7b"), Some(1));
        assert_eq!(in_memory(&list, "b"), Some(2));
        assert_eq!(in_memory(&list, "a"), None);
        assert_eq!(in_memory(&json!({}), "a"), None);
    }

    #[test]
    fn warns_in_plain_words() {
        let found = Found {
            info: ModelInfo {
                id: "m".into(),
                context: Some(4096),
                tools: Some(false),
                ..ModelInfo::default()
            },
            most: Some(262_144),
        };
        let warnings = found.warnings();
        assert_eq!(warnings.len(), 2);
        for part in [
            "only 4,096 tokens",
            "could take 262,144",
            "OLLAMA_CONTEXT_LENGTH=64000",
        ] {
            assert!(warnings[0].contains(part), "{}", warnings[0]);
        }
        let req = |n: usize| Request {
            system: "x".repeat(n),
            messages: vec![],
            tools: vec![],
            lane: 0,
        };
        assert!(too_small(4096, "m", &req(18_000)).is_none());
        assert!(
            too_small(4096, "m", &req(45_000))
                .unwrap()
                .contains("at least 10,000")
        );
        assert_eq!(
            [0, 999, 1000, 1_234_567].map(number),
            ["0", "999", "1,000", "1,234,567"]
        );
    }
}
