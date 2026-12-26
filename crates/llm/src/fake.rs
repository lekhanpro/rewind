//! A server that behaves like the real ones, so that everything can be tried without a key, the network or a bill.
//! It serves any `Provider`, such as the demo or a recorded session, over all three wire formats, and can be slow,
//! busy, or break off in the middle.
//!
//! From the command line, see `cargo run -p rw-llm --example fake -- --help`. In a test:
//!
//! ```
//! # async fn test() -> anyhow::Result<()> {
//! use rw_llm::{fake::{Fake, Options}, scripted};
//! let options = Options { faults: vec!["1=429:1".parse()?], ..Options::default() };
//! let server = Fake::start(scripted::demo_at(scripted::Pace::Instant), options).await?;
//! // OPENAI_BASE_URL=<server.url()> and the model "local/demo" lead a program here.
//! assert!(server.url().ends_with("/v1"));
//! # Ok(()) }
//! ```
//!
//! It refuses what real servers refuse: a call without a result, a result without a call, blank text for Claude.

use crate::{
    args_object,
    scripted::{Scripted, Turn, pieces},
};
use anyhow::{Context, anyhow, bail};
use rw_core::{
    CancellationToken, Delta, Media, Message, Provider, Reply, Request, Step, ToolCall, ToolSpec,
    Tree,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    str::FromStr,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    task::JoinHandle,
};

/// Something that goes wrong with one request.
#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// "Too many requests", with this many seconds to wait.
    Limit(u64),
    /// An error with this status.
    Status(u16),
    /// The connection breaks after about this many letters of text.
    Cut(usize),
    /// Says nothing for ever after a good start.
    Stall,
    /// Takes this many seconds to begin.
    Slow(u64),
}

/// A fault and the request that it is for, counted from 1. Written as "3=429:20", "4=cut:100", "5=500", "6=stall" or
/// "7=slow:5".
#[derive(Clone, Debug, PartialEq)]
pub struct Planned(pub usize, pub Fault);

impl FromStr for Planned {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        let read = || {
            let (n, what) = text.split_once('=')?;
            let (what, number) = what.split_once(':').unwrap_or((what, ""));
            let number = number.parse::<u64>().ok();
            let fault = match what {
                "429" => Fault::Limit(number.unwrap_or(1)),
                "cut" => Fault::Cut(number? as usize),
                "slow" => Fault::Slow(number?),
                "stall" => Fault::Stall,
                status => Fault::Status(status.parse().ok().filter(|s| (400..600).contains(s))?),
            };
            Some(Self(n.trim().parse().ok().filter(|n| *n > 0)?, fault))
        };
        read().with_context(|| {
            format!("\"{text}\" is not a fault; write one like 3=429:20, 4=cut:100, 5=500, 6=stall or 7=slow:5")
        })
    }
}

/// How the model writes its tool calls in chat completions.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Calls {
    /// The way the format has it.
    #[default]
    Proper,
    /// As text, like open models on a server that does not know their format.
    Hermes,
    QwenCoder,
    Llama,
    DeepSeek,
}

impl FromStr for Calls {
    type Err = anyhow::Error;

