//! Chat completions, as spoken with small differences by almost everyone. OpenAI itself is in `responses`.

use crate::{
    Config, args_object, host,
    http::{Ask, Decoder, Failure, Flow, Old, Quirks, Wire, bearer, stream_error},
    media::{Encoded, Files, noted, split},
    model_info, parse_args, sse,
    textcalls::Filter,
    tool_output,
};
use rw_core::{Delta, Message, Reply, ToolCall, Usage};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

pub(crate) struct OpenAi;

/// For a reply that has no reasoning because another model wrote it. DeepSeek refuses a conversation with tools when
/// the field is missing. Its docs do not say whether empty is enough.
const NO_REASONING: &str = "(The reasoning behind this reply is not available.)";
/// Named by the Gemini docs for calls that another model made, which have no signature.
const NO_SIGNATURE: &str = "skip_thought_signature_validator";

fn endpoint(config: &Config, path: &str) -> String {
    format!("{}/{path}", config.base_url.trim_end_matches('/'))
}

impl Wire for OpenAi {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn url(&self, config: &Config) -> String {
        endpoint(config, "chat/completions")
    }

    fn list_url(&self, config: &Config) -> String {
        endpoint(config, "models")
    }

    fn headers(&self, config: &Config) -> Vec<(&'static str, String)> {
        bearer(config)
    }

    fn body(&self, ask: &Ask) -> Value {
        let (config, req, quirks) = (ask.config, ask.req, &ask.quirks);
        let host = host(config);
        // Without tools DeepSeek ignores the field, and without thinking there is none.
        let deepseek =
            host == "api.deepseek.com" && !req.tools.is_empty() && ask.effort != Some("none");
        let rules = Rules {
            fill_reasoning: quirks.fill_reasoning || deepseek,
            fill_signature: quirks.fill_signature || host == "generativelanguage.googleapis.com",
            no_reasoning: quirks.no_reasoning,
            source: &host,
        };
        let mut messages = vec![];
        if !req.system.is_empty() {
            messages.push(json!({"role": "system", "content": req.system}));
        }
        messages.extend(history(
            &req.messages,
            ask.files,
            &rules,
            quirks.old.strip_before,
        ));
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
            if quirks.calls_in_text {
                body["tool_choice"] = "none".into();
            }
        }
        if host == "openrouter.ai" && ask.files.kinds().1 {
            // Left alone, it would charge for reading the pages again with every request.
            let native = model_info(config).pdfs == Some(true);
            let engine = if native { "native" } else { "cloudflare-ai" };
            body["plugins"] = json!([{"id": "file-parser", "pdf": {"engine": engine}}]);
        }
        match ask.effort {
            Some(effort) if host == "openrouter.ai" => {
                body["reasoning"] = json!({"effort": effort});
            }
            Some(effort) => body["reasoning_effort"] = effort.into(),
            None => {}
        }
        if config.max_output > 0 {
            // Newer servers refuse the old name; many others only know the old one.
            let new = host == "api.groq.com";
            let field = if new != quirks.other_max_field {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            body[field] = config.max_output.into();
        }
        body
    }

    fn decoder(&self, ask: &Ask) -> Box<dyn Decoder> {
        let calls = ask.req.messages.iter().flat_map(|m| match m {
            Message::Assistant { calls, .. } => calls.as_slice(),
            _ => &[],
        });
        Box::new(Decode {
            source: host(ask.config),
            used_ids: calls.map(|c| c.id.clone()).collect(),
            said: Filter::new(&ask.req.tools),
            ..Decode::default()
        })
    }

    fn learn(&self, message: &str, _: &Config, quirks: &mut Quirks) {
        let m = message.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| m.contains(w));
        let missing = has(&["missing", "must", "required", "passed back"]);
        if m.contains("signature") {
            if missing && m.contains("thought") && !quirks.fill_signature {
                quirks.fill_signature = true;
            } else if m.contains("thinking") || m.contains("thought") {
                // Signed over a history that has changed since, or by some other server.
                quirks.old.strip_before = Old::ALL;
            }
            return;
        }
        if m.contains("reasoning_content") && missing {
            quirks.fill_reasoning = true;
            return;
        }
        if m.contains("tool-call-parser") || m.contains("tool_call_parser") {
            quirks.calls_in_text = true;
            return;
        }
        let unknown = [
            "support",
            "unknown",
            "unrecognized",
            "instead",
            "extra",
            "permitted",
            "unexpected",
            "not allowed",
        ];
        if !has(&unknown) {
            return;
        }
        if m.contains("stream_options") {
            quirks.no_stream_options = true;
        } else if m.contains("max_tokens") || m.contains("max_completion_tokens") {
            quirks.other_max_field = true;
        } else if m.contains("reasoning") && !m.contains("effort") {
            quirks.no_reasoning = true;
        }
    }
}

