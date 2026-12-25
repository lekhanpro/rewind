//! The Anthropic messages API.
//!
//! Thinking blocks are signed over everything before them, so a conversation must only ever grow: the same system
//! prompt and tools, and earlier replies sent back exactly as they came.

use crate::{
    Config, args_object,
    http::{Decoder, Failure, Flow, Quirks, Wire, stream_error},
    parse_args, sse,
};
use rw_core::{Delta, Message, Reply, Request, ToolCall, Usage};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) struct Anthropic;

impl Wire for Anthropic {
    fn url(&self, config: &Config) -> String {
        let base = config.base_url.trim_end_matches('/');
        format!("{}/v1/messages", base.strip_suffix("/v1").unwrap_or(base))
    }

    fn headers(&self, config: &Config) -> Vec<(&'static str, String)> {
        // Other servers that speak this format may only know the older version.
        let version = if official(config) {
            "2026-10-21"
        } else {
            "2023-06-01"
        };
        let mut headers = vec![("anthropic-version", version.to_string())];
        headers.extend(config.api_key.clone().map(|k| ("x-api-key", k)));
        headers
    }

    fn body(&self, config: &Config, req: &Request, quirks: &Quirks) -> Value {
        let mark = json!({"type": "ephemeral"});
        let mut messages = messages(&req.messages, quirks.drop_old_thinking);
        // Two marks: the last one is written now, the one before is where the previous request left its cache.
        let users = messages.iter_mut().rev().filter(|m| m["role"] == "user");
        for message in users.take(2) {
            if let Some(block) = message["content"].as_array_mut().and_then(|c| c.last_mut()) {
                block["cache_control"] = mark.clone();
            }
        }
        let mut body = json!({
            "model": config.model,
            "max_tokens": if config.max_output == 0 { 32_000 } else { config.max_output },
            "messages": messages,
            "stream": true,
        });
        if !req.system.is_empty() {
            body["system"] = json!([{"type": "text", "text": req.system, "cache_control": mark}]);
        }
        if !req.tools.is_empty() {
            let tool = |t: &rw_core::ToolSpec| {
                let mut v =
                    json!({"name": t.name, "description": t.description, "input_schema": t.schema});
                if official(config) {
                    // Otherwise a long file arrives in one burst after minutes of silence.
                    v["eager_input_streaming"] = true.into();
                }
                v
            };
            let mut tools: Vec<_> = req.tools.iter().map(tool).collect();
            if let Some(last) = tools.last_mut() {
                last["cache_control"] = mark;
            }
            body["tools"] = tools.into();
        }
        if adaptive(&config.model) && !quirks.no_thinking_field {
            body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
        }
        body
    }

    fn decoder(&self, _: &Config, _: &Request) -> Box<dyn Decoder> {
        Box::new(Decode::default())
    }

    fn learn(&self, message: &str, quirks: &mut Quirks) {
        let m = message.to_lowercase();
        if m.contains("thinking") {
            if m.contains("signature") || m.contains("different conversation") {
                quirks.drop_old_thinking = true;
            } else if m.contains("support") || m.contains("permitted") {
                quirks.no_thinking_field = true;
            }
        }
    }
}

fn official(config: &Config) -> bool {
    reqwest::Url::parse(&config.base_url).is_ok_and(|u| u.host_str() == Some("api.anthropic.com"))
}

/// Claude 4.6 and later think adaptively. Older models would need a token budget, so they run without.
fn adaptive(model: &str) -> bool {
    let Some((_, rest)) = model.split_once("claude-") else {
        return false;
    };
    // Longer numbers are dates.
    let mut numbers = rest
        .split('-')
        .filter(|p| p.len() <= 2)
        .filter_map(|p| p.parse::<u32>().ok());
    (numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)) >= (4, 6)
}

fn messages(history: &[Message], drop_thinking: bool) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    // All results of one reply must arrive in a single user message.
    let mut push = |role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        match out
            .last_mut()
            .filter(|m| m["role"] == role)
            .and_then(|m| m["content"].as_array_mut())
        {
            Some(content) => content.extend(blocks),
            None => out.push(json!({"role": role, "content": blocks})),
        }
    };
    let text_block =
        |text: &str| (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}));
    for message in history {
        match message {
            Message::User { text } => push("user", text_block(text).into_iter().collect()),
            Message::Tool {
                call_id,
                output,
                ok,
            } => push(
                "user",
                vec![
                    json!({"type": "tool_result", "tool_use_id": valid_id(call_id),
                    "content": output, "is_error": !ok}),
                ],
            ),
            Message::Assistant {
                text,
                calls,
                opaque,
            } => {
                let kept = opaque
                    .as_ref()
                    .filter(|o| o["kind"] == "anthropic")
                    .and_then(|o| o["content"].as_array());
                let blocks = match kept {
                    Some(content) => content
                        .iter()
                        .filter(|b| !(drop_thinking && is_thinking(b)))
                        .cloned()
                        .collect(),
                    None => text_block(text)
                        .into_iter()
                        .chain(calls.iter().map(tool_use))
                        .collect(),
                };
                push("assistant", blocks);
            }
        }
    }
    out
}

