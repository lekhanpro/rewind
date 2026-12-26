# Connecting MCP servers to the engine

`crates/mcp` (`rw-mcp`) is a finished library that nothing uses yet. This page says how to plug it in. The engine
patch below was applied to a copy of the workspace and tested there; it is not applied here.

## What it does

`Hub` runs any number of MCP servers and offers their tools under names such as `mcp__github__create_issue`.

| Call | Use |
| - | - |
| `rw_mcp::parse(&Value) -> (Vec<ServerConfig>, Vec<String>)` | Read the servers from a config. The second list holds problems to show. |
| `ServerConfig::trust() -> Trust` | What to show the user before a server first runs, and a `fingerprint` to remember. |
| `Hub::connect(configs).await -> Hub` | Start all at once. Returns within 3 seconds; slow servers go on starting. |
| `Hub::start(configs) -> Hub`, `settled().await` | The same without waiting, and waiting for the slow ones too. |
| `tools() -> Vec<ToolSpec>`, `tool(name) -> Option<ToolInfo>` | For the request to the model, and for showing a call. |
| `call(name, &args, cancel).await -> Result<(String, bool)>` | `Ok((text, false))`: the tool says it failed. `Err`: there is no answer. Both texts are for the model. |
| `prompt() -> String` | For the system prompt: MCP tools work outside the steps, and advice from the servers. |
| `status()`, `changes()`, `restart(name)` | For a list of servers in the interface. `changes()` is a `watch` receiver that ticks on every change. |
| `shutdown().await` | Ends all servers and their children, in about 5 seconds at worst. |

It speaks the current protocol, 2026-07-28, which has no handshake, and the older ones from 2024-11-05 to
2025-11-25 that begin with `initialize`. It finds out by itself which one a server knows.

## Facts that shape the design

- **MCP servers are outside the layers.** They run unsandboxed, see the user's real files without the agent's
  changes, and nothing they do is captured in a step or can be undone. A filesystem server therefore works against
  the idea of Rewind. The interface should say so, and `prompt()` tells the model.
- **Two questions for the user.** Before a server runs at all (`trust()`), and before each tool is first used in a
  session (the `Ask` in the patch). `ToolInfo::read_only` is only the server's claim; do not skip the question for it.
- **In a race, every lane calls the same servers.** There is no isolation between lanes here.
- **The list of tools is fixed for one run**, so that a server which changes its tools does not spoil the provider's
  prompt cache. New tools show up in the next run. Calling one that has gone gives the model a clear error.
- **Too many tools are only listed.** `crates/engine/src/ondemand.rs` sends names and one tool to add them when the
  descriptions take more than `Limits::mcp_percent` of the context. A tool that is added goes to the end of the list, and
  later runs in the same conversation begin with the same tools in the same order.

## 1. Engine

Extract and apply from the project folder:

```sh
awk '/^```diff/{on=1;next} /^```$/{on=0} on' docs/mcp-integration.md > /tmp/mcp.patch
git apply --check /tmp/mcp.patch && git apply /tmp/mcp.patch
```

First add `rw-mcp = { path = "crates/mcp" }` to `[workspace.dependencies]` in the root `Cargo.toml`. If the engine has
changed since and the patch no longer fits, these are its parts:

1. `Options` gets `mcp: Option<Arc<Hub>>`, `None` by default.
2. A run keeps its tools next to its system prompt. Both are made on the first turn, and `hub.tools()` and
   `hub.prompt()` are added there.
3. `Run::call` sends names that begin with `mcp__` to the new `run_mcp`, everything else to `tools::parse` as before.
4. `run_mcp` asks once per tool and session, then calls. It never sets `touched`, so a step with nothing but MCP calls
   has no layer.
5. `allow_network` becomes the general `ask(question, detail)`, and the part of `tools::parse` that turns arguments
   into an object becomes `tools::args`.

