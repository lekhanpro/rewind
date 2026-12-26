//! Claude Code as it documents itself for programs: `claude -p` with JSON lines on both sides, and an MCP tool that
//! answers its permission prompts (code.claude.com/docs/en/headless and cli-reference).
//!
//! It runs unmodified and signed in by the user, with nothing of its account passing through Rewind: we neither read its
//! files nor see its tokens, and start no request of our own.

use crate::form::{Field, Form};
use crate::look;
use crate::news::{Answer, Choice, Cost, Kind, Trouble};
use crate::past::Mark;
use crate::talk::*;
use crate::wire::plain;
use async_trait::async_trait;
use rw_core::{Todo, TodoState, ToolCall, Usage};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// As long as Claude Code allows. People take their time.
const PATIENCE_MS: u64 = 100_000_000;
pub const TOOL: &str = "mcp__rewind__ask";

pub struct Claude {
    setup: Setup,
    session: String,
    up: bool,
    /// The names of our messages in this turn that have no result yet.
    sent: HashSet<String>,
    /// Messages whose text came piece by piece already.
    streamed: HashSet<String>,
    message: Option<String>,
    /// Of each message, what it used so far.
    used: HashMap<String, Usage>,
    context: u64,
    /// Calls of the conversation itself.
    calls: HashSet<String>,
    /// Those of its helpers.
    nested: HashSet<String>,
    /// Questions about calls we have not heard of. The two connections have no common order, and what came before the
    /// call must be saved before it is allowed.
    early: Vec<(String, Value, Value)>,
    tasks: Vec<(String, Todo)>,
    /// Calls that make a task, with its text.
    making: HashMap<String, String>,
    asked: HashMap<String, Asked>,
    /// A failure it reported as a message, and whether it is about signing in.
    error: Option<(String, bool)>,
}

struct Asked {
    id: Value,
    /// Set for a question, with the input it came with.
    form: Option<(Form, Value)>,
}

/// The part of Rewind that Claude Code starts as an MCP server. It only carries lines from one pipe to another, so it
/// needs nothing but a shell.
pub fn server(to_it: &Path, from_it: &Path) -> Value {
    let script = r#"cat "$1" & p=$!; cat > "$2"; kill $p"#;
    json!({"mcpServers": {"rewind": {
        "type": "stdio",
        "command": "/bin/sh",
        "args": ["-c", script, "rewind", to_it, from_it],
        "timeout": PATIENCE_MS,
    }}})
}

impl Claude {
    pub fn new(setup: Setup) -> Self {
        Claude {
            setup,
            session: String::new(),
            up: false,
            sent: HashSet::new(),
            streamed: HashSet::new(),
            message: None,
            used: HashMap::new(),
            context: 0,
            calls: HashSet::new(),
            nested: HashSet::new(),
            early: vec![],
            tasks: vec![],
            making: HashMap::new(),
            asked: HashMap::new(),
            error: None,
        }
    }

    fn say(&mut self, content: Value) -> Heard {
        let id = unique();
        self.sent.insert(id.clone());
        Heard::Send(json!({
            "type": "user",
            "uuid": id,
            "message": {"role": "user", "content": content},
            "parent_tool_use_id": null,
        }))
    }

    /// Counts what is new about the message `id`.
    fn usage(&mut self, id: &str, usage: &Value, main: bool) -> Option<Heard> {
        let count = |k: &str| usage[k].as_u64().unwrap_or(0);
        let cached = count("cache_read_input_tokens");
        let input = count("input_tokens") + cached + count("cache_creation_input_tokens");
        let before = self.used.entry(id.into()).or_default();
        // The end of a message repeats only some of it, and later copies may know less.
        let now = Usage {
            input: input.max(before.input),
            output: count("output_tokens").max(before.output),
            cached: cached.max(before.cached),
        };
        let more = Usage {
            input: now.input - before.input,
            output: now.output - before.output,
            cached: now.cached - before.cached,
        };
        *before = now;
        if main {
            self.context = now.input + now.output;
        }
        (more != Usage::default()).then_some(Heard::Usage(more))
    }

