//! A strict client. Everything the agent sends must fit the published schema, without a single field the schema does not
//! know, and must make sense at that moment.

use rw_acp::Host;
use rw_core::CancellationToken;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::io::{
    AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf,
};
use tokio::task::JoinHandle;

const PATIENCE: Duration = Duration::from_secs(60);

static SCHEMA: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(include_str!("../schema/v1.json")).unwrap());
static VALIDATORS: LazyLock<Mutex<HashMap<String, Arc<jsonschema::Validator>>>> =
    LazyLock::new(Default::default);

/// Checks `value` against a type of the schema.
fn check(of: &str, value: &Value) {
    let validator = {
        let mut all = VALIDATORS.lock().unwrap();
        let make = || {
            let schema = json!({"$schema": SCHEMA["$schema"], "$ref": format!("#/$defs/{of}"), "$defs": SCHEMA["$defs"]});
            Arc::new(jsonschema::validator_for(&schema).unwrap())
        };
        all.entry(of.into()).or_insert_with(make).clone()
    };
    if let Err(e) = validator.validate(value) {
        panic!("not a {of}: {e} at {}\n{value:#}", e.instance_path());
    }
    known(&[&json!({"$ref": format!("#/$defs/{of}")})], value, of);
}

fn resolve(schema: &Value) -> &Value {
    match schema["$ref"].as_str() {
        Some(r) => &SCHEMA["$defs"][r.trim_start_matches("#/$defs/")],
        None => schema,
    }
}

/// The schema lets unknown fields pass, so that the protocol can grow. A test must not.
fn known(schemas: &[&Value], value: &Value, at: &str) {
    fn collect<'a>(
        schema: &'a Value,
        value: &Value,
        fields: &mut HashMap<&'a str, Vec<&'a Value>>,
        items: &mut Vec<&'a Value>,
    ) {
        let schema = resolve(schema);
        for (name, s) in schema["properties"].as_object().into_iter().flatten() {
            fields.entry(name).or_default().push(s);
        }
        if schema["items"].is_object() {
            items.push(&schema["items"]);
        }
        for s in schema["allOf"].as_array().into_iter().flatten() {
            collect(s, value, fields, items);
        }
        for s in ["oneOf", "anyOf"]
            .iter()
            .filter_map(|k| schema[*k].as_array())
            .flatten()
        {
            let mut consts = resolve(s)["properties"].as_object().into_iter().flatten();
            if consts.all(|(k, p)| p.get("const").is_none_or(|c| *c == value[k])) {
                collect(s, value, fields, items);
            }
        }
    }
    let (mut fields, mut items) = (HashMap::new(), vec![]);
    for s in schemas {
        collect(s, value, &mut fields, &mut items);
    }
    match value {
        Value::Object(map) if !fields.is_empty() => {
            for (k, v) in map {
                let of = fields.get(k.as_str());
                known(
                    of.unwrap_or_else(|| {
                        panic!("the schema knows no field {k:?} in {at}: {value:#}")
                    }),
                    v,
                    k,
                );
            }
        }
        Value::Array(list) if !items.is_empty() => list.iter().for_each(|v| known(&items, v, at)),
        _ => {}
    }
}

/// The type of what `method` takes or gives back.
fn type_of(method: &str, ending: &str, side: &str) -> Option<&'static str> {
    let defs = SCHEMA["$defs"].as_object().unwrap();
    let fits = |d: &Value| d["x-method"] == method && d["x-side"] == side;
    defs.iter()
        .find(|(n, d)| n.ends_with(ending) && fits(d))
        .map(|(n, _)| n.as_str())
}

pub struct Client {
    write: Option<WriteHalf<DuplexStream>>,
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    pub serving: JoinHandle<anyhow::Result<()>>,
    /// As a signal would.
    pub stop: CancellationToken,
    caps: Value,
    next: u64,
    /// Requests without an answer: the method, and the session.
    asked: HashMap<u64, (String, String)>,
    answers: HashMap<u64, Result<Value, Value>>,
    /// Sessions that are open, true once they are announced to us.
    sessions: HashSet<String>,
    /// What to answer to the next questions: an option, "cancel" for none, or "wait" to leave it open.
    pub choices: VecDeque<&'static str>,
    pub questions: Vec<Value>,
    open_questions: Vec<Value>,
    /// Requests the agent has taken back.
    pub taken_back: Vec<Value>,
    /// Text in the editor that is not what is on disk.
    pub buffers: BTreeMap<String, String>,
    pub reads: Vec<String>,
    pub writes: Vec<(String, String)>,
    /// Since the last prompt.
    pub updates: Vec<Value>,
    /// Every tool call as it is now.
    pub tools: BTreeMap<String, Value>,
    order: Vec<String>,
}