```diff
diff --git a/crates/engine/Cargo.toml b/crates/engine/Cargo.toml
index 69f06b4..bd2665d 100644
--- a/crates/engine/Cargo.toml
+++ b/crates/engine/Cargo.toml
@@ -7,6 +7,7 @@ rust-version.workspace = true
 
 [dependencies]
 rw-core.workspace = true
+rw-mcp.workspace = true
 anyhow.workspace = true
 futures.workspace = true
 serde.workspace = true
diff --git a/crates/engine/src/lib.rs b/crates/engine/src/lib.rs
index 6a9a979..88378be 100644
--- a/crates/engine/src/lib.rs
+++ b/crates/engine/src/lib.rs
@@ -12,7 +12,7 @@ mod tools;
 use outbox::Outbox;
 use rw_core::*;
 use session::{NewStep, Session};
-use std::collections::HashMap;
+use std::collections::{HashMap, HashSet};
 use std::path::{Path, PathBuf};
 use std::sync::atomic::{AtomicU32, Ordering};
 use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
@@ -40,6 +40,8 @@ pub struct Options {
     /// Above this many (roughly estimated) tokens, old tool outputs are shortened in the request.
     pub context_tokens: usize,
     pub check_timeout_secs: u64,
+    /// Tools from MCP servers. Whoever made the hub shuts it down, after the engine has stopped.
+    pub mcp: Option<Arc<rw_mcp::Hub>>,
 }
 
 impl Options {
@@ -52,6 +54,7 @@ impl Options {
             auto_network: false,
             context_tokens: 150_000,
             check_timeout_secs: 600,
+            mcp: None,
         }
     }
 }
@@ -86,6 +89,7 @@ pub fn start(
         next_run: AtomicU32::new(next_run),
         next_id: AtomicU32::new(1),
         applying: tokio::sync::Mutex::new(()),
+        mcp_allowed: tokio::sync::Mutex::default(),
     });
     engine.emit(Event::Ready {
         project: engine.opts.project.clone(),
@@ -117,6 +121,8 @@ struct Engine {
     /// For races and questions.
     next_id: AtomicU32,
     applying: tokio::sync::Mutex<()>,
+    /// MCP tools the user has allowed in this session. Held while asking, so lanes of a race ask once.
+    mcp_allowed: tokio::sync::Mutex<HashSet<String>>,
 }
 
 impl Engine {
diff --git a/crates/engine/src/run.rs b/crates/engine/src/run.rs
index 53506b4..6eedff9 100644
--- a/crates/engine/src/run.rs
+++ b/crates/engine/src/run.rs
@@ -28,6 +28,8 @@ pub struct Run {
     tip: StepId,
     /// Built on the first turn and kept, so the provider's cache stays valid for the whole run.
     system: Option<String>,
+    /// Kept for the same reason: MCP servers may change their tools at any time.
+    tools: Vec<ToolSpec>,
     shortened: usize,
     last_failure: Option<(String, serde_json::Value)>,
     failures: u32,
@@ -91,6 +93,7 @@ impl Run {
             cancel,
             tip,
             system: None,
+            tools: vec![],
             shortened: 0,
             last_failure: None,
             failures: 0,
@@ -305,15 +308,23 @@ impl Run {
                     None
                 });
                 let agents = agents.map(|b| String::from_utf8_lossy(&b).into_owned());
-                let s = context::system_prompt(
+                let mut s = context::system_prompt(
                     &opts.project,
                     agents.as_deref(),
                     &opts.extra_instructions,
                 );
+                self.tools = tools::specs();
+                if let Some(hub) = &opts.mcp {
+                    self.tools.extend(hub.tools());
+                    let about = hub.prompt();
+                    if !about.is_empty() {
+                        s.push_str(&format!("\n\n# MCP tools\n\n{about}"));
+                    }
+                }
                 self.system.insert(s).clone()
             }
         };
-        let tools = tools::specs();
+        let tools = self.tools.clone();
         let schemas: usize = tools
             .iter()
             .map(|t| t.description.len() + t.schema.to_string().len())
@@ -360,9 +371,13 @@ impl Run {
             run,
             call: call.clone(),
         });
-        let result = match tools::parse(call, truncated, &engine.opts.project) {
-            Ok(tool) => self.run_tool(layer, call, tool, touched).await,
-            Err(e) => Err(e),
+        let result = if call.name.starts_with("mcp__") && engine.opts.mcp.is_some() {
+            self.run_mcp(call, truncated).await
+        } else {
+            match tools::parse(call, truncated, &engine.opts.project) {
+                Ok(tool) => self.run_tool(layer, call, tool, touched).await,
+                Err(e) => Err(e),
+            }
         };
         let (ok, output) = match result {
             Ok(output) => (true, output),
@@ -404,7 +419,8 @@ impl Run {
             && bash.network
             && !self.engine.opts.auto_network
         {
-            match self.allow_network(&bash.command).await {
+            let question = "Allow network access for this command?";
+            match self.ask(question.into(), bash.command.clone()).await {
                 Some(true) => {}
                 Some(false) => anyhow::bail!(
                     "The user refused network access, so the command did not run. Work without the network, or explain why \
@@ -439,8 +455,42 @@ impl Run {
         .await
     }
 
-    /// None when cancelled while waiting.
-    async fn allow_network(&self, command: &str) -> Option<bool> {
+    /// Never touches the layer: MCP servers work outside it, so `touched` stays as it is.
+    async fn run_mcp(&self, call: &ToolCall, truncated: bool) -> anyhow::Result<String> {
+        let hub = self.engine.opts.mcp.as_ref();
+        let hub = hub.context("MCP is not set up")?;
+        let args = tools::args(call, truncated)?;
+        let info = hub.tool(&call.name).with_context(|| {
+            format!(
+                "There is no tool `{}`. Its MCP server may have removed it.",
+                call.name
+            )
+        })?;
+        let mut allowed = tokio::select! {
+            _ = self.cancel.cancelled() => anyhow::bail!(CANCELLED),
+            allowed = self.engine.mcp_allowed.lock() => allowed,
+        };
+        if !allowed.contains(&call.name) {
+            let question = format!(
+                "Allow `{}` of the MCP server {} for this session? It runs outside the sandbox and cannot be undone.",
+                one_line(&info.tool, 80),
+                one_line(&info.server, 80)
+            );
+            match self.ask(question, cut_middle(args.to_string(), 2000)).await {
+                Some(true) => allowed.insert(call.name.clone()),
+                Some(false) => anyhow::bail!("The user refused this tool, so nothing was done."),
+                None => anyhow::bail!(CANCELLED),
+            };
+        }
+        drop(allowed);
+        match hub.call(&call.name, &args, self.cancel.clone()).await? {
+            (text, true) => Ok(text),
+            (text, false) => anyhow::bail!(text),
+        }
+    }
+
+    /// Puts a yes or no question to the user. None when cancelled while waiting.
+    async fn ask(&self, question: String, detail: String) -> Option<bool> {
         let id = self.engine.id();
         let (tx, rx) = oneshot::channel();
         lock(&self.engine.asks).insert(id, tx);
@@ -448,8 +498,8 @@ impl Run {
         self.engine.emit(Event::Ask {
             id,
             run: self.id,
-            question: "Allow network access for this command?".into(),
-            detail: command.into(),
+            question,
+            detail,
         });
         let answer = tokio::select! {
             _ = self.cancel.cancelled() => None,
diff --git a/crates/engine/src/tools/mod.rs b/crates/engine/src/tools/mod.rs
index 38d127d..a48fd82 100644
--- a/crates/engine/src/tools/mod.rs
+++ b/crates/engine/src/tools/mod.rs
@@ -175,9 +175,9 @@ pub fn specs() -> Vec<ToolSpec> {
     ]
 }
 
-/// Checks a call before anything runs.
-pub fn parse(call: &ToolCall, truncated: bool, project: &Path) -> anyhow::Result<Tool> {
-    let args = match &call.args {
+/// The arguments as an object, also when they came as text.
+pub fn args(call: &ToolCall, truncated: bool) -> anyhow::Result<Value> {
+    Ok(match &call.args {
         Value::Null => json!({}),
         Value::String(s) if s.trim().is_empty() => json!({}),
         Value::String(raw) => match serde_json::from_str::<Value>(raw) {
@@ -196,7 +196,12 @@ pub fn parse(call: &ToolCall, truncated: bool, project: &Path) -> anyhow::Result
             ),
         },
         other => other.clone(),
-    };
+    })
+}
+
+/// Checks a call before anything runs.
+pub fn parse(call: &ToolCall, truncated: bool, project: &Path) -> anyhow::Result<Tool> {
+    let args = args(call, truncated)?;
     fn to<T: DeserializeOwned>(name: &str, args: Value) -> anyhow::Result<T> {
         serde_json::from_value(args).map_err(|e| {
             let schema = specs().into_iter().find(|s| s.name == name);
diff --git a/crates/engine/tests/mcp.rs b/crates/engine/tests/mcp.rs
new file mode 100644
index 0000000..8875283
--- /dev/null
+++ b/crates/engine/tests/mcp.rs
@@ -0,0 +1,72 @@
+mod common;
+
+use common::*;
+use rw_core::*;
+use rw_mcp::{Hub, ServerConfig};
+use serde_json::json;
+use std::sync::Arc;
+
+#[tokio::test]
+async fn mcp_tools_run_after_one_yes() {
+    let dir = tempfile::tempdir().unwrap();
+    let hub = Hub::connect(vec![ServerConfig {
+        name: "f".into(),
+        command: Some("python3".into()),
+        args: vec![
+            concat!(env!("CARGO_MANIFEST_DIR"), "/../mcp/tests/fake_server.py").into(),
+            "old".into(),
+            dir.path().to_str().unwrap().into(),
+        ],
+        ..Default::default()
+    }])
+    .await;
+    let hub = Arc::new(hub);
+    let files = FakeFiles::new(&[]);
+    let model = FakeModel::new(|r| {
+        assert!(
+            r.tools.iter().any(|t| t.name == "mcp__f__echo") && r.system.contains("# MCP tools")
+        );
+        match (last_user(r), results(r).len()) {
+            ("hang", 0) => Act::Call(vec![("mcp__f__slow", json!({}))]),
+            (_, 0) => Act::Call(vec![
+                ("mcp__f__echo", json!("{\"text\": \"one\"}")),
+                ("mcp__f__fail", json!({})),
+                ("mcp__f__gone", json!({})),
+            ]),
+            _ => Act::Say("Done."),
+        }
+    });
+    let mut o = opts(dir.path());
+    o.mcp = Some(hub.clone());
+    let mut ui = Ui::start(&files, &model, o).await;
+    for round in 0..2 {
+        ui.prompt(ROOT, "go").await;
+        for _ in 0..if round == 0 { 2 } else { 0 } {
+            let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
+            let Event::Ask { id, question, .. } = e else {
+                unreachable!()
+            };
+            assert!(question.contains("MCP server f"), "{question}");
+            ui.send(Command::Answer { id, yes: true }).await;
+        }
+        assert_eq!(ui.ended().await, RunState::Done { passed: None });
+        let end = ui.tree.steps.last().unwrap();
+        let step = ui.tree.get(end.parent.unwrap()).unwrap();
+        let out = outputs(step);
+        assert_eq!(out[0], (true, "one".into()));
+        assert_eq!(out[1], (false, "no such file".into()));
+        assert!(!out[2].0 && out[2].1.contains("no tool"));
+        assert_eq!(step.layer, None);
+    }
+    ui.prompt(ROOT, "hang").await;
+    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
+    let Event::Ask { id, run, .. } = e else {
+        unreachable!()
+    };
+    ui.send(Command::Answer { id, yes: true }).await;
+    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
+    ui.send(Command::Cancel { run }).await;
+    assert_eq!(ui.ended().await, RunState::Cancelled);
+    ui.quit().await;
+    hub.shutdown().await;
+}
```