    fn stream(&mut self, event: &Value) -> Vec<Heard> {
        let mut out = vec![];
        match event["type"].as_str().unwrap_or("") {
            "message_start" => {
                let message = &event["message"];
                let id = message["id"].as_str().unwrap_or("").to_string();
                out.extend(self.usage(&id, &message["usage"], true));
                self.message = Some(id);
                out.push(Heard::Break);
            }
            "content_block_start" if event["content_block"]["type"] == "text" => {
                out.push(Heard::Break);
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                let text = |k: &str| delta[k].as_str().unwrap_or("").to_string();
                match delta["type"].as_str() {
                    Some("text_delta") => {
                        self.streamed.extend(self.message.clone());
                        out.push(Heard::Text(text("text")));
                    }
                    Some("thinking_delta") => out.push(Heard::Thinking(text("thinking"))),
                    _ => {}
                }
            }
            "message_delta" => {
                if let Some(id) = self.message.clone() {
                    out.extend(self.usage(&id, &event["usage"], true));
                }
            }
            _ => {}
        }
        out
    }

    fn assistant(&mut self, message: &Value) -> Vec<Heard> {
        let body = &message["message"];
        let id = body["id"].as_str().unwrap_or("").to_string();
        let parent = message["parent_tool_use_id"].as_str();
        let mut out: Vec<Heard> = self
            .usage(&id, &body["usage"], parent.is_none())
            .into_iter()
            .collect();
        if let Some(error) = message["error"].as_str() {
            let sign_in = matches!(error, "authentication_failed" | "oauth_org_not_allowed");
            let text = plain(&blocks(&body["content"]));
            self.error = Some((text, sign_in));
            return out;
        }
        let content = body["content"].as_array().into_iter().flatten();
        for block in content {
            match (block["type"].as_str().unwrap_or(""), parent) {
                ("text", None) if !self.streamed.contains(&id) => {
                    let text = block["text"].as_str().unwrap_or("").to_string();
                    out.extend([Heard::Break, Heard::Text(text)]);
                }
                ("thinking", None) if !self.streamed.contains(&id) => {
                    let text = block["thinking"].as_str().unwrap_or("").to_string();
                    if !text.is_empty() && self.message.as_deref() != Some(&id) {
                        out.push(Heard::Thinking(text));
                    }
                }
                ("tool_use", None) => out.extend(self.tool(block)),
                // What its helpers do shows below the call that started them.
                ("tool_use", Some(parent)) => {
                    self.nested.extend(block["id"].as_str().map(String::from));
                    if !self.calls.contains(parent) {
                        continue;
                    }
                    let name = block["name"].as_str().unwrap_or("tool");
                    let look = look::claude(name, &block["input"], &self.setup.project);
                    let what = ["command", "path", "pattern", "url", "title"];
                    let what = what.iter().find_map(|k| look.args[*k].as_str());
                    let what = what.unwrap_or("").lines().next().unwrap_or("");
                    out.push(Heard::Output {
                        id: parent.into(),
                        text: format!("{} {what}\n", look.name),
                    });
                }
                _ => {}
            }
        }
        out
    }

