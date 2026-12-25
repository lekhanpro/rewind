//! Chat completions, as spoken by OpenAI and, with small differences, by almost everyone else.

use crate::{
    Config, args_object,
    http::{Decoder, Failure, Flow, Quirks, Wire, stream_error},
    parse_args, sse,
};
use rw_core::{Delta, Message, Reply, Request, ToolCall, Usage};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub(crate) struct OpenAi;

impl Wire for OpenAi {
    fn url(&self, config: &Config) -> String {
        format!("{}/chat/completions", config.base_url.trim_end_matches('/'))
    }

    fn headers(&self, config: &Config) -> Vec<(&'static str, String)> {
        let key = config.api_key.as_ref();
        key.map(|k| ("authorization", format!("Bearer {k}")))
            .into_iter()
            .collect()
    }

    fn body(&self, config: &Config, req: &Request, quirks: &Quirks) -> Value {
        let mut messages = vec![];
        if !req.system.is_empty() {
            messages.push(json!({"role": "system", "content": req.system}));
        }
        messages.extend(
            req.messages
                .iter()
                .filter_map(|m| message(m, &source(config))),
        );
        let mut body = json!({"model": config.model, "messages": messages, "stream": true});
        if !quirks.no_stream_options {
            body["stream_options"] = json!({"include_usage": true});
        }
        if !req.tools.is_empty() {
            let tool = |t: &rw_core::ToolSpec| {
                json!({"type": "function", "function":
                    {"name": t.name, "description": t.description, "parameters": t.schema}})
            };
            body["tools"] = req.tools.iter().map(tool).collect();
        }
        if config.max_output > 0 {
            // Newer OpenAI models refuse the old name; many other servers only know the old one.
            let new = ["api.openai.com", "api.groq.com"].contains(&source(config).as_str());
            let field = if new != quirks.other_max_field {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            body[field] = config.max_output.into();
        }
        body
    }

    fn decoder(&self, config: &Config, req: &Request) -> Box<dyn Decoder> {
        let calls = req.messages.iter().flat_map(|m| match m {
            Message::Assistant { calls, .. } => calls.as_slice(),
            _ => &[],
        });
        Box::new(Decode {
            source: source(config),
            used_ids: calls.map(|c| c.id.clone()).collect(),
            ..Decode::default()
        })
    }

    fn learn(&self, message: &str, quirks: &mut Quirks) {
        let m = message.to_lowercase();
        let unknown = [
            "support",
            "unknown",
            "unrecognized",
            "instead",
            "extra",
            "permitted",
            "unexpected",
        ];
        if !unknown.iter().any(|w| m.contains(w)) {
            return;
        }
        if m.contains("stream_options") {
            quirks.no_stream_options = true;
        } else if m.contains("max_tokens") || m.contains("max_completion_tokens") {
            quirks.other_max_field = true;
        }
    }
}

/// Which server a reply came from. Its private fields only go back there.
fn source(config: &Config) -> String {
    let url = reqwest::Url::parse(&config.base_url).ok();
    url.and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}

fn message(message: &Message, source: &str) -> Option<Value> {
    Some(match message {
        Message::User { text } => json!({"role": "user", "content": text}),
        Message::Tool {
            call_id,
            output,
            ok,
        } => {
            // This format has no flag for failure, and some servers reject empty results.
            let output = match (ok, output.is_empty()) {
                (true, true) => "(no output)".into(),
                (true, false) => output.clone(),
                (false, _) => format!("[failed]\n{output}"),
            };
            json!({"role": "tool", "tool_call_id": call_id, "content": output})
        }
        Message::Assistant {
            text,
            calls,
            opaque,
        } => {
            if text.is_empty() && calls.is_empty() {
                return None;
            }
            let opaque = opaque
                .as_ref()
                .filter(|o| o["kind"] == "openai" && o["source"] == source);
            let mut m = Map::new();
            if let Some(fields) = opaque.and_then(|o| o["fields"].as_object()) {
                m.extend(fields.clone());
            }
            m.insert("role".into(), "assistant".into());
            let content = if text.is_empty() {
                Value::Null
            } else {
                text.as_str().into()
            };
            m.insert("content".into(), content);
            if !calls.is_empty() {
                let call = |c: &ToolCall| {
                    let mut v = json!({"id": c.id, "type": "function", "function":
                        {"name": c.name, "arguments": args_object(&c.args).to_string()}});
                    if let Some(extra) = opaque.and_then(|o| o["calls"].get(&c.id)) {
                        v["extra_content"] = extra.clone();
                    }
                    v
                };
                m.insert("tool_calls".into(), calls.iter().map(call).collect());
            }
            Value::Object(m)
        }
    })
}

#[derive(Default)]
struct Slot {
    index: Option<u64>,
    id: String,
    name: String,
    args: String,
    /// Gemini keeps a signature here and insists on getting it back.
    extra: Option<Value>,
}

#[derive(Default)]
struct Decode {
    source: String,
    used_ids: HashSet<String>,
    text: String,
    reasoning_content: String,
    reasoning_details: Vec<Value>,
    slots: Vec<Slot>,
    usage: Usage,
    finish: Option<String>,
    done: bool,
}

impl Decoder for Decode {
    fn event(&mut self, event: &sse::Event, out: &mut Vec<Delta>) -> Result<Flow, Failure> {
        let data = event.data.trim();
        if data == "[DONE]" {
            self.done = true;
            return Ok(Flow::Done);
        }
        if data.is_empty() {
            return Ok(Flow::More);
        }
        let chunk: Value = serde_json::from_str(data)
            .map_err(|_| Failure::new("the server sent something that is not JSON", true))?;
        if chunk.get("error").is_some_and(|e| !e.is_null()) || event.name == "error" {
            return Err(stream_error(&chunk));
        }
        for usage in [&chunk["usage"], &chunk["x_groq"]["usage"]] {
            if usage.is_object() {
                self.usage = read_usage(usage);
            }
        }
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        self.reasoning(delta, out);
        for text in [content(&delta["content"]), content(&delta["refusal"])] {
            self.text += &text;
            out.push(Delta::Text(text));
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            self.fragment(call);
        }
        if let Some(reason) = choice["finish_reason"].as_str().filter(|r| !r.is_empty()) {
            self.finish = Some(reason.into());
        }
        Ok(if self.finish.is_some() {
            Flow::Ending
        } else {
            Flow::More
        })
    }

