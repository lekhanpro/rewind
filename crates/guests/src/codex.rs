//! Codex through `codex app-server`, the way OpenAI documents for programs that show it in an interface of their own
//! (developers.openai.com/codex/app-server). Only its stable methods are used.

use crate::form::{Field, Form, elicitation};
use crate::look;
use crate::news::{Answer, Choice, Kind, Trouble};
use crate::past::Mark;
use crate::talk::*;
use crate::wire::plain;
use async_trait::async_trait;
use rw_core::{ToolCall, Usage};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub struct Codex {
    setup: Setup,
    thread: String,
    turn: Option<String>,
    next: u64,
    /// The number of the request that began this turn.
    begun: Option<u64>,
    /// What was passed on while it works, by the number of the request.
    steers: HashMap<u64, String>,
    /// Items whose text came piece by piece.
    streamed: HashSet<String>,
    asked: HashMap<String, Asked>,
    /// The files of each change, which the question about it leaves out.
    edits: HashMap<String, Vec<String>>,
    /// All tokens of the thread, as last reported.
    total: Option<Usage>,
}

struct Asked {
    id: Value,
    what: What,
}

enum What {
    /// Of a command or a change.
    Decision,
    /// What was asked for, to be granted as it is.
    Permissions(Value),
    /// Its own questions.
    Input(Form),
    /// Those of an MCP server.
    Elicitation(Form),
}

impl Codex {
    pub fn new(setup: Setup) -> Self {
        Codex {
            setup,
            thread: String::new(),
            turn: None,
            next: 1,
            begun: None,
            steers: HashMap::new(),
            streamed: HashSet::new(),
            asked: HashMap::new(),
            edits: HashMap::new(),
            total: None,
        }
    }

    fn call(&mut self, method: &str, params: Value) -> (u64, Heard) {
        let id = self.next;
        self.next += 1;
        (id, Heard::Send(request(id, method, params)))
    }

    /// `error` is the object with `message` and `codexErrorInfo`.
    fn failed(&self, error: &Value) -> Trouble {
        if error["codexErrorInfo"] == "unauthorized" {
            return self.setup.not_signed_in();
        }
        let message = plain(error["message"].as_str().unwrap_or("it gave no reason"));
        Trouble::Failed(format!("Codex stopped: {message}"))
    }

    fn item(&mut self, item: &Value, done: bool) -> Vec<Heard> {
        let id = item["id"].as_str().unwrap_or("").to_string();
        let mut out = vec![];
        match item["type"].as_str().unwrap_or("") {
            "agentMessage" if !done => return vec![Heard::Break],
            "agentMessage" => {
                let text = item["text"].as_str().unwrap_or("");
                if !self.streamed.remove(&id) && !text.is_empty() {
                    out.extend([Heard::Break, Heard::Text(text.into())]);
                }
                return out;
            }
            "contextCompaction" if done => {
                return vec![Heard::Note(
                    "Codex has summed up the older parts of the conversation for its model.".into(),
                )];
            }
            _ => {}
        }
        let Some(look) = look::codex(item, &self.setup.project) else {
            return out;
        };
        if !look.edits.is_empty() {
            self.edits.insert(id.clone(), look.edits.clone());
        }
        out.push(Heard::Call {
            call: ToolCall {
                id: id.clone(),
                name: look.name,
                args: look.args,
            },
            edits: look.edits,
        });
        if done {
            let status = item["status"].as_str().unwrap_or("completed");
            let ok = status == "completed" && item["success"] != false;
            let mut output = match item["type"].as_str().unwrap_or("") {
                "commandExecution" => item["aggregatedOutput"].as_str().unwrap_or("").to_string(),
                "mcpToolCall" => match item["error"]["message"].as_str() {
                    Some(error) => error.into(),
                    None => blocks(&item["result"]["content"]),
                },
                "dynamicToolCall" => blocks(&item["contentItems"]),
                _ => String::new(),
            };
            if let Some(code) = item["exitCode"].as_i64().filter(|c| *c != 0) {
                output.push_str(&format!("\n[exit code {code}]"));
            }
            if status == "declined" {
                output = "The user said no.".into();
            }
            out.push(Heard::Done { id, ok, output });
        }
        out
    }

