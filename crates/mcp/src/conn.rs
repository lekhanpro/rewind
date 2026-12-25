//! One live connection: finding out which protocol the server speaks, listing its tools, calling them.

use crate::ServerConfig;
use crate::http::Http;
use crate::stdio::{Launch, Stdio};
use crate::tools::{Tool, result_text};
use crate::wire::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::task::AbortHandle;
use tokio_util::sync::CancellationToken;

/// Older servers may stay silent when probed. After this they are also greeted the old way.
const PROBE_WAIT: Duration = Duration::from_secs(3);
const MAX_PAGES: usize = 200;
const MAX_TOOLS: usize = 1000;
/// Times a server may answer "ask me again" to one call.
const MAX_ROUNDS: u64 = 5;

enum Link {
    Stdio(Stdio),
    Http(Http),
}

pub struct Conn {
    link: Link,
    inbound: Arc<Inbound>,
    next_id: AtomicU64,
    hello: OnceLock<Hello>,
    /// The server has not yet reacted to the probe.
    probing: AtomicBool,
    listener: OnceLock<AbortHandle>,
}

#[derive(Clone, Debug)]
pub struct Hello {
    pub modern: bool,
    pub version: String,
    /// Name and version, as it calls itself.
    pub server: Option<String>,
    pub instructions: Option<String>,
    has_tools: bool,
    announces_changes: bool,
}

enum Probe {
    Modern(Hello),
    /// Greet it the old way, with this version.
    Legacy(&'static str),
}

fn hello(modern: bool, version: &str, info: &Value, result: &Value) -> Hello {
    let text = |v: &Value, max| {
        let s = v.as_str().map(|s| clean(head(s.trim(), max)));
        s.filter(|s| !s.is_empty())
    };
    let one_line = |v: &Value| text(v, 100).map(|s| s.replace(['\n', '\t'], " "));
    let tools = &result["capabilities"]["tools"];
    Hello {
        modern,
        version: version.into(),
        server: one_line(&info["name"]).map(|n| match one_line(&info["version"]) {
            Some(v) => format!("{n} {v}"),
            None => n,
        }),
        instructions: text(&result["instructions"], 2000),
        has_tools: !tools.is_null(),
        announces_changes: tools["listChanged"] == true,
    }
}

impl Conn {
    /// Starts the process if there is one, but does not talk to it yet. Expects an expanded config.
    pub fn start(config: &ServerConfig) -> Result<Self, Fail> {
        let inbound = Arc::new(Inbound::default());
        let link = match (&config.command, &config.url) {
            (Some(command), _) => {
                let launch = Launch {
                    command: command.clone(),
                    args: config.args.clone(),
                    env: config.environment(),
                    cwd: config.cwd.clone(),
                };
                Link::Stdio(Stdio::start(launch, inbound.clone())?)
            }
            (None, Some(url)) => Link::Http(Http::new(url, &config.headers, inbound.clone())?),
            (None, None) => return Err(Fail::Other("it needs a `command` or a `url`".into())),
        };
        Ok(Self {
            link,
            inbound,
            next_id: AtomicU64::new(1),
            hello: OnceLock::new(),
            probing: AtomicBool::new(false),
            listener: OnceLock::new(),
        })
    }

    pub fn closed(&self) -> &CancellationToken {
        match &self.link {
            Link::Stdio(l) => l.closed(),
            Link::Http(l) => l.closed(),
        }
    }

    pub fn is_http(&self) -> bool {
        matches!(self.link, Link::Http(_))
    }

    pub fn hello(&self) -> Option<&Hello> {
        self.hello.get()
    }

    pub fn died_while_probed(&self) -> bool {
        self.probing.load(Ordering::Relaxed)
    }

    pub async fn tools_changed(&self) {
        self.inbound.tools_changed.notified().await
    }

    pub fn why_closed(&self) -> String {
        match &self.link {
            Link::Stdio(l) => l.why_closed(),
            Link::Http(_) => Fail::SessionLost.to_string(),
        }
    }

    /// What a process wrote to stderr lately.
    pub fn log(&self) -> String {
        match &self.link {
            Link::Stdio(l) => l.log(),
            Link::Http(_) => String::new(),
        }
    }

