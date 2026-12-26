//! In-memory stand-ins for the file layers and the model.
#![allow(dead_code)]

use anyhow::{anyhow, bail, ensure};
use async_trait::async_trait;
use rw_core::*;
use rw_engine::{Options, Places};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Default)]
struct Layer {
    parents: Vec<LayerId>,
    files: BTreeMap<String, Vec<u8>>,
    shell: HashSet<String>,
    gone: HashSet<String>,
    open: bool,
}

#[derive(Default)]
pub struct FakeFiles {
    pub real: Mutex<BTreeMap<String, Vec<u8>>>,
    layers: Mutex<HashMap<LayerId, Layer>>,
    pub abandoned: Mutex<Vec<LayerId>>,
    pub conflicts: Mutex<Vec<String>>,
    pub networked: Mutex<Vec<String>>,
    /// The hosts that commands could reach, for each that had any.
    pub reached: Mutex<Vec<String>>,
    /// Paths that count as git-ignored.
    pub ignored: Mutex<Vec<String>>,
    /// Writing fails after so many more. None for never.
    pub writes: Mutex<Option<usize>>,
    /// Calls of plan_apply.
    pub plans: AtomicUsize,
}

fn lines(b: Option<&Vec<u8>>) -> u32 {
    b.map_or(0, |b| String::from_utf8_lossy(b).lines().count() as u32)
}

impl FakeFiles {
    pub fn new(files: &[(&str, &str)]) -> Arc<Self> {
        let me = Self::default();
        for (p, t) in files {
            me.real
                .lock()
                .unwrap()
                .insert(p.to_string(), t.as_bytes().to_vec());
        }
        Arc::new(me)
    }

    pub fn ids(&self) -> Vec<LayerId> {
        let mut ids: Vec<_> = self.layers.lock().unwrap().keys().copied().collect();
        ids.sort();
        ids
    }

    pub fn open_layers(&self) -> usize {
        self.layers
            .lock()
            .unwrap()
            .values()
            .filter(|l| l.open)
            .count()
    }

    fn view(&self, layer: LayerId) -> anyhow::Result<BTreeMap<String, Vec<u8>>> {
        let mut out = self.real.lock().unwrap().clone();
        let layers = self.layers.lock().unwrap();
        let top = layers.get(&layer).ok_or(anyhow!("no layer {layer}"))?;
        for id in top.parents.iter().chain([&layer]) {
            out.extend(layers[id].files.clone());
            out.retain(|p, _| !layers[id].gone.contains(p));
        }
        Ok(out)
    }

    pub fn text(&self, layer: LayerId, path: &str) -> Option<String> {
        self.view(layer)
            .unwrap()
            .get(path)
            .map(|b| String::from_utf8_lossy(b).into_owned())
    }

    fn put(&self, layer: LayerId, path: &str, data: &[u8], shell: bool) -> anyhow::Result<()> {
        let mut layers = self.layers.lock().unwrap();
        let l = layers.get_mut(&layer).ok_or(anyhow!("no layer {layer}"))?;
        ensure!(l.open, "layer {layer} is closed");
        l.files.insert(path.into(), data.to_vec());
        if shell {
            l.shell.insert(path.into());
        }
        Ok(())
    }
}

impl FakeFiles {
    /// The commands that merging the work of an agent uses: what kind each file is, deleting, and making it a program.
    fn merging(&self, layer: LayerId, command: &str) -> anyhow::Result<Option<String>> {
        let names = |s: &str| -> Vec<String> {
            let quoted = s.split('\'').skip(1).step_by(2);
            quoted
                .map(|p| p.trim_start_matches("./").to_string())
                .collect()
        };
        if command.starts_with("if [ -L ") {
            let view = self.view(layer)?;
            let kinds = command.lines().map(|l| match view.get(&names(l)[0]) {
                Some(b) if b.starts_with(b"#!") => "X\n",
                Some(b) if b.starts_with(b"link ") => "L\n",
                _ => "F\n",
            });
            return Ok(Some(kinds.collect()));
        }
        if command.starts_with("look() {") {
            let view = self.view(layer)?;
            let lines = command.lines().filter(|l| l.starts_with("look '"));
            let looks = lines.map(|l| match view.get(&names(l)[0]) {
                None => "-\n".to_string(),
                Some(b) if b.starts_with(b"link ") => "L bGluaw==\n".into(),
                Some(b) => {
                    let kind = if b.starts_with(b"#!") { "X" } else { "F" };
                    let hash = b.iter().map(|b| format!("{b:02x}")).collect::<String>();
                    format!("{kind} {} h{hash}\n", b.len())
                }
            });
            return Ok(Some(looks.collect()));
        }
        if command.starts_with("if [ -d ") {
            return Ok(Some(String::new()));
        }
        if !command.starts_with("rm -f -- ") && !command.starts_with("{ [ -x ") {
            return Ok(None);
        }
        for part in command.split(" && ").filter(|p| p.starts_with("rm")) {
            let mut layers = self.layers.lock().unwrap();
            let l = layers.get_mut(&layer).ok_or(anyhow!("no layer"))?;
            for name in names(part) {
                l.files.remove(&name);
                l.gone.insert(name);
            }
        }
        Ok(Some(String::new()))
    }
}

