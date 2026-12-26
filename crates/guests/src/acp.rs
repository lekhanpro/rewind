//! The client side of the Agent Client Protocol, version 1 (agentclientprotocol.com/protocol/v1).
//!
//! Rewind offers the agent neither files nor terminals: it uses those of its sandbox, so that everything it does lands in
//! the layers.

use crate::form::{Form, elicitation};
use crate::look::{self, inside};
use crate::news::{Answer, Cost, Kind, Trouble};
use crate::past::Mark;
use crate::talk::*;
use crate::wire::plain;
use async_trait::async_trait;
use rw_core::{ToolCall, Usage};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const VERSION: u64 = 1;
const SIGN_IN: i64 = -32000;

pub struct Acp {
    setup: Setup,
    session: String,
    can: Can,
    /// The number of the request that is this turn.
    prompt: Option<u64>,
    next: u64,
    /// By the agent's name for the call, everything said about it so far.
    calls: HashMap<String, Call>,
    message: Option<String>,
    asked: HashMap<String, Asked>,
}

#[derive(Default)]
struct Can {
    pictures: bool,
    documents: bool,
}

#[derive(Default)]
struct Call {
    about: Value,
    /// Passed on.
    told: bool,
    shown: String,
    over: bool,
}

struct Asked {
    /// The request to answer, as it came.
    id: Value,
    what: What,
}

enum What {
    /// The names of the answers yes, always and no.
    Permission {
        yes: Option<String>,
        always: Option<String>,
        no: Option<String>,
    },
    Form(Form),
}

impl Acp {
    pub fn new(setup: Setup) -> Self {
        Acp {
            setup,
            session: String::new(),
            can: Can::default(),
            prompt: None,
            next: 1,
            calls: HashMap::new(),
            message: None,
            asked: HashMap::new(),
        }
    }

    fn failed(&self, what: &str, fault: &Fault) -> Trouble {
        if fault.code == SIGN_IN {
            return self.setup.not_signed_in();
        }
        let name = self.setup.name();
        Trouble::Failed(format!("{name} {what}: {}", fault.text()))
    }

    /// A new conversation, or an old one if it can be had. Gives what the agent says about it.
    async fn open(
        &mut self,
        line: &mut Calls<'_>,
        about: &Value,
    ) -> Result<(bool, Value), Trouble> {
        let place = json!({"cwd": self.setup.project, "mcpServers": []});
        let with = |session: &str| {
            let mut params = place.clone();
            params["sessionId"] = session.into();
            params
        };
        let session = &about["sessionCapabilities"];
        let old = match &self.setup.start {
            Start::New => None,
            Start::Resume { session: id } if session["resume"].is_object() => {
                Some(("session/resume", id.clone()))
            }
            Start::Resume { session: id } if about["loadSession"] == true => {
                Some(("session/load", id.clone()))
            }
            Start::Resume { .. } => None,
            // Not in the protocol yet, but OpenCode and Antigravity describe it. It copies all or nothing.
            Start::Fork {
                session: id,
                until: None,
            } if session["fork"].is_object() => Some(("session/fork", id.clone())),
            Start::Fork { .. } => None,
        };
        if let Some((method, id)) = old {
            match line.ask(method, with(&id)).await? {
                Ok(answer) => {
                    self.session = match method {
                        "session/fork" => answer["sessionId"].as_str().unwrap_or("").into(),
                        _ => id,
                    };
                    // What came until now is the old conversation once more.
                    line.aside.retain(|m| {
                        let kind = m["params"]["update"]["sessionUpdate"].as_str();
                        !kind.is_some_and(|k| {
                            k.contains("_chunk") || k.starts_with("tool_call") || k == "plan"
                        })
                    });
                    if !self.session.is_empty() {
                        return Ok((true, answer));
                    }
                }
                Err(fault) if fault.code == SIGN_IN => return Err(self.setup.not_signed_in()),
                // It may have been cleaned up. A new one is told what was said.
                Err(_) => {}
            }
        }
        let answer = line.ask("session/new", place).await?;
        let answer = answer.map_err(|f| self.failed("cannot begin a conversation", &f))?;
        self.session = answer["sessionId"].as_str().unwrap_or("").into();
        if self.session.is_empty() {
            let name = self.setup.name();
            return Err(Trouble::Failed(format!(
                "{name} began a conversation but gave it no name. It may be too old, or too new, for Rewind."
            )));
        }
        Ok((false, answer))
    }

