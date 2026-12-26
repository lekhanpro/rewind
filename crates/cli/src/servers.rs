//! The MCP servers of a session: the user's and those of plugins. Each has a hub of its own, so that one can be added,
//! stopped or started again with a new login while the others go on.

use crate::mcp::allows;
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use rw_core::{CancellationToken, ToolSpec};
use rw_engine::{Approval, ExtraTools};
use rw_mcp::{Hub, ServerConfig, State, ToolInfo};
use rw_plugins::mcp::{Access, without};
use rw_tui::clean;
use serde_json::Value;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::watch;

/// A login that was refused is renewed this often at most.
const RENEW: Duration = Duration::from_secs(20);

pub struct Servers {
    /// None in the demo, which has nothing to look up.
    data: Option<PathBuf>,
    /// Opened when the first server needs it.
    access: OnceLock<Result<Access, String>>,
    /// Tools the user allows without being asked. A `*` at the end stands for anything.
    allowed: Vec<String>,
    list: Mutex<Vec<Arc<Server>>>,
    changed: watch::Sender<u64>,
}

struct Server {
    /// As the user agreed to it, without keys.
    config: ServerConfig,
    plugin: bool,
    life: Mutex<Life>,
    gone: CancellationToken,
    /// Held while a login is renewed, so that calls that fail together renew it once.
    renewing: tokio::sync::Mutex<()>,
}

struct Life {
    hub: Option<Arc<Hub>>,
    /// Being prepared: keys are looked up or a login is renewed.
    busy: bool,
    /// Why there is no hub, or what the user has to do.
    why: Option<Why>,
    /// The `Authorization` that went with it.
    header: Option<String>,
    /// What the server was given and nobody else should see, whatever it says.
    secrets: Vec<String>,
    renewed: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq)]
enum Why {
    SignIn { again: bool },
    Missing(Vec<String>),
    Other(String),
}