pub fn all() -> Value {
    json!({
        "fs": {"readTextFile": true, "writeTextFile": true}, "terminal": true, "plan": {},
        "session": {"notices": {}, "compaction": {}, "configOptions": {"boolean": {}}},
        "subagents": {}, "elicitation": {"form": {}},
    })
}

impl Client {
    pub fn raw(host: impl Host) -> Self {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (input, output) = tokio::io::split(theirs);
        let (read, write) = tokio::io::split(ours);
        let stop = CancellationToken::new();
        Self {
            write: Some(write),
            lines: BufReader::new(read).lines(),
            serving: tokio::spawn(rw_acp::serve(Arc::new(host), input, output, stop.clone())),
            stop,
            caps: json!({}),
            next: 0,
            asked: HashMap::new(),
            answers: HashMap::new(),
            sessions: HashSet::new(),
            choices: VecDeque::new(),
            questions: vec![],
            open_questions: vec![],
            taken_back: vec![],
            buffers: BTreeMap::new(),
            reads: vec![],
            writes: vec![],
            updates: vec![],
            tools: BTreeMap::new(),
            order: vec![],
        }
    }

    pub async fn new(host: impl Host, caps: Value) -> Self {
        let mut me = Self::raw(host);
        me.caps = caps.clone();
        let info = json!({"name": "strict", "version": "1"});
        let asked = json!({"protocolVersion": 1, "clientCapabilities": caps, "clientInfo": info});
        let answer = me.call("initialize", asked).await.unwrap();
        assert_eq!(answer["protocolVersion"], 1);
        me
    }

    pub async fn write(&mut self, text: &str) {
        self.write
            .as_mut()
            .unwrap()
            .write_all(format!("{text}\n").as_bytes())
            .await
            .unwrap();
    }

    pub async fn write_part(&mut self, text: &str) {
        self.write
            .as_mut()
            .unwrap()
            .write_all(text.as_bytes())
            .await
            .unwrap();
    }

    /// For a request that is written by hand.
    pub fn expect(&mut self, id: u64, method: &str) {
        self.asked.insert(id, (method.into(), String::new()));
    }

    pub async fn note(&mut self, method: &str, params: Value) {
        self.write(&json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string())
            .await
    }

    /// Sends a request. Our own requests have to be right as well.
    pub async fn ask(&mut self, method: &str, params: Value) -> u64 {
        if let Some(of) = type_of(method, "Request", "agent") {
            check(of, &params);
        }
        self.ask_wrong(method, params).await
    }