    fn tokens(&mut self, usage: &Value) -> Vec<Heard> {
        let of = |v: &Value| {
            let count = |k: &str| v[k].as_u64().unwrap_or(0);
            Usage {
                input: count("inputTokens"),
                output: count("outputTokens"),
                cached: count("cachedInputTokens"),
            }
        };
        let (total, last) = (of(&usage["total"]), of(&usage["last"]));
        // The first report after an old thread was opened counts all of its past, too.
        let more = match self.total.replace(total) {
            Some(before) => Usage {
                input: total.input.saturating_sub(before.input),
                output: total.output.saturating_sub(before.output),
                cached: total.cached.saturating_sub(before.cached),
            },
            None => last,
        };
        let mut out = vec![];
        if more != Usage::default() {
            out.push(Heard::Usage(more));
        }
        if let Some(limit) = usage["modelContextWindow"].as_u64() {
            let used = last.input + last.output;
            out.push(Heard::Context { used, limit });
        }
        out
    }

    fn notified(&mut self, method: &str, params: &Value) -> Vec<Heard> {
        // Helpers have threads of their own, and what they do shows as one call here.
        if params["threadId"]
            .as_str()
            .is_some_and(|t| t != self.thread)
        {
            return vec![];
        }
        let text = |k: &str| params[k].as_str().unwrap_or("").to_string();
        match method {
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(String::from);
                vec![]
            }
            "turn/completed" => {
                let turn = &params["turn"];
                let other = turn["id"].as_str().map(String::from);
                if self.begun.is_none() || self.turn.is_some() && self.turn != other {
                    return vec![];
                }
                self.turn = other;
                self.begun = None;
                self.streamed.clear();
                self.edits.clear();
                let mut out: Vec<Heard> =
                    self.steers.drain().map(|s| Heard::Unheard(s.1)).collect();
                out.push(Heard::Over(match turn["status"].as_str() {
                    Some("failed") => Over::Failed(self.failed(&turn["error"])),
                    Some("interrupted") => Over::Cancelled,
                    _ => Over::Done,
                }));
                out
            }
            "item/started" => self.item(&params["item"], false),
            "item/completed" => self.item(&params["item"], true),
            "item/agentMessage/delta" => {
                self.streamed.insert(text("itemId"));
                vec![Heard::Text(text("delta"))]
            }
            "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                vec![Heard::Thinking(text("delta"))]
            }
            "item/reasoning/summaryPartAdded" => vec![Heard::Thinking("\n\n".into())],
            "item/commandExecution/outputDelta" => vec![Heard::Output {
                id: text("itemId"),
                text: text("delta"),
            }],
            "turn/plan/updated" => vec![Heard::Todos(todos(&params["plan"], "step"))],
            "thread/tokenUsage/updated" => self.tokens(&params["tokenUsage"]),
            "error" if params["willRetry"] == true => vec![Heard::Wait {
                seconds: 1,
                reason: format!(
                    "Codex tries again: {}",
                    plain(
                        params["error"]["message"]
                            .as_str()
                            .unwrap_or("its server has a problem")
                    )
                ),
            }],
            "warning" => vec![Heard::Note(format!("Codex: {}", plain(&text("message"))))],
            "configWarning" => vec![Heard::Note(format!("Codex: {}", plain(&text("summary"))))],
            "serverRequest/resolved" => {
                let key = params["requestId"].to_string();
                match self.asked.remove(&key) {
                    Some(_) => vec![Heard::Unask(key)],
                    None => vec![],
                }
            }
            _ => vec![],
        }
    }

    fn requested(&mut self, id: &Value, method: &str, params: &Value) -> Vec<Heard> {
        let key = id.to_string();
        let call = params["itemId"].as_str().map(String::from);
        let reason = plain(params["reason"].as_str().unwrap_or(""));
        let with_reason = |what: String| match (what.is_empty(), reason.is_empty()) {
            (_, true) => what,
            (true, false) => reason.clone(),
            (false, false) => format!("{what}\n{reason}"),
        };
        let offers = params["availableDecisions"].as_array();
        let always = offers.is_none_or(|o| o.iter().any(|d| d == "acceptForSession"));
        let always = always.then(|| "Yes, and do not ask again in this conversation".to_string());
        let mut wanted = Wanted {
            key: key.clone(),
            call: call.clone(),
            always,
            ..Wanted::default()
        };
        let what = match method {
            "item/commandExecution/requestApproval" => {
                let network = &params["networkApprovalContext"];
                if let Some(host) = network["host"].as_str() {
                    wanted.kind = Some(Kind::Network);
                    wanted.question = "Codex wants to use the network".into();
                    wanted.detail = with_reason(host.into());
                } else {
                    let command = match &params["command"] {
                        Value::Array(words) => {
                            let words = words.iter().filter_map(Value::as_str);
                            words.collect::<Vec<_>>().join(" ")
                        }
                        v => v.as_str().unwrap_or("").into(),
                    };
                    wanted.kind = Some(Kind::Command);
                    wanted.question = "Codex wants to run a command".into();
                    wanted.detail = with_reason(command);
                }
                What::Decision
            }
            "item/fileChange/requestApproval" => {
                wanted.kind = Some(Kind::Edit);
                wanted.question = "Codex wants to change files".into();
                let files = call.as_ref().and_then(|c| self.edits.get(c));
                wanted.paths = files.cloned().unwrap_or_default();
                wanted
                    .paths
                    .extend(params["grantRoot"].as_str().map(String::from));
                wanted.detail = with_reason(wanted.paths.join("\n"));
                What::Decision
            }
            "item/permissions/requestApproval" => {
                let asked = params["permissions"].clone();
                wanted.kind = Some(Kind::Other);
                wanted.question = "Codex asks for more rights".into();
                wanted.detail = with_reason(asked.to_string());
                What::Permissions(asked)
            }
            "item/tool/requestUserInput" => {
                let list = params["questions"].as_array().cloned().unwrap_or_default();
                // What is secret must not go through us.
                if list.iter().any(|q| q["isSecret"] == true) {
                    return vec![Heard::Send(result(id, json!({"answers": {}})))];
                }
                let form = Form::new(&key, call, "", list.iter().map(question).collect());
                return self.ask_next(key, id.clone(), form, What::Input);
            }
            "mcpServer/elicitation/request" => {
                let fields = elicitation(&params["requestedSchema"]);
                let (Some(fields), true) = (fields, params["mode"] == "form") else {
                    let answer = json!({"action": "cancel", "content": null});
                    return vec![Heard::Send(result(id, answer))];
                };
                let server = plain(params["serverName"].as_str().unwrap_or("An MCP server"));
                let message = plain(params["message"].as_str().unwrap_or(""));
                let form = Form::new(&key, call, &format!("{server}: {message}"), fields);
                return self.ask_next(key, id.clone(), form, What::Elicitation);
            }
            other => return vec![Heard::Send(refuse(id, other))],
        };
        let id = id.clone();
        self.asked.insert(key, Asked { id, what });
        vec![Heard::Ask(wanted)]
    }

    fn ask_next(
        &mut self,
        key: String,
        id: Value,
        form: Form,
        kind: fn(Form) -> What,
    ) -> Vec<Heard> {
        if let Some(ask) = form.next() {
            let what = kind(form);
            self.asked.insert(key, Asked { id, what });
            return vec![ask];
        }
        let answer = match kind(form) {
            What::Input(form) => {
                let answers = form.got.into_iter().map(|(k, v)| {
                    let all = match v {
                        Value::Array(all) => all,
                        one => vec![one],
                    };
                    (k, json!({"answers": all}))
                });
                json!({"answers": answers.collect::<serde_json::Map<_, _>>()})
            }
            What::Elicitation(form) => json!({"action": "accept", "content": form.got}),
            _ => json!({}),
        };
        vec![Heard::Send(result(&id, answer))]
    }
}