    fn finish(mut self: Box<Self>) -> Result<Reply, Failure> {
        match self.finish.as_deref() {
            Some("content_filter") => {
                return Err(Failure::new(
                    "the provider's content filter stopped the reply",
                    false,
                ));
            }
            Some("error") => {
                return Err(Failure::new("the provider failed during the reply", true));
            }
            None if !self.done => {
                return Err(Failure::new(
                    "the connection closed before the reply was complete",
                    true,
                ));
            }
            _ => {}
        }
        let mut extras = Map::new();
        let mut calls = vec![];
        for slot in std::mem::take(&mut self.slots) {
            if slot.name.is_empty() && slot.args.is_empty() {
                continue;
            }
            let id = self.unique_id(slot.id);
            if let Some(extra) = slot.extra {
                extras.insert(id.clone(), extra);
            }
            calls.push(ToolCall {
                id,
                name: slot.name,
                args: parse_args(&slot.args),
            });
        }
        let mut fields = Map::new();
        if !self.reasoning_content.is_empty() {
            fields.insert("reasoning_content".into(), self.reasoning_content.into());
        }
        if !self.reasoning_details.is_empty() {
            fields.insert("reasoning_details".into(), self.reasoning_details.into());
        }
        let opaque = (!fields.is_empty() || !extras.is_empty()).then(
            || json!({"kind": "openai", "source": self.source, "fields": fields, "calls": extras}),
        );
        Ok(Reply {
            text: self.text,
            calls,
            usage: self.usage,
            opaque,
            truncated: self.finish.as_deref() == Some("length"),
        })
    }
}

impl Decode {
    fn reasoning(&mut self, delta: &Value, out: &mut Vec<Delta>) {
        let plain = delta["reasoning_content"].as_str();
        self.reasoning_content += plain.unwrap_or_default();
        let details = delta["reasoning_details"]
            .as_array()
            .map_or(&[][..], Vec::as_slice);
        for d in details.iter().filter(|d| d.is_object()) {
            merge_detail(&mut self.reasoning_details, d);
        }
        // Servers that send several of these repeat the same words in each.
        let shown = plain.or(delta["reasoning"].as_str()).map(str::to_string);
        let shown = shown.unwrap_or_else(|| {
            let text = |d: &Value| {
                d["text"]
                    .as_str()
                    .or(d["summary"].as_str())
                    .map(str::to_string)
            };
            details.iter().filter_map(text).collect()
        });
        out.push(Delta::Thinking(shown));
    }