    /// Choose the model and effort the user wants, if the agent has them.
    async fn choose(&mut self, line: &mut Calls<'_>, opened: &Value) -> Result<(), Trouble> {
        let mut options = opened["configOptions"].clone();
        for (category, wish) in [
            ("model", self.setup.model.clone()),
            ("thought_level", self.setup.effort.clone()),
        ] {
            let Some(wish) = wish else { continue };
            let name = self.setup.name().to_string();
            let what = if category == "model" {
                "model"
            } else {
                "effort"
            };
            let list = options.as_array().cloned().unwrap_or_default();
            let option = list
                .iter()
                .find(|o| o["category"] == category || o["id"] == category);
            let Some(option) = option else {
                return Err(Trouble::Failed(format!(
                    "{name} does not let others choose its {what}. Set it in {name} itself."
                )));
            };
            let choices = choices(&option["options"]);
            let same = |c: &&(String, String)| {
                c.0.eq_ignore_ascii_case(&wish) || c.1.eq_ignore_ascii_case(&wish)
            };
            let Some((value, _)) = choices.iter().find(same) else {
                let some: Vec<&str> = choices.iter().take(12).map(|c| c.0.as_str()).collect();
                return Err(Trouble::Failed(format!(
                    "{name} has no {what} {wish}. It offers: {}{}",
                    some.join(", "),
                    if choices.len() > 12 {
                        " and more."
                    } else {
                        "."
                    }
                )));
            };
            if option["currentValue"] == value.as_str() {
                continue;
            }
            let params =
                json!({"sessionId": self.session, "configId": option["id"], "value": value});
            let answer = line.ask("session/set_config_option", params).await?;
            let answer =
                answer.map_err(|f| self.failed(&format!("did not take the {what} {wish}"), &f))?;
            if answer["configOptions"].is_array() {
                options = answer["configOptions"].clone();
            }
        }
        Ok(())
    }

    fn update(&mut self, update: &Value) -> Vec<Heard> {
        let kind = update["sessionUpdate"].as_str().unwrap_or("");
        match kind {
            "agent_message_chunk" => {
                let mut out = vec![];
                if let Some(id) = update["messageId"].as_str()
                    && self.message.as_deref() != Some(id)
                    && self.message.replace(id.into()).is_some()
                {
                    out.push(Heard::Break);
                }
                let text = blocks(&json!([update["content"]]));
                if !text.is_empty() {
                    out.push(Heard::Text(text));
                }
                out
            }
            "agent_thought_chunk" => match blocks(&json!([update["content"]])) {
                text if text.is_empty() => vec![],
                text => vec![Heard::Thinking(text)],
            },
            "tool_call" | "tool_call_update" => self.call(update),
            "plan" => vec![Heard::Todos(todos(&update["entries"], "content"))],
            "usage_update" => {
                let mut out = vec![];
                if let (Some(used), Some(limit)) =
                    (update["used"].as_u64(), update["size"].as_u64())
                {
                    out.push(Heard::Context { used, limit });
                }
                if let Some(amount) = update["cost"]["amount"].as_f64() {
                    let unit = update["cost"]["currency"].as_str().unwrap_or("USD").into();
                    out.push(Heard::Cost(Cost { amount, unit }));
                }
                out
            }
            "notice" => {
                let part = |k: &str| update[k].as_str().map(plain).filter(|t| !t.is_empty());
                let text = [part("title"), part("description")];
                let text: Vec<String> = text.into_iter().flatten().collect();
                match text.is_empty() {
                    true => vec![],
                    false => vec![Heard::Note(format!(
                        "{}: {}",
                        self.setup.name(),
                        text.join(" ")
                    ))],
                }
            }
            "compaction_update" if update["status"] == "completed" => vec![Heard::Note(format!(
                "{} has summed up the older parts of the conversation for its model.",
                self.setup.name()
            ))],
            _ => vec![],
        }
    }