/// How one server wants earlier messages.
struct Rules<'a> {
    source: &'a str,
    fill_reasoning: bool,
    fill_signature: bool,
    no_reasoning: bool,
}

fn history(messages: &[Message], files: &Files, rules: &Rules, strip_before: usize) -> Vec<Value> {
    let mut out = vec![];
    // Results are text alone here, so what tools have shown follows after the last of them.
    let mut shown_by_tools = vec![];
    for (i, m) in messages.iter().enumerate() {
        let (notes, mut shown) = split(files.of(i));
        match m {
            Message::Files { .. } if notes.is_empty() && shown.is_empty() => continue,
            Message::Tool { .. } => {}
            _ if shown_by_tools.is_empty() => {}
            _ => out.push(with_files(
                "From the tools:",
                &std::mem::take(&mut shown_by_tools),
            )),
        }
        out.extend(match m {
            Message::Files { .. } => Some(with_files(&notes.join("\n"), &shown)),
            Message::User { text } => Some(with_files(&noted(&notes, text), &shown)),
            Message::Tool {
                call_id,
                output,
                ok,
            } => {
                shown_by_tools.append(&mut shown);
                let output = tool_output(&noted(&notes, output), *ok);
                Some(json!({"role": "tool", "tool_call_id": call_id, "content": output}))
            }
            Message::Assistant { .. } => message(m, rules, i < strip_before),
        });
    }
    if !shown_by_tools.is_empty() {
        out.push(with_files("From the tools:", &shown_by_tools));
    }
    out
}

/// A user message, as plain text where that is all there is, since some servers know nothing else.
fn with_files(text: &str, shown: &[(&str, &Encoded)]) -> Value {
    if shown.is_empty() {
        return json!({"role": "user", "content": text});
    }
    let mut parts = vec![];
    for (name, file) in shown {
        if file.is_pdf() {
            parts
                .push(json!({"type": "file", "file": {"filename": name, "file_data": file.url()}}));
        } else {
            parts.push(json!({"type": "text", "text": format!("{name}:")}));
            parts.push(json!({"type": "image_url", "image_url": {"url": file.url()}}));
        }
    }
    if !text.trim().is_empty() {
        parts.push(json!({"type": "text", "text": text}));
    }
    json!({"role": "user", "content": parts})
}