#[async_trait]
impl Files for FakeFiles {
    async fn begin(&self, layer: LayerId, parents: &[LayerId]) -> anyhow::Result<()> {
        let mut layers = self.layers.lock().unwrap();
        ensure!(!layers.contains_key(&layer), "layer {layer} used twice");
        for p in parents {
            ensure!(
                layers.get(p).is_some_and(|l| !l.open),
                "parent {p} not committed"
            );
        }
        let new = Layer {
            parents: parents.to_vec(),
            open: true,
            ..Default::default()
        };
        layers.insert(layer, new);
        Ok(())
    }

    async fn exec_reaching(
        &self,
        layer: LayerId,
        cmd: Exec,
        hosts: &[Site],
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        let hosts: Vec<_> = hosts.iter().map(Site::to_string).collect();
        self.reached.lock().unwrap().push(hosts.join(" "));
        self.exec(layer, cmd, out, cancel).await
    }

    /// Understands: `put FILE TEXT`, `has FILE TEXT`, `hang [FILE]`, `say TEXT`, `shout TEXT` (fails), `flood N`, `panic`, `false`.
    async fn exec(
        &self,
        layer: LayerId,
        cmd: Exec,
        out: mpsc::Sender<(Stream, String)>,
        cancel: CancellationToken,
    ) -> anyhow::Result<ExecResult> {
        if cmd.network {
            self.networked.lock().unwrap().push(cmd.command.clone());
        }
        if cmd.command.contains("pdftotext") {
            // What follows the first line of a fake PDF is its text.
            let pdf = self.view(layer)?.remove(".rewind-reads-this.pdf");
            let pdf = String::from_utf8(pdf.ok_or(anyhow!("no PDF"))?)?;
            let text = pdf.split_once('\n').map(|p| p.1.as_bytes().to_vec());
            let code = text.is_none() as i32;
            if let Some(text) = text {
                self.put(layer, ".rewind-reads-this.txt", &text, true)?;
            }
            return Ok(ExecResult {
                code: Some(code),
                ..Default::default()
            });
        }
        if let Some(output) = self.merging(layer, &cmd.command)? {
            return Ok(ExecResult {
                code: Some(0),
                output,
                timed_out: false,
            });
        }
        let w: Vec<&str> = cmd.command.splitn(3, ' ').collect();
        let done = |code: i32, output: &str| ExecResult {
            code: Some(code),
            output: output.into(),
            timed_out: false,
        };
        Ok(match w.as_slice() {
            ["put", file, text] => {
                self.put(layer, file, text.as_bytes(), true)?;
                done(0, "")
            }
            ["has", file, text] => {
                let ok = self
                    .view(layer)?
                    .get(*file)
                    .is_some_and(|b| b == text.as_bytes());
                done(!ok as i32, if ok { "" } else { "wrong content" })
            }
            // For one-letter contents.
            ["below", file, limit] => {
                let ok = self
                    .view(layer)?
                    .get(*file)
                    .is_some_and(|b| &b[..] < limit.as_bytes());
                done(!ok as i32, "")
            }
            ["hang", rest @ ..] => {
                if let Some(file) = rest.first() {
                    self.put(layer, file, b"half", true)?;
                }
                let _ = out.send((Stream::Out, "started".into())).await;
                cancel.cancelled().await;
                ExecResult {
                    code: None,
                    output: "started".into(),
                    timed_out: false,
                }
            }
            ["flood", n] => {
                for _ in 0..n.parse::<u32>()? {
                    let _ = out.send((Stream::Out, "0123456789\n".into())).await;
                }
                done(0, "flooded")
            }
            ["shout", ..] => {
                let text = &cmd.command[6..];
                for line in text.split_inclusive('\n') {
                    let _ = out.send((Stream::Err, line.into())).await;
                }
                done(3, text)
            }
            ["say", ..] => done(0, &cmd.command[4..]),
            ["panic"] => panic!("on purpose"),
            _ => done(1, "failed"),
        })
    }