fn is_thinking(block: &Value) -> bool {
    matches!(
        block["type"].as_str(),
        Some("thinking" | "redacted_thinking")
    )
}

fn tool_use(c: &ToolCall) -> Value {
    json!({"type": "tool_use", "id": valid_id(&c.id), "name": c.name, "input": args_object(&c.args)})
}

/// Ids made by other providers may hold characters that are refused here.
fn valid_id(id: &str) -> String {
    let ok = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    id.chars().map(|c| if ok(c) { c } else { '_' }).collect()
}

#[derive(Default)]
struct Decode {
    /// Each block as it came, and the JSON text of its tool input so far.
    blocks: BTreeMap<u64, (Value, String)>,
    usage: [u64; 4],
    stop: Option<String>,
    refusal: Option<String>,
}

const USAGE: [&str; 4] = [
    "input_tokens",
    "cache_creation_input_tokens",
    "cache_read_input_tokens",
    "output_tokens",
];

impl Decoder for Decode {
    fn event(&mut self, event: &sse::Event, out: &mut Vec<Delta>) -> Result<Flow, Failure> {
        let data: Value = serde_json::from_str(&event.data)
            .map_err(|_| Failure::new("the server sent something that is not JSON", true))?;
        let index = data["index"].as_u64().unwrap_or(0);
        match data["type"].as_str().unwrap_or(&event.name) {
            "message_start" => self.count(&data["message"]["usage"]),
            "content_block_start" => {
                let block = data["content_block"].clone();
                out.push(match block["type"].as_str() {
                    Some("thinking") => Delta::Thinking(string(&block["thinking"])),
                    _ => Delta::Text(string(&block["text"])),
                });
                self.blocks.insert(index, (block, String::new()));
            }
            "content_block_delta" => {
                let Some((block, json)) = self.blocks.get_mut(&index) else {
                    return Err(Failure::new(
                        "the server sent part of a block it never started",
                        true,
                    ));
                };
                let delta = &data["delta"];
                match delta["type"].as_str().unwrap_or_default() {
                    "text_delta" => out.push(Delta::Text(append(block, "text", &delta["text"]))),
                    "thinking_delta" => out.push(Delta::Thinking(append(
                        block,
                        "thinking",
                        &delta["thinking"],
                    ))),
                    "signature_delta" => {
                        append(block, "signature", &delta["signature"]);
                    }
                    "input_json_delta" => {
                        *json += delta["partial_json"].as_str().unwrap_or_default()
                    }
                    _ => {}
                }
            }
            "message_delta" => {
                // These totals replace the earlier ones.
                self.count(&data["usage"]);
                if let Some(reason) = data["delta"]["stop_reason"].as_str() {
                    self.stop = Some(reason.into());
                    self.refusal = data["delta"]["stop_details"]["category"]
                        .as_str()
                        .map(str::to_string);
                    return Ok(Flow::Ending);
                }
            }
            "message_stop" => return Ok(Flow::Done),
            "error" => return Err(stream_error(&data)),
            _ => {}
        }
        Ok(Flow::More)
    }

    fn finish(self: Box<Self>) -> Result<Reply, Failure> {
        let Some(stop) = self.stop else {
            return Err(Failure::new(
                "the connection closed before the reply was complete",
                true,
            ));
        };
        if stop == "refusal" {
            let why = self.refusal.map(|c| format!(" ({c})")).unwrap_or_default();
            return Err(Failure::new(
                format!("the model declined this request{why}"),
                false,
            ));
        }
        let [fresh, written, cached, output] = self.usage;
        let mut reply = Reply {
            usage: Usage {
                input: fresh + written + cached,
                output,
                cached,
            },
            truncated: matches!(
                stop.as_str(),
                "max_tokens" | "model_context_window_exceeded"
            ),
            ..Reply::default()
        };
        let mut content = vec![];
        for (mut block, json) in self.blocks.into_values() {
            match block["type"].as_str().unwrap_or_default() {
                "text" => {
                    let text = string(&block["text"]);
                    reply.text += &text;
                    // Empty text is refused when sent back.
                    if text.trim().is_empty() {
                        continue;
                    }
                }
                "tool_use" => {
                    // Some proxies send the whole input with the start of the block.
                    let args = if json.is_empty() {
                        args_object(&block["input"])
                    } else {
                        parse_args(&json)
                    };
                    let call = ToolCall {
                        id: string(&block["id"]),
                        name: string(&block["name"]),
                        args,
                    };
                    block = tool_use(&call);
                    reply.calls.push(call);
                }
                // Cut off before it was signed, so it cannot be sent back.
                "thinking" if reply.truncated && string(&block["signature"]).is_empty() => continue,
                _ => {}
            }
            content.push(block);
        }
        if content
            .iter()
            .any(|b| b["type"] != "text" && b["type"] != "tool_use")
        {
            reply.opaque = Some(json!({"kind": "anthropic", "content": content}));
        }
        Ok(reply)
    }
}