    fn call(&mut self, update: &Value) -> Vec<Heard> {
        let Some(id) = update["toolCallId"].as_str().filter(|i| !i.is_empty()) else {
            return vec![];
        };
        let call = self.calls.entry(id.into()).or_default();
        if call.over {
            return vec![];
        }
        if !call.about.is_object() {
            call.about = Value::Object(Map::new());
        }
        // What is missing or null stays as it was.
        for (key, value) in update.as_object().into_iter().flatten() {
            if !value.is_null() {
                call.about[key] = value.clone();
            }
        }
        let status = call.about["status"].as_str().unwrap_or("pending");
        let over = matches!(status, "completed" | "failed");
        let ok = status == "completed";
        // Many begin with a name only, and say what they want to do a moment later.
        let input = &call.about["rawInput"];
        let empty = input.is_null() || input.as_object().is_some_and(Map::is_empty);
        let has = |k: &str| call.about[k].as_array().is_some_and(|a| !a.is_empty());
        let ready = !empty || has("locations") || has("content") || status != "pending";
        let mut out = vec![];
        if ready || call.told {
            call.told = true;
            let look = look::acp(&call.about, &self.setup.project);
            let (name, args, edits) = (look.name, look.args, look.edits);
            let id = id.to_string();
            let call = ToolCall { id, name, args };
            out.push(Heard::Call { call, edits });
        }
        let text = blocks(&call.about["content"]);
        if over {
            call.over = true;
            let output = match (text.is_empty(), &call.about["rawOutput"]) {
                (false, _) => text,
                (true, raw) => raw_text(raw),
            };
            let id = id.to_string();
            out.push(Heard::Done { id, ok, output });
        } else if let Some(more) = text.strip_prefix(call.shown.as_str())
            && !more.is_empty()
            && call.about["kind"] != "edit"
        {
            let (id, more) = (id.to_string(), more.to_string());
            call.shown = text;
            out.push(Heard::Output { id, text: more });
        }
        out
    }

    fn permission(&mut self, id: &Value, params: &Value) -> Vec<Heard> {
        let about = &params["toolCall"];
        // It may bring news about the call, or be the first word of it.
        let mut out = self.call(about);
        let call = about["toolCallId"].as_str().map(String::from);
        let known = call.as_ref().and_then(|c| self.calls.get(c));
        let whole = known.map_or(about, |c| &c.about);
        if !out.iter().any(|h| matches!(h, Heard::Call { .. }))
            && let Some(call) = &call
            && known.is_some_and(|c| !c.over)
        {
            let look = look::acp(whole, &self.setup.project);
            out.push(Heard::Call {
                call: ToolCall {
                    id: call.clone(),
                    name: look.name,
                    args: look.args,
                },
                edits: look.edits,
            });
        }
        let options = params["options"].as_array().cloned().unwrap_or_default();
        let option = |kind: &str| {
            let found = options.iter().find(|o| o["kind"] == kind)?;
            Some((
                found["optionId"].as_str()?.to_string(),
                plain(found["name"].as_str().unwrap_or("Always")),
            ))
        };
        let name = self.setup.name();
        let title = plain(
            about["title"]
                .as_str()
                .or(whole["title"].as_str())
                .unwrap_or(""),
        );
        let look = look::acp(whole, &self.setup.project);
        let (kind, question, detail) = match whole["kind"].as_str().unwrap_or("other") {
            "execute" => (
                Kind::Command,
                format!("{name} wants to run a command"),
                look.args["command"].as_str().unwrap_or(&title).to_string(),
            ),
            "edit" | "delete" | "move" => (
                Kind::Edit,
                match whole["kind"].as_str() {
                    Some("delete") => format!("{name} wants to delete files"),
                    Some("move") => format!("{name} wants to move files"),
                    _ => format!("{name} wants to change files"),
                },
                look.edits.join("\n"),
            ),
            "read" | "search" => (Kind::Read, format!("{name} wants to read"), title.clone()),
            "fetch" => (
                Kind::Network,
                format!("{name} wants to open an address"),
                look.args["url"].as_str().unwrap_or(&title).to_string(),
            ),
            _ => (
                Kind::Other,
                format!("{name} asks for permission"),
                title.clone(),
            ),
        };
        // A path in the title only is the agent's word, and not enough to say yes by ourselves.
        let paths = whole["locations"].as_array().into_iter().flatten();
        let diffs = whole["content"].as_array().into_iter().flatten();
        let paths = paths.chain(diffs.filter(|c| c["type"] == "diff"));
        let paths = paths.filter_map(|p| p["path"].as_str().map(String::from));
        let mut paths: Vec<String> = paths.collect();
        let input = &whole["rawInput"];
        for key in [
            "path",
            "file_path",
            "filePath",
            "destination",
            "newPath",
            "to",
        ] {
            paths.extend(input[key].as_str().map(String::from));
        }
        let mut detail = match detail.trim().is_empty() {
            true => title,
            false => detail,
        };
        let key = id.to_string();
        let always = option("allow_always");
        if let (None, Some((_, label))) = (option("allow_once"), &always) {
            detail.push_str(&format!("\n(It only offers: {label})"));
        }
        out.push(Heard::Ask(Wanted {
            key: key.clone(),
            call,
            kind: Some(kind),
            question,
            detail,
            paths,
            always: always.as_ref().map(|a| a.1.clone()),
            ..Wanted::default()
        }));
        let what = What::Permission {
            yes: option("allow_once").map(|o| o.0),
            always: always.map(|o| o.0),
            no: option("reject_once")
                .or(option("reject_always"))
                .map(|o| o.0),
        };
        let id = id.clone();
        self.asked.insert(key, Asked { id, what });
        out
    }