    fn from_str(text: &str) -> anyhow::Result<Self> {
        Ok(match text {
            "proper" => Self::Proper,
            "hermes" => Self::Hermes,
            "qwen" => Self::QwenCoder,
            "llama" => Self::Llama,
            "deepseek" => Self::DeepSeek,
            _ => {
                bail!("unknown style \"{text}\"; there are: proper, hermes, qwen, llama, deepseek")
            }
        })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Options {
    /// 0 takes any free port.
    pub port: u16,
    pub faults: Vec<Planned>,
    pub calls: Calls,
    /// Behave like Ollama that gives its models this much context.
    pub ollama_context: Option<u64>,
    /// Refuse requests with more than this many tokens, at four bytes each.
    pub context: Option<usize>,
    /// Refuse requests without this key.
    pub key: Option<String>,
    /// More models in its list, each with its dollars for a million tokens sent and received.
    pub prices: Vec<(String, [f64; 2])>,
}

/// A request that came in.
#[derive(Clone, Debug)]
pub struct Seen {
    /// Such as "/v1/messages".
    pub path: String,
    pub body: Value,
}

/// Stops when dropped.
pub struct Fake {
    state: Arc<State>,
    port: u16,
    task: JoinHandle<()>,
}

struct State {
    model: Arc<dyn Provider>,
    options: Options,
    seen: Mutex<Vec<Seen>>,
    /// What was left to say when a reply was cut off.
    rest: Mutex<Option<Turn>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fake {
    /// Listens on this machine only.
    pub async fn start(model: Arc<dyn Provider>, options: Options) -> anyhow::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", options.port))
            .await
            .with_context(|| format!("cannot listen on port {}", options.port))?;
        let port = listener.local_addr()?.port();
        let state = Arc::new(State {
            model,
            options,
            seen: Mutex::default(),
            rest: Mutex::default(),
        });
        let shared = state.clone();
        let task = tokio::spawn(async move {
            // Dropped with the task, and with it every connection.
            let mut open = tokio::task::JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                let state = shared.clone();
                open.spawn(async move {
                    // A client that goes away is not a problem.
                    let _ = serve(socket, &state).await;
                });
                while open.try_join_next().is_some() {}
            }
        });
        Ok(Self { state, port, task })
    }

    /// For OPENAI_BASE_URL. ANTHROPIC_BASE_URL works with it too.
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    /// Every request for a reply so far.
    pub fn seen(&self) -> Vec<Seen> {
        lock(&self.state.seen).clone()
    }
}

/// A model that says these turns one after the other, whatever it is asked, and "Done." after the last.
pub fn replay(turns: Vec<Turn>) -> Scripted {
    Scripted::new(move |req| {
        let said = req.messages.iter();
        let said = said.filter(|m| matches!(m, Message::Assistant { .. }));
        turns
            .get(said.count())
            .cloned()
            .unwrap_or_else(|| Turn::say("Done."))
    })
}

/// Reads turns from a JSON list such as `[{"text": "Hi", "calls": [{"name": "ls", "args": {"path": "."}}]}]`, or from
/// the `steps.jsonl` of a Rewind session, of which it takes the line that ends with the last step.
pub fn read_session(text: &str) -> anyhow::Result<Vec<Turn>> {
    if text.trim_start().starts_with('[') {
        let list: Vec<Value> = serde_json::from_str(text)?;
        return list.iter().map(read_turn).collect();
    }
    let lines = text.lines().filter(|l| !l.trim().is_empty());
    let steps: Result<Vec<Step>, _> = lines.map(serde_json::from_str).collect();
    let tree = Tree {
        steps: steps.context("neither a JSON list of turns nor the steps of a session")?,
    };
    let last = tree.steps.last().context("the session is empty")?.id;
    let turn = |m: Message| match m {
        Message::Assistant { text, calls, .. } => Some(Turn {
            text,
            calls: calls.into_iter().map(|c| (c.name, c.args)).collect(),
            ..Turn::default()
        }),
        _ => None,
    };
    Ok(tree
        .conversation(last)
        .into_iter()
        .filter_map(turn)
        .collect())
}

fn read_turn(v: &Value) -> anyhow::Result<Turn> {
    let known = ["thinking", "text", "calls", "error"];
    let fields = v.as_object().context("a turn must be an object")?;
    if let Some(odd) = fields.keys().find(|k| !known.contains(&k.as_str())) {
        bail!(
            "a turn has no field \"{odd}\"; there are: {}",
            known.join(", ")
        );
    }
    let text = |key: &str| v[key].as_str().unwrap_or_default().to_string();
    let call = |c: &Value| {
        let name = c["name"].as_str().context("a call needs a name")?;
        Ok((
            name.to_string(),
            args_object(c.get("args").unwrap_or(&json!({}))),
        ))
    };
    Ok(Turn {
        thinking: text("thinking"),
        text: text("text"),
        calls: v["calls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(call)
            .collect::<anyhow::Result<_>>()?,
        error: v["error"].as_str().map(str::to_string),
    })
}

// ---------------------------------------------------------------- HTTP

struct Incoming {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

/// The next request on a connection. None when it is closed.
async fn receive(socket: &mut TcpStream, left: &mut Vec<u8>) -> anyhow::Result<Option<Incoming>> {
    let mut more =
        async |left: &mut Vec<u8>| -> anyhow::Result<bool> { Ok(socket.read_buf(left).await? > 0) };
    let end = loop {
        if let Some(at) = left.windows(4).position(|w| w == b"\r\n\r\n") {
            break at;
        }
        if left.len() > 1 << 20 {
            bail!("endless headers");
        }
        if !more(left).await? {
            return Ok(None);
        }
    };
    let head = String::from_utf8_lossy(&left[..end]).into_owned();
    left.drain(..end + 4);
    let mut lines = head.lines();
    let mut first = lines.next().unwrap_or_default().split(' ');
    let mut next = || first.next().unwrap_or_default().to_string();
    let (method, path) = (next(), next());
    let headers: Vec<_> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.to_lowercase(), v.trim().to_string()))
        .collect();
    let header = |name: &str| headers.iter().find(|h| h.0 == name).map(|h| h.1.as_str());
    if header("transfer-encoding").is_some() {
        bail!("this server needs a content-length");
    }
    let length = header("content-length").map_or(Ok(0), str::parse::<usize>)?;
    while left.len() < length {
        if !more(left).await? {
            return Ok(None);
        }
    }
    let body = left.drain(..length).collect();
    Ok(Some(Incoming {
        method,
        path,
        headers,
        body,
    }))
}

async fn answer(
    socket: &mut TcpStream,
    status: u16,
    extra: &str,
    body: &Value,
) -> anyhow::Result<()> {
    let body = body.to_string();
    let head = format!(
        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}\r\n",
        body.len()
    );
    socket.write_all((head + &body).as_bytes()).await?;
    Ok(())
}