    /// Adds a piece of a tool call to the call it belongs to. Pieces should share an index, but some servers leave
    /// it out or give every call index 0, and some repeat the id and name on every piece.
    fn fragment(&mut self, piece: &Value) {
        let index = piece["index"].as_u64();
        let id = piece["id"].as_str().unwrap_or_default();
        let function = &piece["function"];
        let name = function["name"].as_str().unwrap_or_default();
        let args = match &function["arguments"] {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            whole => whole.to_string(),
        };
        let same = |s: &Slot| match index {
            Some(_) => s.index == index,
            None => id.is_empty() || s.id == id,
        };
        let found = self.slots.iter().rposition(same).filter(|&i| {
            let s = &self.slots[i];
            let other_id = !id.is_empty() && !s.id.is_empty() && id != s.id;
            // Without ids, a named piece after complete arguments can only be the next call.
            let next = id.is_empty()
                && !args.is_empty()
                && serde_json::from_str::<Map<_, _>>(&s.args).is_ok();
            name.is_empty() || !(other_id || next)
        });
        let i = found.unwrap_or_else(|| {
            self.slots.push(Slot {
                index,
                ..Slot::default()
            });
            self.slots.len() - 1
        });
        let slot = &mut self.slots[i];
        if slot.id.is_empty() {
            slot.id = id.into();
        }
        if slot.name.is_empty() {
            slot.name = name.into();
        }
        slot.args += &args;
        if let Some(extra) = piece.get("extra_content").filter(|e| !e.is_null()) {
            slot.extra = Some(extra.clone());
        }
    }

    /// Results are matched to calls by id, so an id must not appear twice in a conversation.
    fn unique_id(&mut self, id: String) -> String {
        let mut unique = id.clone();
        let mut n = self.used_ids.len();
        while unique.is_empty() || self.used_ids.contains(&unique) {
            unique = format!("{}_{n}", if id.is_empty() { "call" } else { &id });
            n += 1;
        }
        self.used_ids.insert(unique.clone());
        unique
    }
}

/// Text is a string, or for some servers a list of parts.
fn content(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
        _ => String::new(),
    }
}

/// OpenRouter streams each reasoning block in pieces that share type and index, and wants whole blocks back.
fn merge_detail(all: &mut Vec<Value>, piece: &Value) {
    let last = all.last_mut();
    let Some(last) = last.filter(|l| l["type"] == piece["type"] && l["index"] == piece["index"])
    else {
        all.push(piece.clone());
        return;
    };
    for (key, value) in piece.as_object().into_iter().flatten() {
        match (key.as_str(), last[key].as_str(), value.as_str()) {
            ("text" | "summary" | "data", Some(old), Some(new)) => {
                last[key] = format!("{old}{new}").into()
            }
            _ if value.is_null() => {}
            _ => last[key] = value.clone(),
        }
    }
}