    async fn read(&self, layer: LayerId, path: &str) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(self.view(layer)?.remove(path))
    }

    async fn write(&self, layer: LayerId, path: &str, data: &[u8]) -> anyhow::Result<()> {
        if let Some(left) = &mut *self.writes.lock().unwrap() {
            ensure!(*left > 0, "the disk is full");
            *left -= 1;
        }
        self.put(layer, path, data, false)
    }

    async fn commit(&self, layer: LayerId) -> anyhow::Result<Vec<Change>> {
        let mut layers = self.layers.lock().unwrap();
        let l = layers.get_mut(&layer).ok_or(anyhow!("no layer"))?;
        ensure!(l.open, "committed twice");
        l.open = false;
        let change = |(p, b): (&String, &Vec<u8>)| Change {
            path: p.into(),
            kind: ChangeKind::Modified,
            added: lines(Some(b)),
            removed: 0,
            by_shell: l.shell.contains(p),
        };
        let ignored = self.ignored.lock().unwrap();
        let listed = l
            .files
            .iter()
            .filter(|(p, _)| !ignored.iter().any(|i| Path::new(p).starts_with(i)));
        let gone = l.gone.iter().map(|p| Change {
            path: p.into(),
            kind: ChangeKind::Deleted,
            added: 0,
            removed: 1,
            by_shell: true,
        });
        Ok(listed.map(change).chain(gone).collect())
    }

    async fn abandon(&self, layer: LayerId) -> anyhow::Result<()> {
        let mut layers = self.layers.lock().unwrap();
        ensure!(
            layers.remove(&layer).is_some_and(|l| l.open),
            "abandoned a closed layer"
        );
        self.abandoned.lock().unwrap().push(layer);
        Ok(())
    }

    async fn diff(&self, layer: LayerId, whole: bool) -> anyhow::Result<String> {
        Ok(format!("diff of {layer} whole={whole}"))
    }

    async fn plan_apply(&self, layer: LayerId) -> anyhow::Result<ApplyPlan> {
        self.plans.fetch_add(1, Ordering::SeqCst);
        let real = self.real.lock().unwrap().clone();
        let view = self.view(layer)?;
        let changed = view.iter().filter(|(p, b)| real.get(*p) != Some(*b));
        Ok(ApplyPlan {
            changes: changed
                .map(|(p, b)| Change {
                    path: p.into(),
                    kind: ChangeKind::Modified,
                    added: lines(Some(b)),
                    removed: lines(real.get(p)),
                    by_shell: false,
                })
                .collect(),
            conflicts: self
                .conflicts
                .lock()
                .unwrap()
                .iter()
                .map(Into::into)
                .collect(),
            skipped: self
                .ignored
                .lock()
                .unwrap()
                .iter()
                .map(|p| (p.into(), "ignored by .gitignore".to_string()))
                .collect(),
        })
    }

    async fn apply(&self, layer: LayerId) -> anyhow::Result<String> {
        let view = self.view(layer)?;
        *self.real.lock().unwrap() = view;
        Ok(format!("backup-{layer}"))
    }

    async fn unapply(&self, id: &str) -> anyhow::Result<()> {
        ensure!(id.starts_with("backup-"), "no such backup");
        Ok(())
    }
}