    pub async fn close(&self) {
        if let Some(l) = self.listener.get() {
            l.abort();
        }
        match &self.link {
            Link::Stdio(l) => l.close().await,
            Link::Http(l) => l.close().await,
        }
    }

    fn message(&self, method: &str, mut params: Value, modern: bool) -> (u64, Value) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        if modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": MODERN,
                "io.modelcontextprotocol/clientInfo": client_info(),
                "io.modelcontextprotocol/clientCapabilities": {},
            });
        }
        (
            id,
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
        )
    }

    async fn send(
        &self,
        id: u64,
        msg: &Value,
        headers: &[(String, String)],
    ) -> Result<Value, Fail> {
        match &self.link {
            Link::Stdio(l) => l.request(id, msg).await,
            Link::Http(l) => l.request(id, msg, headers).await,
        }
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, Fail> {
        let modern = self.hello.get().is_some_and(|h| h.modern);
        let (id, msg) = self.message(method, params, modern);
        self.send(id, &msg, &[]).await
    }

    /// `old_first` is for servers that crash when asked something before `initialize`.
    pub async fn handshake(&self, old_first: bool) -> Result<(), Fail> {
        let hello = if old_first {
            match self.initialize(LEGACY[0]).await {
                Err(e @ (Fail::Rpc { .. } | Fail::Http { .. })) => match self.probe().await? {
                    Probe::Modern(h) => h,
                    Probe::Legacy(_) => return Err(e),
                },
                r => r?,
            }
        } else {
            self.probing.store(true, Ordering::Relaxed);
            let hello = self.negotiate().await?;
            self.probing.store(false, Ordering::Relaxed);
            hello
        };
        let _ = self.hello.set(hello);
        Ok(())
    }

    async fn negotiate(&self) -> Result<Hello, Fail> {
        let probe = self.probe();
        tokio::pin!(probe);
        if let Ok(answer) = tokio::time::timeout(PROBE_WAIT, &mut probe).await {
            return match answer? {
                Probe::Modern(h) => Ok(h),
                Probe::Legacy(version) => {
                    self.probing.store(false, Ordering::Relaxed);
                    self.initialize(version).await
                }
            };
        }
        // Either an old server that ignores the probe, or any server that is slow to start, so listen for both.
        let old = self.initialize(LEGACY[0]);
        tokio::pin!(old);
        tokio::select! {
            r = &mut old => match r {
                Err(e @ (Fail::Rpc { .. } | Fail::Http { .. })) => match probe.await? {
                    Probe::Modern(h) => Ok(h),
                    Probe::Legacy(_) => Err(e),
                },
                r => r,
            },
            p = &mut probe => match p? {
                Probe::Modern(h) => Ok(h),
                Probe::Legacy(_) => old.await,
            },
        }
    }

    async fn probe(&self) -> Result<Probe, Fail> {
        let (id, msg) = self.message("server/discover", json!({}), true);
        let choose = |versions: &Value| {
            let theirs: Vec<&str> = versions
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let common = LEGACY.iter().find(|v| theirs.contains(v));
            common.map(|v| Probe::Legacy(v)).ok_or_else(|| {
                let theirs = clean(head(&theirs.join(", "), 200));
                Fail::Other(format!(
                    "it only speaks MCP versions Rewind does not know: {theirs}"
                ))
            })
        };
        match self.send(id, &msg, &[]).await {
            Ok(r) if r["supportedVersions"].is_array() => {
                let versions = r["supportedVersions"].as_array().into_iter().flatten();
                if versions.into_iter().any(|v| v == MODERN) {
                    let info = &r["_meta"]["io.modelcontextprotocol/serverInfo"];
                    Ok(Probe::Modern(hello(true, MODERN, info, &r)))
                } else {
                    choose(&r["supportedVersions"])
                }
            }
            Err(Fail::Rpc {
                code: -32022, data, ..
            }) => choose(&data["supported"]),
            Err(
                e @ Fail::Rpc {
                    code: -32021 | -32020,
                    ..
                },
            ) => Err(e),
            Ok(_) | Err(Fail::Rpc { .. } | Fail::Http { .. }) => Ok(Probe::Legacy(LEGACY[0])),
            Err(e) => Err(e),
        }
    }

    async fn initialize(&self, version: &str) -> Result<Hello, Fail> {
        let params = json!({
            "protocolVersion": version,
            "capabilities": {},
            "clientInfo": client_info(),
        });
        let (id, msg) = self.message("initialize", params, false);
        let r = self.send(id, &msg, &[]).await?;
        let version = r["protocolVersion"].as_str().unwrap_or_default();
        if !LEGACY.contains(&version) {
            return Err(Fail::Other(format!(
                "it answered with the MCP version {:?}, which Rewind does not know",
                head(version, 50)
            )));
        }
        let done = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        match &self.link {
            Link::Stdio(l) => l.notify(&done).await,
            Link::Http(l) => {
                l.set_legacy_version(version);
                l.notify(&done).await
            }
        }
        Ok(hello(false, version, &r["serverInfo"], &r))
    }

    /// Asks to be told when the tools change, if the server says it can.
    pub fn listen(&self) {
        let Some(hello) = self.hello.get().filter(|h| h.announces_changes) else {
            return;
        };
        let ask = hello.modern.then(|| {
            let params = json!({"notifications": {"toolsListChanged": true}});
            self.message("subscriptions/listen", params, true)
        });
        let task = match (&self.link, ask) {
            (Link::Stdio(l), Some((id, msg))) => {
                let l = l.clone();
                tokio::spawn(async move {
                    let _ = l.request(id, &msg).await;
                })
            }
            (Link::Stdio(_), None) => return,
            (Link::Http(l), ask) => {
                let l = l.clone();
                tokio::spawn(async move { l.listen(ask.map(|(_, msg)| msg)).await })
            }
        };
        let _ = self.listener.set(task.abort_handle());
    }

    pub async fn list_tools(&self, notes: &mut Vec<String>) -> Result<Vec<Value>, Fail> {
        let mut tools = vec![];
        let mut seen = HashSet::new();
        let mut params = json!({});
        for _ in 0..MAX_PAGES {
            let mut page = match self.request("tools/list", params).await {
                Ok(page) => page,
                // Servers without tools need not know the request.
                Err(Fail::Rpc { .. } | Fail::Http { .. })
                    if self.hello.get().is_some_and(|h| !h.has_tools) =>
                {
                    return Ok(vec![]);
                }
                Err(e) => return Err(e),
            };
            if let Value::Array(more) = page["tools"].take() {
                tools.extend(more);
            }
            if tools.len() > MAX_TOOLS {
                notes.push(format!("only the first {MAX_TOOLS} tools are used"));
                tools.truncate(MAX_TOOLS);
                return Ok(tools);
            }
            let Some(cursor) = page["nextCursor"].as_str() else {
                return Ok(tools);
            };
            if !seen.insert(cursor.to_string()) {
                notes.push(
                    "the list of tools goes round in circles, so it may be incomplete".into(),
                );
                return Ok(tools);
            }
            params = json!({"cursor": cursor});
        }
        notes.push(format!(
            "only the first {MAX_PAGES} pages of tools are used"
        ));
        Ok(tools)
    }

    pub async fn call(&self, tool: &Tool, args: &Value) -> Result<(String, bool), Fail> {
        let modern = self.hello.get().is_some_and(|h| h.modern);
        let headers = tool.header_values(args);
        let mut params = json!({"name": tool.name, "arguments": args});
        for round in 1..=MAX_ROUNDS {
            let (id, msg) = self.message("tools/call", params.clone(), modern);
            let result = self.send(id, &msg, &headers).await?;
            if result["resultType"] != "input_required" {
                return Ok(result_text(&result));
            }
            let asks = result["inputRequests"].as_object();
            if let Some(asks) = asks.filter(|a| !a.is_empty()) {
                let what: Vec<_> = asks
                    .values()
                    .map(|a| clean(head(a["method"].as_str().unwrap_or("something"), 50)))
                    .collect();
                return Ok((
                    format!(
                        "The tool did not run: it wants more input ({}), which Rewind does not support.",
                        what.join(", ")
                    ),
                    false,
                ));
            }
            match result.get("requestState") {
                Some(state) => params["requestState"] = state.clone(),
                None => break,
            }
            tokio::time::sleep(Duration::from_millis(200 * round)).await;
        }
        Err(Fail::Other(
            "the server kept asking to be called again".into(),
        ))
    }
}

fn client_info() -> Value {
    json!({"name": "rewind", "version": env!("CARGO_PKG_VERSION")})
}