fn question(q: &Value) -> Field {
    let text = |k: &str| q[k].as_str().unwrap_or("").to_string();
    let options = q["options"].as_array().into_iter().flatten();
    let options = options.filter_map(|o| {
        Some(Choice {
            label: o["label"].as_str()?.into(),
            about: o["description"].as_str().unwrap_or("").into(),
        })
    });
    let choices: Vec<Choice> = options.collect();
    Field {
        key: text("id"),
        question: text("question"),
        values: choices.iter().map(|c| json!(c.label)).collect(),
        typed: choices.is_empty() || q["isOther"] == true,
        choices,
        required: true,
        ..Field::default()
    }
}

#[async_trait]
impl Talk for Codex {
    async fn begin(&mut self, line: &mut Calls<'_>) -> Result<bool, Trouble> {
        let about =
            json!({"name": "rewind", "title": "Rewind", "version": env!("CARGO_PKG_VERSION")});
        let hello = line.ask("initialize", json!({"clientInfo": about})).await?;
        hello.map_err(|f| {
            Trouble::Failed(format!("Codex does not answer as it should: {}", f.text()))
        })?;
        line.tell(&notice("initialized", json!({}))).await?;
        // Whether somebody is signed in is all we look at.
        if let Ok(account) = line
            .ask("account/read", json!({"refreshToken": false}))
            .await?
            && account["account"].is_null()
            && account["requiresOpenaiAuth"] == true
        {
            return Err(self.setup.not_signed_in());
        }
        let old = match &self.setup.start {
            Start::New => None,
            Start::Resume { session } => Some((
                "thread/resume",
                json!({"threadId": session, "excludeTurns": true}),
            )),
            Start::Fork { session, until } => {
                let mut params = json!({"threadId": session, "excludeTurns": true});
                if let Some(turn) = until {
                    params["lastTurnId"] = turn.as_str().into();
                }
                Some(("thread/fork", params))
            }
        };
        let mut knows = false;
        if let Some((method, params)) = old
            && let Ok(answer) = line.ask(method, params).await?
        {
            self.thread = answer["thread"]["id"].as_str().unwrap_or("").into();
            knows = !self.thread.is_empty();
        }
        if !knows {
            let mut params = json!({
                "cwd": self.setup.project,
                "approvalPolicy": "on-request",
                "serviceName": "rewind",
            });
            if let Some(model) = &self.setup.model {
                params["model"] = model.as_str().into();
            }
            let answer = line.ask("thread/start", params).await?;
            let answer = answer.map_err(|f| {
                Trouble::Failed(format!("Codex cannot begin a conversation: {}", f.text()))
            })?;
            self.thread = answer["thread"]["id"].as_str().unwrap_or("").into();
            if self.thread.is_empty() {
                return Err(Trouble::Failed(
                    "Codex began a conversation but gave it no name. It may be too old, or too new, for Rewind."
                        .into(),
                ));
            }
        }
        self.next = line.next;
        Ok(knows)
    }

