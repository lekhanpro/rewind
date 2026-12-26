//! One language server: the protocol, the files it has open, and when it has finished thinking.

use crate::{news::twins, table::Traits};
use anyhow::{Context, Result, bail, ensure};
use rw_core::{ChangeKind, Diagnostic, Severity};
use rw_layers::{Moved, Service};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{ChildStderr, ChildStdin, ChildStdout},
    sync::{Notify, mpsc, oneshot},
    time::{Instant, sleep, sleep_until, timeout_at},
};

/// A server that answers nothing for so long after its start will not do so later.
const START: Duration = Duration::from_secs(60);
/// More open files cost memory, and time after every change.
const MAX_OPEN: usize = 24;
const MAX_MESSAGE: usize = 64 << 20;
/// Problems of one file. A generated file can have any number.
const MAX_PROBLEMS: usize = 500;
/// After its last word about files a server that has said all that is expected may still add something.
const QUIET: Duration = Duration::from_millis(150);
/// Some say nothing about a file without problems. So this long without a word means there are none.
const SILENCE: Duration = Duration::from_millis(1500);
/// How long a compiler may take to be started after it was asked for.
const ASKED: Duration = Duration::from_secs(3);

pub struct Client {
    traits: Arc<Traits>,
    project: PathBuf,
    shared: Arc<Shared>,
}

struct Shared {
    state: Mutex<State>,
    /// Something happened that may matter to those who wait.
    news: Notify,
    out: mpsc::UnboundedSender<Value>,
    traits: Arc<Traits>,
    project: PathBuf,
}

struct State {
    next: i64,
    /// Ends as soon as the server is of no use any more; says why.
    dead: Option<String>,
    started: Option<Result<Value, String>>,
    docs: BTreeMap<PathBuf, Doc>,
    clock: u64,
    pushed: BTreeMap<PathBuf, Vec<Diagnostic>>,
    pulled: BTreeMap<PathBuf, Vec<Diagnostic>>,
    /// Questions about files under way.
    pulls: HashMap<i64, PathBuf>,
    /// Other questions, with who waits for the answer.
    asked: HashMap<i64, oneshot::Sender<Result<Value, i64>>>,
    /// What it says it can do.
    can: Value,
    can_pull: bool,
    work: BTreeSet<String>,
    ready: bool,
    check: Check,
    /// The last sign of life, or the last change that we sent.
    last: Instant,
    stderr: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Check {
    Idle,
    /// To be asked for once the server is ready.
    Wanted,
    Asked(Instant),
    Running,
}

struct Doc {
    version: i32,
    text: String,
    used: u64,
    /// It has said something about this version.
    pushed: bool,
    /// To be asked about.
    stale: bool,
}

impl Client {
    pub async fn start(
        service: &mut Service,
        traits: &Traits,
        project: &Path,
        root: &Path,
    ) -> Result<Client> {
        let io = (service.stdin.take()).zip(service.stdout.take().zip(service.stderr.take()));
        let (stdin, (stdout, stderr)) = io.context("the server has no pipes")?;
        let (out, queue) = mpsc::unbounded_channel();
        let traits = Arc::new(traits.clone());
        let state = State {
            next: 1,
            dead: None,
            started: None,
            docs: BTreeMap::new(),
            clock: 0,
            pushed: BTreeMap::new(),
            pulled: BTreeMap::new(),
            pulls: HashMap::new(),
            asked: HashMap::new(),
            can: Value::Null,
            can_pull: false,
            work: BTreeSet::new(),
            ready: !traits.tells,
            check: match traits.ask {
                Some(_) => Check::Wanted,
                None => Check::Idle,
            },
            last: Instant::now(),
            stderr: String::new(),
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            news: Notify::new(),
            out,
            traits: traits.clone(),
            project: project.into(),
        });
        tokio::spawn(write(stdin, queue));
        tokio::spawn(read(stdout, shared.clone()));
        tokio::spawn(listen(stderr, shared.clone()));
        let client = Client {
            traits,
            project: project.into(),
            shared,
        };
        client.initialize(service, root).await?;
        Ok(client)
    }