async fn serve(mut socket: TcpStream, state: &State) -> anyhow::Result<()> {
    socket.set_nodelay(true)?;
    let mut left = vec![];
    while let Some(got) = receive(&mut socket, &mut left).await? {
        let path = got.path.split('?').next().unwrap_or_default();
        let wire = match (got.method.as_str(), path) {
            ("POST", "/v1/chat/completions") => Wire::Chat,
            ("POST", "/v1/responses") => Wire::Responses,
            ("POST", "/v1/messages") => Wire::Anthropic,
            (_, other) => {
                let (status, body) = state.other(other);
                answer(&mut socket, status, "", &body).await?;
                continue;
            }
        };
        let refuse = |status, message: &str| (status, wire.error(status, message));
        let given = got
            .headers
            .iter()
            .filter(|h| h.0 == "authorization" || h.0 == "x-api-key");
        let mut given = given.map(|h| h.1.trim_start_matches("Bearer ").to_string());
        if let Some(key) = &state.options.key
            && !given.any(|g| g == *key)
        {
            let (status, body) = refuse(401, "wrong or missing API key");
            answer(&mut socket, status, "", &body).await?;
            continue;
        }
        let Ok(body) = serde_json::from_slice::<Value>(&got.body) else {
            let (status, body) = refuse(400, "the body is not JSON");
            answer(&mut socket, status, "", &body).await?;
            continue;
        };
        let number = {
            let mut seen = lock(&state.seen);
            seen.push(Seen {
                path: path.into(),
                body: body.clone(),
            });
            seen.len()
        };
        let fault = state.options.faults.iter().find(|f| f.0 == number);
        let fault = fault.map(|f| f.1.clone());
        let trouble = match fault {
            Some(Fault::Limit(seconds)) => {
                let (status, body) = refuse(429, "Rate limit reached, please slow down.");
                Some((status, format!("retry-after: {seconds}\r\n"), body))
            }
            Some(Fault::Status(status)) => {
                let (status, body) = refuse(status, "This error was asked for.");
                Some((status, String::new(), body))
            }
            _ => match state.options.context {
                Some(most) if got.body.len() / 4 > most => {
                    let message = format!(
                        "This model's maximum context length is {most} tokens. However, your messages resulted in {} \
                         tokens.",
                        got.body.len() / 4
                    );
                    let (status, body) = refuse(400, &message);
                    Some((status, String::new(), body))
                }
                _ => None,
            },
        };
        if let Some((status, extra, body)) = trouble {
            answer(&mut socket, status, &extra, &body).await?;
            continue;
        }
        let request = match wire.read(&body).and_then(|r| checked(r, wire)) {
            Ok(request) => request,
            Err(e) => {
                let (status, body) = refuse(400, &format!("{e:#}"));
                answer(&mut socket, status, "", &body).await?;
                continue;
            }
        };
        if let Some(Fault::Slow(seconds)) = fault {
            tokio::time::sleep(Duration::from_secs(seconds)).await;
        }
        let stream = Stream {
            wire,
            name: body["model"].as_str().unwrap_or("fake").into(),
            calls: state.options.calls,
            ollama: state.options.ollama_context.is_some(),
            usage: body["stream_options"]["include_usage"] == true,
            open: None,
            index: 0,
            items: vec![],
        };
        if !play(&mut socket, state, request, stream, fault).await? {
            return Ok(());
        }
    }
    Ok(())
}

impl State {
    /// Everything but replies.
    fn other(&self, path: &str) -> (u16, Value) {
        let context = self.options.ollama_context;
        let name = self.model.name();
        match (path, context) {
            ("/v1/models", _) => {
                let mut model = json!({"id": name, "object": "model", "owned_by": "rewind"});
                if context.is_none() {
                    model["context_length"] = 200_000.into();
                }
                let more = self.options.prices.iter().map(|(id, [input, output])| {
                    let each = |d: f64| (d / 1e6).to_string();
                    json!({"id": id, "object": "model", "context_length": 200_000,
                        "pricing": {"prompt": each(*input), "completion": each(*output)}})
                });
                let all: Vec<Value> = [model].into_iter().chain(more).collect();
                (200, json!({"object": "list", "data": all}))
            }
            ("/api/show", Some(context)) => (
                200,
                json!({"model_info": {"general.architecture": "fake", "fake.context_length": 262_144},
                    "capabilities": ["completion", "tools", "vision"], "serving_context_length": context}),
            ),
            ("/api/ps", Some(context)) => (
                200,
                json!({"models": [{"name": name, "model": name, "context_length": context}]}),
            ),
            _ => (
                404,
                json!({"error": {"message": format!("there is no {path} here")}}),
            ),
        }
    }
}