    pub async fn ask_wrong(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        let session = params["sessionId"].as_str().unwrap_or("").to_string();
        if matches!(method, "session/load" | "session/resume") {
            self.sessions.insert(session.clone());
        }
        self.asked.insert(self.next, (method.into(), session));
        let message =
            json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params});
        self.write(&message.to_string()).await;
        self.next
    }

    pub async fn answer(&mut self, id: u64) -> Result<Value, Value> {
        loop {
            if let Some(answer) = self.answers.remove(&id) {
                return answer;
            }
            self.step().await;
        }
    }

    pub async fn call(&mut self, method: &str, params: Value) -> Result<Value, Value> {
        let id = self.ask(method, params).await;
        self.answer(id).await
    }

    /// The code of the error that must come. The request may be against the schema.
    pub async fn ask_and_fail(&mut self, method: &str, params: Value) -> i64 {
        let id = self.ask_wrong(method, params).await;
        self.answer(id).await.unwrap_err()["code"].as_i64().unwrap()
    }

    /// Reads messages until `done`.
    pub async fn until(&mut self, mut done: impl FnMut(&Self) -> bool) {
        while !done(self) {
            self.step().await;
        }
    }

    /// The next line, None at the end.
    pub async fn line(&mut self) -> Option<Value> {
        let line = tokio::time::timeout(PATIENCE, self.lines.next_line()).await;
        let line = line.unwrap_or_else(|_| {
            panic!(
                "nothing comes any more; the last was {:#?}",
                self.updates.last()
            )
        });
        let line = line.unwrap()?;
        let message: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(message["jsonrpc"], "2.0");
        Some(message)
    }

    async fn step(&mut self) {
        let message = self.line().await.expect("the agent has gone");
        let id = message.get("id").cloned();
        match (message["method"].as_str(), id) {
            (Some(method), Some(id)) => self.requested(method, id, &message["params"]).await,
            (Some("session/update"), None) => self.updated(&message["params"]),
            (Some("$/cancel_request"), None) => {
                check("CancelRequestNotification", &message["params"]);
                let id = message["params"]["requestId"].clone();
                assert!(self.open_questions.contains(&id), "{id} is not open");
                self.open_questions.retain(|q| *q != id);
                self.taken_back.push(id);
            }
            (Some(other), None) => panic!("what is {other}?"),
            (None, id) => {
                let id = id
                    .and_then(|i| i.as_u64())
                    .unwrap_or_else(|| panic!("an answer to nothing: {message}"));
                self.answered(id, message);
            }
        }
    }

    fn answered(&mut self, id: u64, mut message: Value) {
        let (method, session) = self
            .asked
            .remove(&id)
            .unwrap_or_else(|| panic!("{id} was not asked, or is answered twice"));
        if message.get("error").is_some() {
            check("Error", &message["error"]);
            assert!(message.get("result").is_none());
            self.answers.insert(id, Err(message["error"].take()));
            return;
        }
        let result = message["result"].take();
        if let Some(of) = type_of(&method, "Response", "agent") {
            check(of, &result);
        }
        match method.as_str() {
            "session/new" => {
                let fresh = self
                    .sessions
                    .insert(result["sessionId"].as_str().unwrap().into());
                assert!(fresh, "a session id was used twice");
            }
            "session/close" => drop(self.sessions.remove(&session)),
            "session/prompt" => {
                for (id, t) in &self.tools {
                    let status = t["status"].as_str().unwrap_or("pending");
                    assert!(
                        matches!(status, "completed" | "failed"),
                        "{id} is {status} after the turn: {t:#}"
                    );
                }
                assert!(self.open_questions.is_empty(), "a question is left open");
            }
            _ => {}
        }
        self.options(&result);
        self.answers.insert(id, Ok(result));
    }

    fn options(&self, holder: &Value) {
        for o in holder["configOptions"].as_array().into_iter().flatten() {
            let values: Vec<_> = o["options"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| &v["value"])
                .collect();
            assert!(values.contains(&&o["currentValue"]), "{o:#}");
            let distinct: HashSet<_> = values.iter().map(|v| v.to_string()).collect();
            assert_eq!(distinct.len(), values.len(), "{o:#}");
        }
    }

    async fn requested(&mut self, method: &str, id: Value, params: &Value) {
        let of =
            type_of(method, "Request", "client").unwrap_or_else(|| panic!("what is {method}?"));
        check(of, params);
        assert!(
            self.sessions
                .contains(params["sessionId"].as_str().unwrap()),
            "{method} for an unknown session"
        );
        let path = params["path"].as_str().unwrap_or("").to_string();
        let result = match method {
            "session/request_permission" => {
                let working = self.asked.values().any(|a| a.0 == "session/prompt");
                assert!(working, "a question outside of a turn");
                self.questions.push(params.clone());
                self.merge(&params["toolCall"]);
                let choice = self
                    .choices
                    .pop_front()
                    .unwrap_or_else(|| panic!("not expected: {params:#}"));
                if choice == "wait" {
                    self.open_questions.push(id);
                    return;
                }
                let offered = params["options"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|o| o["optionId"] == choice);
                assert!(
                    offered || choice == "cancel",
                    "{choice} is not offered: {params:#}"
                );
                Ok(match choice {
                    "cancel" => json!({"outcome": {"outcome": "cancelled"}}),
                    _ => json!({"outcome": {"outcome": "selected", "optionId": choice}}),
                })
            }
            "fs/read_text_file" => {
                assert_eq!(self.caps["fs"]["readTextFile"], true);
                assert!(Path::new(&path).is_absolute());
                self.reads.push(path.clone());
                let text = self
                    .buffers
                    .get(&path)
                    .cloned()
                    .or_else(|| std::fs::read_to_string(&path).ok());
                text.map(|t| json!({ "content": t }))
                    .ok_or(json!({"code": -32002, "message": "Resource not found"}))
            }
            "fs/write_text_file" => {
                assert_eq!(self.caps["fs"]["writeTextFile"], true);
                let text = params["content"].as_str().unwrap().to_string();
                std::fs::write(&path, &text).unwrap();
                self.buffers.remove(&path);
                self.writes.push((path, text));
                Ok(json!({}))
            }
            other => panic!("{other} was not offered"),
        };
        let mut message = json!({"jsonrpc": "2.0", "id": id});
        match result {
            Ok(r) => message["result"] = r,
            Err(e) => message["error"] = e,
        }
        self.write(&message.to_string()).await;
    }

    fn updated(&mut self, params: &Value) {
        check("SessionNotification", params);
        let session = params["sessionId"].as_str().unwrap();
        assert!(
            self.sessions.contains(session),
            "an update for the session {session}, which is not open"
        );
        let update = &params["update"];
        let kind = update["sessionUpdate"].as_str().unwrap();
        let needs = match kind {
            "notice" => Some(&self.caps["session"]["notices"]),
            "compaction_update" | "compaction_summary_chunk" => {
                Some(&self.caps["session"]["compaction"])
            }
            "plan_update" | "plan_removed" => Some(&self.caps["plan"]),
            "subagent_update" | "session_message" | "session_message_chunk" => {
                Some(&self.caps["subagents"])
            }
            _ => None,
        };
        assert!(
            needs.is_none_or(|n| n.is_object()),
            "{kind} was not offered"
        );
        match kind {
            "tool_call" => {
                let id = update["toolCallId"].as_str().unwrap().to_string();
                assert!(!self.tools.contains_key(&id), "two calls with the id {id}");
                self.merge(update);
            }
            "tool_call_update" => {
                let id = update["toolCallId"].as_str().unwrap();
                assert!(
                    self.tools.contains_key(id),
                    "an update for {id}, which nobody knows"
                );
                self.merge(update);
            }
            "config_option_update" => self.options(update),
            _ => {}
        }
        self.updates.push(update.clone());
    }

    fn merge(&mut self, call: &Value) {
        let id = call["toolCallId"].as_str().unwrap();
        for place in call["locations"]
            .as_array()
            .into_iter()
            .chain(call["content"].as_array())
            .flatten()
        {
            if let Some(path) = place["path"].as_str() {
                assert!(Path::new(path).is_absolute(), "{path}");
            }
        }
        if !self.tools.contains_key(id) {
            assert!(
                call["title"].is_string(),
                "a new call without a title: {call:#}"
            );
            self.order.push(id.into());
        }
        let now = self.tools.entry(id.into()).or_insert_with(|| json!({}));
        for (k, v) in call.as_object().unwrap() {
            now[k] = v.clone();
        }
    }

    // ------------------------------------------------------------ in words

    pub async fn open(&mut self, project: &Path) -> String {
        let answer = self
            .call("session/new", json!({"cwd": project, "mcpServers": []}))
            .await
            .unwrap();
        answer["sessionId"].as_str().unwrap().into()
    }

    /// Sends a prompt and returns why the turn ended.
    pub async fn prompt(&mut self, session: &str, text: &str) -> String {
        self.try_prompt(session, text)
            .await
            .unwrap_or_else(|e| panic!("{e}"))
    }

    pub async fn try_prompt(&mut self, session: &str, text: &str) -> Result<String, String> {
        self.updates.clear();
        let params = json!({"sessionId": session, "prompt": [{"type": "text", "text": text}]});
        match self.call("session/prompt", params).await {
            Ok(r) => Ok(r["stopReason"].as_str().unwrap().into()),
            Err(e) => Err(e["message"].as_str().unwrap().into()),
        }
    }

    /// The updates of one kind since the last prompt.
    pub fn of(&self, kind: &str) -> Vec<&Value> {
        self.updates
            .iter()
            .filter(|u| u["sessionUpdate"] == kind)
            .collect()
    }

    pub fn text_of(&self, kind: &str) -> String {
        self.of(kind)
            .iter()
            .filter_map(|u| u["content"]["text"].as_str())
            .collect()
    }

    pub fn said(&self) -> String {
        self.text_of("agent_message_chunk")
    }

    /// The newest tool call with this in its title.
    pub fn tool(&self, title: &str) -> &Value {
        let fits = |id: &&String| self.tools[*id]["title"].as_str().unwrap().contains(title);
        let found = self.order.iter().rev().find(fits);
        let titles = || {
            self.tools
                .values()
                .map(|t| t["title"].to_string())
                .collect::<Vec<_>>()
        };
        &self.tools[found.unwrap_or_else(|| panic!("no {title:?} among {:?}", titles()))]
    }

    /// Ends the connection and waits until everything is put away.
    pub async fn end(mut self) {
        self.hang_up().await;
        while self.line().await.is_some() {}
        self.serving.await.unwrap().unwrap();
    }

    /// Closes our side for writing.
    pub async fn hang_up(&mut self) {
        self.write.take().unwrap().shutdown().await.unwrap();
    }
}

pub fn text(tool: &Value) -> String {
    let all = tool["content"].as_array().into_iter().flatten();
    all.filter_map(|c| c["content"]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Path within `project`, old and new text of every diff.
pub fn diffs(tool: &Value, project: &Path) -> Vec<(String, Option<String>, String)> {
    let all = tool["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["type"] == "diff");
    all.map(|d| {
        let path = Path::new(d["path"].as_str().unwrap())
            .strip_prefix(project)
            .unwrap();
        (
            path.to_str().unwrap().into(),
            d["oldText"].as_str().map(String::from),
            d["newText"].as_str().unwrap().into(),
        )
    })
    .collect()
}