    fn prompt(&mut self, text: &str, files: &[Attached]) -> Vec<Heard> {
        let mut out = vec![];
        let mut input = vec![json!({"type": "text", "text": text})];
        for file in files {
            if file.is_picture() {
                let url = format!("data:{};base64,{}", file.mime, file.data);
                input.push(json!({"type": "image", "url": url}));
            } else {
                out.push(Heard::Note(format!(
                    "Codex cannot look at {}, so it was left out.",
                    file.name
                )));
            }
        }
        // Rewind's sandbox is around all of it, and another inside would not start. With `restricted` it still asks
        // before it uses the network.
        let network = if self.setup.free {
            "enabled"
        } else {
            "restricted"
        };
        let mut params = json!({
            "threadId": self.thread,
            "input": input,
            "cwd": self.setup.project,
            "approvalPolicy": "on-request",
            "sandboxPolicy": {"type": "externalSandbox", "networkAccess": network},
        });
        for (key, value) in [("model", &self.setup.model), ("effort", &self.setup.effort)] {
            if let Some(value) = value {
                params[key] = value.as_str().into();
            }
        }
        self.turn = None;
        let (id, send) = self.call("turn/start", params);
        self.begun = Some(id);
        out.push(send);
        out
    }

    fn hear(&mut self, mut message: Value) -> Vec<Heard> {
        let method = message["method"].as_str().map(String::from);
        let id = message.get("id").filter(|i| !i.is_null()).cloned();
        match (method, id) {
            (Some(method), Some(id)) => self.requested(&id, &method, &message["params"]),
            (Some(method), None) => self.notified(&method, &message["params"]),
            (None, Some(id)) => {
                let Some(id) = id.as_u64() else {
                    return vec![];
                };
                let failed = !message["error"].is_null();
                if let Some(text) = self.steers.remove(&id) {
                    return match failed {
                        true => vec![Heard::Unheard(text)],
                        false => vec![],
                    };
                }
                if self.begun != Some(id) {
                    return vec![];
                }
                if failed {
                    self.begun = None;
                    let error = message["error"].take();
                    return vec![Heard::Over(Over::Failed(self.failed(&error)))];
                }
                let turn = message["result"]["turn"]["id"].as_str().map(String::from);
                self.turn = turn.or(self.turn.take());
                vec![]
            }
            _ => vec![],
        }
    }