    fn tool(&mut self, block: &Value) -> Vec<Heard> {
        let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str()) else {
            return vec![];
        };
        let input = &block["input"];
        self.calls.insert(id.into());
        let mut out = vec![];
        match name {
            "TodoWrite" => out.push(Heard::Todos(todos(&input["todos"], "content"))),
            "TaskCreate" => {
                let text = input["subject"].as_str().unwrap_or("").to_string();
                self.making.insert(id.into(), text);
            }
            "TaskUpdate" => {
                let task = input["taskId"].as_str().unwrap_or("").to_string();
                if input["status"] == "deleted" {
                    self.tasks.retain(|(id, _)| *id != task);
                } else if let Some((_, todo)) = self.tasks.iter_mut().find(|t| t.0 == task) {
                    if let Some(status) = input["status"].as_str() {
                        todo.state = todo_state(status);
                    }
                    if let Some(text) = input["subject"].as_str() {
                        todo.text = text.into();
                    }
                }
                out.push(self.all_tasks());
            }
            _ => {}
        }
        let look = look::claude(name, input, &self.setup.project);
        let call = ToolCall {
            id: id.into(),
            name: look.name,
            args: look.args,
        };
        out.push(Heard::Call {
            call,
            edits: look.edits,
        });
        out
    }

    fn all_tasks(&self) -> Heard {
        Heard::Todos(self.tasks.iter().map(|t| t.1.clone()).collect())
    }

    fn user(&mut self, message: &Value) -> Vec<Heard> {
        if !message["parent_tool_use_id"].is_null() {
            return vec![];
        }
        let mut out = vec![];
        let content = message["message"]["content"]
            .as_array()
            .into_iter()
            .flatten();
        for block in content.filter(|b| b["type"] == "tool_result") {
            let Some(id) = block["tool_use_id"].as_str() else {
                continue;
            };
            let ok = block["is_error"] != true;
            if let Some(text) = self.making.remove(id)
                && let Some(task) = message["tool_use_result"]["task"]["id"].as_str()
                && ok
            {
                let state = TodoState::Open;
                self.tasks.push((task.into(), Todo { text, state }));
                out.push(self.all_tasks());
            }
            out.push(Heard::Done {
                id: id.into(),
                ok,
                output: blocks(&block["content"]),
            });
        }
        out
    }

    fn system(&mut self, message: &Value) -> Vec<Heard> {
        self.up = true;
        match message["subtype"].as_str().unwrap_or("") {
            "init" => {
                if let Some(id) = message["session_id"].as_str() {
                    self.session = id.into();
                }
                let servers = message["mcp_servers"].as_array().into_iter().flatten();
                let ours = servers.filter(|s| s["name"] == "rewind");
                let broken = ours.into_iter().any(|s| s["status"] == "failed");
                match broken {
                    true => vec![Heard::Note(
                        "Claude Code cannot reach Rewind to ask for permission, so it will be told no whenever it has to \
                         ask."
                            .into(),
                    )],
                    false => vec![],
                }
            }
            "api_retry" => {
                let delay = message["retry_delay_ms"].as_u64().unwrap_or(0);
                let why = match message["error"].as_str().unwrap_or("unknown") {
                    "rate_limit" => "the limit of your account is reached for now".into(),
                    "overloaded" => "its servers are overloaded".into(),
                    "server_error" => "its server has a problem".into(),
                    other => other.replace('_', " "),
                };
                vec![Heard::Wait {
                    seconds: seconds(delay),
                    reason: format!("Claude Code tries again: {why}"),
                }]
            }
            "compact_boundary" => vec![Heard::Note(
                "Claude Code has summed up the older parts of the conversation for its model."
                    .into(),
            )],
            _ => vec![],
        }
    }

    fn result(&mut self, message: &Value) -> Vec<Heard> {
        if let Some(id) = message["session_id"].as_str() {
            self.session = id.into();
        }
        // Work in the background can start a turn of its own, which has a result, too.
        let one = message["user_message_uuid"].as_str();
        let all = message["user_message_uuids"]
            .as_array()
            .into_iter()
            .flatten();
        let about: Vec<&str> = all.filter_map(Value::as_str).chain(one).collect();
        let ours = about.is_empty() || about.iter().any(|id| self.sent.contains(*id));
        for id in about {
            self.sent.remove(id);
        }
        let mut out = vec![];
        if let Some(amount) = message["total_cost_usd"].as_f64().filter(|a| *a > 0.0) {
            let unit = "USD".into();
            out.push(Heard::Cost(Cost { amount, unit }));
        }
        let models = message["modelUsage"].as_object().into_iter().flatten();
        let limit = models
            .filter_map(|(_, m)| m["contextWindow"].as_u64())
            .max();
        if let Some(limit) = limit
            && self.context > 0
        {
            let used = self.context;
            out.push(Heard::Context { used, limit });
        }
        let waiting = message["queued_turn_count"].as_u64().unwrap_or(0) > 0;
        if !ours || waiting {
            return out;
        }
        self.sent.clear();
        self.calls.clear();
        self.nested.clear();
        let error = self.error.take();
        let errors = message["errors"].as_array().into_iter().flatten();
        let errors: Vec<String> = errors.filter_map(Value::as_str).map(plain).collect();
        let subtype = message["subtype"].as_str().unwrap_or("success");
        let bad = message["is_error"] == true || subtype != "success";
        let over = match subtype {
            _ if !bad => match message["stop_reason"].as_str() {
                Some("max_tokens") => Over::Unfinished(
                    "Claude Code hit the limit for the length of an answer. Ask it to go on."
                        .into(),
                ),
                Some("refusal") => Over::Unfinished("The model refused to go on with this.".into()),
                _ => Over::Done,
            },
            "error_max_turns" => Over::Unfinished(
                "Claude Code hit its limit of turns. Say \"go on\" to continue.".into(),
            ),
            "error_max_budget_usd" => {
                Over::Unfinished("Claude Code reached the budget that is set for it.".into())
            }
            _ => {
                let text = message["result"].as_str().map(plain).unwrap_or_default();
                let texts = [
                    error.as_ref().map(|e| e.0.clone()).unwrap_or_default(),
                    text,
                    errors.join(" "),
                ];
                let text = texts.into_iter().find(|t| !t.trim().is_empty());
                let text = text.unwrap_or_else(|| "it gave no reason".into());
                let sign_in = error.is_some_and(|e| e.1)
                    || message["api_error_status"] == 401
                    || text.contains("/login");
                Over::Failed(match sign_in {
                    true => self.setup.not_signed_in(),
                    false => Trouble::Failed(format!("Claude Code stopped: {}", text.trim())),
                })
            }
        };
        out.push(Heard::Over(over));
        out
    }

    /// The tool that Claude Code calls to have a permission answered.
    fn permission(&mut self, id: &Value, args: &Value) -> Vec<Heard> {
        let name = args["tool_name"].as_str().unwrap_or("a tool");
        let input = &args["input"];
        let call = args["tool_use_id"].as_str().map(String::from);
        let key = id.to_string();
        if name == "AskUserQuestion" {
            let list = input["questions"].as_array().cloned().unwrap_or_default();
            let form = Form::new(&key, call, "", list.iter().map(question).collect());
            return self.ask_next(key, id.clone(), form, input.clone());
        }
        let look = look::claude(name, input, &self.setup.project);
        let text = |k: &str| input[k].as_str().unwrap_or("").to_string();
        let path = ["file_path", "path", "notebook_path"];
        let path = path.iter().find_map(|k| input[*k].as_str());
        let (kind, question, detail) = match name {
            "Bash" => (
                Kind::Command,
                "Claude Code wants to run a command".into(),
                text("command"),
            ),
            "Edit" | "Write" | "NotebookEdit" => (
                Kind::Edit,
                "Claude Code wants to change a file".into(),
                look.args["path"].as_str().unwrap_or("").into(),
            ),
            "Read" | "Glob" | "Grep" => (
                Kind::Read,
                "Claude Code wants to read outside the project".into(),
                path.unwrap_or("").into(),
            ),
            "WebFetch" => (
                Kind::Network,
                "Claude Code wants to open an address".into(),
                text("url"),
            ),
            "WebSearch" => (
                Kind::Network,
                "Claude Code wants to search the web".into(),
                text("query"),
            ),
            "ExitPlanMode" => (
                Kind::Other,
                "Claude Code has a plan and wants to begin".into(),
                text("plan"),
            ),
            other => (
                Kind::Other,
                format!("Claude Code wants to use {other}"),
                look::cut(&input.to_string(), 4000),
            ),
        };
        let wanted = Wanted {
            key: key.clone(),
            call,
            kind: Some(kind),
            question,
            detail,
            paths: path.map(String::from).into_iter().collect(),
            ..Wanted::default()
        };
        let id = id.clone();
        self.asked.insert(key, Asked { id, form: None });
        vec![Heard::Ask(wanted)]
    }

    fn ask_next(&mut self, key: String, id: Value, form: Form, input: Value) -> Vec<Heard> {
        match form.next() {
            Some(ask) => {
                let form = Some((form, input));
                self.asked.insert(key, Asked { id, form });
                vec![ask]
            }
            None => {
                let answers = form.got;
                let input = json!({"questions": input["questions"], "answers": answers});
                vec![allow(&id, Some(input))]
            }
        }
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
        key: text("question"),
        question: text("question"),
        values: choices.iter().map(|c| json!(c.label)).collect(),
        choices,
        several: q["multiSelect"] == true,
        typed: true,
        required: true,
        ..Field::default()
    }
}

