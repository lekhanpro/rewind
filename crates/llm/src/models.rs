//! What is known about models: size, price and effort levels. Only facts that the provider's public docs state
//! (checked December 2026), or that its list of models reports. Everything else is left out rather than guessed.

use crate::{Config, host};
use rw_core::Usage;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, MutexGuard},
};

/// US dollars per million tokens, at the provider's standard rates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rates {
    pub input: f64,
    /// Input read from the cache. The same as `input` where the docs name no other price.
    pub cached: f64,
    pub output: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Price {
    pub rates: Rates,
    /// Requests with more input tokens than this pay these rates for all of their tokens.
    pub long: Option<(u64, Rates)>,
}

impl Price {
    /// Dollars for one request. An estimate: writing to a cache can cost more than plain input, and `Usage` does not
    /// say how much was written. Add up requests one by one, since long ones have other rates.
    pub fn cost(&self, usage: &Usage) -> f64 {
        let rates = match self.long {
            Some((over, long)) if usage.input > over => long,
            _ => self.rates,
        };
        let cached = usage.cached.min(usage.input);
        ((usage.input - cached) as f64 * rates.input
            + cached as f64 * rates.cached
            + usage.output as f64 * rates.output)
            / 1e6
    }
}

/// One model. None and empty mean unknown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModelInfo {
    /// What to put in `Config::model`.
    pub id: String,
    /// A name for people, if the provider has one.
    pub name: Option<String>,
    /// Tokens of input and output together.
    pub context: Option<u64>,
    /// The most input tokens, where that is a limit of its own.
    pub max_input: Option<u64>,
    pub max_output: Option<u64>,
    pub price: Option<Price>,
    /// Accepted effort levels, lowest first.
    pub efforts: Vec<String>,
    /// Whether it can look at pictures, read PDFs and call tools.
    pub pictures: Option<bool>,
    pub pdfs: Option<bool>,
    pub tools: Option<bool>,
}

const ANTHROPIC: &str = "api.anthropic.com";
const OPENAI: &str = "api.openai.com";
const DEEPSEEK: &str = "api.deepseek.com";
const GEMINI: &str = "generativelanguage.googleapis.com";
const GROQ: &str = "api.groq.com";

struct Row {
    host: &'static str,
    ids: &'static [&'static str],
    context: u64,
    max_input: Option<u64>,
    max_output: u64,
    /// Input, cached input, output.
    price: [f64; 3],
    long: Option<(u64, [f64; 3])>,
    efforts: &'static [&'static str],
}

const fn row(
    host: &'static str,
    ids: &'static [&'static str],
    (context, max_output): (u64, u64),
    price: [f64; 3],
    efforts: &'static [&'static str],
) -> Row {
    Row {
        host,
        ids,
        context,
        max_input: None,
        max_output,
        price,
        long: None,
        efforts,
    }
}

impl Row {
    const fn long(mut self, over: u64, price: [f64; 3]) -> Self {
        self.long = Some((over, price));
        self
    }
    const fn max_input(mut self, tokens: u64) -> Self {
        self.max_input = Some(tokens);
        self
    }
}

const LOW_HIGH: &[&str] = &["low", "medium", "high"];
const LOW_XHIGH: &[&str] = &["low", "medium", "high", "xhigh"];
const LOW_MAX: &[&str] = &["low", "medium", "high", "xhigh", "max"];
const NONE_HIGH: &[&str] = &["none", "low", "medium", "high"];
const NONE_XHIGH: &[&str] = &["none", "low", "medium", "high", "xhigh"];
const NONE_MAX: &[&str] = &["none", "low", "medium", "high", "xhigh", "max"];
const MINIMAL_HIGH: &[&str] = &["minimal", "low", "medium", "high"];

const BIG: (u64, u64) = (1_000_000, 128_000);
const SMALL: (u64, u64) = (200_000, 64_000);
const GPT: (u64, u64) = (1_050_000, 128_000);
const GPT5: (u64, u64) = (400_000, 128_000);
const GOOGLE: (u64, u64) = (1_048_576, 65_536);
/// Above this, OpenAI charges more for the whole request.
const GPT_LONG: u64 = 272_000;