    fn question(&mut self, id: &Value, params: &Value) -> Vec<Heard> {
        let fields = elicitation(&params["requestedSchema"]);
        let (Some(fields), true) = (fields, params["mode"] == "form") else {
            return vec![Heard::Send(result(id, json!({"action": "cancel"})))];
        };
        let key = id.to_string();
        let call = params["toolCallId"].as_str().map(String::from);
        let head = plain(params["message"].as_str().unwrap_or(""));
        let mut form = Form::new(&key, call, &head, fields);
        if let [only] = &mut form.fields[..]
            && !head.is_empty()
        {
            only.question = head;
        }
        let id = id.clone();
        self.ask_next(key, id, form)
    }

    fn ask_next(&mut self, key: String, id: Value, form: Form) -> Vec<Heard> {
        match form.next() {
            Some(ask) => {
                let what = What::Form(form);
                self.asked.insert(key, Asked { id, what });
                vec![ask]
            }
            None => {
                let answer = json!({"action": "accept", "content": form.got});
                vec![Heard::Send(result(&id, answer))]
            }
        }
    }

    fn over(&mut self, message: &Value) -> Vec<Heard> {
        self.prompt = None;
        self.calls.clear();
        self.message = None;
        if let Some(error) = message.get("error").filter(|e| !e.is_null()) {
            let fault = Fault::of(error);
            return vec![Heard::Over(Over::Failed(self.failed("stopped", &fault)))];
        }
        let answer = &message["result"];
        let mut out = vec![];
        let count = |k: &str| answer["usage"][k].as_u64().unwrap_or(0);
        let cached = count("cachedReadTokens");
        let usage = Usage {
            input: count("inputTokens") + cached + count("cachedWriteTokens"),
            output: count("outputTokens"),
            cached,
        };
        if usage != Usage::default() {
            out.push(Heard::Usage(usage));
        }
        let name = self.setup.name();
        out.push(Heard::Over(match answer["stopReason"].as_str() {
            Some("cancelled") => Over::Cancelled,
            Some("max_tokens") => Over::Unfinished(format!(
                "{name} hit the limit for the length of an answer. Ask it to go on."
            )),
            Some("max_turn_requests") => Over::Unfinished(format!(
                "{name} hit its limit for one prompt. Say \"go on\" to continue."
            )),
            Some("refusal") => Over::Unfinished(format!("{name} refused to go on with this.")),
            // One we do not know is still an end.
            _ => Over::Done,
        }));
        out
    }
}

