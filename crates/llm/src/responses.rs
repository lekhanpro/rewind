//! The OpenAI responses API. Current OpenAI models call tools only here.
//!
//! Nothing is stored on their side, so every item of a reply goes back as it came, with the reasoning encrypted. When
//! something before a reasoning item changed, or the model did, the server leaves that item out by itself.

use crate::{
    Config, args_object, host,
    http::{Ask, Decoder, Failure, Flow, Old, Quirks, Wire, bearer, stream_error},
    login::{GROUP, SOURCE},
    media::{Attached, noted, split},
    parse_args, sse, tool_output,
};
use rw_core::{Delta, Message, Reply, ToolCall, Usage};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) struct Responses;

const KIND: &str = "responses";

fn endpoint(config: &Config, path: &str) -> String {
    format!("{}/{path}", config.base_url.trim_end_matches('/'))
}

/// The older models take no reasoning settings at all.
fn reasons(model: &str) -> bool {
    !["gpt-4", "gpt-3", "chatgpt-4"]
        .iter()
        .any(|p| model.starts_with(p))
}

/// Where private data of a reply comes from, and may go back to.
fn source(ask: &Ask) -> String {
    let host = host(ask.config);
    if ask.plan { host + SOURCE } else { host }
}

impl Wire for Responses {
    fn name(&self) -> &'static str {
        KIND
    }

    fn url(&self, config: &Config) -> String {
        endpoint(config, "responses")
    }

    fn list_url(&self, config: &Config) -> String {
        endpoint(config, "models")
    }

    fn headers(&self, config: &Config) -> Vec<(&'static str, String)> {
        bearer(config)
    }

    fn body(&self, ask: &Ask) -> Value {
        let (config, req, quirks) = (ask.config, ask.req, &ask.quirks);
        let source = source(ask);
        let mut input = vec![];
        for (i, message) in req.messages.iter().enumerate() {
            let strip = i < quirks.old.strip_before;
            push(&mut input, message, ask.files.of(i), &source, strip);
        }
        let mut body =
            json!({"model": config.model, "input": input, "stream": true, "store": false});
        if !req.system.is_empty() {
            body["instructions"] = req.system.as_str().into();
        }
        if !req.tools.is_empty() {
            // Strict mode is the default here, and refuses optional arguments.
            let tool = |t: &rw_core::ToolSpec| {
                json!({"type": "function", "name": t.name, "description": t.description,
                    "parameters": t.schema, "strict": false})
            };
            let tools: Value = req.tools.iter().map(tool).collect();
            body["tools"] = match ask.plan {
                true => json!([{"type": "namespace", "name": GROUP, "tools": tools,
                    "description": "Read, change and run what is in the user's project."}]),
                false => tools,
            };
        }
        if ask.plan {
            for item in body["input"].as_array_mut().into_iter().flatten() {
                if item["type"] == "function_call" && item["namespace"].is_null() {
                    item["namespace"] = GROUP.into();
                }
            }
        }
        if let Some(effort) = ask.effort {
            body["reasoning"]["effort"] = effort.into();
        }
        if reasons(&config.model) {
            if !quirks.no_summary {
                body["reasoning"]["summary"] = "auto".into();
            }
            if !quirks.no_encrypted {
                // OpenAI does this without being asked, but not every server that copies it.
                body["include"] = json!(["reasoning.encrypted_content"]);
            }
        }
        // A plan does not take it.
        if config.max_output > 0 && !ask.plan {
            // Less is refused.
            body["max_output_tokens"] = config.max_output.max(16).into();
        }
        body
    }

    fn decoder(&self, ask: &Ask) -> Box<dyn Decoder> {
        Box::new(Decode {
            source: source(ask),
            ..Decode::default()
        })
    }

    fn learn(&self, message: &str, _: &Config, quirks: &mut Quirks) {
        let m = message.to_lowercase();
        let encrypted = m.contains("encrypted content") || m.contains("encrypted_content");
        if m.contains("invalid_encrypted_content") || encrypted && m.contains("verif") {
            // Reasoning that this server cannot read. The rest of the conversation is fine without it.
            quirks.old.strip_before = Old::ALL;
        } else if encrypted {
            quirks.no_encrypted = true;
        } else if m.contains("reasoning") && m.contains("summar") {
            // Some models have none, and some want a verified organisation first.
            quirks.no_summary = true;
        }
    }
}

