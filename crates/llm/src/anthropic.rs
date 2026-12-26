//! The Anthropic messages API.
//!
//! Thinking blocks are signed over everything before them, so a conversation should only ever grow: the same system
//! prompt and tools, and earlier replies sent back exactly as they came. The engine breaks that when it shortens old
//! outputs. Newer models then refuse the request, and the documented way on is to ask for "drop_block" from then on,
//! for that conversation alone. Leaving the thinking out ourselves is for servers that do not know the setting.
//! See "Prefix checks on thinking blocks" and "Fix a thinking block bound to a different conversation" in the docs.

use crate::{
    Config, args_object, host,
    http::{Ask, Decoder, Failure, Flow, Old, Quirks, Wire, stream_error},
    media::{Encoded, Files, noted, split},
    parse_args, sse,
};
use rw_core::{Delta, Message, Reply, ToolCall, Usage};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) struct Anthropic;

/// Needed to say what should happen to thinking that no longer fits.
const BINDING: &str = "thinking-binding-controls-2026-08-01";

fn endpoint(config: &Config, path: &str) -> String {
    let base = config.base_url.trim_end_matches('/');
    format!("{}/v1/{path}", base.strip_suffix("/v1").unwrap_or(base))
}

impl Wire for Anthropic {
    fn name(&self) -> &'static str {
        "anthropic"
    }

    fn url(&self, config: &Config) -> String {
        endpoint(config, "messages")
    }

    fn list_url(&self, config: &Config) -> String {
        endpoint(config, "models?limit=1000")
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

    fn beta(&self, ask: &Ask) -> Option<&'static str> {
        (ask.quirks.old.drop && can_bind(ask.config, &ask.quirks)).then_some(BINDING)
    }

    fn body(&self, ask: &Ask) -> Value {
        let (config, req, quirks) = (ask.config, ask.req, &ask.quirks);
        let mark = json!({"type": "ephemeral"});
        let mut strip_before = quirks.old.strip_before;
        if quirks.old.drop && !can_bind(config, quirks) && adaptive(&config.model) {
            // Decided for a server or model that could be asked to do it.
            strip_before = Old::ALL;
        }
        let mut messages = messages(&req.messages, ask.files, strip_before);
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
        if !req.system.trim().is_empty() {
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
            if self.beta(ask).is_some() {
                body["thinking"]["block_binding"] =
                    json!({"prefix_mismatch_behavior": "drop_block"});
            }
        }
        if let Some(effort) = ask.effort {
            body["output_config"] = json!({"effort": effort});
        }
        body
    }

    fn decoder(&self, _: &Ask) -> Box<dyn Decoder> {
        Box::new(Decode::default())
    }

    /// See "Error recovery" in the docs on streaming. Newer models refuse a conversation that ends with their own words.
    fn go_on(&self, config: &Config, said: &str) -> Option<Message> {
        if !config.model.contains("claude") {
            return None;
        }
        Some(if adaptive(&config.model) {
            Message::User {
                text: format!(
                    "Your previous response was interrupted and ended with:\n\n<interrupted>\n{said}\n</interrupted>\n\n\
                     Continue from exactly where you left off. Do not repeat any of it, and do not mention the interruption."
                ),
            }
        } else {
            Message::Assistant {
                text: said.trim_end().into(),
                calls: vec![],
                opaque: None,
            }
        })
    }

    fn learn(&self, message: &str, config: &Config, quirks: &mut Quirks) {
        let m = message.to_lowercase();
        let bound = m.contains("bound to a different conversation");
        if bound && !quirks.old.drop && can_bind(config, quirks) {
            quirks.old.drop = true;
        } else if bound {
            // Still refused, so the setting did not get through.
            quirks.no_binding |= quirks.old.drop;
            quirks.old = STRIP;
        } else if quirks.old.drop && (m.contains("block_binding") || m.contains("anthropic-beta")) {
            quirks.no_binding = true;
            quirks.old = STRIP;
        } else if m.contains("thinking") && !m.contains("effort") {
            // Damaged, or signed by some other server.
            if m.contains("signature") || m.contains("cannot be modified") {
                quirks.old = STRIP;
            } else if m.contains("support") || m.contains("permitted") {
                quirks.no_thinking_field = true;
            }
        }
    }
}