/// What the fake model does with a request.
pub enum Act {
    Say(&'static str),
    Call(Vec<(&'static str, Value)>),
    /// The same, all with this id.
    Named(&'static str, Vec<(&'static str, Value)>),
    /// Says it, but hits the output limit.
    Truncate(&'static str),
    Fail(&'static str),
    /// The server says that the conversation does not fit, and how much would.
    TooLong(Option<usize>),
    /// Streams the first text, then fails with the second.
    Break(&'static str, &'static str),
    /// Streams it, then the connection is gone.
    Cut(&'static str),
    /// Says this many letters, no two pieces alike.
    Flood(usize),
    /// Waits for the server until hurried, then says this.
    Wait(&'static str),
    /// Says this over and over until it is stopped.
    Chant(&'static str),
    /// Says it, and this is how many tokens the request had.
    Used(&'static str, u64),
    /// Streams a word, then waits for ever and ignores being cancelled.
    Hang,
}

type Script = Box<dyn Fn(&Request) -> Act + Send + Sync>;

pub struct FakeModel {
    script: Script,
    pub seen: Mutex<Vec<(String, Vec<Message>)>>,
    hurried: tokio::sync::Notify,
}

impl FakeModel {
    pub fn new(script: impl Fn(&Request) -> Act + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            script: Box::new(script),
            seen: Mutex::default(),
            hurried: Default::default(),
        })
    }
}

#[async_trait]
impl Provider for FakeModel {
    fn name(&self) -> String {
        "fake".into()
    }

    fn hurry(&self) {
        self.hurried.notify_waiters();
    }

    async fn reply(
        &self,
        req: Request,
        out: mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> anyhow::Result<Reply> {
        let act = (self.script)(&req);
        self.seen.lock().unwrap().push((req.system, req.messages));
        let mut reply = Reply {
            usage: Usage {
                input: 10,
                output: 1,
                cached: 0,
            },
            ..Default::default()
        };
        match act {
            Act::Say(text) => {
                for c in text.chars() {
                    out.send(Delta::Text(c.into())).await?;
                }
                reply.text = text.into();
            }
            Act::Truncate(text) => {
                out.send(Delta::Text(text.into())).await?;
                reply.text = text.into();
                reply.truncated = true;
            }
            Act::Named(id, calls) => {
                let call = |(name, args): (&str, Value)| ToolCall {
                    id: id.into(),
                    name: name.into(),
                    args,
                };
                reply.calls = calls.into_iter().map(call).collect();
            }
            // Without ids, so the engine has to make them up.
            Act::Call(calls) => {
                let call = |(name, args): (&str, Value)| ToolCall {
                    id: String::new(),
                    name: name.into(),
                    args,
                };
                reply.calls = calls.into_iter().map(call).collect();
            }
            Act::Wait(text) => {
                let hurried = self.hurried.notified();
                let reason = "too many requests".into();
                out.send(Delta::Wait {
                    seconds: 3600,
                    reason,
                })
                .await?;
                hurried.await;
                out.send(Delta::Text(text.into())).await?;
                reply.text = text.into();
            }
            Act::Chant(text) => {
                while !cancel.is_cancelled() {
                    out.send(Delta::Text(text.into())).await?;
                }
                bail!("cancelled")
            }
            Act::Used(text, input) => {
                out.send(Delta::Text(text.into())).await?;
                reply.text = text.into();
                reply.usage.input = input;
            }
            Act::Fail(text) => bail!(text),
            Act::TooLong(limit) => {
                let reason = "400: prompt is too long".into();
                bail!(rw_llm::TooLong { reason, limit })
            }
            Act::Break(text, why) => {
                out.send(Delta::Text(text.into())).await?;
                bail!(why)
            }
            Act::Cut(text) => {
                out.send(Delta::Text(text.into())).await?;
                let (reason, received) = ("the connection closed".into(), text.into());
                bail!(rw_llm::Interrupted {
                    reason,
                    received,
                    temporary: true
                })
            }
            Act::Flood(size) => {
                let mut said = 0;
                for n in 0.. {
                    let text: String = (n..n + 1500).map(|n| format!("{n} ")).collect();
                    said += text.len();
                    if said > size || out.send(Delta::Text(text)).await.is_err() {
                        break;
                    }
                }
            }
            Act::Hang => {
                out.send(Delta::Text("hm".into())).await?;
                std::future::pending::<()>().await;
            }
        }
        Ok(reply)
    }
}

/// How many tool results came after the last thing the user said.
pub fn results(req: &Request) -> Vec<&str> {
    let mut out = vec![];
    for m in &req.messages {
        match m {
            Message::User { .. } => out.clear(),
            Message::Tool { output, .. } => out.push(output.as_str()),
            _ => {}
        }
    }
    out
}

pub fn last_user(req: &Request) -> &str {
    let texts = req.messages.iter().rev().filter_map(|m| match m {
        Message::User { text } => Some(text.as_str()),
        _ => None,
    });
    texts.into_iter().next().unwrap_or("")
}

pub fn bash(command: &str) -> (&'static str, Value) {
    ("bash", json!({"command": command}))
}

pub fn write(path: &str, content: &str) -> (&'static str, Value) {
    ("write", json!({"path": path, "content": content}))
}

/// The interface's side of the engine. Keeps its own copy of the tree from the events, as the real one does.
pub struct Ui {
    pub tx: mpsc::Sender<Command>,
    pub rx: mpsc::Receiver<Event>,
    pub tree: Tree,
    pub log: Vec<Event>,
}

impl Ui {
    pub async fn start<F: Files + 'static>(
        files: &Arc<F>,
        model: &Arc<FakeModel>,
        opts: Options,
    ) -> Self {
        let (tx, rx) = rw_engine::start(files.clone(), model.clone(), opts).unwrap();
        let mut ui = Self {
            tx,
            rx,
            tree: Tree::default(),
            log: vec![],
        };
        let Event::Ready { tree, model, .. } = ui.next().await else {
            panic!("Ready must come first");
        };
        assert_eq!(model, "fake");
        ui.tree = tree;
        ui
    }

    pub async fn next(&mut self) -> Event {
        let e = tokio::time::timeout(Duration::from_secs(10), self.rx.recv()).await;
        let e = e.expect("no event in time").expect("engine stopped");
        if let Event::StepAdded { step } = &e {
            assert_eq!(
                step.id as usize,
                self.tree.steps.len(),
                "ids must be dense and in order"
            );
            self.tree.steps.push(step.clone());
        }
        self.log.push(e.clone());
        e
    }

    pub async fn until(&mut self, mut want: impl FnMut(&Event) -> bool) -> Event {
        loop {
            let e = self.next().await;
            if want(&e) {
                return e;
            }
        }
    }

    pub async fn send(&self, c: Command) {
        self.tx.send(c).await.unwrap();
    }

    pub async fn prompt(&self, at: StepId, text: &str) {
        self.send(Command::Prompt {
            at,
            text: text.into(),
        })
        .await;
    }

    /// Prompts and waits for the end of the run. Returns its last step.
    pub async fn turn(&mut self, at: StepId, text: &str) -> (RunState, Step) {
        self.prompt(at, text).await;
        let state = self.ended().await;
        (state, self.tree.steps.last().unwrap().clone())
    }

    pub async fn ended(&mut self) -> RunState {
        let e = self
            .until(|e| matches!(e, Event::RunChanged { state, .. } if over(state)))
            .await;
        let Event::RunChanged { state, .. } = e else {
            unreachable!()
        };
        state
    }

    /// Stops the engine and waits until it has let go of the session.
    pub async fn quit(mut self) {
        self.send(Command::Quit).await;
        while tokio::time::timeout(Duration::from_secs(10), self.rx.recv())
            .await
            .expect("engine did not stop")
            .is_some()
        {}
    }

    pub fn errors(&self) -> String {
        let texts = self.log.iter().filter_map(|e| match e {
            Event::Error { text, .. } => Some(text.clone()),
            _ => None,
        });
        texts.collect::<Vec<_>>().join("\n")
    }
}

pub fn over(s: &RunState) -> bool {
    matches!(
        s,
        RunState::Done { .. } | RunState::Failed | RunState::Cancelled
    )
}

pub fn opts(dir: &Path) -> Options {
    Options::new("/project", dir.join("s/session.jsonl"))
}

pub fn outputs(step: &Step) -> Vec<(bool, String)> {
    let tools = step.messages.iter().filter_map(|m| match m {
        Message::Tool { ok, output, .. } => Some((*ok, output.clone())),
        _ => None,
    });
    tools.collect()
}

/// A home folder with a project, for what the user and the project have in files.
pub struct Home {
    pub dir: tempfile::TempDir,
    pub project: PathBuf,
}

impl Home {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let me = Self { project, dir };
        files.iter().for_each(|(p, t)| me.write(p, t));
        me
    }
    pub fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    pub fn opts(&self) -> Options {
        let at = |p: &str| self.dir.path().join(p);
        let places = Places::new(&self.project, at("home"), at("config"), at("data")).unwrap();
        Options {
            places: Some(places),
            interactive: true,
            ..Options::new(self.project.canonicalize().unwrap(), at("s/session.jsonl"))
        }
    }
}

/// A file with hooks that run outside of the sandbox: when, for what, and the command.
pub fn hooks(list: &[(&str, &str, &str)]) -> String {
    let mut all = json!({});
    for (when, matcher, command) in list {
        let hook = json!({"matcher": matcher, "hooks": [{"command": command, "sandbox": false}]});
        let list = all[when].as_array().cloned().unwrap_or_default();
        all[when] = json!([list, vec![hook]].concat());
    }
    json!({"hooks": all}).to_string()
}