/// Longer ids, which other providers may make, are refused.
fn call_id(id: &str) -> &str {
    let cut = id.len().saturating_sub(64);
    (cut..=id.len()).find_map(|i| id.get(i..)).unwrap_or(id)
}

/// Text, or a list of parts when there are files. Pictures come before the question about them.
fn content(files: &[Attached], text: &str) -> Value {
    let (notes, shown) = split(files);
    let text = noted(&notes, text);
    if shown.is_empty() {
        return text.into();
    }
    let mut parts = vec![];
    for (name, file) in shown {
        if file.is_pdf() {
            parts.push(json!({"type": "input_file", "filename": name, "file_data": file.url()}));
        } else {
            parts.push(json!({"type": "input_text", "text": format!("{name}:")}));
            parts.push(json!({"type": "input_image", "image_url": file.url(), "detail": "auto"}));
        }
    }
    if !text.trim().is_empty() {
        parts.push(json!({"type": "input_text", "text": text}));
    }
    parts.into()
}

fn push(input: &mut Vec<Value>, message: &Message, files: &[Attached], source: &str, strip: bool) {
    match message {
        Message::Files { .. } if files.is_empty() => {}
        Message::Files { .. } => input.push(json!({"role": "user", "content": content(files, "")})),
        Message::User { text } => {
            input.push(json!({"role": "user", "content": content(files, text)}));
        }
        Message::Tool {
            call_id: id,
            output,
            ok,
        } => input.push(
            json!({"type": "function_call_output", "call_id": call_id(id),
            "output": content(files, &tool_output(output, *ok))}),
        ),
        Message::Assistant {
            text,
            calls,
            opaque,
        } => {
            let items = opaque
                .as_ref()
                .filter(|o| o["kind"] == KIND && o["source"] == source)
                .and_then(|o| o["items"].as_array())
                .filter(|items| {
                    // The engine may have given a call another id, and its result goes by that one.
                    let kept = items.iter().filter(|i| i["type"] == "function_call");
                    kept.map(|i| i["call_id"].as_str().unwrap_or_default())
                        .eq(calls.iter().map(|c| c.id.as_str()))
                });
            if let Some(items) = items {
                let keep = |i: &&Value| !(strip && i["type"] == "reasoning");
                input.extend(items.iter().filter(keep).cloned());
                return;
            }
            if !text.is_empty() {
                input.push(json!({"role": "assistant", "content": text}));
            }
            input.extend(calls.iter().map(|c| {
                json!({"type": "function_call", "call_id": call_id(&c.id), "name": c.name,
                    "arguments": args_object(&c.args).to_string()})
            }));
        }
    }
}

#[derive(Default)]
struct Decode {
    source: String,
    text: String,
    /// The output item that the last text belongs to.
    speaking: Option<u64>,
    items: BTreeMap<u64, Value>,
    /// The whole response, from the last event.
    end: Option<Value>,
}

impl Decode {
    /// Several messages in one reply, such as a remark before a call and the answer, are kept apart.
    fn say(&mut self, index: u64, text: &str, out: &mut Vec<Delta>) {
        if text.is_empty() {
            return;
        }
        let next = self.speaking.replace(index).is_some_and(|i| i != index);
        let text = format!("{}{text}", if next { "\n\n" } else { "" });
        self.text += &text;
        out.push(Delta::Text(text));
    }
}