    fn answer(&mut self, key: &str, answer: Answer) -> Vec<Heard> {
        let Some(Asked { id, what }) = self.asked.remove(key) else {
            return vec![];
        };
        match what {
            What::Decision => {
                let decision = match answer {
                    Answer::Yes | Answer::Said(_) => "accept",
                    Answer::Always => "acceptForSession",
                    Answer::No => "decline",
                };
                vec![Heard::Send(result(&id, json!({"decision": decision})))]
            }
            What::Permissions(asked) => {
                let answer = match answer {
                    Answer::No => json!({"permissions": {}}),
                    Answer::Always => json!({"permissions": asked, "scope": "session"}),
                    _ => json!({"permissions": asked, "scope": "turn"}),
                };
                vec![Heard::Send(result(&id, answer))]
            }
            What::Input(mut form) => match form.take(answer) {
                true => self.ask_next(key.into(), id, form, What::Input),
                false => vec![Heard::Send(result(&id, json!({"answers": {}})))],
            },
            What::Elicitation(mut form) => match form.take(answer) {
                true => self.ask_next(key.into(), id, form, What::Elicitation),
                false => {
                    let answer = json!({"action": "decline", "content": null});
                    vec![Heard::Send(result(&id, answer))]
                }
            },
        }
    }

    fn drop_question(&mut self, key: &str) -> Vec<Heard> {
        match self.asked.get(key).map(|a| &a.what) {
            Some(What::Decision) => {
                let id = self.asked.remove(key).map(|a| a.id).unwrap_or_default();
                vec![Heard::Send(result(&id, json!({"decision": "cancel"})))]
            }
            _ => self.answer(key, Answer::No),
        }
    }

    fn steer(&mut self, text: &str) -> Vec<Heard> {
        let Some(turn) = self.turn.clone().filter(|_| self.begun.is_some()) else {
            return vec![Heard::Unheard(text.into())];
        };
        let input = json!([{"type": "text", "text": text}]);
        let params = json!({"threadId": self.thread, "input": input, "expectedTurnId": turn});
        let (id, send) = self.call("turn/steer", params);
        self.steers.insert(id, text.into());
        vec![send]
    }

    fn cancel(&mut self) -> Vec<Heard> {
        let Some(turn) = self.turn.clone() else {
            return vec![];
        };
        let params = json!({"threadId": self.thread, "turnId": turn});
        vec![self.call("turn/interrupt", params).1]
    }