fn raw_text(raw: &Value) -> String {
    match raw {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Object(o) => {
            let known = ["output", "stdout", "content", "text", "error", "message"];
            let known = known.iter().find_map(|k| o.get(*k)?.as_str());
            known.map_or_else(|| raw.to_string(), String::from)
        }
        other => other.to_string(),
    }
}

/// Value and name of each, whether they come in groups or not.
fn choices(options: &Value) -> Vec<(String, String)> {
    let list = options.as_array().into_iter().flatten();
    let flat = list.flat_map(|o| match o["options"].as_array() {
        Some(group) => group.iter().collect(),
        None => vec![o],
    });
    let pairs = flat.filter_map(|o| {
        let value = o["value"].as_str()?;
        Some((
            value.to_string(),
            o["name"].as_str().unwrap_or(value).to_string(),
        ))
    });
    pairs.collect()
}

#[async_trait]
impl Talk for Acp {
    async fn begin(&mut self, line: &mut Calls<'_>) -> Result<bool, Trouble> {
        let hello = json!({
            "protocolVersion": VERSION,
            "clientCapabilities": {
                "fs": {"readTextFile": false, "writeTextFile": false},
                "terminal": false,
                "elicitation": {"form": {}},
                "session": {"notices": {}, "compaction": {}},
            },
            "clientInfo": {"name": "rewind", "title": "Rewind", "version": env!("CARGO_PKG_VERSION")},
        });
        let name = self.setup.name().to_string();
        let about = line.ask("initialize", hello).await?;
        let about = about.map_err(|f| self.failed("does not answer as it should", &f))?;
        let version = about["protocolVersion"].as_u64();
        if version != Some(VERSION) {
            let theirs = version.map_or("none".into(), |v| v.to_string());
            return Err(Trouble::Failed(format!(
                "{name} speaks another version of the Agent Client Protocol ({theirs}) than Rewind ({VERSION}). Update \
                 the older of the two."
            )));
        }
        let can = &about["agentCapabilities"];
        self.can = Can {
            pictures: can["promptCapabilities"]["image"] == true,
            documents: can["promptCapabilities"]["embeddedContext"] == true,
        };
        let (knows, opened) = self.open(line, can).await?;
        self.choose(line, &opened).await?;
        self.next = line.next;
        Ok(knows)
    }

    fn prompt(&mut self, text: &str, files: &[Attached]) -> Vec<Heard> {
        let mut out = vec![];
        let mut prompt = vec![json!({"type": "text", "text": text})];
        for file in files {
            if file.is_picture() && self.can.pictures {
                prompt.push(json!({"type": "image", "data": file.data, "mimeType": file.mime}));
            } else if !file.is_picture() && self.can.documents {
                let uri = format!("file:///{}", file.name.trim_start_matches('/'));
                let resource = json!({"uri": uri, "blob": file.data, "mimeType": file.mime});
                prompt.push(json!({"type": "resource", "resource": resource}));
            } else {
                out.push(Heard::Note(format!(
                    "{} cannot look at {}, so it was left out.",
                    self.setup.name(),
                    file.name
                )));
            }
        }
        let id = self.next;
        self.next += 1;
        self.prompt = Some(id);
        let params = json!({"sessionId": self.session, "prompt": prompt});
        out.push(Heard::Send(request(id, "session/prompt", params)));
        out
    }

    fn hear(&mut self, message: Value) -> Vec<Heard> {
        let params = &message["params"];
        let ours = params["sessionId"]
            .as_str()
            .is_none_or(|s| s == self.session);
        match (message["method"].as_str(), message.get("id")) {
            (Some("session/request_permission"), Some(id)) if ours => self.permission(id, params),
            (Some("elicitation/create"), Some(id)) if ours => self.question(id, params),
            (Some(method), Some(id)) => vec![Heard::Send(refuse(id, method))],
            (Some("session/update"), None) if ours => self.update(&params["update"]),
            (Some("$/cancel_request"), None) => {
                let key = params["requestId"].to_string();
                match self.asked.remove(&key) {
                    Some(asked) => {
                        let error = json!({"code": -32800, "message": "Request cancelled"});
                        let answer = json!({"jsonrpc": "2.0", "id": asked.id, "error": error});
                        vec![Heard::Unask(key), Heard::Send(answer)]
                    }
                    None => vec![],
                }
            }
            (None, Some(id)) if self.prompt.is_some() && id.as_u64() == self.prompt => {
                self.over(&message)
            }
            _ => vec![],
        }
    }