fn read_usage(u: &Value) -> Usage {
    let cached = u["prompt_tokens_details"]["cached_tokens"].as_u64();
    Usage {
        input: u["prompt_tokens"].as_u64().unwrap_or(0),
        output: u["completion_tokens"].as_u64().unwrap_or(0),
        cached: cached
            .or(u["prompt_cache_hit_tokens"].as_u64())
            .unwrap_or(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calls(pieces: &[Value]) -> Vec<(String, String, Value)> {
        let mut d = Box::new(Decode {
            done: true,
            ..Decode::default()
        });
        d.used_ids.insert("old".into());
        pieces.iter().for_each(|p| d.fragment(p));
        let reply = d.finish().ok().unwrap();
        reply
            .calls
            .into_iter()
            .map(|c| (c.id, c.name, c.args))
            .collect()
    }

    fn piece(index: Option<u64>, id: Option<&str>, name: Option<&str>, args: &str) -> Value {
        json!({"index": index, "id": id, "function": {"name": name, "arguments": args}})
    }

    #[test]
    fn puts_fragments_together() {
        let (a, b) = (json!({"x": 1}), json!({"y": 2}));
        let want = vec![
            ("i1".into(), "f".into(), a.clone()),
            ("i2".into(), "g".into(), b.clone()),
        ];
        // Interleaved, by the book.
        let by_index = [
            piece(Some(0), Some("i1"), Some("f"), ""),
            piece(Some(1), Some("i2"), Some("g"), "{\"y\""),
            piece(Some(0), None, None, "{\"x\":1}"),
            piece(Some(1), None, None, ":2}"),
        ];
        assert_eq!(calls(&by_index), want);
        // Id and name repeated on every piece.
        let repeated = [
            piece(Some(0), Some("i1"), Some("f"), "{\"x\""),
            piece(Some(0), Some("i1"), Some("f"), ":1}"),
            piece(Some(1), Some("i2"), Some("g"), "{\"y\":2}"),
        ];
        assert_eq!(calls(&repeated), want);
        // Every call at index 0, or no index at all.
        for i in [Some(0), None] {
            let same_index = [
                piece(i, Some("i1"), Some("f"), "{\"x\":1}"),
                piece(i, Some("i2"), Some("g"), "{\"y\""),
                piece(i, None, None, ":2}"),
            ];
            assert_eq!(calls(&same_index), want, "{i:?}");
        }
    }

    #[test]
    fn makes_up_missing_ids() {
        let got = calls(&[
            piece(None, None, Some("f"), "{\"x\":1}"),
            piece(None, Some(""), Some("g"), "{}"),
            piece(None, Some("old"), Some("h"), "{broken"),
        ]);
        let ids: HashSet<_> = got.iter().map(|c| c.0.as_str()).collect();
        assert_eq!((got.len(), ids.len()), (3, 3));
        assert!(!ids.contains("") && !ids.contains("old"));
        assert_eq!(got[2].2, Value::String("{broken".into()));
    }

    #[test]
    fn private_fields_only_go_back_to_their_source() {
        let mut details = vec![];
        merge_detail(
            &mut details,
            &json!({"type": "reasoning.text", "index": 0, "text": "a", "signature": null}),
        );
        merge_detail(
            &mut details,
            &json!({"type": "reasoning.text", "index": 0, "text": "b", "signature": "s"}),
        );
        assert_eq!(
            details,
            [json!({"type": "reasoning.text", "index": 0, "text": "ab", "signature": "s"})]
        );

        let m = Message::Assistant {
            text: String::new(),
            calls: vec![ToolCall {
                id: "i".into(),
                name: "f".into(),
                args: "{bad".into(),
            }],
            opaque: Some(
                json!({"kind": "openai", "source": "a", "calls": {"i": {"google": 1}},
                "fields": {"reasoning_details": details}}),
            ),
        };
        let same = message(&m, "a").unwrap();
        assert_eq!(same["reasoning_details"][0]["text"], "ab");
        assert_eq!(same["tool_calls"][0]["extra_content"]["google"], 1);
        assert_eq!(
            same["tool_calls"][0]["function"]["arguments"],
            "{\"INVALID_JSON\":\"{bad\"}"
        );
        let other = message(&m, "b").unwrap();
        assert!(other.get("reasoning_details").is_none());
        assert!(other["tool_calls"][0].get("extra_content").is_none());
    }
}