#[rustfmt::skip]
const ROWS: &[Row] = &[
    // platform.claude.com: models overview, pricing, effort
    row(ANTHROPIC, &["claude-fable-5-2", "claude-mythos-5-2"], BIG, [8.0, 0.2, 40.0], LOW_MAX),
    row(ANTHROPIC, &["claude-fable-5-1", "claude-mythos-5-1"], BIG, [10.0, 0.25, 50.0], LOW_MAX),
    row(ANTHROPIC, &["claude-fable-5", "claude-mythos-5"], BIG, [10.0, 1.0, 50.0], LOW_MAX),
    row(ANTHROPIC, &["claude-opus-5-6", "claude-opus-5-5"], BIG, [4.0, 0.2, 20.0], LOW_MAX),
    row(ANTHROPIC, &["claude-opus-5", "claude-opus-4-8", "claude-opus-4-7"], BIG, [5.0, 0.5, 25.0], LOW_MAX),
    row(ANTHROPIC, &["claude-opus-4-6"], BIG, [5.0, 0.5, 25.0], &["low", "medium", "high", "max"]),
    row(ANTHROPIC, &["claude-opus-4-5"], SMALL, [5.0, 0.5, 25.0], LOW_HIGH),
    row(ANTHROPIC, &["claude-sonnet-5-6", "claude-sonnet-5-5"], BIG, [2.0, 0.1, 10.0], LOW_MAX),
    row(ANTHROPIC, &["claude-sonnet-5"], BIG, [2.0, 0.2, 10.0], LOW_MAX),
    row(ANTHROPIC, &["claude-sonnet-4-6"], BIG, [3.0, 0.3, 15.0], &["low", "medium", "high", "max"]),
    row(ANTHROPIC, &["claude-haiku-5-5"], BIG, [0.1, 0.01, 0.5], LOW_MAX).long(100_000, [0.5, 0.05, 2.5]),
    row(ANTHROPIC, &["claude-haiku-4-5"], SMALL, [1.0, 0.1, 5.0], &[]),
    // developers.openai.com: pricing, and the page of each model
    row(OPENAI, &["gpt-6.3-astra", "gpt-6.2-astra"], GPT, [8.0, 0.4, 40.0], LOW_MAX).long(GPT_LONG, [16.0, 0.8, 60.0]).max_input(922_000),
    row(OPENAI, &["gpt-6-astra"], GPT, [10.0, 1.0, 50.0], LOW_MAX).long(GPT_LONG, [20.0, 2.0, 75.0]).max_input(922_000),
    row(OPENAI, &["gpt-6.2-sol", "gpt-6.1-sol"], GPT, [2.0, 0.1, 10.0], LOW_MAX).long(GPT_LONG, [4.0, 0.2, 15.0]).max_input(922_000),
    row(OPENAI, &["gpt-6-sol"], GPT, [2.0, 0.2, 10.0], NONE_MAX).long(GPT_LONG, [4.0, 0.4, 15.0]).max_input(922_000),
    row(OPENAI, &["gpt-6.1-terra"], GPT, [1.0, 0.05, 5.0], NONE_MAX).long(GPT_LONG, [2.0, 0.1, 7.5]).max_input(922_000),
    row(OPENAI, &["gpt-6-luna"], GPT, [0.1, 0.01, 0.5], NONE_MAX).long(GPT_LONG, [0.2, 0.02, 0.75]).max_input(922_000),
    row(OPENAI, &["gpt-5.6-sol"], GPT, [5.0, 0.5, 30.0], NONE_MAX).long(GPT_LONG, [10.0, 1.0, 45.0]).max_input(922_000),
    row(OPENAI, &["gpt-5.6-terra"], GPT, [2.0, 0.2, 12.0], NONE_MAX).long(GPT_LONG, [4.0, 0.4, 18.0]).max_input(922_000),
    row(OPENAI, &["gpt-5.6-luna"], GPT, [0.2, 0.02, 1.2], NONE_MAX).long(GPT_LONG, [0.4, 0.04, 1.8]).max_input(922_000),
    row(OPENAI, &["gpt-5.5"], GPT, [5.0, 0.5, 30.0], NONE_XHIGH).long(GPT_LONG, [10.0, 1.0, 45.0]).max_input(922_000),
    row(OPENAI, &["gpt-5.4"], GPT, [2.5, 0.25, 15.0], NONE_XHIGH).long(GPT_LONG, [5.0, 0.5, 22.5]).max_input(922_000),
    row(OPENAI, &["gpt-5.4-mini"], GPT5, [0.75, 0.075, 4.5], NONE_XHIGH).max_input(272_000),
    row(OPENAI, &["gpt-5.4-nano"], GPT5, [0.2, 0.02, 1.25], NONE_XHIGH).max_input(272_000),
    row(OPENAI, &["gpt-5.3-codex"], GPT5, [1.75, 0.175, 14.0], LOW_XHIGH).max_input(272_000),
    row(OPENAI, &["gpt-5.2"], GPT5, [1.75, 0.175, 14.0], NONE_XHIGH),
    row(OPENAI, &["gpt-5.1"], GPT5, [1.25, 0.125, 10.0], NONE_HIGH),
    row(OPENAI, &["gpt-5"], GPT5, [1.25, 0.125, 10.0], MINIMAL_HIGH).max_input(272_000),
    row(OPENAI, &["gpt-5-mini"], GPT5, [0.25, 0.025, 2.0], &[]).max_input(272_000),
    row(OPENAI, &["o3"], (200_000, 100_000), [2.0, 0.5, 8.0], &[]),
    row(OPENAI, &["o4-mini"], (200_000, 100_000), [1.1, 0.275, 4.4], &[]),
    row(OPENAI, &["gpt-4.1"], (1_047_576, 32_768), [2.0, 0.5, 8.0], &[]),
    row(OPENAI, &["gpt-4.1-mini"], (1_047_576, 32_768), [0.4, 0.1, 1.6], &[]),
    row(OPENAI, &["gpt-4o"], (128_000, 16_384), [2.5, 1.25, 10.0], &[]),
    row(OPENAI, &["gpt-4o-mini"], (128_000, 16_384), [0.15, 0.075, 0.6], &[]),
    // api-docs.deepseek.com: pricing, list models. These are the peak prices; other hours cost half.
    row(DEEPSEEK, &["deepseek-flash"], (1_048_576, 393_216), [0.3, 0.006, 1.2], &["none", "low", "high", "max"]),
    row(DEEPSEEK, &["deepseek-v4-pro"], (1_048_576, 393_216), [1.32, 0.044, 3.96], &["none", "low", "high", "max"]),
    // ai.google.dev: models, pricing, thinking levels. 3.8 and 3.6 Flash cost half of this until the end of 2026.
    row(GEMINI, &["gemini-4-carbon"], GOOGLE, [4.0, 0.2, 20.0], LOW_HIGH),
    row(GEMINI, &["gemini-4-neon"], GOOGLE, [3.0, 0.15, 15.0], LOW_XHIGH),
    row(GEMINI, &["gemini-helium"], GOOGLE, [1.5, 0.075, 7.5], &["minimal", "low", "medium", "high", "xhigh"]),
    row(GEMINI, &["gemini-4-hydrogen"], GOOGLE, [1.5, 0.075, 7.5], LOW_XHIGH),
    row(GEMINI, &["gemini-3.8-flash"], GOOGLE, [1.5, 0.15, 7.5], LOW_HIGH),
    row(GEMINI, &["gemini-3.6-flash"], GOOGLE, [1.5, 0.15, 7.5], MINIMAL_HIGH),
    row(GEMINI, &["gemini-3.5-flash-lite"], GOOGLE, [0.3, 0.03, 2.5], MINIMAL_HIGH),
    row(GEMINI, &["gemini-3.1-flash-lite"], GOOGLE, [0.25, 0.025, 1.5], MINIMAL_HIGH),
    row(GEMINI, &["gemini-3.1-pro-preview"], GOOGLE, [2.0, 0.2, 12.0], LOW_HIGH).long(200_000, [4.0, 0.4, 18.0]),
    // console.groq.com: models, reasoning
    row(GROQ, &["openai/gpt-oss-120b"], (131_072, 65_536), [0.33, 0.33, 0.71], LOW_HIGH),
    row(GROQ, &["openai/gpt-oss-20b"], (131_072, 65_536), [0.17, 0.17, 0.36], LOW_HIGH),
];