/// One text block that holds JSON, and nothing else.
fn decision(id: &Value, decision: Value) -> Heard {
    let block = json!({"type": "text", "text": decision.to_string()});
    Heard::Tell(result(id, json!({"content": [block]})))
}

fn allow(id: &Value, input: Option<Value>) -> Heard {
    let mut answer = json!({"behavior": "allow"});
    if let Some(input) = input {
        answer["updatedInput"] = input;
    }
    decision(id, answer)
}

#[async_trait]
impl Talk for Claude {
    fn args(&self) -> Vec<String> {
        let mut out = vec![];
        let mut add = |flag: &str, value: &str| out.extend([flag.to_string(), value.to_string()]);
        add("--permission-prompt-tool", TOOL);
        match &self.setup.start {
            Start::Resume { session } | Start::Fork { session, .. } => add("--resume", session),
            Start::New => {}
        }
        if let Some(model) = &self.setup.model {
            add("--model", model);
        }
        if let Some(effort) = &self.setup.effort {
            add("--effort", effort);
        }
        if matches!(self.setup.start, Start::Fork { .. }) {
            out.push("--fork-session".into());
        }
        out
    }

    /// It says nothing before the first prompt.
    async fn begin(&mut self, _line: &mut Calls<'_>) -> Result<bool, Trouble> {
        if let Start::Resume { session } = &self.setup.start {
            self.session = session.clone();
        }
        Ok(self.setup.start != Start::New)
    }