    async fn initialize(&self, service: &Service, root: &Path) -> Result<()> {
        let uri = uri(&self.project.join(root));
        let name = root.file_name().or(self.project.file_name());
        let settings = &self.traits.settings;
        // Some want them without their own name around them.
        let options = match settings.as_object().filter(|o| o.len() == 1) {
            Some(only) => only.values().next().cloned().unwrap_or_default(),
            None => settings.clone(),
        };
        let params = json!({
            // Ours means nothing in there, and servers end when that process does not exist.
            "processId": null,
            "clientInfo": {"name": "rewind", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": uri,
            "rootPath": self.project.join(root),
            "workspaceFolders": [{"uri": uri, "name": name.unwrap_or_default().to_string_lossy()}],
            "initializationOptions": options,
            "capabilities": {
                // Columns then count characters, which is what people and models mean.
                "general": {"positionEncodings": ["utf-32", "utf-16"]},
                "textDocument": {
                    "synchronization": {"didSave": true},
                    "publishDiagnostics": {"versionSupport": true, "codeDescriptionSupport": false},
                    "diagnostic": {"dynamicRegistration": false, "relatedDocumentSupport": false},
                    "definition": {"linkSupport": false},
                    "references": {},
                    "hover": {"contentFormat": ["plaintext", "markdown"]},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                },
                "window": {"workDoneProgress": true},
                "workspace": {
                    "symbol": {},
                    "configuration": true,
                    "workspaceFolders": true,
                    "didChangeConfiguration": {"dynamicRegistration": false},
                    // Without this some set up watchers of their own, for the whole project.
                    "didChangeWatchedFiles": {"dynamicRegistration": true},
                    "diagnostics": {"refreshSupport": true},
                },
                "experimental": {"serverStatusNotification": true},
            },
        });
        self.shared
            .send(json!({"id": 0, "method": "initialize", "params": params}));
        let end = Instant::now() + START;
        let answer = loop {
            let news = self.shared.news.notified();
            if let Some(answer) = self.shared.state().started.take() {
                break answer;
            }
            tokio::select! {
                _ = news => {}
                _ = service.ended() => bail!("{}", self.obituary(service).await),
                _ = sleep_until(end) => bail!("it did not answer within {} seconds", START.as_secs()),
            }
        };
        let answer = answer.map_err(anyhow::Error::msg)?;
        let provider = &answer["capabilities"]["diagnosticProvider"];
        {
            let mut state = self.shared.state();
            state.can_pull = provider.is_object();
            state.can = answer["capabilities"].clone();
            state.last = Instant::now();
        }
        self.shared.notify("initialized", json!({}));
        if settings.is_object() {
            let changed = json!({"settings": settings});
            self.shared
                .notify("workspace/didChangeConfiguration", changed);
        }
        Ok(())
    }

    /// Why it ended, in one line, with its own last words.
    async fn obituary(&self, service: &Service) -> String {
        // They may still be on the way.
        tokio::time::sleep(Duration::from_millis(50)).await;
        last_words(&self.shared.state().stderr, &service.why())
    }

    /// Pass on what `Service::go` has changed.
    pub fn moved(&self, moved: &[Moved]) {
        if moved.is_empty() {
            return;
        }
        let mut events = vec![];
        for m in moved {
            let kind = match m.kind {
                ChangeKind::Added => 1,
                ChangeKind::Modified => 2,
                ChangeKind::Deleted => 3,
            };
            events.push(json!({"uri": uri(&self.project.join(&m.path)), "type": kind}));
            if !self.is_open(&m.path) {
                continue;
            }
            match m.data.as_deref().map(std::str::from_utf8) {
                Some(Ok(text)) => self.show(&m.path, "", text),
                _ => self.close(&m.path),
            }
        }
        self.shared.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": events}),
        );
        let mut state = self.shared.state();
        // One file can cause problems in any other.
        state.docs.values_mut().for_each(|d| d.stale = true);
        state.last = Instant::now();
        if self.traits.ask.is_some() {
            state.check = Check::Wanted;
        }
        self.shared.tick(&mut state);
    }

    pub fn is_open(&self, path: &Path) -> bool {
        self.shared.state().docs.contains_key(path)
    }

    pub fn open_files(&self) -> Vec<PathBuf> {
        self.shared.state().docs.keys().cloned().collect()
    }