fn rates([input, cached, output]: [f64; 3]) -> Rates {
    Rates {
        input,
        cached,
        output,
    }
}

/// A dated name, such as "claude-haiku-4-5-20251001" or "gpt-5.5-2026-04-23", is the same model.
fn undated(id: &str) -> &str {
    let is_date = |date: &str| {
        let parts = date.split('-').skip(1);
        let lengths: Vec<_> = parts.map(str::len).collect();
        date.starts_with("-20")
            && [&[8][..], &[4, 2, 2]].contains(&&lengths[..])
            && date.bytes().all(|b| b == b'-' || b.is_ascii_digit())
    };
    let cut = |length: usize| id.split_at_checked(id.len().checked_sub(length)?);
    let found = [9, 11].into_iter().filter_map(cut).find(|c| is_date(c.1));
    found.map_or(id, |c| c.0)
}

/// What servers have said about their models since the program started, by base URL and model.
static LEARNED: LazyLock<Mutex<HashMap<(String, String), ModelInfo>>> =
    LazyLock::new(Mutex::default);

fn learned() -> MutexGuard<'static, HashMap<(String, String), ModelInfo>> {
    LEARNED.lock().unwrap_or_else(|e| e.into_inner())
}

fn key(config: &Config, id: &str) -> (String, String) {
    (config.base_url.trim_end_matches('/').into(), id.into())
}