/// Lets the model answer, and streams that. False when the connection must close.
async fn play(
    socket: &mut TcpStream,
    state: &State,
    request: Request,
    mut stream: Stream,
    fault: Option<Fault>,
) -> anyhow::Result<bool> {
    // After a cut, a client that asks to go on gets the rest.
    let rest = match goes_on(&request) {
        true => lock(&state.rest).take(),
        false => None,
    };
    let model: Arc<dyn Provider> = match rest {
        Some(turn) => Arc::new(Scripted::new(move |_| turn.clone())),
        None => state.model.clone(),
    };
    let head =
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
    socket.write_all(head.as_bytes()).await?;
    let (out, mut deltas) = mpsc::channel(16);
    let cancel = CancellationToken::new();
    let _stop = cancel.clone().drop_guard();
    let reply = tokio::spawn(async move { model.reply(request, out, cancel).await });
    send(socket, &stream.begin()).await?;
    let cut = match fault {
        Some(Fault::Cut(n)) => Some(n),
        _ => None,
    };
    let (mut said, mut rest) = (0, Turn::default());
    while let Some(delta) = deltas.recv().await {
        match delta {
            Delta::Text(text) => {
                if cut.is_some_and(|n| said >= n) {
                    rest.text += &text;
                    continue;
                }
                said += text.chars().count();
                send(socket, &stream.text(&text)).await?;
            }
            Delta::Thinking(text) if said == 0 => send(socket, &stream.thinking(&text)).await?,
            _ => {}
        }
        if fault == Some(Fault::Stall) {
            std::future::pending::<()>().await;
        }
    }
    let reply = reply.await?;
    if cut.is_some() {
        if let Ok(reply) = &reply {
            rest.calls = reply
                .calls
                .iter()
                .map(|c| (c.name.clone(), c.args.clone()))
                .collect();
        }
        // If there is no rest, the model is asked how it goes on.
        *lock(&state.rest) = (!rest.text.is_empty() || !rest.calls.is_empty()).then_some(rest);
        // In the middle of a chunk.
        socket.write_all(b"ff\r\ndata: ").await?;
        return Ok(false);
    }
    match reply {
        Ok(reply) => send(socket, &stream.end(&reply)).await?,
        Err(e) => {
            let error = stream.wire.error(500, &format!("{e:#}"));
            send(socket, &stream.failed(&error)).await?;
        }
    }
    socket.write_all(b"0\r\n\r\n").await?;
    Ok(true)
}

fn goes_on(request: &Request) -> bool {
    match request.messages.last() {
        Some(Message::User { text }) => text.contains("<interrupted>"),
        Some(Message::Assistant { calls, .. }) => calls.is_empty(),
        _ => false,
    }
}