/// How one server is doing, for people.
#[derive(Clone, Debug, PartialEq)]
pub struct Health {
    pub name: String,
    /// A plugin brought it.
    pub plugin: bool,
    pub state: Doing,
    pub tools: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Doing {
    Starting,
    Ready,
    SignIn { again: bool },
    Missing(Vec<String>),
    Failed(String),
    Stopped,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn one_line(text: &str) -> String {
    clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How rw-mcp says that somebody else is let in, but not us.
fn refused(why: &str) -> bool {
    why.contains("refused access")
}

impl Servers {
    /// Must be called inside a tokio runtime. All of them start in the background.
    pub fn start(
        configs: Vec<ServerConfig>,
        allowed: &[String],
        data: Option<PathBuf>,
    ) -> Arc<Self> {
        let all = Arc::new(Self {
            data,
            access: OnceLock::new(),
            allowed: allowed.to_vec(),
            list: Mutex::default(),
            changed: watch::Sender::new(0),
        });
        for config in configs {
            all.add(config, false);
        }
        all
    }

    /// Starts a server the user has agreed to, instead of the one of its name if that is another one.
    pub fn add(self: &Arc<Self>, config: ServerConfig, plugin: bool) {
        if config.disabled {
            return;
        }
        let same = |s: &Arc<Server>| {
            s.config.name == config.name
                && s.config.trust().fingerprint == config.trust().fingerprint
        };
        if lock(&self.list).iter().any(same) {
            return;
        }
        self.drop_named(&config.name);
        let server = Arc::new(Server {
            config,
            plugin,
            life: Mutex::new(Life {
                hub: None,
                busy: true,
                why: None,
                header: None,
                secrets: vec![],
                renewed: None,
            }),
            gone: CancellationToken::new(),
            renewing: tokio::sync::Mutex::default(),
        });
        lock(&self.list).push(server.clone());
        self.tell();
        let all = self.clone();
        tokio::spawn(async move { all.look_after(server).await });
    }

    /// Stops a server. Its tools are gone for new runs.
    pub fn drop_named(&self, name: &str) {
        let mut list = lock(&self.list);
        let (gone, stay) = std::mem::take(&mut *list)
            .into_iter()
            .partition(|s| s.config.name == name);
        *list = stay;
        drop(list);
        let gone: Vec<Arc<Server>> = gone;
        for server in gone {
            server.gone.cancel();
            stop(lock(&server.life).hub.take());
        }
        self.tell();
    }

    /// Makes the servers of plugins the ones given.
    pub fn of_plugins(self: &Arc<Self>, wanted: Vec<ServerConfig>) {
        let ours: Vec<String> = lock(&self.list)
            .iter()
            .filter(|s| s.plugin)
            .map(|s| s.config.name.clone())
            .collect();
        for name in ours {
            if wanted.iter().all(|w| w.name != name) {
                self.drop_named(&name);
            }
        }
        for config in wanted {
            self.add(config, true);
        }
    }

    /// The server as the user agreed to it, and whether a plugin brought it.
    pub fn config(&self, name: &str) -> Option<(ServerConfig, bool)> {
        let list = lock(&self.list);
        let found = list.iter().find(|s| s.config.name == name);
        found.map(|s| (s.config.clone(), s.plugin))
    }

    /// Starts one afresh, with keys and logins looked up again.
    pub fn restart(self: &Arc<Self>, name: &str) -> bool {
        let Some((config, plugin)) = self.config(name) else {
            return false;
        };
        self.drop_named(name);
        self.add(config, plugin);
        true
    }

    fn tell(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    /// The number goes up when something about a server has changed.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    async fn access(self: &Arc<Self>) -> Result<Option<Access>> {
        if self.data.is_none() {
            return Ok(None);
        }
        let this = self.clone();
        // The key store may be a program that has to be found first.
        tokio::task::spawn_blocking(move || {
            let data = this.data.as_deref().expect("checked");
            let open = || Access::open(data).map_err(|e| format!("{e:#}"));
            match this.access.get_or_init(open) {
                Ok(a) => Ok(Some(a.clone())),
                Err(e) => Err(anyhow!("{e}")),
            }
        })
        .await?
    }

    /// Gets a server going, and going again when its login was renewed, until it is not wanted any more.
    async fn look_after(self: Arc<Self>, server: Arc<Server>) {
        self.begin(&server, None).await;
        loop {
            let hub = lock(&server.life).hub.clone();
            let Some(hub) = hub else { return };
            let mut changes = hub.changes();
            loop {
                let state = hub.status().into_iter().next().map(|s| s.state);
                if matches!(&state, Some(State::Failed(why)) if refused(why)) {
                    break;
                }
                self.tell();
                tokio::select! {
                    _ = server.gone.cancelled() => return,
                    r = changes.changed() => if r.is_err() { return },
                }
                let now = lock(&server.life).hub.clone();
                if !now.is_some_and(|now| Arc::ptr_eq(&now, &hub)) {
                    break;
                }
            }
            let state = hub.status().into_iter().next().map(|s| s.state);
            let (same, header) = {
                let life = lock(&server.life);
                let same = life.hub.as_ref().is_some_and(|h| Arc::ptr_eq(h, &hub));
                (same, life.header.clone())
            };
            let failed = same && matches!(state, Some(State::Failed(_)));
            if failed && !self.renew(&server, header).await {
                self.tell();
                return;
            }
        }
    }

    /// The login was refused: tries a renewed one. False when only the user can help.
    async fn renew(self: &Arc<Self>, server: &Arc<Server>, seen: Option<String>) -> bool {
        let _one = server.renewing.lock().await;
        let (old, again) = {
            let mut life = lock(&server.life);
            if life.header != seen {
                // Somebody else has just done it.
                return life.hub.is_some();
            }
            let again = life.renewed.is_some_and(|at| at.elapsed() < RENEW);
            life.renewed = Some(Instant::now());
            (life.header.clone(), again)
        };
        let own = server.own_login();
        if old.is_none() || again {
            // One that brings its own header is not waiting for a login of ours.
            if !own && server.config.url.is_some() {
                lock(&server.life).why = Some(Why::SignIn {
                    again: old.is_some(),
                });
            }
            return false;
        }
        self.begin(server, old.as_deref()).await;
        lock(&server.life).hub.is_some()
    }

    async fn begin(self: &Arc<Self>, server: &Arc<Server>, refused: Option<&str>) {
        lock(&server.life).busy = true;
        let ready = self.ready(&server.config, refused).await;
        if server.gone.is_cancelled() {
            return;
        }
        let mut life = lock(&server.life);
        stop(life.hub.take());
        (life.busy, life.why) = (false, None);
        match ready {
            Ok((config, secrets)) => {
                life.secrets = secrets;
                let own = &server.config.headers;
                life.header = config
                    .headers
                    .iter()
                    .find(|(h, _)| h.eq_ignore_ascii_case("authorization"))
                    .filter(|(h, _)| !own.contains_key(*h))
                    .map(|(_, v)| v.clone());
                life.hub = Some(Arc::new(Hub::start(vec![config])));
            }
            Err(why) => life.why = Some(why),
        }
        drop(life);
        self.tell();
    }

    async fn ready(
        self: &Arc<Self>,
        config: &ServerConfig,
        refused: Option<&str>,
    ) -> Result<(ServerConfig, Vec<String>), Why> {
        let other = |e: anyhow::Error| Why::Other(format!("{e:#}"));
        let Some(access) = self.access().await.map_err(other)? else {
            return Ok((config.clone(), vec![]));
        };
        let missing = access.missing(config).map_err(other)?;
        if !missing.is_empty() {
            return Err(Why::Missing(missing));
        }
        let url = config.url.as_deref();
        let was = url.is_some_and(|u| access.sign_ins.signed(u).is_some());
        access.ready_with(config, refused).await.map_err(|e| {
            // The login service did not want it any more, so it was forgotten.
            match was && url.is_some_and(|u| access.sign_ins.signed(u).is_none()) {
                true => Why::SignIn { again: true },
                false => other(e),
            }
        })
    }

    /// Returns when none is starting any more.
    pub async fn settled(&self) {
        let mut changes = self.changed.subscribe();
        loop {
            let starting = |h: &Health| h.state == Doing::Starting;
            if !self.health().iter().any(starting) {
                return;
            }
            let _ = changes.changed().await;
        }
    }

    pub async fn shutdown(&self) {
        let list = std::mem::take(&mut *lock(&self.list));
        let hubs = list.iter().filter_map(|s| {
            s.gone.cancel();
            lock(&s.life).hub.take()
        });
        let ends = hubs.map(|h| tokio::spawn(async move { h.shutdown().await }));
        for end in ends.collect::<Vec<_>>() {
            let _ = end.await;
        }
    }

    pub fn health(&self) -> Vec<Health> {
        let list = lock(&self.list);
        list.iter().map(|s| s.health()).collect()
    }

    fn hubs(&self) -> Vec<Arc<Hub>> {
        let list = lock(&self.list);
        list.iter()
            .filter_map(|s| lock(&s.life).hub.clone())
            .collect()
    }

    fn find(&self, tool: &str) -> Option<(Arc<Server>, Arc<Hub>, ToolInfo)> {
        let list = lock(&self.list);
        list.iter().find_map(|s| {
            let hub = lock(&s.life).hub.clone()?;
            let info = hub.tool(tool)?;
            Some((s.clone(), hub, info))
        })
    }

    /// What `/mcp` and `rewind mcp` print.
    pub fn describe(&self) -> String {
        let mut out = String::new();
        for h in self.health() {
            let state = match &h.state {
                Doing::Starting => "starting".into(),
                Doing::Ready => match h.tools.len() {
                    1 => "ready, 1 tool".into(),
                    n => format!("ready, {n} tools"),
                },
                Doing::SignIn { again: false } => {
                    format!("wants you to sign in: rewind mcp login {}", h.name)
                }
                Doing::SignIn { again: true } => {
                    format!("your login has ended: rewind mcp login {}", h.name)
                }
                Doing::Missing(names) => format!(
                    "needs a value for {}: rewind mcp key {}",
                    names.join(" and "),
                    names[0]
                ),
                Doing::Failed(why) => format!("failed: {why}"),
                Doing::Stopped => "stopped".into(),
            };
            out.push_str(&format!("{}  {state}\n", h.name));
            if !h.tools.is_empty() {
                out.push_str(&format!("    {}\n", h.tools.join(", ")));
            }
            for note in h.notes {
                out.push_str(&format!("    note: {note}\n"));
            }
        }
        clean(out.trim_end())
    }
}

fn stop(hub: Option<Arc<Hub>>) {
    if let Some(hub) = hub {
        tokio::spawn(async move { hub.shutdown().await });
    }
}

impl Server {
    /// Its settings say how to get in, so it does not wait for a login of ours.
    fn own_login(&self) -> bool {
        let mut names = self.config.headers.keys();
        names.any(|h| h.eq_ignore_ascii_case("authorization"))
    }

    fn health(&self) -> Health {
        let life = lock(&self.life);
        let mut out = Health {
            name: self.config.name.clone(),
            plugin: self.plugin,
            state: Doing::Starting,
            tools: vec![],
            notes: vec![],
        };
        if life.busy {
            return out;
        }
        out.state = match &life.why {
            Some(Why::SignIn { again }) => Doing::SignIn { again: *again },
            Some(Why::Missing(names)) => Doing::Missing(names.clone()),
            Some(Why::Other(why)) => Doing::Failed(why.clone()),
            None => {
                let Some(hub) = &life.hub else { return out };
                let start = format!("mcp__{}__", self.config.name);
                let short = |t: ToolSpec| t.name.strip_prefix(&start).map(String::from);
                out.tools = hub.tools().into_iter().filter_map(short).collect();
                match hub.status().into_iter().next() {
                    Some(s) => {
                        let safe = |text: &String| without(text, &life.secrets);
                        out.notes = s.notes.iter().map(safe).collect();
                        match s.state {
                            State::Starting | State::Restarting => Doing::Starting,
                            State::Ready => Doing::Ready,
                            State::Stopped => Doing::Stopped,
                            // The one who looks after it is about to find out more.
                            State::Failed(why) if refused(&why) && !self.own_login() => {
                                Doing::Starting
                            }
                            State::Failed(why) => Doing::Failed(safe(&why)),
                        }
                    }
                    None => Doing::Stopped,
                }
            }
        };
        out
    }
}

/// What the engine gets of them.
pub struct Tools(pub Arc<Servers>);

#[async_trait]
impl ExtraTools for Tools {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0.hubs().iter().flat_map(|h| h.tools()).collect()
    }

    fn about(&self) -> String {
        let mut out = String::new();
        for text in self.0.hubs().iter().map(|h| h.prompt()) {
            // The first part is the same for all of them.
            let (common, own) = text.split_once("\n\n").unwrap_or((&text, ""));
            if out.is_empty() {
                out.push_str(common);
            }
            if !own.is_empty() {
                out.push_str("\n\n");
                out.push_str(own);
            }
        }
        out
    }

    fn approval(&self, tool: &str) -> Option<Approval> {
        if allows(&self.0.allowed, tool) {
            return None;
        }
        let (name, server) = match self.0.find(tool) {
            Some((_, _, i)) => (one_line(&i.tool), one_line(&i.server)),
            None => (one_line(tool), "?".into()),
        };
        Some(Approval {
            key: tool.into(),
            question: format!(
                "Allow the tool {name} of the MCP server {server} for this session? It runs outside the sandbox and \
                 cannot be undone."
            ),
        })
    }

    fn report(&self, args: &str) -> String {
        if let Some(name) = args.strip_prefix("restart ").map(str::trim) {
            return match self.0.restart(name) {
                true => format!("{name} is starting again."),
                false => format!("There is no server {name} that could be started."),
            };
        }
        match self.0.describe() {
            none if none.is_empty() => "No MCP servers are set up.".into(),
            text => text,
        }
    }

    async fn call(
        &self,
        tool: &str,
        args: &Value,
        cancel: CancellationToken,
    ) -> Result<(String, bool)> {
        let Some((server, hub, _)) = self.0.find(tool) else {
            bail!("There is no tool `{tool}`. Its MCP server may have removed it.");
        };
        let header = lock(&server.life).header.clone();
        let signed = header.is_some();
        // What went wrong is read by the model, and may tell how the server was started.
        let safe = |e: anyhow::Error| {
            let secrets = lock(&server.life).secrets.clone();
            anyhow!("{}", without(&format!("{e:#}"), &secrets))
        };
        match hub.call(tool, args, cancel.clone()).await {
            // A login that has ended. The server turned the call away, so it has done nothing yet.
            Err(e) if signed && refused(&format!("{e:#}")) => {
                let renewed = tokio::select! {
                    _ = cancel.cancelled() => bail!("cancelled by user"),
                    renewed = self.0.renew(&server, header) => renewed,
                };
                let hub = lock(&server.life).hub.clone();
                self.0.tell();
                match hub.filter(|_| renewed) {
                    Some(hub) => {
                        hub.settled().await;
                        hub.call(tool, args, cancel).await.map_err(safe)
                    }
                    None => bail!(
                        "The login of the MCP server {} has ended. The user has to sign in again, with /mcp.",
                        server.config.name
                    ),
                }
            }
            other => other.map_err(safe),
        }
    }
}