/// Remembers what a server says about a model, for `model_info`.
pub(crate) fn learn(config: &Config, info: &ModelInfo) {
    learned().insert(key(config, &info.id), info.clone());
}

/// What is known about the model in `config`, without asking anyone: from the provider's docs, or from the server if
/// `list_models` or `Server::inspect` have run in this program. Models behind another server, such as a proxy or
/// OpenRouter, are unknown until then, since size and price are up to that server.
pub fn model_info(config: &Config) -> ModelInfo {
    let said = learned().get(&key(config, &config.model)).cloned();
    said.unwrap_or_else(|| known(&host(config), &config.model))
}

fn known(host: &str, id: &str) -> ModelInfo {
    let name = undated(id);
    let row = ROWS
        .iter()
        .find(|r| r.host == host && r.ids.contains(&name));
    let mut info = ModelInfo {
        id: id.into(),
        ..ModelInfo::default()
    };
    if let Some(r) = row {
        info.context = Some(r.context);
        info.max_input = r.max_input;
        info.max_output = Some(r.max_output);
        info.price = Some(Price {
            rates: rates(r.price),
            long: r.long.map(|(over, price)| (over, rates(price))),
        });
        info.efforts = r.efforts.iter().map(|e| e.to_string()).collect();
        info.tools = Some(true);
        (info.pictures, info.pdfs) = senses(host, name);
    }
    info
}

/// Whether a model takes pictures and PDFs, where the docs say so.
fn senses(host: &str, name: &str) -> (Option<bool>, Option<bool>) {
    const SEEING: [&str; 9] = [
        "gpt-6-astra",
        "gpt-6.3-astra",
        "gpt-5.6",
        "gpt-5.5",
        "gpt-5.4",
        "gpt-5.2",
        "gpt-5.1",
        "gpt-4.1",
        "gpt-4o",
    ];
    match host {
        ANTHROPIC => (Some(true), Some(true)),
        OPENAI if SEEING.iter().any(|s| name.starts_with(s)) => (Some(true), Some(true)),
        // The docs of the endpoint we use only mention pictures.
        GEMINI => (Some(true), None),
        DEEPSEEK => (Some(name == "deepseek-flash"), Some(false)),
        GROQ => (Some(false), Some(false)),
        _ => (None, None),
    }
}

