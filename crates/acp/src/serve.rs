//! The connection: from `initialize` until the editor closes it.

use crate::editor::Editor;
use crate::rpc::{self, Fault, Outcome, Peer, lock, params};
use crate::session::{Inbox, Session};
use crate::text::{clean, iso, one_line};
use crate::wire::{self, Block, Client, McpServer};
use crate::{Ask, Host, ServerConfig};
use anyhow::Result;
use rw_core::CancellationToken;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

/// The only version of the protocol that is not a preview.
const VERSION: u32 = 1;
const PAGE: usize = 50;

const IN_EDITOR: &str = "The user works in an editor. What they have typed but not saved is what `read` and `edit` give you; \
    commands and searches only see saved files. The user sees your changes as diffs and copies them into their folder when \
    they agree, so do not tell them that their folder has changed.";

struct Connection {
    host: Arc<dyn Host>,
    peer: Peer,
    client: Mutex<Option<Client>>,
    open: Mutex<HashMap<String, mpsc::UnboundedSender<Inbox>>>,
    /// One at a time, so that opening a session twice does not mix up the two.
    opening: tokio::sync::Mutex<()>,
}

/// Speaks the protocol until `input` ends, `output` breaks or `stop` fires, and returns once every session has been put
/// away. Nothing else may write to `output`; what is for a log goes to standard error.
///
/// `stop` is for signals. With `tokio::io::stdin` the program should then end by itself, since a read that waits there
/// would keep the runtime from closing.
pub async fn serve(
    host: Arc<dyn Host>,
    input: impl AsyncRead + Unpin + Send + 'static,
    output: impl AsyncWrite + Unpin + Send + 'static,
    stop: CancellationToken,
) -> Result<()> {
    let (out, lines) = mpsc::channel(256);
    let gone = CancellationToken::new();
    let connection = Arc::new(Connection {
        host,
        peer: Peer::new(out, gone.clone()),
        client: Mutex::default(),
        open: Mutex::default(),
        opening: tokio::sync::Mutex::default(),
    });
    let mut writer = tokio::spawn(rpc::write(output, lines));
    let mut work = JoinSet::new();
    // In a task of its own, since half a line would be lost when something else comes first.
    let (read, mut input_lines) = mpsc::channel(16);
    let reader = tokio::spawn(async move {
        let mut input = BufReader::with_capacity(1 << 16, input);
        while let Some(line) = rpc::read(&mut input).await.transpose() {
            let broken = line
                .as_ref()
                .is_err_and(|e| e.kind() != std::io::ErrorKind::InvalidData);
            if read.send(line).await.is_err() || broken {
                break;
            }
        }
    });
    let mut written = None;
    loop {
        let line = tokio::select! {
            line = input_lines.recv() => line,
            end = &mut writer => {
                written = Some(end);
                break;
            }
            Some(_) = work.join_next() => continue,
            _ = stop.cancelled() => break,
        };
        match line {
            Some(Ok(line)) => connection.line(&line, &mut work).await,
            Some(Err(e)) if e.kind() == std::io::ErrorKind::InvalidData => {
                let why = format!("A message is longer than {} MB.", rpc::MAX_LINE >> 20);
                connection
                    .peer
                    .answer(&Value::Null, Err(Fault::new(rpc::INVALID_REQUEST, why)))
                    .await;
            }
            Some(Err(_)) | None => break,
        }
    }
    reader.abort();
    // Requests to the editor are not going to be answered any more, and nobody reads what is said.
    gone.cancel();
    lock(&connection.open).clear();
    while work.join_next().await.is_some() {}
    // What was opened in the last moment.
    lock(&connection.open).clear();
    drop(connection);
    let end = match written {
        Some(end) => end,
        None => writer.await,
    };
    match end? {
        // It went away without a word, as editors do.
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}

impl Connection {
    async fn line(self: &Arc<Self>, line: &[u8], work: &mut JoinSet<()>) {
        if line.trim_ascii().is_empty() {
            return;
        }
        let refuse = async |id: &Value, code, why: &str| {
            self.peer.answer(id, Err(Fault::new(code, why))).await
        };
        let Ok(mut message) = serde_json::from_slice::<Value>(line) else {
            return refuse(&Value::Null, rpc::PARSE, "This is not valid JSON.").await;
        };
        let id = message.get("id").cloned();
        let given = message
            .get_mut("params")
            .map(Value::take)
            .unwrap_or_default();
        let method = message
            .get("method")
            .and_then(Value::as_str)
            .map(String::from);
        match (method, id) {
            (Some(method), None) => self.notified(&method, given),
            (Some(method), Some(id)) if id.is_string() || id.is_number() => {
                self.asked(method, id, given, work).await
            }
            (None, Some(id)) if message.get("result").is_some() => {
                self.peer.answered(&id, Ok(message["result"].take()));
            }
            (None, Some(id)) if message.get("error").is_some() => {
                let error = &message["error"];
                let code = error["code"].as_i64().unwrap_or(rpc::INTERNAL.into()) as i32;
                self.peer.answered(
                    &id,
                    Err(Fault::new(code, error["message"].as_str().unwrap_or(""))),
                );
            }
            (_, id) => {
                let id = id
                    .filter(|i| i.is_string() || i.is_number())
                    .unwrap_or_default();
                refuse(
                    &id,
                    rpc::INVALID_REQUEST,
                    "This is not a JSON-RPC 2.0 message.",
                )
                .await
            }
        }
    }

    fn notified(&self, method: &str, given: Value) {
        match method {
            "session/cancel" => {
                if let Ok(one) = params::<wire::OfOne>(given) {
                    self.tell(&one.session_id, Inbox::Cancel);
                }
            }
            "$/cancel_request" => {
                if let Ok(cancel) = params::<wire::CancelRequest>(given) {
                    for session in lock(&self.open).values() {
                        let _ = session.send(Inbox::CancelRequest(cancel.request_id.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    /// False when the session is not open.
    fn tell(&self, session: &str, message: Inbox) -> bool {
        lock(&self.open)
            .get(session)
            .is_some_and(|s| s.send(message).is_ok())
    }

    async fn asked(
        self: &Arc<Self>,
        method: String,
        id: Value,
        given: Value,
        work: &mut JoinSet<()>,
    ) {
        if method == "initialize" {
            let answer = self.initialize(given);
            return self.peer.answer(&id, answer).await;
        }
        if lock(&self.client).is_none() {
            let fault = Fault::new(
                rpc::INVALID_REQUEST,
                "The first request must be `initialize`.",
            );
            return self.peer.answer(&id, Err(fault)).await;
        }
        // These are answered by the session, in the order in which they come.
        let passed = match method.as_str() {
            "session/prompt" => params::<wire::Prompt>(given).map(|p| {
                (
                    p.session_id,
                    Inbox::Prompt {
                        id: id.clone(),
                        prompt: p.prompt,
                    },
                )
            }),
            "session/set_mode" => params::<wire::SetMode>(given).map(|p| {
                (
                    p.session_id,
                    Inbox::SetMode {
                        id: id.clone(),
                        mode: p.mode_id,
                    },
                )
            }),
            "session/set_config_option" => params::<wire::SetOption>(given).map(|p| {
                (
                    p.session_id,
                    Inbox::SetOption {
                        id: id.clone(),
                        config: p.config_id,
                        value: p.value,
                    },
                )
            }),
            _ => {
                let me = self.clone();
                // Opening a session starts programs, and must not hold up the others.
                work.spawn(async move { me.serve(&method, id, given).await });
                return;
            }
        };
        let fault = match passed {
            Ok((session, message)) => match self.tell(&session, message) {
                true => return,
                false => Fault::no_session(&session),
            },
            Err(fault) => fault,
        };
        self.peer.answer(&id, Err(fault)).await
    }

    fn initialize(&self, given: Value) -> Outcome {
        let given: wire::Initialize = params(given)?;
        *lock(&self.client) = Some(given.client_capabilities);
        let _ = given.protocol_version;
        Ok(json!({
            // Whatever was asked for. The client goes away if this is not enough.
            "protocolVersion": VERSION,
            "agentInfo": {"name": "rewind", "title": "Rewind", "version": env!("CARGO_PKG_VERSION")},
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true},
                "mcpCapabilities": {"http": true, "sse": false},
                "sessionCapabilities": {"list": {}, "resume": {}, "close": {}, "systemPrompt": {}},
            },
            "authMethods": [],
        }))
    }

    async fn serve(self: Arc<Self>, method: &str, id: Value, given: Value) {
        let answer = match method {
            "session/new" | "session/load" | "session/resume" => {
                match self.open(method, &id, given).await {
                    Ok(session) => return session.run().await,
                    Err(fault) => Err(fault),
                }
            }
            "session/list" => self.list(given).await,
            "session/close" => match params::<wire::OfOne>(given) {
                Ok(one) => {
                    self.close(&one.session_id).await;
                    Ok(json!({}))
                }
                Err(fault) => Err(fault),
            },
            _ => Err(Fault::new(
                rpc::NO_METHOD,
                format!("There is no method {method:?}."),
            )),
        };
        self.peer.answer(&id, answer).await
    }

    /// Opens a session and answers the request.
    async fn open(&self, method: &str, id: &Value, given: Value) -> Result<Session, Fault> {
        let given: wire::Open = params(given)?;
        let wanted = match (method, given.session_id) {
            ("session/new", _) => None,
            (_, Some(id)) => Some(id),
            _ => return Err(Fault::params("Invalid params: missing field `sessionId`")),
        };
        let instructions = instructions(given.system_prompt)?;
        let project = folder(&given.cwd)?;
        let servers = given.mcp_servers.into_iter().map(server).collect();
        let client = lock(&self.client).unwrap_or_default();
        let _one = self.opening.lock().await;
        if let Some(id) = &wanted {
            // Open here already: that one is put away, and the session goes on in the new one.
            self.close(id).await;
        }
        let editor = Editor::new(
            self.peer.clone(),
            project.clone(),
            client.fs.read_text_file,
            client.fs.write_text_file,
        );
        let ask = Ask {
            project: project.clone(),
            session: wanted.clone(),
            servers,
            instructions,
            editor: editor.clone(),
        };
        let opened = self.host.open(ask).await?;
        let Some(opened) = opened else {
            return Err(Fault::no_session(wanted.as_deref().unwrap_or("")));
        };
        let name = opened.id.clone();
        let (to, inbox) = mpsc::unbounded_channel();
        let models = to.downgrade();
        let session = Session::new(
            self.peer.clone(),
            client,
            editor,
            project.clone(),
            opened,
            inbox,
        )
        .await?;
        if method == "session/load" {
            session.replay().await;
        }
        let mut state = session.state();
        if method == "session/new" {
            state["sessionId"] = name.clone().into();
        }
        // From here on the client may use it, so it must be known first.
        lock(&self.open).insert(name, to);
        self.peer.answer(id, Ok(state)).await;
        let host = self.host.clone();
        tokio::spawn(async move {
            // Without a list the model in use stays the only choice.
            let list = host.models(&project).await.unwrap_or_default();
            if let Some(to) = models.upgrade().filter(|_| !list.is_empty()) {
                let _ = to.send(Inbox::Models(list));
            }
        });
        Ok(session)
    }

    async fn close(&self, session: &str) {
        let (done, closed) = oneshot::channel();
        let open = lock(&self.open).remove(session);
        if open.is_some_and(|s| s.send(Inbox::Close(done)).is_ok()) {
            let _ = closed.await;
        }
    }

    async fn list(&self, given: Value) -> Outcome {
        let given: wire::List = params(if given.is_null() { json!({}) } else { given })?;
        if let Some(cwd) = given.cwd.as_ref().filter(|c| !c.is_absolute()) {
            return Err(Fault::params(format!(
                "{} is not an absolute path.",
                cwd.display()
            )));
        }
        let from = match given.cursor.as_deref() {
            None => 0,
            Some(c) => c
                .parse::<usize>()
                .map_err(|_| Fault::params("This cursor is not from here."))?,
        };
        // A folder that is gone may still have sessions.
        let project = given
            .cwd
            .as_ref()
            .map(|c| c.canonicalize().unwrap_or(c.clone()));
        let all = self.host.sessions(project.as_deref()).await?;
        let page: Vec<_> = all
            .iter()
            .skip(from)
            .take(PAGE)
            .map(|s| {
                // Clients compare it with what they asked for, which may be a link to the project.
                let cwd = given.cwd.as_ref().unwrap_or(&s.project);
                let mut out = json!({"sessionId": s.id, "cwd": cwd, "updatedAt": iso(s.at)});
                let title = one_line(&s.title, 200);
                if !title.is_empty() {
                    out["title"] = title.into();
                }
                out
            })
            .collect();
        let mut out = json!({ "sessions": page });
        if all.len() > from + PAGE {
            out["nextCursor"] = (from + PAGE).to_string().into();
        }
        Ok(out)
    }
}

fn folder(cwd: &Path) -> Result<PathBuf, Fault> {
    let bad = |why: &str| Fault::params(format!("The folder {} {why}.", cwd.display()));
    if !cwd.is_absolute() {
        return Err(bad("is not an absolute path"));
    }
    if !cwd.is_dir() {
        return Err(bad("does not exist"));
    }
    // As the editor spells it, since it knows its files by these names.
    Ok(cwd.components().collect())
}

fn instructions(given: Option<wire::SystemPrompt>) -> Result<String, Fault> {
    let Some(given) = given else {
        return Ok(IN_EDITOR.into());
    };
    if given.mode != "append" {
        return Err(Fault::params(format!(
            "A system prompt of mode {:?} is not supported, only append.",
            given.mode
        )));
    }
    let mut out = vec![IN_EDITOR.to_string()];
    for block in given.content {
        match block {
            Block::Text { text } => out.push(clean(&text)),
            _ => return Err(Fault::params("A system prompt can only hold text.")),
        }
    }
    if out.len() == 1 {
        return Err(Fault::params("The system prompt is empty."));
    }
    Ok(out.join("\n\n"))
}

fn server(s: McpServer) -> ServerConfig {
    let pairs = |p: Vec<wire::Pair>| p.into_iter().map(|p| (p.name, p.value)).collect();
    match s {
        McpServer::Local(s) => ServerConfig {
            name: s.name,
            command: Some(s.command),
            args: s.args,
            env: pairs(s.env),
            ..Default::default()
        },
        McpServer::Remote(s) => ServerConfig {
            name: s.name,
            url: Some(s.url),
            headers: pairs(s.headers),
            ..Default::default()
        },
    }
}