impl Decoder for Decode {
    fn event(&mut self, event: &sse::Event, out: &mut Vec<Delta>) -> Result<Flow, Failure> {
        let data = event.data.trim();
        if data.is_empty() {
            return Ok(Flow::More);
        }
        if data == "[DONE]" {
            return Ok(Flow::Done);
        }
        let data: Value = serde_json::from_str(data)
            .map_err(|_| Failure::new("the server sent something that is not JSON", true))?;
        let index = data["output_index"].as_u64().unwrap_or(0);
        let delta = data["delta"].as_str().unwrap_or_default();
        match data["type"].as_str().unwrap_or(&event.name) {
            "response.output_text.delta" | "response.refusal.delta" => self.say(index, delta, out),
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                out.push(Delta::Thinking(delta.into()));
            }
            "response.reasoning_summary_part.added" if data["summary_index"].as_u64() > Some(0) => {
                out.push(Delta::Thinking("\n\n".into()));
            }
            // Only here is the encrypted reasoning complete.
            "response.output_item.done" => {
                self.items.insert(index, data["item"].clone());
            }
            "response.completed" | "response.incomplete" => {
                self.end = Some(data["response"].clone());
                return Ok(Flow::Done);
            }
            "response.failed" => return Err(stream_error(&data["response"])),
            "error" => return Err(stream_error(&data)),
            _ => {}
        }
        Ok(Flow::More)
    }

    fn finish(mut self: Box<Self>, _: &mut Vec<Delta>) -> Result<Reply, Failure> {
        let Some(end) = self.end.take() else {
            return Err(Failure::cut_off());
        };
        let why = end["incomplete_details"]["reason"].as_str();
        let truncated = match (end["status"].as_str(), why) {
            (Some("completed") | None, None) => false,
            (_, Some("max_output_tokens")) => true,
            (_, Some("content_filter")) => {
                return Err(Failure::new(
                    "the provider's content filter stopped the reply",
                    false,
                ));
            }
            (status, why) => {
                let why = why.or(status).unwrap_or_default();
                return Err(Failure::new(
                    format!("the reply is incomplete: it stopped with \"{why}\""),
                    false,
                ));
            }
        };
        let mut items: Vec<Value> = std::mem::take(&mut self.items).into_values().collect();
        if let Some(all) = end["output"].as_array().filter(|a| a.len() > items.len()) {
            items = all.clone();
        }
        let mut calls = vec![];
        for (index, item) in items.iter().enumerate() {
            match item["type"].as_str() {
                Some("function_call") => {
                    let field = |key: &str| item[key].as_str().unwrap_or_default().to_string();
                    calls.push(ToolCall {
                        id: field("call_id"),
                        // The group may be a part of the name.
                        name: match field("name").split_once('.') {
                            Some((GROUP, name)) => name.into(),
                            _ => field("name"),
                        },
                        args: parse_args(&field("arguments")),
                    });
                }
                // Some servers send the text only at the end.
                Some("message") if self.speaking.is_none() => {
                    let parts = item["content"].as_array().into_iter().flatten();
                    let text: String = parts
                        .filter_map(|p| p["text"].as_str().or(p["refusal"].as_str()))
                        .collect();
                    if !text.is_empty() {
                        let gap = if index > 0 && !self.text.is_empty() {
                            "\n\n"
                        } else {
                            ""
                        };
                        self.text += &format!("{gap}{text}");
                    }
                }
                _ => {}
            }
        }
        let usage = &end["usage"];
        let count = |path: &str| usage.pointer(path).and_then(Value::as_u64).unwrap_or(0);
        Ok(Reply {
            text: self.text,
            calls,
            usage: Usage {
                input: count("/input_tokens"),
                output: count("/output_tokens"),
                cached: count("/input_tokens_details/cached_tokens"),
            },
            // Reasoning that was cut off has nothing after it, and is refused like that.
            opaque: (!truncated && !items.is_empty())
                .then(|| json!({"kind": KIND, "source": self.source, "items": items})),
            truncated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_ids_are_cut() {
        assert_eq!(call_id("call_1"), "call_1");
        assert_eq!(call_id(&"x".repeat(100)).len(), 64);
        assert!(call_id(&"é".repeat(60)).len() <= 64);
        assert_eq!(call_id(""), "");
    }

    #[test]
    fn learns_from_refusals() {
        let learn = |message: &str| {
            let config = Config {
                kind: crate::Kind::Responses,
                base_url: String::new(),
                model: String::new(),
                api_key: None,
                max_output: 0,
                headers: vec![],
            };
            let mut quirks = Quirks::default();
            Responses.learn(message, &config, &mut quirks);
            quirks
        };
        let q = learn("The encrypted content for item rs_1 could not be verified.");
        assert_eq!(q.old.strip_before, Old::ALL);
        assert_eq!(
            learn("400: no (invalid_encrypted_content)")
                .old
                .strip_before,
            Old::ALL
        );
        assert!(learn("Encrypted content is not supported with this model.").no_encrypted);
        assert!(
            learn("Your organization must be verified to generate reasoning summaries.").no_summary
        );
        assert!(learn("Unsupported parameter: 'reasoning.summary'").no_summary);
        assert_eq!(
            learn("Unsupported value: 'reasoning.effort'"),
            Quirks::default()
        );
    }
}