const STRIP: Old = Old {
    drop: false,
    strip_before: Old::ALL,
};

fn official(config: &Config) -> bool {
    host(config) == "api.anthropic.com"
}

/// Whether the server can be asked to drop thinking that no longer fits. That takes adaptive thinking, which every
/// model that checks has.
fn can_bind(config: &Config, quirks: &Quirks) -> bool {
    adaptive(&config.model) && !quirks.no_thinking_field && !quirks.no_binding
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

/// Pictures with their names, and documents.
fn file_blocks(shown: &[(&str, &Encoded)]) -> Vec<Value> {
    let block = |(name, file): &(&str, &Encoded)| match file {
        Encoded::Picture { mime, data } => vec![
            json!({"type": "text", "text": format!("{name}:")}),
            json!({"type": "image", "source": {"type": "base64", "media_type": mime, "data": data}}),
        ],
        Encoded::Pdf(data) => vec![json!({"type": "document", "title": name,
            "source": {"type": "base64", "media_type": "application/pdf", "data": data}})],
    };
    shown.iter().flat_map(block).collect()
}

fn messages(history: &[Message], files: &Files, strip_before: usize) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    // All results of one reply must arrive in a single user message, before anything else in it.
    let mut push = |role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        match out
            .last_mut()
            .filter(|m| m["role"] == role)
            .and_then(|m| m["content"].as_array_mut())
        {
            Some(content) => {
                let result = |b: &Value| b["type"] == "tool_result";
                let at = match blocks.iter().all(result) {
                    true => content.iter().take_while(|b| result(b)).count(),
                    false => content.len(),
                };
                content.splice(at..at, blocks);
            }
            None => out.push(json!({"role": role, "content": blocks})),
        }
    };
    // Text of nothing but spaces is refused everywhere.
    let text_block =
        |text: &str| (!text.trim().is_empty()).then(|| json!({"type": "text", "text": text}));
    for (i, message) in history.iter().enumerate() {
        match message {
            Message::Files { .. } => {
                let (notes, shown) = split(files.of(i));
                let mut blocks = file_blocks(&shown);
                blocks.extend(text_block(&notes.join("\n")));
                push("user", blocks);
            }
            // The docs advise to put pictures before the question about them.
            Message::User { text } => {
                let (notes, shown) = split(files.of(i));
                let mut blocks = file_blocks(&shown);
                blocks.extend(text_block(&noted(&notes, text)));
                if blocks.is_empty() {
                    blocks.extend(text_block("(empty message)"));
                }
                push("user", blocks);
            }
            Message::Tool {
                call_id,
                output,
                ok,
            } => {
                let (notes, shown) = split(files.of(i));
                let output = noted(&notes, output);
                let output = match output.trim().is_empty() {
                    true => "(no output)",
                    false => &output,
                };
                let mut content = json!(output);
                let mut blocks = file_blocks(&shown);
                if *ok && !blocks.is_empty() {
                    blocks.insert(0, json!({"type": "text", "text": output}));
                    content = std::mem::take(&mut blocks).into();
                }
                push(
                    "user",
                    vec![
                        json!({"type": "tool_result", "tool_use_id": valid_id(call_id),
                    "content": content, "is_error": !ok}),
                    ],
                );
                // The result of a failure can only be text.
                push("user", blocks);
            }
            Message::Assistant {
                text,
                calls,
                opaque,
            } => {
                let kept = opaque
                    .as_ref()
                    .filter(|o| o["kind"] == "anthropic")
                    .and_then(|o| o["content"].as_array())
                    .filter(|content| same_calls(content, calls));
                let blocks = match kept {
                    Some(content) => content
                        .iter()
                        .filter(|b| !(i < strip_before && is_thinking(b)))
                        .filter(|b| b["type"] != "text" || !string(&b["text"]).trim().is_empty())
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

/// The engine may have given a call another id, and its result goes by that one.
fn same_calls(content: &[Value], calls: &[ToolCall]) -> bool {
    let kept = content.iter().filter(|b| b["type"] == "tool_use");
    kept.map(|b| string(&b["id"]))
        .eq(calls.iter().map(|c| valid_id(&c.id)))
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

    fn finish(self: Box<Self>, _: &mut Vec<Delta>) -> Result<Reply, Failure> {
        let Some(stop) = self.stop else {
            return Err(Failure::cut_off());
        };
        let truncated = match stop.as_str() {
            "end_turn" | "tool_use" | "stop_sequence" => false,
            "max_tokens" | "model_context_window_exceeded" | "pause_turn" => true,
            "refusal" => {
                let why = self.refusal.map(|c| format!(" ({c})")).unwrap_or_default();
                return Err(Failure::new(
                    format!("the model declined this request{why}"),
                    false,
                ));
            }
            // Whatever it is, the reply is not known to be whole, and its calls may not be meant.
            other => {
                return Err(Failure::new(
                    format!("the reply is incomplete: it stopped with \"{other}\""),
                    false,
                ));
            }
        };
        let [fresh, written, cached, output] = self.usage;
        let mut reply = Reply {
            usage: Usage {
                input: fresh + written + cached,
                output,
                cached,
            },
            truncated,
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
                        parse_args(&block["input"].to_string())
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
    use rw_core::{Request, ToolSpec};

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
        let build = |base_url: &str, quirks| {
            Anthropic.body(&Ask {
                config: &config(base_url),
                effort: Some("high"),
                req: &req,
                files: &Files::default(),
                quirks,
                plan: false,
            })
        };
        let body = build("https://api.anthropic.com", Quirks::default());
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

        assert_eq!(body["output_config"]["effort"], "high");

        let quirks = Quirks {
            old: STRIP,
            ..Quirks::default()
        };
        let body = build("http://proxy/v1/", quirks);
        assert_eq!(body["messages"][1]["content"].as_array().unwrap().len(), 2);
        assert!(body["tools"][0].get("eager_input_streaming").is_none());
        assert_eq!(
            Anthropic.url(&config("http://proxy/v1/")),
            "http://proxy/v1/messages"
        );
    }

    #[test]
    fn never_sends_blank_text() {
        let user = |t: &str| Message::User { text: t.into() };
        let content = json!([{"type": "text", "text": " \n"}, {"type": "thinking", "thinking": "", "signature": "s"}]);
        let assistant = |text: &str, opaque| Message::Assistant {
            text: text.into(),
            calls: vec![],
            opaque,
        };
        let sent = messages(
            &[
                user("\n"),
                assistant("  ", Some(json!({"kind": "anthropic", "content": content}))),
                Message::Tool {
                    call_id: "a".into(),
                    output: " \n".into(),
                    ok: true,
                },
                assistant("\t", None),
            ],
            &Files::default(),
            0,
        );
        assert_eq!(
            sent,
            [
                json!({"role": "user", "content": [{"type": "text", "text": "(empty message)"}]}),
                json!({"role": "assistant", "content": [{"type": "thinking", "thinking": "", "signature": "s"}]}),
                json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "a", "content": "(no output)",
                    "is_error": false}]}),
            ]
        );
    }

    #[test]
    fn learns_from_refusals() {
        let learn = |quirks: &mut Quirks, message: &str| {
            Anthropic.learn(message, &config("https://api.anthropic.com"), quirks)
        };
        let bound = "messages.1.content.0: Invalid `signature` in `thinking` block. The block is bound to a different \
            conversation. Remove the block, or set `thinking.block_binding.prefix_mismatch_behavior` to \"drop_block\".";
        let mut q = Quirks::default();
        learn(&mut q, bound);
        assert!(q.old.drop && q.old.strip_before == 0);
        // The header got lost on the way.
        let mut lost = q;
        learn(
            &mut lost,
            "thinking.adaptive.block_binding: Extra inputs are not permitted",
        );
        assert!(lost.old == STRIP && lost.no_binding && !lost.no_thinking_field);
        learn(&mut q, bound);
        assert!(q.old == STRIP && q.no_binding);

        let mut q = Quirks::default();
        learn(&mut q, "Invalid `signature` in `thinking` block");
        assert!(q.old == STRIP && !q.no_binding);
        let mut q = Quirks::default();
        learn(&mut q, "adaptive thinking is not supported on this model");
        assert!(q.no_thinking_field);
        let mut q = Quirks::default();
        learn(&mut q, "max_tokens: too large");
        assert_eq!(q, Quirks::default());
    }
}