## 2. Command line

Read the config, ask about servers not seen before, connect, and pass the hub on. This snippet was compiled and run:

```rust
use rw_mcp::{Hub, ServerConfig, Trust};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

/// `approved` is a file in the user's data folder, never in the project.
async fn connect_mcp(
    config: &serde_json::Value,
    approved: &Path,
    ask: impl Fn(&Trust) -> bool,
) -> anyhow::Result<Arc<Hub>> {
    let (servers, problems) = rw_mcp::parse(&config["mcp_servers"]);
    for p in problems {
        eprintln!("{p}");
    }
    let known = std::fs::read_to_string(approved).unwrap_or_default();
    let mut known: BTreeSet<String> = known.lines().map(String::from).collect();
    let mut agreed: Vec<ServerConfig> = vec![];
    for server in servers {
        let trust = server.trust();
        if known.contains(&trust.fingerprint) {
            agreed.push(server);
        } else if ask(&trust) {
            known.insert(trust.fingerprint);
            agreed.push(server);
        }
    }
    std::fs::write(approved, known.into_iter().collect::<Vec<_>>().join("\n"))?;
    Ok(Arc::new(Hub::connect(agreed).await))
}
```

Then `opts.mcp = Some(hub.clone())` before `rw_engine::start`. After the interface has returned and the event channel
has closed, call `hub.shutdown().await`. Do not call `std::process::exit` before that: it skips the clean-up, and
servers that ignore the end of their input would live on.