    fn is_up(&self) -> bool {
        self.up
    }

    fn prompt(&mut self, text: &str, files: &[Attached]) -> Vec<Heard> {
        let mut content = vec![];
        for file in files {
            let kind = if file.is_picture() {
                "image"
            } else {
                "document"
            };
            let source = json!({"type": "base64", "media_type": file.mime, "data": file.data});
            content.push(json!({"type": kind, "source": source}));
        }
        content.push(json!({"type": "text", "text": text}));
        self.sent.clear();
        self.error = None;
        vec![self.say(content.into())]
    }

    fn hear(&mut self, message: Value) -> Vec<Heard> {
        let mut out = match message["type"].as_str().unwrap_or("") {
            "system" => self.system(&message),
            "stream_event" if message["parent_tool_use_id"].is_null() => {
                self.stream(&message["event"])
            }
            "assistant" => self.assistant(&message),
            "user" => self.user(&message),
            "result" => {
                self.up = true;
                self.result(&message)
            }
            _ => vec![],
        };
        let known = |c: &str| self.calls.contains(c) || self.nested.contains(c);
        let (now, later) = std::mem::take(&mut self.early)
            .into_iter()
            .partition::<Vec<_>, _>(|(call, ..)| known(call));
        self.early = later;
        for (_, id, args) in now {
            out.extend(self.permission(&id, &args));
        }
        out
    }

    fn holds_back(&self) -> bool {
        !self.early.is_empty()
    }

    fn let_go(&mut self) -> Vec<Heard> {
        let early = std::mem::take(&mut self.early).into_iter();
        early
            .flat_map(|(_, id, args)| self.permission(&id, &args))
            .collect()
    }