/// `strip` leaves out the reasoning of a reply.
fn message(message: &Message, rules: &Rules, strip: bool) -> Option<Value> {
    Some(match message {
        Message::Files { .. } | Message::User { .. } | Message::Tool { .. } => return None,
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
                .filter(|o| !strip && o["kind"] == "openai" && o["source"] == rules.source);
            let mut m = Map::new();
            if let Some(fields) = opaque.and_then(|o| o["fields"].as_object()) {
                m.extend(fields.clone());
            }
            if rules.no_reasoning {
                m.remove("reasoning");
            }
            if rules.fill_reasoning && !m.contains_key("reasoning_content") {
                m.insert("reasoning_content".into(), NO_REASONING.into());
            }
            m.insert("role".into(), "assistant".into());
            let content = if text.is_empty() {
                Value::Null
            } else {
                text.as_str().into()
            };
            m.insert("content".into(), content);
            if !calls.is_empty() {
                // Gemini signs the first call of a reply only, and checks only that one.
                let signed = |c: &ToolCall| opaque.is_some_and(|o| o["calls"].get(&c.id).is_some());
                let unsigned = rules.fill_signature && !calls.iter().any(signed);
                let call = |(i, c): (usize, &ToolCall)| {
                    let mut v = json!({"id": c.id, "type": "function", "function":
                        {"name": c.name, "arguments": args_object(&c.args).to_string()}});
                    if let Some(extra) = opaque.and_then(|o| o["calls"].get(&c.id)) {
                        v["extra_content"] = extra.clone();
                    } else if unsigned && i == 0 {
                        v["extra_content"] = json!({"google": {"thought_signature": NO_SIGNATURE}});
                    }
                    v
                };
                m.insert(
                    "tool_calls".into(),
                    calls.iter().enumerate().map(call).collect(),
                );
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
    said: Filter,
    reasoning_content: String,
    /// The same by another name, as Ollama, vLLM and Groq have it.
    reasoning: String,
    ollama: bool,
    reasoning_details: Vec<Value>,
    /// Gemini may sign a reply without calls too.
    extra: Option<Value>,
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
        self.ollama |= chunk["system_fingerprint"] == "fp_ollama";
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        self.reasoning(delta, out);
        for text in [content(&delta["content"]), content(&delta["refusal"])] {
            self.said.push(&text, out);
        }
        if let Some(extra) = delta.get("extra_content").filter(|e| !e.is_null()) {
            self.extra = Some(extra.clone());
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

    fn is_ollama(&self) -> bool {
        self.ollama
    }

    fn finish(mut self: Box<Self>, out: &mut Vec<Delta>) -> Result<Reply, Failure> {
        let incomplete = |why: &str, retry| {
            Err(Failure::new(
                format!("the reply is incomplete: it stopped with \"{why}\""),
                retry,
            ))
        };
        match self.finish.as_deref() {
            // The last three are how some servers for open models say "stop".
            Some("stop" | "tool_calls" | "function_call" | "length")
            | Some("eos" | "eos_token" | "stop_sequence") => {}
            Some("content_filter") => {
                return Err(Failure::new(
                    "the provider's content filter stopped the reply",
                    false,
                ));
            }
            Some("error") => {
                return Err(Failure::new("the provider failed during the reply", true));
            }
            // DeepSeek: too busy, or interrupted.
            Some(why @ ("insufficient_system_resource" | "aborted")) => {
                return incomplete(why, true);
            }
            // Whatever it is, the reply is not known to be whole, and its calls may not be meant.
            Some(why) => return incomplete(why, false),
            None if !self.done => return Err(Failure::cut_off()),
            None => {}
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
        // Real calls win. Then what looks like one in the text only repeats them.
        let (text, printed) = std::mem::take(&mut self.said).finish(out);
        if calls.is_empty() {
            for (name, args) in printed {
                let id = self.unique_id(String::new());
                calls.push(ToolCall { id, name, args });
            }
        }
        let mut fields = Map::new();
        if self.reasoning_content.is_empty()
            && self.reasoning_details.is_empty()
            && !self.reasoning.is_empty()
        {
            fields.insert("reasoning".into(), self.reasoning.into());
        }
        if !self.reasoning_content.is_empty() {
            fields.insert("reasoning_content".into(), self.reasoning_content.into());
        }
        if !self.reasoning_details.is_empty() {
            fields.insert("reasoning_details".into(), self.reasoning_details.into());
        }
        if let Some(extra) = self.extra {
            fields.insert("extra_content".into(), extra);
        }
        let opaque = (!fields.is_empty() || !extras.is_empty()).then(
            || json!({"kind": "openai", "source": self.source, "fields": fields, "calls": extras}),
        );
        Ok(Reply {
            text,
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
        self.reasoning += delta["reasoning"].as_str().unwrap_or_default();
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
        let reply = d.finish(&mut vec![]).ok().unwrap();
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
        let rules = |source| Rules {
            source,
            fill_reasoning: false,
            fill_signature: false,
            no_reasoning: false,
        };
        let same = message(&m, &rules("a"), false).unwrap();
        assert_eq!(same["reasoning_details"][0]["text"], "ab");
        assert_eq!(same["tool_calls"][0]["extra_content"]["google"], 1);
        assert_eq!(
            same["tool_calls"][0]["function"]["arguments"],
            "{\"INVALID_JSON\":\"{bad\"}"
        );
        for other in [
            message(&m, &rules("b"), false),
            message(&m, &rules("a"), true),
        ] {
            let other = other.unwrap();
            assert!(other.get("reasoning_details").is_none());
            assert!(other["tool_calls"][0].get("extra_content").is_none());
        }
    }

    fn ask(base_url: &str, effort: Option<&str>, quirks: Quirks) -> Value {
        let call = |id: &str| ToolCall {
            id: id.into(),
            name: "f".into(),
            args: json!({}),
        };
        let reply = |calls, opaque| Message::Assistant {
            text: "t".into(),
            calls,
            opaque,
        };
        let google = json!({"kind": "openai", "source": "generativelanguage.googleapis.com", "fields": {},
            "calls": {"c": {"google": {"thought_signature": "real"}}}});
        let deepseek = json!({"kind": "openai", "source": "api.deepseek.com", "calls": {},
            "fields": {"reasoning_content": "hm"}});
        let req = rw_core::Request {
            system: String::new(),
            messages: vec![
                Message::User { text: "hi".into() },
                // From Claude, from Gemini, from DeepSeek.
                reply(
                    vec![call("a"), call("b")],
                    Some(json!({"kind": "anthropic", "content": []})),
                ),
                reply(vec![call("c"), call("d")], Some(google)),
                reply(vec![], Some(deepseek)),
            ],
            tools: vec![rw_core::ToolSpec {
                name: "f".into(),
                description: String::new(),
                schema: json!({"type": "object"}),
            }],
            lane: 0,
        };
        let config = Config {
            kind: crate::Kind::OpenAi,
            base_url: base_url.into(),
            model: "m".into(),
            api_key: None,
            max_output: 0,
            headers: vec![],
        };
        OpenAi.body(&Ask {
            config: &config,
            effort,
            req: &req,
            files: &Files::default(),
            quirks,
            plan: false,
        })
    }

    #[test]
    fn continues_what_another_provider_began() {
        let google = ask(
            "https://generativelanguage.googleapis.com/v1beta/openai",
            Some("low"),
            Quirks::default(),
        );
        let signature = |m: usize, c: usize| {
            google["messages"][m]["tool_calls"][c]["extra_content"]["google"]["thought_signature"]
                .as_str()
        };
        assert_eq!(
            [
                signature(1, 0),
                signature(1, 1),
                signature(2, 0),
                signature(2, 1)
            ],
            [Some(NO_SIGNATURE), None, Some("real"), None]
        );
        assert!(google["messages"][1].get("reasoning_content").is_none());
        assert_eq!(google["reasoning_effort"], "low");

        let reasoning = |body: &Value| {
            [1, 2, 3].map(|i| {
                body["messages"][i]["reasoning_content"]
                    .as_str()
                    .map(str::to_string)
            })
        };
        let other = Some(NO_REASONING.to_string());
        let deepseek = ask("https://api.deepseek.com", None, Quirks::default());
        assert_eq!(
            reasoning(&deepseek),
            [other.clone(), other.clone(), Some("hm".into())]
        );
        assert!(!deepseek.to_string().contains("extra_content"));
        let off = ask("https://api.deepseek.com", Some("none"), Quirks::default());
        assert_eq!(reasoning(&off), [None, None, Some("hm".into())]);

        // Others get neither, until they ask for it.
        let plain = ask("http://localhost/v1", None, Quirks::default());
        assert_eq!(reasoning(&plain), [None, None, None]);
        assert!(!plain.to_string().contains("extra_content"));
        let mut quirks = Quirks::default();
        let learn = |m: &str, q: &mut Quirks| {
            let config = Config {
                kind: crate::Kind::OpenAi,
                base_url: String::new(),
                model: String::new(),
                api_key: None,
                max_output: 0,
                headers: vec![],
            };
            OpenAi.learn(m, &config, q);
        };
        learn(
            "thinking is enabled but reasoning_content is missing in assistant tool call message",
            &mut quirks,
        );
        learn(
            "Function call `f` is missing a `thought_signature`",
            &mut quirks,
        );
        assert!(quirks.fill_reasoning && quirks.fill_signature && quirks.old == Old::default());
        assert_eq!(
            reasoning(&ask("http://localhost/v1", None, quirks)),
            [other.clone(), other.clone(), other]
        );
        learn(
            "Invalid `signature` in `thinking` block. The block is bound to a different conversation.",
            &mut quirks,
        );
        assert_eq!(quirks.old.strip_before, Old::ALL);

        let router = ask(
            "https://openrouter.ai/api/v1",
            Some("high"),
            Quirks::default(),
        );
        assert_eq!(router["reasoning"], json!({"effort": "high"}));
        assert!(router.get("reasoning_effort").is_none());
    }
}