    fn mark(&self, whole: bool) -> Option<Mark> {
        (!self.thread.is_empty()).then(|| Mark {
            program: self.setup.found.program.id.clone(),
            session: self.thread.clone(),
            turn: self.turn.clone(),
            whole,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codex() -> Codex {
        let mut codex = Codex::new(test_setup("codex"));
        codex.thread = "t".into();
        codex.prompt("x", &[]);
        codex.hear(json!({"id": 1, "result": {"turn": {"id": "u"}}}));
        codex
    }

    fn ask(method: &str, mut params: Value) -> Value {
        params["threadId"] = "t".into();
        json!({"id": 9, "method": method, "params": params})
    }

    fn sent(heard: &[Heard]) -> &Value {
        match heard {
            [Heard::Send(message)] => &message["result"],
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_sandbox_is_ours_and_the_network_is_asked_for() {
        let mut codex = Codex::new(test_setup("codex"));
        let heard = codex.prompt("x", &[]);
        let Heard::Send(message) = &heard[0] else {
            panic!("{heard:?}")
        };
        let policy = &message["params"]["sandboxPolicy"];
        assert_eq!(
            policy,
            &json!({"type": "externalSandbox", "networkAccess": "restricted"})
        );
    }

    #[test]
    fn network_rights_and_decisions() {
        let mut codex = codex();
        let network = json!({"itemId": "i", "networkApprovalContext": {"host": "example.com", "protocol": "https"}, "availableDecisions": ["accept", "decline"]});
        let heard = codex.hear(ask("item/commandExecution/requestApproval", network));
        assert!(
            matches!(&heard[..], [Heard::Ask(w)] if w.kind == Some(Kind::Network) && w.detail == "example.com" && w.always.is_none())
        );
        assert_eq!(
            sent(&codex.drop_question("9")),
            &json!({"decision": "cancel"})
        );
        let rights = json!({"network": {"enabled": true}});
        let params = json!({"itemId": "i", "permissions": rights, "cwd": "/"});
        codex.hear(ask("item/permissions/requestApproval", params.clone()));
        assert_eq!(
            sent(&codex.answer("9", Answer::Yes)),
            &json!({"permissions": rights, "scope": "turn"})
        );
        codex.hear(ask("item/permissions/requestApproval", params));
        assert_eq!(
            sent(&codex.answer("9", Answer::No)),
            &json!({"permissions": {}})
        );
    }

    #[test]
    fn secrets_do_not_go_through_us() {
        let mut codex = codex();
        let questions =
            json!([{"id": "k", "header": "h", "question": "Your token?", "isSecret": true}]);
        let heard = codex.hear(ask(
            "item/tool/requestUserInput",
            json!({"itemId": "i", "questions": questions}),
        ));
        assert_eq!(sent(&heard), &json!({"answers": {}}));
        let url = json!({"serverName": "x", "mode": "url", "url": "https://x", "message": "m"});
        assert_eq!(
            sent(&codex.hear(ask("mcpServer/elicitation/request", url)))["action"],
            "cancel"
        );
    }

    #[test]
    fn a_change_is_asked_about_with_its_files() {
        let mut codex = codex();
        let item = json!({"type": "fileChange", "id": "i", "status": "inProgress", "changes": [{"path": "/work/app/a", "diff": ""}]});
        codex.hear(json!({"method": "item/started", "params": {"threadId": "t", "item": item}}));
        let heard = codex.hear(ask(
            "item/fileChange/requestApproval",
            json!({"itemId": "i"}),
        ));
        assert!(matches!(&heard[..], [Heard::Ask(w)] if w.paths == ["a"] && w.detail == "a"));
        let resolved = json!({"method": "serverRequest/resolved", "params": {"threadId": "t", "requestId": 9}});
        assert_eq!(codex.hear(resolved), [Heard::Unask("9".into())]);
        assert_eq!(codex.answer("9", Answer::Yes), []);
    }

    #[test]
    fn steering_that_is_refused_comes_back() {
        let mut codex = codex();
        assert!(
            matches!(&codex.steer("tabs")[..], [Heard::Send(m)] if m["params"]["expectedTurnId"] == "u")
        );
        assert_eq!(
            codex.hear(json!({"id": 2, "error": {"code": -32600, "message": "no"}})),
            [Heard::Unheard("tabs".into())]
        );
        codex.steer("late");
        let end = json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}});
        assert_eq!(
            codex.hear(end),
            [Heard::Unheard("late".into()), Heard::Over(Over::Done)]
        );
        assert_eq!(codex.steer("later"), [Heard::Unheard("later".into())]);
    }

    #[test]
    fn retries_and_failures() {
        let mut codex = codex();
        let error = |retry: bool| json!({"method": "error", "params": {"threadId": "t", "willRetry": retry, "error": {"message": "502"}}});
        assert!(matches!(&codex.hear(error(true))[..], [Heard::Wait { .. }]));
        assert_eq!(codex.hear(error(false)), [], "the end of the turn says it");
        let failed = json!({"id": "u", "status": "failed", "error": {"message": "x", "codexErrorInfo": "unauthorized"}});
        let heard = codex
            .hear(json!({"method": "turn/completed", "params": {"threadId": "t", "turn": failed}}));
        assert!(
            matches!(&heard[..], [Heard::Over(Over::Failed(Trouble::SignIn(t)))] if t.contains("codex login"))
        );
    }
}
