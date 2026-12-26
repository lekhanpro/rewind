//! Picks a provider from environment variables and stored keys.

use crate::{Config, Kind, keys::Keys};
use anyhow::{Result, anyhow, bail};
use std::cell::RefCell;

struct Known {
    names: &'static [&'static str],
    key: &'static str,
    kind: Kind,
    base_url: &'static str,
    /// Models that clearly belong to this provider start like this.
    prefixes: &'static [&'static str],
    /// Only set where the provider's public docs name the model (checked December 2026).
    model: Option<&'static str>,
}

const KNOWN: &[Known] = &[
    Known {
        names: &["anthropic"],
        key: "ANTHROPIC_API_KEY",
        kind: Kind::Anthropic,
        base_url: "https://api.anthropic.com",
        prefixes: &["claude"],
        model: Some("claude-opus-5-6"),
    },
    Known {
        names: &["openai"],
        key: "OPENAI_API_KEY",
        kind: Kind::OpenAi,
        base_url: "https://api.openai.com/v1",
        prefixes: &["gpt-", "chatgpt", "o1", "o3", "o4"],
        model: None,
    },
    Known {
        names: &["openrouter"],
        key: "OPENROUTER_API_KEY",
        kind: Kind::OpenAi,
        base_url: "https://openrouter.ai/api/v1",
        prefixes: &[],
        model: None,
    },
    Known {
        names: &["deepseek"],
        key: "DEEPSEEK_API_KEY",
        kind: Kind::OpenAi,
        base_url: "https://api.deepseek.com",
        prefixes: &["deepseek-"],
        model: Some("deepseek-v4-pro"),
    },
    Known {
        names: &["gemini", "google"],
        key: "GEMINI_API_KEY",
        kind: Kind::OpenAi,
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        prefixes: &["gemini-"],
        model: None,
    },
    Known {
        names: &["groq"],
        key: "GROQ_API_KEY",
        kind: Kind::OpenAi,
        base_url: "https://api.groq.com/openai/v1",
        prefixes: &[],
        model: None,
    },
];

const OLLAMA: &str = "http://localhost:11434/v1";

const HELP: &str = "No model provider is set up. Set one of these and try again:
  ANTHROPIC_API_KEY, OPENAI_API_KEY, OPENROUTER_API_KEY, DEEPSEEK_API_KEY, GEMINI_API_KEY or GROQ_API_KEY
Then name a model as \"provider/model\", such as anthropic/claude-opus-5-6.
Ollama needs none of this: ollama/<model>. For another server of yours set OPENAI_BASE_URL to its address, which mostly \
ends in /v1, and name the model as local/<model>.";

/// `model` is a model name or "provider/model". Without one, the first provider that is set up and has a known
/// default is used. Keys may also come from `keys`.
pub fn from_env(model: Option<&str>) -> Result<Config> {
    let stored = Keys::open()?;
    let trouble = RefCell::new(None);
    let config = from_lookup(model, |name| match stored.find(name) {
        Ok(found) => Some(found?.key),
        Err(e) => {
            trouble.borrow_mut().get_or_insert(e);
            None
        }
    });
    match (config, trouble.into_inner()) {
        // Better than "set a key" for a key that is there.
        (Err(_), Some(why)) => Err(why),
        (config, _) => config,
    }
}

/// The variable for the key of a provider.
pub(crate) fn key_of(provider: &str) -> Option<&'static str> {
    let known = KNOWN.iter().find(|k| k.names.contains(&provider));
    known.map(|k| k.key)
}