/// Reads the many shapes of a list of models.
pub(crate) fn parse_list(config: &Config, body: &Value) -> Option<Vec<ModelInfo>> {
    let list = body["data"]
        .as_array()
        .or(body["models"].as_array())
        .or(body.as_array())?;
    let host = host(config);
    let entry = |m: &Value| {
        let id = m["id"].as_str().or(m["name"].as_str())?;
        // Gemini puts this in front, but wants the bare name elsewhere.
        let mut info = known(&host, id.strip_prefix("models/").unwrap_or(id));
        let number = |paths: &[&str]| {
            let found = paths.iter().find_map(|p| m.pointer(p)?.as_u64());
            found.filter(|n| *n > 0)
        };
        info.name = ["display_name", "name"]
            .iter()
            .find_map(|k| m[*k].as_str())
            .filter(|n| *n != id)
            .map(str::to_string);
        // OpenRouter, Groq and DeepSeek, vLLM.
        let size = number(&["/context_length", "/context_window", "/max_model_len"]);
        info.context = size.or(info.context).or(number(&["/max_input_tokens"]));
        info.max_output = number(&[
            "/top_provider/max_completion_tokens",
            "/max_completion_tokens",
            "/max_output_tokens",
            "/max_tokens",
        ])
        .or(info.max_output);
        info.price = info.price.or_else(|| price(&m["pricing"]));
        if let Some(efforts) = efforts(m) {
            info.efforts = efforts;
        }
        // OpenRouter has lists, Anthropic a flag for each.
        let listed = |path: &str, word: &str| {
            let list = m.pointer(path)?.as_array()?;
            Some(list.iter().any(|v| v == word))
        };
        let flag = |name: &str| {
            m.pointer(&format!("/capabilities/{name}/supported"))?
                .as_bool()
        };
        let inputs = "/architecture/input_modalities";
        info.pictures = listed(inputs, "image")
            .or(flag("image_input"))
            .or(info.pictures);
        info.pdfs = listed(inputs, "file").or(flag("pdf_input")).or(info.pdfs);
        info.tools = listed("/supported_parameters", "tools").or(info.tools);
        Some(info)
    };
    Some(list.iter().filter_map(entry).collect())
}

const ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn efforts(m: &Value) -> Option<Vec<String>> {
    // Anthropic gives an object with a flag per level, the others a list.
    if let Some(levels) = m.pointer("/capabilities/effort").and_then(Value::as_object) {
        let on = |e: &&str| levels.get(*e).is_some_and(|l| l["supported"] == true);
        return Some(
            ORDER
                .iter()
                .filter(|e| on(e))
                .map(|e| e.to_string())
                .collect(),
        );
    }
    let deepseek = m.pointer("/effort/supported_levels");
    let openrouter = m.pointer("/reasoning/supported_efforts");
    let list = deepseek.or(openrouter)?.as_array()?;
    let mut found: Vec<_> = list.iter().filter_map(Value::as_str).collect();
    if deepseek.is_some() {
        // Works, though it is left out of the list.
        found.push("none");
    }
    found.sort_by_key(|e| ORDER.iter().position(|o| o == e));
    Some(found.into_iter().map(str::to_string).collect())
}