    /// Open the file, or change it to this text. `id` is the name of its language.
    pub fn show(&self, path: &Path, id: &str, text: &str) {
        let uri = uri(&self.project.join(path));
        let mut state = self.shared.state();
        state.clock += 1;
        let clock = state.clock;
        if let Some(doc) = state.docs.get_mut(path) {
            doc.used = clock;
            if *doc.text == *text {
                return;
            }
            doc.version += 1;
            doc.text = text.into();
            (doc.pushed, doc.stale) = (false, true);
            let document = json!({"uri": uri, "version": doc.version});
            state.last = Instant::now();
            let changes = json!([{"text": text}]);
            let change = json!({"textDocument": document, "contentChanges": changes});
            self.shared.notify("textDocument/didChange", change);
            let saved = json!({"textDocument": {"uri": uri}, "text": text});
            self.shared.notify("textDocument/didSave", saved);
            return;
        }
        while state.docs.len() >= MAX_OPEN {
            let oldest = state.docs.iter().min_by_key(|(_, d)| d.used);
            let Some(path) = oldest.map(|(p, _)| p.clone()) else {
                break;
            };
            self.forget(&mut state, &path);
        }
        let doc = Doc {
            version: 1,
            text: text.into(),
            used: clock,
            pushed: false,
            stale: true,
        };
        state.docs.insert(path.into(), doc);
        state.last = Instant::now();
        let document = json!({"uri": uri, "languageId": id, "version": 1, "text": text});
        self.shared
            .notify("textDocument/didOpen", json!({"textDocument": document}));
    }

    pub fn close(&self, path: &Path) {
        self.forget(&mut self.shared.state(), path);
    }

    fn forget(&self, state: &mut State, path: &Path) {
        if state.docs.remove(path).is_some() {
            state.pulled.remove(path);
            state.last = Instant::now();
            let document = json!({"uri": uri(&self.project.join(path))});
            self.shared
                .notify("textDocument/didClose", json!({"textDocument": document}));
            if !self.traits.whole {
                state.pushed.remove(path);
            }
        }
    }

    /// Wait until it has said all it has to say about the files as they are. False when `until` came first.
    pub async fn settle(&self, until: Instant) -> bool {
        loop {
            let news = self.shared.news.notified();
            let next = {
                let mut state = self.shared.state();
                self.shared.tick(&mut state);
                match state.calm(&self.traits) {
                    Calm::Yes => return true,
                    _ if state.dead.is_some() => return false,
                    Calm::At(when) => when,
                    Calm::No => until,
                }
            };
            if Instant::now() >= until {
                return false;
            }
            tokio::select! {
                _ = news => {}
                _ = sleep_until(next.min(until)) => {}
            }
        }
    }

    /// Wait until it knows the project well enough to be asked about it. False when `until` came first.
    pub async fn ready(&self, until: Instant) -> bool {
        loop {
            let news = self.shared.news.notified();
            {
                let state = self.shared.state();
                if state.dead.is_some() {
                    return false;
                }
                if state.ready && state.work.is_empty() {
                    return true;
                }
            }
            if timeout_at(until, news).await.is_err() {
                return false;
            }
        }
    }

    /// Whether it says that it can do this, such as `hoverProvider`.
    pub fn can(&self, what: &str) -> bool {
        let state = self.shared.state();
        !matches!(state.can[what], Value::Null | Value::Bool(false))
    }

    /// The column of byte `at` in `line`, as this server counts.
    pub fn column(&self, line: &str, at: usize) -> u32 {
        let before = &line[..at];
        let units = match self.shared.state().can["positionEncoding"].as_str() {
            Some("utf-8") => before.len(),
            Some("utf-32") => before.chars().count(),
            _ => before.encode_utf16().count(),
        };
        units as u32
    }

    /// Ask it something, and again if files changed under it.
    pub async fn ask(&self, method: &str, params: Value, until: Instant) -> Result<Value> {
        for _ in 0..5 {
            let (tell, answer) = oneshot::channel();
            let id = {
                let mut state = self.shared.state();
                let id = state.next;
                state.next += 1;
                state.asked.insert(id, tell);
                id
            };
            self.shared
                .send(json!({"id": id, "method": method, "params": params}));
            match timeout_at(until, answer).await {
                Ok(Ok(Ok(answer))) => return Ok(answer),
                // The content was modified, or it changed its mind.
                Ok(Ok(Err(-32801 | -32802))) => sleep(QUIET).await,
                Ok(Ok(Err(code))) => bail!("it refused, with error {code}"),
                Ok(Err(_)) => bail!("it ended"),
                Err(_) => {
                    self.shared.state().asked.remove(&id);
                    self.shared.notify("$/cancelRequest", json!({"id": id}));
                    bail!("it took too long");
                }
            }
        }
        bail!("the files keep changing")
    }