- The approvals file belongs in the user's data folder. In the project, a cloned repository could approve itself.
- Servers defined by a file in the project need the question just as much; that file is somebody else's text.
- Show all of `Trust`: `what`, `shares` and `warnings`. The fingerprint covers the command line, environment, folder, URL
  and headers as written in the config, but not the contents of a script that the command runs.
- Ask before the interface takes over the terminal, or build a dialog for it.
- To get the full time for slow servers when running without an interface, await `hub.settled()` first.

Config, in TOML. The same fields as in the `mcpServers` files of other agents, so their JSON can be passed to `parse` too:

```toml
[mcp_servers.github]
command = "npx"
args = ["-y", "some-github-server"]
env = { GITHUB_TOKEN = "${GITHUB_TOKEN}" }   # also ${NAME:-default}

[mcp_servers.docs]
url = "https://example.com/mcp"
headers = { Authorization = "Bearer ${DOCS_TOKEN}" }
timeout_secs = 120            # one call, 300 by default
startup_timeout_secs = 60     # 30 by default
```

A process gets `HOME`, `PATH`, `USER`, the locale and a few more harmless variables. Everything else, API keys
above all, has to be named in `env`.

## 3. Interface

Nothing is needed for a first version: calls arrive as ordinary `ToolStarted` and `ToolEnded` events, and the question
as an `Ask`. A list of servers would need a new event with `hub.status()` in it, sent whenever `hub.changes()` ticks,
and a command that calls `hub.restart(name)`.

## Behaviour when things go wrong

| Case | Result |
| - | - |
| Server does not start, or not in time | `State::Failed` with the end of its stderr. Others are not affected. |
| Server crashes | Restarted once, and again only if it had run for 5 minutes. The call in progress fails and is not repeated, since it may have had effects. |
| Call takes too long, or is cancelled | Ends at once; the server is told to stop. |
| Huge result | Cut in the middle at 40,000 bytes. A message above 16 MB is thrown away, and calls waiting on that server fail. |
| Image, audio, binary | A line such as `[image, image/png, 12 KB, not shown]`, because `Message::Tool` holds only text. |
| HTTP session expires | A new one is made and the call repeated, as the server had refused it. |

## Not supported

- Signing in to a remote server through a browser (OAuth). A 401 is reported with the advice to set a header.
- The HTTP+SSE transport of 2024-11-05, long deprecated. A config with `type = "sse"` is refused with an explanation.
- Resources, prompts, sampling, elicitation and roots. Requests for them are declined, never left hanging.
- A server that moves its children into another session (`setsid`) can leave them behind after shutdown.

## Trying a server by hand

```sh
CALL='mcp__try__add {"a": 2, "b": 40}' cargo run -p rw-mcp --example try -- python3 server.py
```