    fn desk(&mut self, message: Value) -> Vec<Heard> {
        let Some(id) = message.get("id").filter(|i| !i.is_null()) else {
            if message["method"] == "notifications/cancelled" {
                let request = &message["params"]["requestId"];
                let key = request.to_string();
                self.asked.remove(&key);
                self.early.retain(|early| early.1 != *request);
                return vec![Heard::Unask(key)];
            }
            return vec![];
        };
        let params = &message["params"];
        match message["method"].as_str().unwrap_or("") {
            "initialize" => {
                let version = params["protocolVersion"].as_str().unwrap_or("2025-06-18");
                let answer = json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "rewind", "version": env!("CARGO_PKG_VERSION")},
                });
                vec![Heard::Tell(result(id, answer))]
            }
            "ping" => vec![Heard::Tell(result(id, json!({})))],
            "tools/list" => {
                let tool = json!({
                    "name": "ask",
                    "description": "Claude Code itself calls this to ask the user for permission. Never call it.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "tool_name": {"type": "string"},
                            "input": {"type": "object"},
                            "tool_use_id": {"type": "string"},
                        },
                        "required": ["tool_name", "input"],
                    },
                });
                vec![Heard::Tell(result(id, json!({"tools": [tool]})))]
            }
            "tools/call" if params["name"] == "ask" => {
                let args = &params["arguments"];
                match args["tool_use_id"].as_str() {
                    Some(call) if !self.calls.contains(call) && !self.nested.contains(call) => {
                        self.early.push((call.into(), id.clone(), args.clone()));
                        vec![]
                    }
                    _ => self.permission(id, args),
                }
            }
            "" => vec![],
            other => vec![Heard::Tell(refuse(id, other))],
        }
    }

    fn answer(&mut self, key: &str, answer: Answer) -> Vec<Heard> {
        let Some(Asked { id, form }) = self.asked.remove(key) else {
            return vec![];
        };
        let deny = |why: &str| decision(&id, json!({"behavior": "deny", "message": why}));
        match form {
            Some((mut form, input)) => match form.take(answer) {
                true => self.ask_next(key.into(), id, form, input),
                false => vec![deny(
                    "The user did not answer. Go on with what seems best and say what you assumed.",
                )],
            },
            None if answer == Answer::No => vec![deny("The user said no.")],
            None => vec![allow(&id, None)],
        }
    }

    fn steer(&mut self, text: &str) -> Vec<Heard> {
        vec![self.say(json!([{"type": "text", "text": text}]))]
    }

    fn cancel(&mut self) -> Vec<Heard> {
        let mut out = vec![];
        for (_, id, _) in std::mem::take(&mut self.early) {
            out.push(decision(
                &id,
                json!({"behavior": "deny", "message": "The user stopped this."}),
            ));
        }
        out.push(Heard::Send(json!({
            "type": "control_request",
            "request_id": unique(),
            "request": {"subtype": "interrupt"},
        })));
        out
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

#[cfg(test)]
mod tests {
    use super::*;

    fn claude() -> Claude {
        Claude::new(test_setup("claude"))
    }

    fn used(id: &str, name: &str, input: Value) -> Value {
        let block = json!({"type": "tool_use", "id": id, "name": name, "input": input});
        json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [block]}})
    }

    fn ask(id: u64, call: Option<&str>, name: &str, input: Value) -> Value {
        let mut args = json!({"tool_name": name, "input": input});
        if let Some(call) = call {
            args["tool_use_id"] = call.into();
        }
        request(id, "tools/call", json!({"name": "ask", "arguments": args}))
    }

    fn told(heard: &[Heard]) -> Value {
        match heard {
            [Heard::Tell(m)] => {
                let text = m["result"]["content"][0]["text"].as_str().unwrap();
                serde_json::from_str(text).unwrap()
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_command_line_is_as_documented() {
        let mut setup = test_setup("claude");
        setup.model = Some("opus".into());
        setup.start = Start::Fork {
            session: "abc".into(),
            until: None,
        };
        let line = Claude::new(setup).args().join(" ");
        assert_eq!(
            line,
            "--permission-prompt-tool mcp__rewind__ask --resume abc --model opus --fork-session"
        );
    }

    #[test]
    fn a_question_waits_for_the_call_it_is_about() {
        let mut claude = claude();
        let input = json!({"command": "ls"});
        assert_eq!(claude.desk(ask(1, Some("t1"), "Bash", input.clone())), []);
        assert!(claude.holds_back());
        let heard = claude.hear(used("t1", "Bash", input.clone()));
        assert!(matches!(&heard[..], [Heard::Call { .. }, Heard::Ask(w)] if w.detail == "ls"));
        assert!(!claude.holds_back());
        assert_eq!(
            told(&claude.answer("1", Answer::Yes)),
            json!({"behavior": "allow"})
        );
        // One that is never announced is asked all the same.
        claude.desk(ask(2, Some("t2"), "Bash", input.clone()));
        assert!(matches!(&claude.let_go()[..], [Heard::Ask(_)]));
        assert_eq!(told(&claude.answer("2", Answer::No))["behavior"], "deny");
        assert!(
            matches!(&claude.desk(ask(3, None, "WebFetch", json!({"url": "http://x"})))[..], [Heard::Ask(w)] if w.detail == "http://x")
        );
        claude.desk(ask(4, Some("t4"), "Bash", input));
        assert_eq!(
            claude.cancel().len(),
            2,
            "the one held back is answered, too"
        );
    }

    #[test]
    fn several_questions_are_asked_one_by_one() {
        let mut claude = claude();
        let option = |l: &str| json!({"label": l, "description": "about"});
        let questions = json!([
            {"question": "One?", "options": [option("a"), option("b")], "multiSelect": true},
            {"question": "Two?", "options": [option("c")]},
        ]);
        let heard = claude.desk(ask(
            1,
            None,
            "AskUserQuestion",
            json!({"questions": questions}),
        ));
        assert!(matches!(&heard[..], [Heard::Ask(w)] if w.question == "One?" && w.several));
        let said = |w: &[&str]| Answer::Said(w.iter().map(|w| w.to_string()).collect());
        let heard = claude.answer("1", said(&["a", "b"]));
        assert!(matches!(&heard[..], [Heard::Ask(w)] if w.question == "Two?" && !w.several));
        let answer = told(&claude.answer("1", said(&["my own"])));
        assert_eq!(
            answer["updatedInput"]["answers"],
            json!({"One?": ["a", "b"], "Two?": "my own"})
        );
        assert_eq!(answer["updatedInput"]["questions"], questions);
    }

    #[test]
    fn its_own_task_list_becomes_ours() {
        let mut claude = claude();
        claude.hear(used(
            "t1",
            "TaskCreate",
            json!({"subject": "Look", "description": ""}),
        ));
        let block = json!({"type": "tool_result", "tool_use_id": "t1", "content": "ok"});
        let heard = claude.hear(json!({
            "type": "user", "parent_tool_use_id": null, "message": {"content": [block]},
            "tool_use_result": {"task": {"id": "7", "subject": "Look"}},
        }));
        assert!(
            matches!(&heard[0], Heard::Todos(t) if t[0].text == "Look" && t[0].state == TodoState::Open)
        );
        let heard = claude.hear(used(
            "t2",
            "TaskUpdate",
            json!({"taskId": "7", "status": "completed"}),
        ));
        assert!(matches!(&heard[0], Heard::Todos(t) if t[0].state == TodoState::Done));
        let heard = claude.hear(used(
            "t3",
            "TaskUpdate",
            json!({"taskId": "7", "status": "deleted"}),
        ));
        assert_eq!(heard[0], Heard::Todos(vec![]));
    }

    #[test]
    fn helpers_show_below_their_call_and_tokens_count_once() {
        let mut claude = claude();
        claude.hear(used(
            "t1",
            "Agent",
            json!({"description": "look", "prompt": "p"}),
        ));
        let block = json!({"type": "tool_use", "id": "n1", "name": "Read", "input": {"file_path": "/work/app/a.rs"}});
        let usage = json!({"input_tokens": 10, "cache_read_input_tokens": 5, "output_tokens": 2});
        let nested = json!({"type": "assistant", "parent_tool_use_id": "t1", "message": {"id": "h", "content": [block], "usage": usage}});
        let heard = claude.hear(nested.clone());
        let used = Usage {
            input: 15,
            output: 2,
            cached: 5,
        };
        assert_eq!(
            heard,
            [
                Heard::Usage(used),
                Heard::Output {
                    id: "t1".into(),
                    text: "read a.rs\n".into()
                }
            ]
        );
        assert_eq!(
            claude.hear(nested).len(),
            1,
            "the same message, not counted twice"
        );
        // The permission of a helper's call does not wait.
        assert_eq!(
            claude
                .desk(ask(1, Some("n1"), "Read", json!({"file_path": "/x"})))
                .len(),
            1
        );
    }

    #[test]
    fn how_a_turn_ends() {
        let end = |more: Value| {
            let mut claude = claude();
            claude.prompt("x", &[]);
            let mut message = json!({"type": "result", "subtype": "success", "is_error": false, "session_id": "s"});
            for (k, v) in more.as_object().unwrap() {
                message[k] = v.clone();
            }
            claude.hear(message).pop()
        };
        assert_eq!(end(json!({})), Some(Heard::Over(Over::Done)));
        assert_eq!(end(json!({"user_message_uuid": "of another"})), None);
        assert_eq!(end(json!({"queued_turn_count": 1})), None);
        assert!(matches!(
            end(json!({"subtype": "error_max_turns", "is_error": true})),
            Some(Heard::Over(Over::Unfinished(_)))
        ));
        assert!(matches!(
            end(json!({"is_error": true, "api_error_status": 401})),
            Some(Heard::Over(Over::Failed(Trouble::SignIn(_))))
        ));
        let limit = end(json!({"is_error": true, "result": "You've hit your limit"}));
        assert!(
            matches!(limit, Some(Heard::Over(Over::Failed(Trouble::Failed(t)))) if t.contains("hit your limit"))
        );
    }
}