    /// Whether it is still at work, for the user.
    pub fn is_busy(&self) -> bool {
        let state = self.shared.state();
        !state.ready || !state.work.is_empty() || state.check == Check::Running
    }

    /// All that is known. With `sure`, only what is certain to be about the files as they are now.
    pub fn problems(&self, sure: bool) -> Vec<Diagnostic> {
        let state = self.shared.state();
        let current = |path: &PathBuf, pushed: bool| {
            !sure
                || state.docs.get(path).is_some_and(|d| {
                    if pushed {
                        // A compiler may still speak about what was there before.
                        d.pushed && self.traits.ask.is_none()
                    } else {
                        !d.stale && !state.pulls.values().any(|p| p == path)
                    }
                })
        };
        let of = |all: &BTreeMap<PathBuf, Vec<Diagnostic>>, pushed: bool| {
            let known = all.iter().filter(|(p, _)| current(p, pushed));
            known.flat_map(|(_, d)| d.clone()).collect::<Vec<_>>()
        };
        let mut out = of(&state.pushed, true);
        for d in of(&state.pulled, false) {
            if !out.iter().any(|o| twins(o, &d)) {
                out.push(d);
            }
        }
        out
    }

    /// What opening files has brought to light. The rest a server says about them anyway.
    pub fn by_opening(&self) -> Vec<Diagnostic> {
        let state = self.shared.state();
        let pushed = state.pushed.values().filter(|_| !self.traits.whole);
        pushed
            .chain(state.pulled.values())
            .flatten()
            .cloned()
            .collect()
    }

    pub fn tick(&self) {
        self.shared.tick(&mut self.shared.state());
    }

    /// Why it is of no use any more, though its process may still be there.
    pub fn dead(&self) -> Option<String> {
        let state = self.shared.state();
        let why = state.dead.as_deref()?;
        Some(last_words(&state.stderr, why))
    }

    pub fn stderr(&self) -> String {
        self.shared.state().stderr.clone()
    }
}

enum Calm {
    Yes,
    /// Perhaps then.
    At(Instant),
    /// Not before it says something.
    No,
}

impl State {
    fn calm(&self, traits: &Traits) -> Calm {
        if self.dead.is_some() || !self.ready || !self.work.is_empty() {
            return Calm::No;
        }
        match self.check {
            Check::Idle => {}
            Check::Asked(when) if when.elapsed() >= ASKED => {}
            Check::Asked(when) => return Calm::At(when + ASKED),
            Check::Wanted | Check::Running => return Calm::No,
        }
        let mut wait = QUIET;
        if self.can_pull {
            if !self.pulls.is_empty() || self.docs.values().any(|d| d.stale) {
                return Calm::No;
            }
        } else if self.docs.values().any(|d| !d.pushed) || (traits.whole && traits.ask.is_none()) {
            wait = SILENCE;
        }
        match self.last + wait {
            when if when <= Instant::now() => Calm::Yes,
            when => Calm::At(when),
        }
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, mut message: Value) {
        message["jsonrpc"] = "2.0".into();
        // Fails only when the server is gone, which is noticed elsewhere.
        let _ = self.out.send(message);
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(json!({"method": method, "params": params}));
    }

    /// Ask what there is to be asked.
    fn tick(&self, state: &mut State) {
        if state.dead.is_some() || !state.ready {
            return;
        }
        if state.can_pull {
            let mut asked = state.pulls.values().cloned().collect::<BTreeSet<_>>();
            let stale = state.docs.iter().filter(|(_, d)| d.stale);
            let ask: Vec<_> = stale.map(|(p, _)| p.clone()).collect();
            for path in ask {
                // An answer under way may be about the old text.
                if !asked.insert(path.clone()) {
                    state.pulls.retain(|_, p| *p != path);
                }
                let id = state.next;
                state.next += 1;
                let document = json!({"textDocument": {"uri": uri(&self.project.join(&path))}});
                self.send(
                    json!({"id": id, "method": "textDocument/diagnostic", "params": document}),
                );
                if let Some(doc) = state.docs.get_mut(&path) {
                    doc.stale = false;
                }
                state.pulls.insert(id, path);
            }
        }
        if let (Check::Wanted, Some(method)) = (state.check, &self.traits.ask) {
            self.notify(method, json!({"textDocument": null}));
            state.check = Check::Asked(Instant::now());
            state.last = Instant::now();
        }
    }