/// `from_env` with another source of variables.
pub fn from_lookup(model: Option<&str>, var: impl Fn(&str) -> Option<String>) -> Result<Config> {
    let var = |name: &str| {
        var(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let model = model.map(str::trim).filter(|m| !m.is_empty());
    let is_set = |k: &Known| var(k.key).is_some();
    let named = |name: &str| KNOWN.iter().find(|k| k.names.contains(&name));
    let hosted = |k: &Known, model: &str| Config {
        kind: k.kind,
        base_url: match k.names[0] {
            "anthropic" => var("ANTHROPIC_BASE_URL"),
            "openai" => var("OPENAI_BASE_URL"),
            _ => None,
        }
        .unwrap_or_else(|| k.base_url.into()),
        model: model.into(),
        api_key: var(k.key),
        max_output: if k.kind == Kind::Anthropic { 64_000 } else { 0 },
        headers: vec![],
    };
    let local = |url: String, model: &str| Config {
        kind: Kind::OpenAi,
        base_url: url,
        model: model.into(),
        api_key: None,
        max_output: 0,
        headers: vec![],
    };

    let Some(model) = model else {
        if let Some((k, m)) = KNOWN
            .iter()
            .filter(|k| is_set(k))
            .find_map(|k| Some((k, k.model?)))
        {
            return Ok(hosted(k, m));
        }
        let ready: Vec<_> = KNOWN
            .iter()
            .filter(|k| is_set(k))
            .map(|k| k.names[0])
            .chain(var("OPENAI_BASE_URL").map(|_| "local"))
            .collect();
        match ready.first() {
            Some(first) => bail!(
                "Name a model. Set up: {}. For example: {first}/<model>.",
                ready.join(", ")
            ),
            None => bail!(HELP),
        }
    };

    if let Some((provider, rest)) = model.split_once('/') {
        if rest.is_empty() {
            bail!("\"{model}\" has no model name after the slash");
        }
        if matches!(provider, "ollama" | "local") {
            return Ok(local(
                var("OPENAI_BASE_URL").unwrap_or_else(|| OLLAMA.into()),
                rest,
            ));
        }
        if let Some(k) = named(provider)
            && is_set(k)
        {
            return Ok(hosted(k, rest));
        }
        // OpenRouter and many local servers use names with a slash themselves, such as "openai/gpt-oss-120b".
        for name in ["openrouter", "groq"] {
            if let Some(k) = named(name).filter(|k| is_set(k)) {
                return Ok(hosted(k, model));
            }
        }
        if let Some(url) = var("OPENAI_BASE_URL") {
            return Ok(match named("openai").filter(|k| is_set(k)) {
                Some(k) => hosted(k, model),
                None => local(url, model),
            });
        }
        return Err(match named(provider) {
            Some(k) => anyhow!("Set {} to use {model}", k.key),
            None => anyhow!("Unknown provider \"{provider}\" in \"{model}\".\n{HELP}"),
        });
    }

    let owner = KNOWN
        .iter()
        .find(|k| k.prefixes.iter().any(|p| model.starts_with(p)));
    if let Some(k) = owner.filter(|k| is_set(k)) {
        return Ok(hosted(k, model));
    }
    if let Some(url) = var("OPENAI_BASE_URL") {
        return Ok(match named("openai").filter(|k| is_set(k)) {
            Some(k) => hosted(k, model),
            None => local(url, model),
        });
    }
    match (owner, KNOWN.iter().find(|k| is_set(k))) {
        (Some(k), _) => bail!("Set {} to use {model}", k.key),
        (None, Some(k)) => Ok(hosted(k, model)),
        (None, None) => bail!(HELP),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(model: Option<&str>, vars: &[(&str, &str)]) -> Result<Config> {
        from_lookup(model, |name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.to_string())
        })
    }

    #[test]
    fn picks_a_provider() {
        let c = pick(
            None,
            &[("ANTHROPIC_API_KEY", "k1"), ("OPENAI_API_KEY", "k2")],
        )
        .unwrap();
        assert_eq!(
            (c.kind, c.api_key.as_deref()),
            (Kind::Anthropic, Some("k1"))
        );

        let both = [("OPENAI_API_KEY", "k2"), ("DEEPSEEK_API_KEY", "k3")];
        let c = pick(None, &both).unwrap();
        assert_eq!(c.base_url, "https://api.deepseek.com");
        let c = pick(Some("gpt-x"), &both).unwrap();
        assert_eq!(c.api_key.as_deref(), Some("k2"));

        let or = [("OPENROUTER_API_KEY", "k")];
        assert_eq!(pick(Some("openrouter/a/b"), &or).unwrap().model, "a/b");
        assert_eq!(pick(Some("anthropic/b"), &or).unwrap().model, "anthropic/b");
    }

    #[test]
    fn local_servers_need_no_key() {
        let url = [("OPENAI_BASE_URL", "http://localhost:1/v1")];
        for (asked, sent) in [
            ("qwen", "qwen"),
            ("org/qwen", "org/qwen"),
            ("local/qwen", "qwen"),
        ] {
            let c = pick(Some(asked), &url).unwrap();
            assert_eq!((c.model.as_str(), c.api_key), (sent, None));
            assert_eq!(c.base_url, "http://localhost:1/v1");
        }
        assert_eq!(pick(Some("ollama/qwen"), &[]).unwrap().base_url, OLLAMA);
    }

    #[test]
    fn errors_say_what_to_set() {
        let text = |r: Result<Config>| r.unwrap_err().to_string();
        assert!(text(pick(None, &[])).contains("OPENAI_BASE_URL"));
        assert!(text(pick(None, &[("ANTHROPIC_API_KEY", " ")])).contains("ANTHROPIC_API_KEY"));
        assert!(
            text(pick(Some("claude-x"), &[("GROQ_API_KEY", "k")])).contains("ANTHROPIC_API_KEY")
        );
        assert!(text(pick(Some("gemini/x"), &[])).contains("GEMINI_API_KEY"));
        assert!(text(pick(None, &[("OPENAI_API_KEY", "secret")])).contains("openai/<model>"));
    }

    #[test]
    fn debug_hides_secrets() {
        let mut c = pick(None, &[("ANTHROPIC_API_KEY", "secret1")]).unwrap();
        c.headers.push(("x-token".into(), "secret2".into()));
        c.base_url = "https://me:secret3@example.com/v1".into();
        let text = format!("{c:?}");
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("x-token"));
    }
}