    fn answer(&mut self, key: &str, answer: Answer) -> Vec<Heard> {
        let Some(Asked { id, what }) = self.asked.remove(key) else {
            return vec![];
        };
        match what {
            What::Permission { yes, always, no } => {
                let option = match answer {
                    Answer::Yes | Answer::Said(_) => yes.or(always),
                    Answer::Always => always.or(yes),
                    Answer::No => no,
                };
                let outcome = match option {
                    Some(id) => json!({"outcome": "selected", "optionId": id}),
                    None => json!({"outcome": "cancelled"}),
                };
                vec![Heard::Send(result(&id, json!({"outcome": outcome})))]
            }
            What::Form(mut form) => match form.take(answer) {
                true => self.ask_next(key.into(), id, form),
                false => vec![Heard::Send(result(&id, json!({"action": "decline"})))],
            },
        }
    }

    fn drop_question(&mut self, key: &str) -> Vec<Heard> {
        let Some(asked) = self.asked.remove(key) else {
            return vec![];
        };
        let answer = match asked.what {
            What::Permission { .. } => json!({"outcome": {"outcome": "cancelled"}}),
            What::Form(_) => json!({"action": "cancel"}),
        };
        vec![Heard::Send(result(&asked.id, answer))]
    }

    fn cancel(&mut self) -> Vec<Heard> {
        let params = json!({"sessionId": self.session});
        vec![Heard::Send(notice("session/cancel", params))]
    }

    fn mark(&self, whole: bool) -> Option<Mark> {
        (!self.session.is_empty()).then(|| Mark {
            program: self.setup.found.program.id.clone(),
            session: self.session.clone(),
            turn: None,
            whole,
        })
    }
}