    fn handle(&self, message: Value) {
        let mut state = self.state();
        let method = message["method"].as_str().unwrap_or("");
        let params = &message["params"];
        match (message.get("id"), method) {
            (Some(id), "") => self.answered(&mut state, id, &message),
            (Some(id), _) => {
                let mut answer = json!({"id": id, "result": null});
                match method {
                    "workspace/configuration" => {
                        let items = params["items"].as_array().cloned().unwrap_or_default();
                        let of = |i: &Value| self.setting(i["section"].as_str().unwrap_or(""));
                        answer["result"] = items.iter().map(of).collect();
                    }
                    "workspace/workspaceFolders" => {}
                    "workspace/applyEdit" => answer["result"] = json!({"applied": false}),
                    "workspace/diagnostic/refresh" => {
                        state.docs.values_mut().for_each(|d| d.stale = true);
                    }
                    "client/registerCapability"
                    | "client/unregisterCapability"
                    | "window/showMessageRequest"
                    | "window/workDoneProgress/create"
                    | "workspace/codeLens/refresh"
                    | "workspace/inlayHint/refresh"
                    | "workspace/semanticTokens/refresh" => {}
                    _ => {
                        let error = json!({"code": -32601, "message": "not supported"});
                        answer = json!({"id": id, "error": error});
                    }
                }
                self.send(answer);
            }
            (None, "textDocument/publishDiagnostics") => {
                let Some(path) = self.relative(&params["uri"]) else {
                    return;
                };
                let version = params["version"].as_i64();
                if let Some(doc) = state.docs.get_mut(&path) {
                    if version.is_some_and(|v| v < doc.version.into()) {
                        return;
                    }
                    doc.pushed = true;
                }
                let mut found = self.list(&path, &params["diagnostics"]);
                if !self.traits.whole && !state.docs.contains_key(&path) {
                    // It was closed while this was on its way.
                    found.clear();
                }
                if found.is_empty() {
                    state.pushed.remove(&path);
                } else {
                    state.pushed.insert(path, found);
                }
                state.last = Instant::now();
            }
            (None, "experimental/serverStatus") => {
                state.ready = params["quiescent"] != false;
                state.last = Instant::now();
            }
            (None, "$/progress") => self.progress(&mut state, params),
            _ => return,
        }
        self.tick(&mut state);
        drop(state);
        self.news.notify_waiters();
    }

    fn answered(&self, state: &mut State, id: &Value, message: &Value) {
        if id == 0 {
            let error = &message["error"];
            state.started = Some(match error.is_null() {
                true => Ok(message["result"].clone()),
                false => Err(error["message"].as_str().unwrap_or("it refused").into()),
            });
            return;
        }
        if let Some(tell) = id.as_i64().and_then(|id| state.asked.remove(&id)) {
            let _ = tell.send(match message["error"].is_null() {
                true => Ok(message["result"].clone()),
                false => Err(message["error"]["code"].as_i64().unwrap_or(0)),
            });
            return;
        }
        let Some(path) = id.as_i64().and_then(|id| state.pulls.remove(&id)) else {
            return;
        };
        state.last = Instant::now();
        // The file or something it depends on changed before the answer was ready.
        if [-32801, -32802].contains(&message["error"]["code"].as_i64().unwrap_or(0)) {
            if let Some(doc) = state.docs.get_mut(&path) {
                doc.stale = true;
            }
            return;
        }
        if message["result"]["kind"] != "unchanged" && state.docs.contains_key(&path) {
            let found = self.list(&path, &message["result"]["items"]);
            state.pulled.insert(path, found);
        }
    }