impl Decode {
    fn count(&mut self, usage: &Value) {
        for (total, field) in self.usage.iter_mut().zip(USAGE) {
            *total = usage[field].as_u64().unwrap_or(*total);
        }
    }
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

/// Adds to a text field of a block and returns what was added.
fn append(block: &mut Value, field: &str, more: &Value) -> String {
    let more = string(more);
    if block.is_object() {
        block[field] = format!("{}{more}", string(&block[field])).into();
    }
    more
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;
    use rw_core::ToolSpec;

    fn config(base_url: &str) -> Config {
        Config {
            kind: Kind::Anthropic,
            base_url: base_url.into(),
            model: "claude-opus-5-6".into(),
            api_key: None,
            max_output: 0,
            headers: vec![],
        }
    }

    #[test]
    fn knows_which_models_think_adaptively() {
        for m in [
            "claude-opus-5-6",
            "claude-sonnet-4-6",
            "claude-fable-5",
            "claude-haiku-5-5",
        ] {
            assert!(adaptive(m), "{m}");
        }
        for m in [
            "claude-haiku-4-5",
            "claude-haiku-4-5-20251001",
            "claude-opus-4-20250514",
            "claude-3-7-sonnet",
            "x",
        ] {
            assert!(!adaptive(m), "{m}");
        }
    }

    #[test]
    fn builds_the_body() {
        let thinking = json!({"type": "thinking", "thinking": "hm", "signature": "sig"});
        let call = |id: &str| ToolCall {
            id: id.into(),
            name: "ls".into(),
            args: json!({}),
        };
        let result = |id: &str, ok| Message::Tool {
            call_id: id.into(),
            output: "o".into(),
            ok,
        };
        let content = json!([thinking, tool_use(&call("a")), tool_use(&call("b.c"))]);
        let tool = |n: &str| ToolSpec {
            name: n.into(),
            description: String::new(),
            schema: json!({"type": "object"}),
        };
        let req = Request {
            system: "sys".into(),
            messages: vec![
                Message::User { text: "hi".into() },
                Message::Assistant {
                    text: String::new(),
                    calls: vec![call("a"), call("b.c")],
                    opaque: Some(json!({"kind": "anthropic", "content": content})),
                },
                result("a", true),
                result("b.c", false),
                Message::User {
                    text: "go on".into(),
                },
            ],
            tools: vec![tool("ls"), tool("read")],
            lane: 0,
        };
        let body = Anthropic.body(
            &config("https://api.anthropic.com"),
            &req,
            &Quirks::default(),
        );
        let m = body["messages"].as_array().unwrap();
        assert_eq!(m.len(), 3);
        assert_eq!(m[1]["content"], content);
        let last = m[2]["content"].as_array().unwrap();
        assert_eq!(last.len(), 3);
        assert_eq!(last[1]["tool_use_id"], "b_c");
        assert_eq!(
            (&last[0]["is_error"], &last[1]["is_error"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(body.to_string().matches("cache_control").count(), 4);
        assert!(
            m[0]["content"][0].get("cache_control").is_some()
                && last[2].get("cache_control").is_some()
        );
        assert_eq!(body["thinking"]["type"], "adaptive");
        assert_eq!(body["tools"][0]["eager_input_streaming"], true);

        let quirks = Quirks {
            drop_old_thinking: true,
            ..Quirks::default()
        };
        let body = Anthropic.body(&config("http://proxy/v1/"), &req, &quirks);
        assert_eq!(body["messages"][1]["content"].as_array().unwrap().len(), 2);
        assert!(body["tools"][0].get("eager_input_streaming").is_none());
        assert_eq!(
            Anthropic.url(&config("http://proxy/v1/")),
            "http://proxy/v1/messages"
        );
    }
}