async fn send(socket: &mut TcpStream, text: &str) -> anyhow::Result<()> {
    if !text.is_empty() {
        let chunk = format!("{:x}\r\n{text}\r\n", text.len());
        socket.write_all(chunk.as_bytes()).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------- reading requests

#[derive(Clone, Copy, Debug, PartialEq)]
enum Wire {
    Chat,
    Responses,
    Anthropic,
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

impl Wire {
    fn error(self, status: u16, message: &str) -> Value {
        let kind = match status {
            401 | 403 => "authentication_error",
            429 => "rate_limit_error",
            529 => "overloaded_error",
            500.. => "api_error",
            _ => "invalid_request_error",
        };
        match self {
            Self::Anthropic => {
                json!({"type": "error", "error": {"type": kind, "message": message}})
            }
            _ => json!({"error": {"message": message, "type": kind, "code": null}}),
        }
    }

    fn read(self, body: &Value) -> anyhow::Result<Request> {
        if body["stream"] != true {
            bail!("this server only streams; set \"stream\": true");
        }
        body["model"].as_str().context("model is required")?;
        let mut messages = vec![];
        let mut system = match self {
            Self::Chat => String::new(),
            Self::Responses => string(&body["instructions"]),
            Self::Anthropic => plain(&body["system"]),
        };
        let field = if self == Self::Responses {
            "input"
        } else {
            "messages"
        };
        for item in body[field]
            .as_array()
            .with_context(|| format!("{field} must be a list"))?
        {
            match (item["type"].as_str(), item["role"].as_str()) {
                (Some("reasoning"), _) => {}
                (Some("function_call"), _) => {
                    let call = called(&item["call_id"], &item["name"], &item["arguments"])?;
                    said(&mut messages, "", vec![call]);
                }
                (Some("function_call_output"), _) => {
                    result(&mut messages, &item["call_id"], &item["output"], None);
                }
                (_, Some("system" | "developer")) => system += &plain(&item["content"]),
                (_, Some("tool")) => {
                    result(&mut messages, &item["tool_call_id"], &item["content"], None);
                }
                (_, Some("user")) => user(&mut messages, &item["content"], self)?,
                (_, Some("assistant")) => {
                    let mut calls = vec![];
                    for c in item["tool_calls"].as_array().into_iter().flatten() {
                        let f = &c["function"];
                        calls.push(called(&c["id"], &f["name"], &f["arguments"])?);
                    }
                    let blocks = item["content"].as_array().into_iter().flatten();
                    for b in blocks.filter(|b| b["type"] == "tool_use") {
                        calls.push(called(&b["id"], &b["name"], &b["input"])?);
                    }
                    said(&mut messages, &plain(&item["content"]), calls);
                }
                _ => bail!("unknown message {item}"),
            }
        }
        let tools = body["tools"].as_array().into_iter().flatten().map(|t| {
            let t = t.get("function").unwrap_or(t);
            ToolSpec {
                name: string(&t["name"]),
                description: string(&t["description"]),
                schema: t
                    .get("parameters")
                    .or(t.get("input_schema"))
                    .cloned()
                    .unwrap_or_default(),
            }
        });
        Ok(Request {
            system,
            tools: tools.collect(),
            messages,
            lane: 0,
        })
    }
}

/// The text of a string or a list of parts.
fn plain(content: &Value) -> String {
    match content {
        Value::Array(parts) => parts.iter().map(|p| string(&p["text"])).collect(),
        other => string(other),
    }
}

fn called(id: &Value, name: &Value, args: &Value) -> anyhow::Result<ToolCall> {
    let args = match args {
        Value::String(raw) => serde_json::from_str(raw).unwrap_or_default(),
        args => args.clone(),
    };
    if !args.is_object() {
        bail!("the arguments of {name} are not a JSON object");
    }
    Ok(ToolCall {
        id: string(id),
        name: string(name),
        args,
    })
}

/// Pieces of one turn may come as several items.
fn said(messages: &mut Vec<Message>, more: &str, new: Vec<ToolCall>) {
    if let Some(Message::Assistant { text, calls, .. }) = messages.last_mut() {
        *text += more;
        calls.extend(new);
        return;
    }
    messages.push(Message::Assistant {
        text: more.into(),
        calls: new,
        opaque: None,
    });
}

/// A result, and the pictures in it. Undoes how this crate marks failures where a format has no place for them.
fn result(messages: &mut Vec<Message>, id: &Value, content: &Value, failed: Option<bool>) {
    let text = plain(content);
    let marked = failed
        .is_none()
        .then(|| text.strip_prefix("[failed]\n"))
        .flatten();
    let output = marked.unwrap_or(&text);
    messages.push(Message::Tool {
        call_id: string(id),
        output: if output == "(no output)" {
            String::new()
        } else {
            output.into()
        },
        ok: !failed.unwrap_or(marked.is_some()),
    });
    let files = files(content);
    if !files.is_empty() {
        messages.push(Message::Files { files });
    }
}

fn files(content: &Value) -> Vec<Media> {
    let media = |p: &Value| {
        let url = [
            &p["image_url"]["url"],
            &p["image_url"],
            &p["file_data"],
            &p["file"]["file_data"],
        ];
        let url = url.into_iter().find_map(Value::as_str);
        let mime = url.and_then(|u| Some(u.strip_prefix("data:")?.split_once(';')?.0));
        let mime = mime.or(p["source"]["media_type"].as_str())?;
        let name = [&p["filename"], &p["file"]["filename"], &p["title"]];
        Some(Media {
            name: name
                .into_iter()
                .find_map(Value::as_str)
                .unwrap_or("picture")
                .into(),
            mime: mime.into(),
            path: Default::default(),
        })
    };
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(media)
        .collect()
}

fn user(messages: &mut Vec<Message>, content: &Value, wire: Wire) -> anyhow::Result<()> {
    let blocks = content.as_array().into_iter().flatten();
    let mut other = vec![];
    for block in blocks {
        if block["type"] != "tool_result" {
            other.push(block.clone());
            continue;
        }
        if !other.is_empty() {
            bail!("tool_result blocks must come first in a message");
        }
        result(
            messages,
            &block["tool_use_id"],
            &block["content"],
            Some(block["is_error"] == true),
        );
    }
    let blank = |b: &Value| b["type"] == "text" && string(&b["text"]).trim().is_empty();
    if wire == Wire::Anthropic && other.iter().any(blank) {
        bail!("messages: text content blocks must contain non-whitespace text");
    }
    let content = if content.is_array() {
        if other.is_empty() {
            return Ok(());
        }
        Value::Array(other)
    } else {
        content.clone()
    };
    messages.push(Message::User {
        text: plain(&content),
    });
    let files = files(&content);
    if !files.is_empty() {
        messages.push(Message::Files { files });
    }
    Ok(())
}

/// The rules on calls and results that every provider has.
fn checked(request: Request, wire: Wire) -> anyhow::Result<Request> {
    let mut open: HashSet<&str> = HashSet::new();
    let all = || request.messages.iter();
    if !all().any(|m| matches!(m, Message::User { .. })) {
        bail!("at least one user message is required");
    }
    for message in all() {
        match message {
            Message::Tool { call_id, .. } => {
                if !open.remove(call_id.as_str()) {
                    bail!("there is a result for \"{call_id}\", but no such call right before it");
                }
            }
            Message::Files { .. } => {}
            _ if !open.is_empty() => bail!("no result was sent for the calls {open:?}"),
            Message::Assistant { calls, .. } => {
                for call in calls {
                    if call.id.is_empty() || !open.insert(&call.id) {
                        bail!("the call id \"{}\" is empty or used twice", call.id);
                    }
                }
            }
            Message::User { .. } => {}
        }
    }
    if !open.is_empty() {
        bail!("no result was sent for the calls {open:?}");
    }
    if wire == Wire::Responses
        && all().any(|m| {
            matches!(m, Message::Assistant { calls, .. }
        if calls.iter().any(|c| c.id.len() > 64))
        })
    {
        return Err(anyhow!("call_id is longer than 64 letters"));
    }
    Ok(request)
}

// ---------------------------------------------------------------- writing replies

/// The events of one reply.
struct Stream {
    wire: Wire,
    name: String,
    calls: Calls,
    ollama: bool,
    usage: bool,
    /// The kind and text of the block that is being written.
    open: Option<(&'static str, String)>,
    index: usize,
    items: Vec<Value>,
}

impl Stream {
    fn event(&self, data: &Value) -> String {
        match (self.wire, data["type"].as_str()) {
            (Wire::Chat, _) | (_, None) => format!("data: {data}\n\n"),
            (_, Some(name)) => format!("event: {name}\ndata: {data}\n\n"),
        }
    }

    fn chunk(&self, delta: Value, finish: Value) -> String {
        let mut chunk = json!({"id": "chatcmpl-fake", "object": "chat.completion.chunk", "created": 0,
            "model": self.name, "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]});
        if self.ollama {
            chunk["system_fingerprint"] = "fp_ollama".into();
        }
        self.event(&chunk)
    }

    fn begin(&self) -> String {
        match self.wire {
            Wire::Chat => self.chunk(json!({"role": "assistant", "content": ""}), Value::Null),
            Wire::Responses => {
                self.event(&json!({"type": "response.created", "response": {"id": "resp_fake", "status": "in_progress"}}))
            }
            Wire::Anthropic => {
                let usage = json!({"input_tokens": 1, "output_tokens": 1});
                self.event(&json!({"type": "message_start", "message": {"id": "msg_fake", "type": "message",
                    "role": "assistant", "model": self.name, "content": [], "stop_reason": null, "usage": usage}}))
                    + &self.event(&json!({"type": "ping"}))
            }
        }
    }

    /// Closes the open block if it is of another kind, and opens this one.
    fn block(&mut self, kind: &'static str) -> String {
        if self.open.as_ref().is_some_and(|o| o.0 == kind) {
            return String::new();
        }
        let mut out = self.close();
        self.open = Some((kind, String::new()));
        let i = self.index;
        out += &match (self.wire, kind) {
            (Wire::Chat, _) => String::new(),
            (Wire::Anthropic, "thinking") => self.event(&json!({"type": "content_block_start", "index": i,
                "content_block": {"type": "thinking", "thinking": "", "signature": ""}})),
            (Wire::Anthropic, _) => self.event(&json!({"type": "content_block_start", "index": i,
                "content_block": {"type": "text", "text": ""}})),
            (Wire::Responses, "thinking") => self.event(&json!({"type": "response.output_item.added",
                "output_index": i, "item": {"type": "reasoning", "id": format!("rs_{i}"), "summary": []}})),
            (Wire::Responses, _) => self.event(&json!({"type": "response.output_item.added", "output_index": i,
                "item": {"type": "message", "id": format!("msg_{i}"), "role": "assistant", "content": []}})),
        };
        out
    }

    fn close(&mut self) -> String {
        let Some((kind, text)) = self.open.take() else {
            return String::new();
        };
        let i = self.index;
        self.index += 1;
        match self.wire {
            Wire::Chat => String::new(),
            Wire::Anthropic => {
                let stop = self.event(&json!({"type": "content_block_stop", "index": i}));
                let sign = json!({"type": "content_block_delta", "index": i,
                    "delta": {"type": "signature_delta", "signature": "ZmFrZQ=="}});
                match kind {
                    "thinking" => self.event(&sign) + &stop,
                    _ => stop,
                }
            }
            Wire::Responses => self.item(i, match kind {
                "thinking" => json!({"type": "reasoning", "id": format!("rs_{i}"), "encrypted_content": "ZmFrZQ==",
                    "summary": [{"type": "summary_text", "text": text}]}),
                _ => json!({"type": "message", "id": format!("msg_{i}"), "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": text, "annotations": []}]}),
            }),
        }
    }

    fn item(&mut self, index: usize, item: Value) -> String {
        let done =
            json!({"type": "response.output_item.done", "output_index": index, "item": item});
        self.items.push(item);
        self.event(&done)
    }

    fn write(&mut self, kind: &'static str, text: &str) -> String {
        let start = self.block(kind);
        if let Some((_, all)) = &mut self.open {
            *all += text;
        }
        let i = self.index;
        start
            + &match (self.wire, kind) {
                (Wire::Chat, "thinking") if self.ollama => {
                    self.chunk(json!({"reasoning": text}), Value::Null)
                }
                (Wire::Chat, "thinking") => {
                    self.chunk(json!({"reasoning_content": text}), Value::Null)
                }
                (Wire::Chat, _) => self.chunk(json!({"content": text}), Value::Null),
                (Wire::Anthropic, "thinking") => self
                    .event(&json!({"type": "content_block_delta", "index": i,
                "delta": {"type": "thinking_delta", "thinking": text}})),
                (Wire::Anthropic, _) => self
                    .event(&json!({"type": "content_block_delta", "index": i,
                "delta": {"type": "text_delta", "text": text}})),
                (Wire::Responses, "thinking") => self
                    .event(&json!({"type": "response.reasoning_summary_text.delta",
                "output_index": i, "summary_index": 0, "delta": text})),
                (Wire::Responses, _) => self.event(
                    &json!({"type": "response.output_text.delta", "output_index": i,
                "content_index": 0, "delta": text}),
                ),
            }
    }

    fn text(&mut self, text: &str) -> String {
        self.write("text", text)
    }

    fn thinking(&mut self, text: &str) -> String {
        self.write("thinking", text)
    }

    fn call(&mut self, n: usize, call: &ToolCall) -> String {
        let args = call.args.to_string();
        let i = self.index;
        let mut out = String::new();
        match self.wire {
            Wire::Chat => {
                out += &self.chunk(
                    json!({"tool_calls": [{"index": n, "id": call.id, "type": "function",
                    "function": {"name": call.name, "arguments": ""}}]}),
                    Value::Null,
                );
                for piece in pieces(&args) {
                    out += &self.chunk(
                        json!({"tool_calls": [{"index": n, "function": {"arguments": piece}}]}),
                        Value::Null,
                    );
                }
                return out;
            }
            Wire::Anthropic => {
                out += &self.event(&json!({"type": "content_block_start", "index": i,
                    "content_block": {"type": "tool_use", "id": call.id, "name": call.name, "input": {}}}));
                for piece in pieces(&args) {
                    out += &self.event(&json!({"type": "content_block_delta", "index": i,
                        "delta": {"type": "input_json_delta", "partial_json": piece}}));
                }
                out += &self.event(&json!({"type": "content_block_stop", "index": i}));
            }
            Wire::Responses => {
                for piece in pieces(&args) {
                    out += &self.event(&json!({"type": "response.function_call_arguments.delta", "output_index": i, "delta": piece}));
                }
                out += &self.item(
                    i,
                    json!({"type": "function_call", "id": format!("fc_{i}"), "call_id": call.id,
                    "name": call.name, "arguments": args, "status": "completed"}),
                );
            }
        }
        self.index += 1;
        out
    }

    fn end(&mut self, reply: &Reply) -> String {
        let printed =
            self.wire == Wire::Chat && self.calls != Calls::Proper && !reply.calls.is_empty();
        let mut out = String::new();
        if printed {
            for piece in pieces(&print(&reply.calls, self.calls, reply.text.is_empty())) {
                out += &self.text(piece);
            }
        }
        out += &self.close();
        if !printed {
            for (n, call) in reply.calls.iter().enumerate() {
                out += &self.call(n, call);
            }
        }
        let called = !reply.calls.is_empty() && !printed;
        let u = reply.usage;
        out + &match self.wire {
            Wire::Chat => {
                let reason = match (reply.truncated, called) {
                    (true, _) => "length",
                    (_, true) => "tool_calls",
                    _ => "stop",
                };
                let mut end = self.chunk(json!({}), reason.into());
                if self.usage {
                    end += &self.event(&json!({"id": "chatcmpl-fake", "choices": [], "usage": {"prompt_tokens": u.input,
                        "completion_tokens": u.output, "prompt_tokens_details": {"cached_tokens": u.cached}}}));
                }
                end + "data: [DONE]\n\n"
            }
            Wire::Anthropic => {
                let reason = match (reply.truncated, called) {
                    (true, _) => "max_tokens",
                    (_, true) => "tool_use",
                    _ => "end_turn",
                };
                self.event(&json!({"type": "message_delta", "delta": {"stop_reason": reason, "stop_sequence": null},
                    "usage": {"input_tokens": u.input - u.cached.min(u.input), "cache_creation_input_tokens": 0,
                        "cache_read_input_tokens": u.cached, "output_tokens": u.output}}))
                    + &self.event(&json!({"type": "message_stop"}))
            }
            Wire::Responses => {
                let (status, why) = match reply.truncated {
                    true => ("incomplete", json!({"reason": "max_output_tokens"})),
                    false => ("completed", Value::Null),
                };
                self.event(&json!({"type": format!("response.{status}"), "response": {"id": "resp_fake", "status": status,
                    "incomplete_details": why, "output": self.items, "usage": {"input_tokens": u.input,
                        "input_tokens_details": {"cached_tokens": u.cached}, "output_tokens": u.output}}}))
            }
        }
    }

    fn failed(&self, error: &Value) -> String {
        match self.wire {
            Wire::Responses => self.event(&json!({"type": "response.failed",
                "response": {"status": "failed", "error": {"code": "server_error", "message": error["error"]["message"]}}})),
            _ => self.event(error),
        }
    }
}

/// Calls as models print them. Llama only makes calls that are a message of their own.
fn print(calls: &[ToolCall], style: Calls, alone: bool) -> String {
    let each = |c: &ToolCall| {
        let ToolCall { name, args, .. } = c;
        match style {
            Calls::Llama if alone => json!({"name": name, "parameters": args}).to_string(),
            Calls::Proper | Calls::Llama => format!("<function={name}>{args}</function>"),
            Calls::Hermes => {
                format!(
                    "<tool_call>\n{}\n</tool_call>",
                    json!({"name": name, "arguments": args})
                )
            }
            Calls::QwenCoder => {
                let value = |v: &Value| v.as_str().map_or_else(|| v.to_string(), str::to_string);
                let args = args.as_object().into_iter().flatten();
                let args =
                    args.map(|(k, v)| format!("<parameter={k}>\n{}\n</parameter>\n", value(v)));
                format!(
                    "<tool_call>\n<function={name}>\n{}</function>\n</tool_call>",
                    args.collect::<String>()
                )
            }
            Calls::DeepSeek => {
                format!("<｜tool▁call▁begin｜>{name}<｜tool▁sep｜>{args}<｜tool▁call▁end｜>")
            }
        }
    };
    let all = calls.iter().map(each).collect::<Vec<_>>();
    match style {
        Calls::DeepSeek => format!("<｜tool▁calls▁begin｜>{}<｜tool▁calls▁end｜>", all.concat()),
        Calls::Llama if alone => all.join("; "),
        _ if alone => all.join("\n"),
        _ => format!("\n\n{}", all.join("\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_plans_and_sessions() {
        let plan = |t: &str| t.parse::<Planned>().ok().map(|p| (p.0, p.1));
        assert_eq!(plan("3=429:20"), Some((3, Fault::Limit(20))));
        assert_eq!(plan("4=cut:100"), Some((4, Fault::Cut(100))));
        assert_eq!(plan("5=503"), Some((5, Fault::Status(503))));
        assert_eq!(plan("6=stall"), Some((6, Fault::Stall)));
        assert_eq!(plan("7=slow:5"), Some((7, Fault::Slow(5))));
        for bad in ["", "x", "0=500", "1=cut", "1=200", "1=slow:x"] {
            assert_eq!(plan(bad), None, "{bad}");
        }

        let turns = read_session(
            "[{\"text\": \"Hi\", \"calls\": [{\"name\": \"ls\"}]}, {\"thinking\": \"x\"}]",
        )
        .unwrap();
        assert_eq!(
            (turns.len(), &turns[0].calls[0]),
            (2, &("ls".into(), json!({})))
        );
        assert!(
            read_session("[{\"txt\": 1}]")
                .unwrap_err()
                .to_string()
                .contains("txt")
        );
        assert!(read_session("hello").is_err() && read_session("").is_err());

        let reply = |text: &str| Message::Assistant {
            text: text.into(),
            calls: vec![],
            opaque: None,
        };
        let step = |id: u32, parent, text: &str| {
            json!({"id": id, "parent": parent, "run": 0, "kind": "model", "title": "", "messages": [reply(text)],
                "layer": null, "changes": [], "usage": {"input": 0, "output": 0, "cached": 0}, "at": 0, "took_ms": 0})
            .to_string()
        };
        // Step 1 is a line that was left.
        let file = [
            step(0, None::<u32>, "a"),
            step(1, Some(0), "b"),
            step(2, Some(0), "c"),
        ];
        let turns = read_session(&(file.join("\n") + "\n")).unwrap();
        let texts: Vec<_> = turns.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, ["a", "c"]);
    }
}