    fn progress(&self, state: &mut State, params: &Value) {
        let token = params["token"].to_string();
        if let Some(names) = &self.traits.work
            && !names.iter().any(|n| token.contains(n))
        {
            return;
        }
        state.last = Instant::now();
        let check = self.traits.ask.is_some();
        match params["value"]["kind"].as_str() {
            Some("begin") if check => state.check = Check::Running,
            Some("begin") => {
                state.work.insert(token);
            }
            // Otherwise it is the end of one that was cut off by the next.
            Some("end") if check && state.check == Check::Running => state.check = Check::Idle,
            Some("end") => {
                state.work.remove(&token);
            }
            _ => {}
        }
    }

    fn setting(&self, section: &str) -> Value {
        let all = &self.traits.settings;
        let found = section.split('.').filter(|s| !s.is_empty());
        found.fold(all, |at, name| &at[name]).clone()
    }

    fn relative(&self, uri: &Value) -> Option<PathBuf> {
        let path = from_uri(uri.as_str()?)?;
        Some(path.strip_prefix(&self.project).ok()?.into())
    }

    fn list(&self, path: &Path, items: &Value) -> Vec<Diagnostic> {
        let items = items.as_array().map_or(&[][..], |a| a);
        if let Some((sign, files)) = &self.traits.blind {
            let there = |dir: &Path| {
                files
                    .iter()
                    .any(|f| self.project.join(dir).join(f).exists())
            };
            if items.iter().any(|i| i["code"] == **sign) && !path.ancestors().skip(1).any(there) {
                return vec![];
            }
        }
        let some = items.iter().take(MAX_PROBLEMS);
        some.map(|item| diagnostic(path, item)).collect()
    }

    fn die(&self, why: &str) {
        let mut state = self.state();
        state.dead.get_or_insert(why.into());
        state.asked.clear();
        drop(state);
        self.news.notify_waiters();
    }
}

/// What it said last, or else how it ended.
pub fn last_words(stderr: &str, why: &str) -> String {
    let mut lines = stderr.lines().map(str::trim).filter(|l| !l.is_empty());
    // Usage hints and stack traces follow the reason.
    let error = lines.clone().find(|l| l.to_lowercase().contains("error"));
    let line = error.or(lines.next_back()).unwrap_or("");
    let cut: String = line.chars().take(200).collect();
    match (cut.is_empty(), why.is_empty()) {
        (true, true) => "it was stopped".into(),
        (true, false) => why.into(),
        (false, true) => cut,
        (false, false) => format!("{why}: {cut}"),
    }
}

fn diagnostic(path: &Path, item: &Value) -> Diagnostic {
    let start = &item["range"]["start"];
    let number = |v: &Value| v.as_u64().unwrap_or(0).min(u32::MAX as u64 - 1) as u32 + 1;
    // Where a lint is set is said only the first time, so the same problem would look like another one.
    let noise = |l: &&str| l.starts_with("`#[") || l.starts_with("for further information visit");
    let text = item["message"].as_str().unwrap_or("").trim();
    let lines: Vec<_> = text.lines().filter(|l| !noise(l)).collect();
    let mut message = lines.join("\n");
    let code = match &item["code"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    if !code.is_empty() {
        message += &format!(" [{code}]");
    }
    Diagnostic {
        path: path.into(),
        line: number(&start["line"]),
        column: number(&start["character"]),
        severity: match item["severity"].as_u64() {
            Some(1) | None => Severity::Error,
            Some(2) => Severity::Warning,
            _ => Severity::Hint,
        },
        message,
        source: item["source"].as_str().unwrap_or("").into(),
    }
}

async fn write(mut to: ChildStdin, mut queue: mpsc::UnboundedReceiver<Value>) {
    while let Some(message) = queue.recv().await {
        let body = message.to_string();
        let head = format!("Content-Length: {}\r\n\r\n", body.len());
        let sent = async {
            to.write_all(head.as_bytes()).await?;
            to.write_all(body.as_bytes()).await?;
            to.flush().await
        };
        if sent.await.is_err() {
            return;
        }
    }
}

async fn read(from: ChildStdout, shared: Arc<Shared>) {
    let mut from = BufReader::new(from);
    let why = loop {
        match frame(&mut from).await {
            Ok(Some(message)) => shared.handle(message),
            Ok(None) => break "it closed the connection".into(),
            Err(e) => break format!("it does not keep to the protocol: {e:#}"),
        }
    };
    shared.die(&why);
}

async fn frame(from: &mut (impl AsyncBufReadExt + Unpin)) -> Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        let n = (&mut *from).take(64 << 10).read_line(&mut line).await?;
        if n == 0 {
            return Ok(None);
        }
        let line = line.trim();
        if line.is_empty() {
            // Anything else before the first header is noise, such as a line meant for the terminal.
            if length.is_some() {
                break;
            }
        } else if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let length = length.unwrap_or(0);
    ensure!(length <= MAX_MESSAGE, "a message of {length} bytes");
    let mut body = vec![0; length];
    from.read_exact(&mut body).await?;
    Ok(Some(serde_json::from_slice(&body)?))
}