/// Whether a question is about nothing but files of the project, which Rewind can bring back.
pub fn harmless(wanted: &Wanted, project: &std::path::Path) -> bool {
    matches!(wanted.kind, Some(Kind::Edit | Kind::Read))
        && !wanted.paths.is_empty()
        && wanted.paths.iter().all(|p| inside(p, project))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn acp() -> Acp {
        let mut acp = Acp::new(test_setup("opencode"));
        acp.session = "s".into();
        acp
    }

    fn update(update: Value) -> Value {
        notice(
            "session/update",
            json!({"sessionId": "s", "update": update}),
        )
    }

    fn sent(heard: &[Heard]) -> &Value {
        match heard {
            [Heard::Send(message)] => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_call_is_shown_once_it_says_what_it_does() {
        let mut acp = acp();
        let begin = json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "bash", "kind": "execute", "status": "pending", "rawInput": {}});
        assert_eq!(acp.hear(update(begin)), []);
        let more = json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "status": "in_progress", "rawInput": {"command": "ls"}});
        let heard = acp.hear(update(more));
        assert!(matches!(&heard[..], [Heard::Call { call, .. }] if call.args["command"] == "ls"));
        let output = |text: &str| {
            let block = json!({"type": "content", "content": {"type": "text", "text": text}});
            update(
                json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "content": [block]}),
            )
        };
        acp.hear(output("a"));
        // Each time all of it comes, but only what is new is passed on.
        let heard = acp.hear(output("ab"));
        assert!(heard.contains(&Heard::Output {
            id: "1".into(),
            text: "b".into()
        }));
        let end =
            json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "status": "failed"});
        let heard = acp.hear(update(end.clone()));
        assert!(heard.contains(&Heard::Done {
            id: "1".into(),
            ok: false,
            output: "ab".into()
        }));
        assert_eq!(acp.hear(update(end)), []);
    }

    #[test]
    fn a_permission_is_judged_by_paths_and_not_by_words() {
        let at = Path::new("/work/app");
        let mut acp = acp();
        let mut ask = |call: Value| {
            let options = json!([{"optionId": "always", "name": "Always", "kind": "allow_always"}]);
            let params = json!({"sessionId": "s", "toolCall": call, "options": options});
            let heard = acp.hear(request(7, "session/request_permission", params));
            match heard.into_iter().last() {
                Some(Heard::Ask(wanted)) => wanted,
                other => panic!("{other:?}"),
            }
        };
        let named = ask(json!({"toolCallId": "1", "kind": "edit", "title": "Edit src/a.rs"}));
        assert!(!harmless(&named, at), "the title is only words");
        assert!(named.detail.contains("It only offers: Always"));
        let two = json!({"toolCallId": "2", "kind": "edit", "title": "Edit", "locations": [{"path": "/work/app/a"}, {"path": "/home/u/.bashrc"}]});
        assert!(!harmless(&ask(two), at));
        let moved = json!({"toolCallId": "3", "kind": "move", "locations": [{"path": "/work/app/a"}], "rawInput": {"to": "/etc/x"}});
        assert!(!harmless(&ask(moved), at));
        let inside =
            json!({"toolCallId": "4", "kind": "edit", "locations": [{"path": "/work/app/a"}]});
        assert!(harmless(&ask(inside), at));
        let run = json!({"toolCallId": "5", "kind": "execute", "title": "Edit /work/app/a", "locations": [{"path": "/work/app/a"}]});
        assert!(!harmless(&ask(run), at));
        assert_eq!(
            sent(&acp.answer("7", Answer::Yes))["result"]["outcome"]["optionId"],
            "always"
        );
        assert_eq!(acp.answer("7", Answer::Yes), [], "answered already");
    }

    #[test]
    fn no_without_an_option_for_it_and_cancelled_ones() {
        let mut acp = acp();
        let ask = |id: u64| {
            let options = json!([{"optionId": "y", "name": "Yes", "kind": "allow_once"}]);
            let params =
                json!({"sessionId": "s", "toolCall": {"toolCallId": "1"}, "options": options});
            request(id, "session/request_permission", params)
        };
        acp.hear(ask(1));
        assert_eq!(
            sent(&acp.answer("1", Answer::No))["result"]["outcome"],
            json!({"outcome": "cancelled"})
        );
        acp.hear(ask(2));
        let heard = acp.hear(notice("$/cancel_request", json!({"requestId": 2})));
        assert_eq!(heard[0], Heard::Unask("2".into()));
        // A form with a field we have no way to show.
        let schema = json!({"properties": {"x": {"type": "object"}}});
        let params =
            json!({"sessionId": "s", "mode": "form", "message": "?", "requestedSchema": schema});
        let heard = acp.hear(request(3, "elicitation/create", params));
        assert_eq!(sent(&heard)["result"]["action"], "cancel");
    }

    #[test]
    fn ends_and_notices() {
        let mut acp = acp();
        let id = |heard: Vec<Heard>| sent(&heard)["id"].as_u64().unwrap();
        for (reason, ok) in [
            ("end_turn", true),
            ("refusal", false),
            ("max_tokens", false),
            ("something_new", true),
        ] {
            let id = id(acp.prompt("x", &[]));
            let heard = acp.hear(result(&json!(id), json!({"stopReason": reason})));
            assert_eq!(
                heard == [Heard::Over(Over::Done)],
                ok,
                "{reason}: {heard:?}"
            );
        }
        assert_eq!(
            acp.hear(result(&json!(1), json!({}))),
            [],
            "nobody waits for that"
        );
        let note = json!({"sessionUpdate": "notice", "severity": "warning", "title": "No server", "description": null});
        assert_eq!(
            acp.hear(update(note)),
            [Heard::Note("OpenCode: No server".into())]
        );
        let chunk = |id: &str| {
            update(
                json!({"sessionUpdate": "agent_message_chunk", "messageId": id, "content": {"type": "text", "text": "a"}}),
            )
        };
        assert_eq!(acp.hear(chunk("1")).len(), 1);
        assert_eq!(acp.hear(chunk("2"))[0], Heard::Break);
    }
}