/// OpenRouter: dollars per token, as text.
fn price(v: &Value) -> Option<Price> {
    let read = |v: &Value, key: &str| -> Option<f64> {
        let price: f64 = v[key].as_str()?.parse().ok()?;
        // -1 means that it depends.
        (price.is_finite() && price >= 0.0).then_some(price * 1e6)
    };
    let all = |v: &Value| {
        let input = read(v, "prompt")?;
        Some(Rates {
            input,
            cached: read(v, "input_cache_read").unwrap_or(input),
            output: read(v, "completion")?,
        })
    };
    let long = v["overrides"].as_array().into_iter().flatten();
    // Some change with the time of day; the plain price is the current one of those.
    let long = long
        .filter(|o| o.get("utc_start").is_none() && o.get("utc_days").is_none())
        .find_map(|o| Some((o["min_prompt_tokens"].as_u64()?, all(o)?)));
    Some(Price {
        rates: all(v)?,
        long,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;
    use serde_json::json;

    fn config(base_url: &str, model: &str) -> Config {
        Config {
            kind: Kind::OpenAi,
            base_url: base_url.into(),
            model: model.into(),
            api_key: None,
            max_output: 0,
            headers: vec![],
        }
    }

    #[test]
    fn dates_are_ignored() {
        for (dated, name) in [
            ("claude-haiku-4-5-20251001", "claude-haiku-4-5"),
            ("gpt-5.5-2026-04-23", "gpt-5.5"),
            ("claude-opus-5-6", "claude-opus-5-6"),
            ("claude-opus-5", "claude-opus-5"),
            ("gpt-6-luna", "gpt-6-luna"),
            ("x-12-34", "x-12-34"),
            ("", ""),
            ("-", "-"),
            ("é-2026", "é-2026"),
            ("é20251001", "é20251001"),
        ] {
            assert_eq!(undated(dated), name);
        }
    }

    #[test]
    fn knows_only_what_the_docs_say() {
        let info = model_info(&config("https://api.openai.com/v1", "gpt-6.2-sol"));
        assert_eq!(
            (info.context, info.max_input, info.max_output),
            (Some(1_050_000), Some(922_000), Some(128_000))
        );
        let price = info.price.unwrap();
        let usage = |input, cached, output| Usage {
            input,
            output,
            cached,
        };
        assert!((price.cost(&usage(200_000, 100_000, 10_000)) - 0.31).abs() < 1e-9);
        // Long requests pay more for everything.
        assert!((price.cost(&usage(300_000, 0, 10_000)) - 1.35).abs() < 1e-9);
        // The same name on another server says nothing.
        for (url, model) in [
            ("http://localhost:1/v1", "gpt-6.2-sol"),
            ("https://api.openai.com/v1", "gpt-9"),
        ] {
            let info = model_info(&config(url, model));
            assert_eq!(
                info,
                ModelInfo {
                    id: model.into(),
                    ..ModelInfo::default()
                }
            );
        }
        let mut seen = std::collections::HashSet::new();
        for r in ROWS {
            assert!(r.ids.iter().all(|id| seen.insert(id)), "{:?}", r.ids);
            assert!(r.price[1] <= r.price[0] && r.price[0] < r.price[2]);
            assert!(r.max_output < r.context);
        }
    }

    #[test]
    fn reads_every_shape_of_list() {
        let list = |url: &str, v: Value| parse_list(&config(url, "m"), &v).unwrap();
        let router = list(
            "https://openrouter.ai/api/v1",
            json!({"data": [{"id": "a/b", "name": "A: B", "context_length": 1000,
                "top_provider": {"max_completion_tokens": 100},
                "reasoning": {"supported_efforts": ["high", "low"]},
                "architecture": {"input_modalities": ["text", "image"]}, "supported_parameters": ["tools"],
                "pricing": {"prompt": "0.0000025", "completion": "0.00001",
                    "overrides": [{"min_prompt_tokens": 200, "prompt": "0.000005", "completion": "0.00002"}]}},
                {"id": "openrouter/auto", "context_length": 5, "pricing": {"prompt": "-1", "completion": "-1"}}]}),
        );
        assert_eq!(
            (
                router[0].name.as_deref(),
                router[0].context,
                router[0].max_output
            ),
            (Some("A: B"), Some(1000), Some(100))
        );
        assert_eq!(router[0].efforts, ["low", "high"]);
        let can = |m: &ModelInfo| (m.pictures, m.pdfs, m.tools);
        assert_eq!(can(&router[0]), (Some(true), Some(false), Some(true)));
        assert_eq!(can(&router[1]), (None, None, None));
        let price = router[0].price.unwrap();
        assert!((price.rates.input - 2.5).abs() < 1e-9 && price.rates.cached == price.rates.input);
        assert_eq!(price.long.unwrap().0, 200);
        assert_eq!(router[1].price, None);

        let claude = list(
            "https://api.anthropic.com",
            json!({"data": [{"id": "claude-new", "display_name": "Claude New", "max_input_tokens": 9, "max_tokens": 4,
                "capabilities": {"image_input": {"supported": true}, "pdf_input": {"supported": false}, "effort": {"supported": true, "max": {"supported": true}, "low": {"supported": true},
                    "xhigh": {"supported": false}}}}]}),
        );
        assert_eq!(
            (claude[0].context, claude[0].max_output),
            (Some(9), Some(4))
        );
        assert_eq!(claude[0].efforts, ["low", "max"]);
        assert_eq!(can(&claude[0]), (Some(true), Some(false), None));

        let google = list(
            "https://generativelanguage.googleapis.com/v1beta/openai",
            json!({"data": [{"id": "models/gemini-4-neon"}]}),
        );
        assert_eq!(google[0].id, "gemini-4-neon");
        assert!(google[0].price.is_some());
        let deepseek = list(
            "https://api.deepseek.com",
            json!({"data": [{"id": "x", "context_window": 7, "effort": {"supported_levels": ["low", "high"]}}]}),
        );
        assert_eq!(deepseek[0].efforts, ["none", "low", "high"]);
        assert!(parse_list(&config("http://x", "m"), &json!({"oops": 1})).is_none());
    }
}