/// Keeps the end of what it writes there, and keeps it from blocking.
async fn listen(mut from: ChildStderr, shared: Arc<Shared>) {
    let mut keep = |text: &str| {
        let mut state = shared.state();
        state.stderr.push_str(text);
        let mut cut = state.stderr.len().saturating_sub(4096);
        while !state.stderr.is_char_boundary(cut) {
            cut += 1;
        }
        state.stderr.drain(..cut);
    };
    pump(&mut from, &mut keep).await;
}

pub async fn pump(from: &mut (impl AsyncRead + Unpin), keep: &mut impl FnMut(&str)) {
    let mut buf = vec![0; 8 << 10];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        keep(&String::from_utf8_lossy(&buf[..n]));
    }
}

pub fn uri(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::from("file://");
    for b in path.as_os_str().as_bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            _ => out += &format!("%{b:02X}"),
        }
    }
    out
}

pub fn from_uri(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = uri.strip_prefix("file://")?.bytes();
    let mut out = vec![];
    while let Some(b) = bytes.next() {
        if b != b'%' {
            out.push(b);
            continue;
        }
        let digit = |b: Option<u8>| (b? as char).to_digit(16);
        out.push((digit(bytes.next())? * 16 + digit(bytes.next())?) as u8);
    }
    Some(std::ffi::OsString::from_vec(out).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_survive_the_trip() {
        let path = Path::new("/home/a b/é#?%/x+y@(1).rs");
        assert_eq!(
            uri(path),
            "file:///home/a%20b/%C3%A9%23%3F%25/x%2By%40%281%29.rs"
        );
        assert_eq!(from_uri(&uri(path)).unwrap(), path);
        for bad in ["untitled:1", "file:///a%2", "file:///a%zz"] {
            assert_eq!(from_uri(bad), None);
        }
    }

    #[tokio::test]
    async fn frames() {
        let mut from: &[u8] =
            b"hello\nContent-Type: x\r\ncontent-length: 2\r\n\r\n{}Content-Length: 1\r\n\r\n7";
        assert_eq!(frame(&mut from).await.unwrap(), Some(json!({})));
        assert_eq!(frame(&mut from).await.unwrap(), Some(json!(7)));
        assert_eq!(frame(&mut from).await.unwrap(), None);
        let mut bad: &[u8] = b"Content-Length: 99999999999\r\n\r\n";
        assert!(frame(&mut bad).await.is_err());
        let mut cut: &[u8] = b"Content-Length: 9\r\n\r\n{}";
        assert!(frame(&mut cut).await.is_err());
    }

    #[test]
    fn problems_are_put_into_words() {
        let item = json!({
            "range": {"start": {"line": 4, "character": 2}},
            "severity": 2, "code": "unused_variables", "source": "rustc",
            "message": "unused variable: `x`\n`#[warn(unused_variables)]` on by default",
        });
        let d = diagnostic(Path::new("a.rs"), &item);
        assert_eq!((d.line, d.column, d.severity), (5, 3, Severity::Warning));
        assert_eq!(d.message, "unused variable: `x` [unused_variables]");
        let bare = diagnostic(Path::new("a.rs"), &json!({"message": "m", "code": 7}));
        assert_eq!((bare.line, bare.message.as_str()), (1, "m [7]"));
    }

    #[test]
    fn last_words_are_short() {
        let shim = "error: Unknown binary 'rust-analyzer' in official toolchain 'stable'.\n";
        let line = last_words(shim, "it ended with exit code 1");
        assert!(line.starts_with("it ended with exit code 1: error: Unknown binary"));
        assert_eq!(last_words("", ""), "it was stopped");
    }
}
