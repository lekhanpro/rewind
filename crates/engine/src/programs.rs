//! Programs that keep running while work goes on: a development server, a watcher, a database.
//!
//! Each line of work has a group of them, with a network of their own that its commands share, so the lanes of a race use
//! the same port without a collision. A group follows its line of work: it is shown the files after every change, and the
//! next prompt takes it along. A prompt from before a program was started leaves it behind, which ends it. While a run is
//! still busy with a group, another run from the same place gets copies.
//!
//! The agent hears at its next turn when one has ended or printed a line that it asked about. If it asked to be woken and
//! nothing is at work then, that turn begins by itself, once.
//!
//! What such a program writes is its own and thrown away in the end. Applying changes the project below it, which the
//! kernel does not allow, so the layers end it before that and it is started again after.

use crate::run::Run;
use crate::terminals::Terminal;
use crate::text::{cut_middle, last_lines, one_line, plain, tail};
use crate::tools::{self, CANCELLED};
use crate::{Engine, Later, Prompt, lock};
use anyhow::{Context, bail, ensure};
use async_trait::async_trait;
use regex::Regex;
use rw_core::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::Instant;

pub const TOOL: &str = "job";
/// Running at the same time, for one line of work and altogether.
const MAX_EACH: usize = 4;
const MAX_ALL: usize = 12;
/// Ports of one program that are opened for the browser. Some use a second one to tell the page about changes.
const MAX_OPEN: usize = 4;
/// How long a start waits until something listens or it is quiet.
const READY: Duration = Duration::from_secs(20);
const QUIET: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(200);
/// Output shown to the model at once.
const MAX_OUTPUT: usize = 16_000;
/// Begins a message that wakes the agent.
pub const MARK: &str = "[Rewind: a program ";
/// How often its output is looked through for lines the agent wants to hear of, and how many of them it is told at once.
const WATCH: Duration = Duration::from_millis(300);
const MAX_HITS: usize = 10;
const MAX_HIT: usize = 300;
/// Of a line that has no end yet.
const MAX_REST: usize = 64_000;
/// What comes at the same time wakes it once, and what the user sends meanwhile goes first.
const GRACE: Duration = Duration::from_secs(1);

/// Makes places for programs that keep running.
#[async_trait]
pub trait Programs: Send + Sync {
    async fn place(&self) -> anyhow::Result<Arc<dyn Place>>;

    /// Shows an address in the user's browser. An error says why it cannot.
    fn browse(&self, _address: &str) -> anyhow::Result<()> {
        bail!("no browser is opened here")
    }
}

/// A network with nothing in it but the programs started in it and the commands that share it.
#[async_trait]
pub trait Place: Send + Sync {
    /// Commands in the open `layer` without network are in this one from now on.
    fn share(&self, layer: LayerId);

    /// Starts `command` on the files at the committed layer `at`, with what the open layer `now` adds. None when that is
    /// too much to add; then `now` has to be committed first.
    async fn start(
        &self,
        at: Option<LayerId>,
        now: Option<LayerId>,
        command: &str,
    ) -> anyhow::Result<Option<Arc<dyn Program>>>;

    /// Runs `command` in a terminal, on the files at the end of `chain`, which are committed layers, root first. It may
    /// reach `hosts`.
    async fn terminal(
        &self,
        _chain: &[LayerId],
        _command: &str,
        _hosts: &[Site],
    ) -> anyhow::Result<Arc<dyn Terminal>> {
        bail!("There are no terminals here.")
    }

    /// Offers `port` to this machine as long as the guard lives. Gives the port here. The user has agreed.
    async fn open(&self, port: u16) -> anyhow::Result<(u16, Box<dyn Send + Sync>)>;
}

#[async_trait]
pub trait Program: Send + Sync {
    /// Shows it the files as seen from `layer`. False, or an error, means that it has to be started again there.
    async fn show(&self, layer: Option<LayerId>) -> anyhow::Result<bool>;
    /// What it printed after the first `from` bytes, as far as that is kept, and how much there is by now.
    fn output(&self, from: u64) -> (String, u64);
    async fn ports(&self) -> Vec<u16>;
    fn has_ended(&self) -> bool;
    /// Why it ended by itself. Empty when it had to, because it was stopped or the project was about to change.
    fn why(&self) -> String;
    async fn ended(&self);
    async fn stop(&self);
}

impl std::fmt::Debug for dyn Programs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Programs")
    }
}

#[derive(Default)]
pub struct Stage {
    all: Mutex<Vec<Arc<Group>>>,
    /// Programs of an earlier time that the model was told are gone, with the step that started them.
    gone: Mutex<HashSet<(String, StepId)>>,
}

/// The programs of one line of work.
pub struct Group {
    place: tokio::sync::OnceCell<Arc<dyn Place>>,
    /// Held by whoever starts, stops or moves them.
    gate: tokio::sync::Mutex<()>,
    state: Mutex<State>,
}

struct State {
    /// The run that works with them now.
    owner: Option<RunId>,
    /// That one, or the last.
    run: RunId,
    /// The step whose files they show.
    at: StepId,
    jobs: Vec<Arc<Job>>,
    /// To be started like those of another run.
    copies: Vec<(String, String, Option<StepId>)>,
    /// For the model, with its next request.
    notes: Vec<String>,
}

struct Job {
    id: u32,
    name: String,
    command: String,
    now: Mutex<Now>,
}

struct Now {
    program: Arc<dyn Program>,
    since: u64,
    /// The step whose reply started it. None until that is in the tree.
    born: Option<StepId>,
    /// Opened for the browser: its port, the one here, and what keeps it open.
    open: Vec<(u16, u16, Box<dyn Send + Sync>)>,
    ports: Vec<u16>,
    /// It has listened somewhere, even if it is just being ended and does not any more.
    listened: bool,
    /// How much of the output the model has seen.
    seen: u64,
    /// Why it is over.
    ended: Option<String>,
    /// The model knows that.
    told: bool,
    /// It could not be shown the newest files and has to be started again.
    stale: bool,
    /// Lines that the agent wants to hear of.
    tell: Option<Regex>,
    /// It wants to be woken for them, or when this ends.
    wake: bool,
    /// Such lines that it has not heard of yet, the newest last, and how many more there were before them.
    hits: VecDeque<String>,
    missed: usize,
    /// Somebody looks through the output.
    watched: bool,
}

impl Job {
    fn program(&self) -> Arc<dyn Program> {
        lock(&self.now).program.clone()
    }

    fn runs(&self) -> bool {
        lock(&self.now).ended.is_none()
    }

    fn addresses(&self) -> Vec<String> {
        let now = lock(&self.now);
        let all = now.open.iter().map(|o| format!("http://127.0.0.1:{}", o.1));
        all.collect()
    }

    async fn look_for_ports(&self) -> Vec<u16> {
        let ports = self.program().ports().await;
        let mut now = lock(&self.now);
        now.ports = ports.clone();
        now.listened |= !ports.is_empty();
        ports
    }

    /// The output that the model has not seen, for it.
    fn news(&self) -> String {
        let mut now = lock(&self.now);
        let (text, total) = now.program.output(now.seen);
        now.seen = total;
        now.told |= now.ended.is_some();
        // It reads them right here.
        now.hits.clear();
        now.missed = 0;
        let text = plain(&text);
        let lines = text.lines().map(|l| l.rsplit('\r').next().unwrap_or(l));
        let text = lines.map(str::trim_end).collect::<Vec<_>>().join("\n");
        cut_middle(text.trim().into(), MAX_OUTPUT)
    }

    /// Its last words, after it has ended. They may still be on their way.
    async fn last(&self) -> String {
        tokio::time::sleep(LOOK / 2).await;
        self.news()
    }

    /// There is something that the agent wants to be woken for.
    fn calls(&self) -> bool {
        let now = lock(&self.now);
        now.wake && (!now.hits.is_empty() || now.ended.is_some() && !now.told)
    }

    /// The lines it asked about, for the agent. They count as told.
    fn hits(&self) -> Option<String> {
        let mut now = lock(&self.now);
        if now.hits.is_empty() {
            return None;
        }
        let hits: Vec<_> = now.hits.drain(..).collect();
        let more = match std::mem::take(&mut now.missed) {
            0 => String::new(),
            n => format!(" {n} more came before these."),
        };
        Some(format!(
            "[The program `{}` printed what you asked about.{more}\n{}]",
            self.name,
            hits.join("\n")
        ))
    }

    /// What has become of it since the agent heard of it last.
    async fn told(&self) -> Option<String> {
        let ended = {
            let now = lock(&self.now);
            now.ended.clone().filter(|_| !now.told)
        };
        let hits = self.hits();
        let Some(why) = ended else { return hits };
        let last = tail(&self.last().await, 2_000).to_string();
        let end = format!(
            "[The program `{}` has ended: {why}. Its last output:\n{last}]",
            self.name
        );
        // Those before may be long out of sight.
        Some(hits.map_or(end.clone(), |h| format!("{h}\n{end}")))
    }

    /// In a few words.
    fn state(&self) -> String {
        let now = lock(&self.now);
        if let Some(why) = &now.ended {
            return format!("has ended: {why}");
        }
        let age = age(now_ms().saturating_sub(now.since));
        match now.ports.as_slice() {
            [] => format!("has run for {age}, listens nowhere"),
            ports => format!("has run for {age}, listens on {}", list(ports)),
        }
    }
}

impl Group {
    fn new(run: RunId, at: StepId) -> Arc<Group> {
        Arc::new(Group {
            place: Default::default(),
            gate: Default::default(),
            state: Mutex::new(State {
                owner: Some(run),
                run,
                at,
                jobs: vec![],
                copies: vec![],
                notes: vec![],
            }),
        })
    }

    fn jobs(&self) -> Vec<Arc<Job>> {
        lock(&self.state).jobs.clone()
    }

    fn running(&self) -> Vec<Arc<Job>> {
        self.jobs().into_iter().filter(|j| j.runs()).collect()
    }

    fn note(&self, text: String) {
        lock(&self.state).notes.push(text);
    }

    /// Made when the first program needs it.
    pub async fn place(&self, engine: &Engine) -> anyhow::Result<Arc<dyn Place>> {
        let programs = engine.opts.programs.as_ref();
        let programs = programs.context("Programs cannot keep running here.")?;
        let place = self.place.get_or_try_init(|| programs.place()).await?;
        Ok(place.clone())
    }

    pub fn share(&self, layer: LayerId) {
        if let Some(place) = self.place.get() {
            place.share(layer);
        }
    }

    /// Ends these. The caller has taken them out of the list or is about to.
    async fn stop(&self, jobs: Vec<Arc<Job>>) {
        for job in &jobs {
            lock(&job.now).open.clear();
        }
        let all = jobs.iter().map(|j| async { j.program().stop().await });
        futures::future::join_all(all).await;
    }
}

#[derive(Deserialize)]
struct Args {
    action: Action,
    name: Option<String>,
    command: Option<String>,
    #[serde(default, alias = "open")]
    show: bool,
    #[serde(alias = "notify")]
    tell: Option<String>,
    #[serde(default)]
    wake: bool,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    #[serde(alias = "run", alias = "restart")]
    Start,
    #[serde(alias = "read", alias = "logs")]
    Output,
    #[serde(alias = "kill")]
    Stop,
    Watch,
    List,
}

/// `wakes` when a run may begin by itself.
fn spec(wakes: bool) -> ToolSpec {
    let mut spec = ToolSpec {
        name: TOOL.into(),
        description: "Keep a program running while you work: a development server, a watcher, a database. `start` runs \
                      `command` and answers once it listens or is quiet. Your later commands reach it at localhost, unless \
                      they set `network`. It sees every change you make to files, but what it writes itself stays with it, \
                      and it has no internet. `output` gives what it printed since you last looked. You hear at your next turn \
                      when it has ended by itself, and of lines that match `tell`; `watch` sets that for one that runs already. \
                      Stop what you no longer need."
            .into(),
        schema: json!({
            "type": "object",
            "properties": {
                "action": {"type": "string", "enum": ["start", "output", "watch", "stop", "list"]},
                "name": {"type": "string", "description": "A short name, such as web. A start under the same name replaces it."},
                "command": {"type": "string", "description": "For start. In the foreground, without &."},
                "show": {"type": "boolean", "description": "For start: offer its port to the user's browser. They are asked. \
                                                           Only when they want to look at it."},
                "tell": {"type": "string", "description": "For start and watch: a regular expression for lines you want to be \
                                                          told of, such as error|Finished."},
            },
            "required": ["action"],
            "additionalProperties": false,
        }),
    };
    if wakes {
        spec.schema["properties"]["wake"] = json!({"type": "boolean", "description": "For start and watch: if you are done by \
            then, wake you for such a line or when it ends. Once, so ask again if you need it. Use it to wait for something \
            long, and end your reply instead of looking again and again."});
    }
    spec
}

fn pattern(args: &Args) -> anyhow::Result<Option<Regex>> {
    let text = args.tell.as_deref().filter(|t| !t.is_empty());
    let made = text.map(|t| regex::RegexBuilder::new(t).size_limit(1 << 20).build());
    made.transpose()
        .map_err(|e| anyhow::anyhow!("`tell` is no regular expression: {e}"))
}

fn age(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..60 => format!("{s} s"),
        s @ 60..3600 => format!("{} min", s / 60),
        s => format!("{} h {} min", s / 3600, s % 3600 / 60),
    }
}

fn list(ports: &[u16]) -> String {
    let ports: Vec<_> = ports.iter().map(u16::to_string).collect();
    match ports.len() {
        1 => format!("port {}", ports[0]),
        _ => format!("ports {}", ports.join(", ")),
    }
}

fn names(jobs: &[Arc<Job>]) -> String {
    let names: Vec<_> = jobs.iter().map(|j| format!("`{}`", j.name)).collect();
    match names.is_empty() {
        true => "none".into(),
        false => names.join(", "),
    }
}

impl Engine {
    /// The programs for a run that begins on `from`: those that were left there, or a new group. Idle ones that belong
    /// elsewhere end.
    pub fn take_programs(self: &Arc<Self>, from: StepId, run: RunId) -> Option<Arc<Group>> {
        self.opts.programs.as_ref()?;
        let path = lock(&self.session).tree.path(from);
        let born_here = |job: &Arc<Job>| {
            let born = lock(&job.now).born;
            born.is_some_and(|b| path.contains(&b))
        };
        let mut all = lock(&self.programs.all);
        let best = all.iter().filter(|g| g.jobs().iter().any(born_here));
        let best = best.max_by_key(|g| {
            let state = lock(&g.state);
            let depth = path.iter().position(|id| *id == state.at);
            (state.owner.is_none(), depth.map_or(0, |d| d + 1))
        });
        let best = best.cloned();
        let mut leave = vec![];
        let group = match best {
            Some(group) if lock(&group.state).owner.is_none() => {
                let mut state = lock(&group.state);
                (state.owner, state.run) = (Some(run), run);
                let jobs = std::mem::take(&mut state.jobs);
                let (stay, go) = jobs.into_iter().partition(born_here);
                state.jobs = stay;
                leave.push((group.clone(), go));
                drop(state);
                group
            }
            other => {
                let group = Group::new(run, from);
                if let Some(busy) = other {
                    let copies = busy.running().into_iter().filter(born_here).map(|j| {
                        let born = lock(&j.now).born;
                        (j.name.clone(), j.command.clone(), born)
                    });
                    lock(&group.state).copies = copies.collect();
                }
                all.push(group.clone());
                group
            }
        };
        all.retain(|g| {
            let mut state = lock(&g.state);
            if state.owner.is_some() {
                return true;
            }
            leave.push((g.clone(), std::mem::take(&mut state.jobs)));
            false
        });
        drop(all);
        leave.retain(|(_, jobs)| !jobs.is_empty());
        if !leave.is_empty() {
            let engine = self.clone();
            tokio::spawn(async move {
                for (group, jobs) in leave {
                    group.stop(jobs).await;
                }
                engine.send_programs().await;
            });
        }
        Some(group)
    }

    fn groups(&self) -> Vec<Arc<Group>> {
        lock(&self.programs.all).clone()
    }

    /// Starts one, with `born` as far as that is known. The caller holds the gate of the group.
    async fn start_program(
        self: &Arc<Self>,
        group: &Arc<Group>,
        (name, command, born): (String, String, Option<StepId>),
        at: Option<LayerId>,
        now: Option<LayerId>,
    ) -> anyhow::Result<Arc<Job>> {
        ensure!(
            group.running().len() < MAX_EACH,
            "{MAX_EACH} programs run already, which is the limit: {}. Stop one first.",
            names(&group.running())
        );
        let all: usize = self.groups().iter().map(|g| g.running().len()).sum();
        ensure!(
            all < MAX_ALL,
            "{MAX_ALL} programs run already in all lanes and branches together, which is the limit."
        );
        let place = group.place(self).await?;
        if let Some(now) = now {
            place.share(now);
        }
        let program = place.start(at, now, &command).await?;
        let program = program.context(
            "Too many files are new in this reply. Start it in your next one, when they are saved.",
        )?;
        let job = Arc::new(Job {
            id: self.id(),
            name,
            command,
            now: Mutex::new(Now {
                program: program.clone(),
                since: now_ms(),
                born,
                open: vec![],
                ports: vec![],
                listened: false,
                seen: 0,
                ended: None,
                told: false,
                stale: false,
                tell: None,
                wake: false,
                hits: VecDeque::new(),
                missed: 0,
                watched: false,
            }),
        });
        self.attend(job.clone(), program);
        lock(&group.state).jobs.push(job.clone());
        Ok(job)
    }

    /// Notices when it ends by itself.
    fn attend(self: &Arc<Self>, job: Arc<Job>, program: Arc<dyn Program>) {
        let engine = Arc::downgrade(self);
        tokio::spawn(async move {
            program.ended().await;
            let why = program.why();
            // Whoever ended it otherwise knows what comes next.
            if why.is_empty() {
                return;
            }
            {
                let mut now = lock(&job.now);
                if !Arc::ptr_eq(&now.program, &program) {
                    return;
                }
                now.ended = Some(why);
                now.open.clear();
                now.ports.clear();
            }
            if let Some(engine) = engine.upgrade() {
                if job.calls() {
                    let _ = engine.later.send(Later::News);
                }
                engine.send_programs().await;
            }
        });
    }

    /// Looks through what it prints from now on for lines that the agent wants to hear of, for as long as it does.
    fn watch(self: &Arc<Self>, job: &Arc<Job>) {
        {
            let mut now = lock(&job.now);
            if now.tell.is_none() || std::mem::replace(&mut now.watched, true) {
                return;
            }
        }
        let (engine, job) = (Arc::downgrade(self), job.clone());
        tokio::spawn(async move {
            let (mut program, mut from) = {
                let now = lock(&job.now);
                (now.program.clone(), now.seen)
            };
            let mut rest = String::new();
            loop {
                tokio::time::sleep(WATCH).await;
                let Some(engine) = engine.upgrade() else {
                    return;
                };
                {
                    let mut now = lock(&job.now);
                    if !Arc::ptr_eq(&now.program, &program) {
                        // It was started again, and so was its output.
                        (program, from) = (now.program.clone(), 0);
                        rest.clear();
                    }
                    let over = now.ended.is_some();
                    let (text, total) = program.output(from);
                    rest.push_str(&text);
                    let end = match over {
                        true => rest.len(),
                        false => rest.rfind('\n').map_or(0, |i| i + 1),
                    };
                    let whole: String = rest.drain(..end).collect();
                    if rest.len() > MAX_REST {
                        rest.clear();
                    }
                    // The agent has read all of this itself.
                    let known = total <= now.seen;
                    from = total;
                    let Some(tell) = now.tell.clone() else {
                        now.watched = false;
                        return;
                    };
                    for line in plain(&whole).lines().filter(|_| !known) {
                        let line = line.trim_end().rsplit('\r').next().unwrap_or("");
                        if tell.is_match(line) {
                            now.hits.push_back(one_line(line, MAX_HIT));
                            if now.hits.len() > MAX_HITS {
                                now.hits.pop_front();
                                now.missed += 1;
                            }
                        }
                    }
                    if over {
                        now.watched = false;
                    }
                }
                if job.calls() {
                    let _ = engine.later.send(Later::News);
                }
                if !job.runs() {
                    return;
                }
            }
        });
    }

    /// When the agent has to be woken, if nothing else is at work by then.
    pub fn wake_at(&self) -> Option<Instant> {
        let mut jobs = self.groups().into_iter().flat_map(|g| g.jobs());
        let wanted = self.opts.by_itself && jobs.any(|j| j.calls());
        wanted.then(|| Instant::now() + GRACE)
    }

    /// Begins a turn where the agent stopped that started the program, with what is new.
    pub async fn wake(self: &Arc<Self>, jobs: &mut JoinSet<()>) {
        for group in self.groups() {
            let (at, idle) = {
                let state = lock(&group.state);
                (state.at, state.owner.is_none())
            };
            let calling: Vec<_> = group.jobs().into_iter().filter(|j| j.calls()).collect();
            if !idle || calling.is_empty() {
                continue;
            }
            let mut news = vec![];
            for job in &calling {
                lock(&job.now).wake = false;
                news.extend(job.told().await.into_iter().map(|t| self.unspoken(t)));
            }
            let names = names(&calling);
            let text = format!(
                "{MARK}that you keep running has news. The user has said nothing.]\n{}\n\nGo on with what this means for your \
                 work. If there is nothing to do, say what happened in one sentence.",
                news.join("\n")
            );
            let prompt = Prompt {
                made_from: None,
                title: Some(format!("News of {}", names.replace('`', ""))),
                text,
                typed: None,
            };
            self.begin(jobs, at, prompt, None, VecDeque::new()).await;
            // The others come when this is over.
            return;
        }
    }

    /// The same program on the files at the committed layer `at`. The caller holds the gate.
    async fn start_again(self: &Arc<Self>, group: &Group, job: &Arc<Job>, at: Option<LayerId>) {
        job.program().stop().await;
        let listened = lock(&job.now).listened;
        let place = group.place.get().context("it has no network");
        let started = match place {
            Ok(place) => place.start(at, None, &job.command).await,
            Err(e) => Err(e),
        };
        let started = started.and_then(|p| p.context("it did not start"));
        let program = {
            let mut now = lock(&job.now);
            now.stale = false;
            match started {
                Ok(program) => {
                    (now.program, now.since, now.seen) = (program.clone(), now_ms(), 0);
                    now.ports.clear();
                    program
                }
                Err(e) => {
                    now.ended = Some(format!("it could not be started again: {e:#}"));
                    now.open.clear();
                    return;
                }
            }
        };
        self.attend(job.clone(), program);
        // The next command may want it at once.
        let until = Instant::now() + READY / 2;
        while listened
            && job.runs()
            && !self.stop.is_cancelled()
            && Instant::now() < until
            && job.look_for_ports().await.is_empty()
        {
            tokio::time::sleep(LOOK).await;
        }
    }

    /// Shows a group the files at the committed layer `at`, or those of the open one `now` on top of it.
    async fn show_programs(
        self: &Arc<Self>,
        group: &Arc<Group>,
        at: Option<LayerId>,
        now: Option<LayerId>,
    ) {
        let _gate = group.gate.lock().await;
        for job in group.running() {
            let program = job.program();
            if !lock(&job.now).stale {
                match program.show(now.or(at)).await {
                    Ok(true) => continue,
                    // It ended, by itself or for an apply. Both are taken care of elsewhere.
                    _ if program.has_ended() => continue,
                    _ => lock(&job.now).stale = true,
                }
            }
            if now.is_none() {
                self.start_again(group, &job, at).await;
                group.note(format!(
                    "[The program `{}` was started again, as too many files changed at once.]",
                    job.name
                ));
            }
        }
    }

    /// After something was done to the user's folder: starts what had to end for it.
    pub async fn wake_programs(self: &Arc<Self>) {
        let mut woken = vec![];
        for group in self.groups() {
            let _gate = group.gate.lock().await;
            for job in group.running() {
                let program = job.program();
                if !program.has_ended() || !program.why().is_empty() {
                    continue;
                }
                let at = lock(&group.state).at;
                match self.layer_at(at) {
                    Ok(layer) => self.start_again(&group, &job, layer).await,
                    Err(_) => continue,
                }
                let how = match &lock(&job.now).ended {
                    Some(why) => format!("{}: {why}", job.name),
                    None => job.name.clone(),
                };
                group.note(format!(
                    "[The program `{}` was started again, as the user's folder changed. What it kept in memory or wrote \
                     itself is gone.]",
                    job.name
                ));
                let open = job.addresses();
                woken.push(match open.is_empty() {
                    true => how,
                    false => format!("{how}, at {}", open.join(" and ")),
                });
            }
        }
        if !woken.is_empty() {
            let text = format!(
                "These had to stop while your folder changed, and were started again:\n{}",
                woken.join("\n")
            );
            self.notice("Programs that keep running", text);
            self.send_programs().await;
        }
    }

    /// For a command that belongs to no run, on the files of `step`.
    pub fn share_programs(&self, step: StepId, layer: LayerId) {
        let groups = self.groups();
        let mut there = groups.iter().filter(|g| lock(&g.state).at == step);
        if let (Some(group), None) = (there.next(), there.next()) {
            group.share(layer);
        }
    }

    pub async fn close_programs(&self) {
        let groups = std::mem::take(&mut *lock(&self.programs.all));
        let all = groups.iter().map(|g| g.stop(g.jobs()));
        futures::future::join_all(all).await;
    }

    async fn about_programs(&self) -> Vec<JobInfo> {
        let mut out = vec![];
        for group in self.groups() {
            let run = lock(&group.state).run;
            for job in group.jobs() {
                if job.runs() {
                    job.look_for_ports().await;
                }
                let open = job.addresses();
                let now = lock(&job.now);
                let (text, _) = now.program.output(0);
                out.push(JobInfo {
                    id: job.id,
                    run,
                    name: job.name.clone(),
                    command: job.command.clone(),
                    ports: now.ports.clone(),
                    open,
                    since: now.since,
                    last: one_line(&last_lines(tail(&text, 4000), 160), 160),
                    ended: now.ended.clone(),
                    terminal: false,
                });
            }
        }
        out.extend(self.about_terminals());
        out.sort_by_key(|j| j.id);
        out
    }

    pub async fn send_programs(&self) {
        let list = self.about_programs().await;
        self.emit(Event::Jobs { list });
    }

    fn program(&self, id: u32) -> anyhow::Result<(Arc<Group>, Arc<Job>)> {
        let found = self.groups().into_iter().find_map(|g| {
            let job = g.jobs().into_iter().find(|j| j.id == id)?;
            Some((g, job))
        });
        found.context("This program is gone.")
    }

    /// For the user.
    pub async fn stop_program(&self, id: u32) -> anyhow::Result<String> {
        if let Some(done) = self.stop_terminal(id).await {
            return Ok(done);
        }
        let (group, job) = self.program(id)?;
        let _gate = group.gate.lock().await;
        let ran = job.runs();
        lock(&group.state).jobs.retain(|j| j.id != id);
        group.stop(vec![job.clone()]).await;
        if ran {
            group.note(format!("[The user stopped the program `{}`.]", job.name));
        }
        self.send_programs().await;
        Ok(format!("{} is stopped.", job.name))
    }

    /// Offers its ports to the browser on this machine. The user has asked for it or agreed.
    pub async fn open_program(&self, id: u32) -> anyhow::Result<String> {
        ensure!(
            !self.is_terminal(id),
            "It runs in a terminal and has nothing for a browser. Choose it in /jobs to work it yourself."
        );
        let (group, job) = self.program(id)?;
        let _gate = group.gate.lock().await;
        ensure!(job.runs(), "{} {}.", job.name, job.state());
        let ports = job.look_for_ports().await;
        ensure!(
            !ports.is_empty(),
            "{} listens on no port, so there is nothing to open yet.",
            job.name
        );
        let place = group.place.get().context("it has no network")?;
        for port in ports.into_iter().take(MAX_OPEN) {
            if !lock(&job.now).open.iter().any(|o| o.0 == port) {
                let (here, guard) = place.open(port).await?;
                lock(&job.now).open.push((port, here, guard));
            }
        }
        self.send_programs().await;
        Ok(format!(
            "{} is at {} for as long as it runs. Only this machine reaches it.",
            job.name,
            job.addresses().join(" and ")
        ))
    }

    /// The same when the user asked for it, who then wants to see it at once.
    pub async fn browse_program(&self, id: u32) -> anyhow::Result<String> {
        let text = self.open_program(id).await?;
        let (_, job) = self.program(id)?;
        let (programs, addresses) = (self.opts.programs.as_ref(), job.addresses());
        if let (Some(programs), Some(first)) = (programs, addresses.first()) {
            // The address is shown in any case.
            let _ = programs.browse(first);
        }
        Ok(text)
    }

    /// The answer to `/jobs`.
    pub async fn act_on_programs(self: Arc<Self>, args: String) {
        let title = "Programs that keep running";
        let (word, rest) = args.split_once(char::is_whitespace).unwrap_or((&args, ""));
        let all = self.about_programs().await;
        if !matches!(word, "stop" | "open") {
            let lines = all.iter().map(|j| {
                let age = age(now_ms().saturating_sub(j.since));
                let state = match &j.ended {
                    Some(why) => format!("ended: {why}"),
                    None if j.ports.is_empty() => format!("runs for {age}"),
                    None => format!("runs for {age}, {}", list(&j.ports)),
                };
                let open = match j.open.is_empty() {
                    true => String::new(),
                    false => format!("\n    {}", j.open.join("  ")),
                };
                let last = match j.last.is_empty() {
                    true => String::new(),
                    false => format!("\n    {}", j.last),
                };
                format!(
                    "{}  {}  {state}\n    $ {}{open}{last}",
                    j.id,
                    j.name,
                    one_line(&j.command, 120)
                )
            });
            let text = match all.is_empty() {
                true => {
                    "None. The agent starts them when it needs one, such as a development server."
                        .into()
                }
                false => format!(
                    "{}\n\n/jobs open <name> shows it in your browser, /jobs stop <name> ends it.",
                    lines.collect::<Vec<_>>().join("\n")
                ),
            };
            self.emit(Event::Jobs { list: all });
            return self.notice(title, text);
        }
        let rest = rest.trim();
        let found: Vec<_> = all
            .iter()
            .filter(|j| rest.is_empty() || j.name == rest || j.id.to_string() == rest)
            .collect();
        let done = match found.as_slice() {
            [] => Err(anyhow::anyhow!("There is no program \"{rest}\".")),
            [one] if word == "stop" => self.stop_program(one.id).await,
            [one] => self.browse_program(one.id).await,
            more => {
                let numbers = more.iter().map(|j| format!("{} ({})", j.id, j.name));
                let numbers = numbers.collect::<Vec<_>>().join(", ");
                Err(anyhow::anyhow!("Which one? Give its number: {numbers}."))
            }
        };
        match done {
            Ok(text) => self.notice(title, text),
            Err(e) => self.error(None, format!("{e:#}")),
        }
    }
}

impl Run {
    pub fn offer_programs(&mut self) {
        if self.programs.is_some() && !self.plan {
            self.tools.push(spec(self.engine.opts.by_itself));
        }
    }

    /// The user has stopped the agent, so it does not begin again by itself.
    pub fn stay_asleep(&self) {
        for job in self.programs.iter().flat_map(|g| g.jobs()) {
            lock(&job.now).wake = false;
        }
    }

    pub fn share_programs(&self, layer: LayerId) {
        if let Some(group) = &self.programs {
            group.share(layer);
        }
    }

    /// At the start of a run: those that came along see the files here, and copies are started.
    pub async fn settle_programs(&mut self) {
        let (Some(group), engine) = (self.programs.clone(), self.engine.clone()) else {
            return;
        };
        let Ok(at) = engine.layer_at(self.tip) else {
            return;
        };
        engine.show_programs(&group, at, None).await;
        let mut copies = std::mem::take(&mut lock(&group.state).copies);
        if self.guest.is_some() {
            // It has a sandbox of its own, from which it could not reach them.
            copies.clear();
        }
        let any = !copies.is_empty();
        for copy in copies {
            let name = copy.0.clone();
            let _gate = group.gate.lock().await;
            if let Err(e) = engine.start_program(&group, copy, at, None).await {
                group.note(format!("[The program `{name}` does not run here: {e:#}]"));
            }
        }
        lock(&group.state).at = self.tip;
        if any {
            engine.send_programs().await;
        }
        self.tell_gone(&group);
    }

    /// The conversation may speak of programs that ended with an earlier session or were left behind.
    fn tell_gone(&self, group: &Group) {
        let mut started: BTreeMap<String, StepId> = BTreeMap::new();
        {
            let session = lock(&self.engine.session);
            let path = session.tree.path(self.tip);
            for step in path.iter().filter_map(|id| session.tree.get(*id)) {
                let Some(Message::Assistant { calls, .. }) = step.messages.first() else {
                    continue;
                };
                for call in calls.iter().filter(|c| c.name == TOOL) {
                    let good = step.messages.iter().any(
                        |m| matches!(m, Message::Tool { call_id, ok: true, .. } if *call_id == call.id),
                    );
                    let args = tools::args(call, false).ok();
                    let args = args.and_then(|a| serde_json::from_value::<Args>(a).ok());
                    let Some(args) = args.filter(|_| good) else {
                        continue;
                    };
                    match args.action {
                        Action::Start => drop(started.insert(name_of(&args), step.id)),
                        Action::Stop => match args.name {
                            Some(name) => drop(started.remove(name.trim())),
                            None => started.clear(),
                        },
                        _ => {}
                    }
                }
            }
        }
        let there: HashSet<_> = group.jobs().iter().map(|j| j.name.clone()).collect();
        let mut told = lock(&self.engine.programs.gone);
        let gone = started
            .into_iter()
            .filter(|(name, at)| !there.contains(name) && told.insert((name.clone(), *at)));
        let gone: Vec<_> = gone.map(|(name, _)| format!("`{name}`")).collect();
        if !gone.is_empty() {
            group.note(format!(
                "[No longer running: {}. Start it again if you need it.]",
                gone.join(", ")
            ));
        }
    }

    /// Puts what became of the programs where the model reads it next.
    pub async fn tell_programs(&self) {
        let Some(group) = &self.programs else { return };
        let mut notes = std::mem::take(&mut lock(&group.state).notes);
        for job in group.jobs() {
            let told = job.told().await.into_iter();
            notes.extend(told.map(|t| self.engine.unspoken(t)));
        }
        let mut lost = lock(&self.engine.lost);
        lost.extend(notes.into_iter().map(|n| (self.tip, n)));
    }

    /// After a tool has changed files in the open layer.
    pub async fn refresh_programs(&self, layer: LayerId) {
        let Some(group) = self.programs.as_ref().filter(|g| !g.running().is_empty()) else {
            return;
        };
        if let Ok(at) = self.engine.layer_at(self.tip) {
            self.engine.show_programs(group, at, Some(layer)).await;
        }
    }

    /// After a step was added.
    pub async fn keep_programs(&self, changed: bool) {
        let Some(group) = &self.programs else { return };
        {
            let mut state = lock(&group.state);
            state.at = self.tip;
            for job in &state.jobs {
                lock(&job.now).born.get_or_insert(self.tip);
            }
        }
        if changed
            && !group.running().is_empty()
            && let Ok(at) = self.engine.layer_at(self.tip)
        {
            self.engine.show_programs(group, at, None).await;
        }
    }

    /// At the end of a run, before anybody hears of it: the next one can have them.
    pub fn leave_programs(&mut self) {
        let Some(group) = self.programs.take() else {
            return;
        };
        let (engine, tip) = (self.engine.clone(), self.tip);
        let left = {
            let mut state = lock(&group.state);
            state.owner = None;
            state.at = tip;
            // The step that started them was never kept, so nobody knows of them.
            let jobs = std::mem::take(&mut state.jobs);
            let (kept, left): (Vec<_>, _) =
                jobs.into_iter().partition(|j| lock(&j.now).born.is_some());
            state.jobs = kept;
            left
        };
        let empty = group.jobs().is_empty() && lock(&group.state).copies.is_empty();
        if empty {
            lock(&engine.programs.all).retain(|g| !Arc::ptr_eq(g, &group));
        }
        if empty && left.is_empty() {
            return;
        }
        tokio::spawn(async move {
            group.stop(left).await;
            // A guest, or what came last, may have changed files that they have not seen.
            if let Ok(at) = engine.layer_at(tip)
                && lock(&group.state).owner.is_none()
            {
                engine.show_programs(&group, at, None).await;
            }
            engine.send_programs().await;
        });
    }

    /// The tool of the model.
    pub async fn job(
        &mut self,
        layer: LayerId,
        call: &ToolCall,
        args: Value,
        touched: bool,
    ) -> anyhow::Result<String> {
        let args: Args = serde_json::from_value(args).map_err(|e| {
            let schema = spec(self.engine.opts.by_itself).schema;
            anyhow::anyhow!(
                "Wrong arguments for `{TOOL}`: {e}. Expected: {}.",
                schema["properties"]
            )
        })?;
        let group = self.programs.clone();
        let group = group.context("Programs cannot keep running here.")?;
        match args.action {
            Action::Start => self.start_job(&group, layer, call, args, touched).await,
            Action::Output => {
                let job = pick(&group, args.name.as_deref())?;
                // What a change has set off takes a moment.
                let until = Instant::now() + Duration::from_secs(1);
                while job.runs() && Instant::now() < until && {
                    let now = lock(&job.now);
                    now.program.output(now.seen).1 == now.seen
                } {
                    tokio::time::sleep(LOOK / 2).await;
                }
                job.look_for_ports().await;
                let text = job.news();
                let text = match text.is_empty() {
                    true => "(nothing new)".into(),
                    false => text,
                };
                Ok(format!("{text}\n[`{}` {}]", job.name, job.state()))
            }
            Action::Stop => {
                let job = pick(&group, args.name.as_deref())?;
                let _gate = group.gate.lock().await;
                lock(&group.state).jobs.retain(|j| j.id != job.id);
                group.stop(vec![job.clone()]).await;
                self.engine.send_programs().await;
                Ok(format!("`{}` is stopped.", job.name))
            }
            Action::Watch => {
                let job = pick(&group, args.name.as_deref())?;
                ensure!(job.runs(), "`{}` {}.", job.name, job.state());
                let tell = pattern(&args)?;
                self.set_watch(&job, tell, args.wake);
                Ok(format!("{} It {}.", self.watched(&job), job.state()))
            }
            Action::List => {
                let jobs = group.jobs();
                for job in &jobs {
                    job.look_for_ports().await;
                }
                let lines = jobs
                    .iter()
                    .map(|j| format!("`{}` {}: {}", j.name, j.state(), j.command));
                let lines: Vec<_> = lines.collect();
                Ok(match lines.is_empty() {
                    true => "No program is running.".into(),
                    false => lines.join("\n"),
                })
            }
        }
    }

    async fn start_job(
        &mut self,
        group: &Arc<Group>,
        layer: LayerId,
        call: &ToolCall,
        args: Args,
        touched: bool,
    ) -> anyhow::Result<String> {
        let engine = self.engine.clone();
        let command = args.command.clone().unwrap_or_default().trim().to_string();
        ensure!(!command.is_empty(), "`command` is missing.");
        ensure!(!command.contains('\0'), "`command` contains a NUL byte.");
        let tell = pattern(&args)?;
        let name = name_of(&args);
        ensure!(
            name.len() <= 40
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_.".contains(c)),
            "`name` must be one short word, such as web."
        );
        let job = {
            let _gate = group.gate.lock().await;
            let old: Vec<_> = {
                let mut state = lock(&group.state);
                let jobs = std::mem::take(&mut state.jobs);
                let (old, stay) = jobs.into_iter().partition(|j| j.name == name);
                state.jobs = stay;
                old
            };
            group.stop(old).await;
            let at = engine.layer_at(self.tip)?;
            let now = touched.then_some(layer);
            let new = (name.clone(), command, None);
            let job = engine.start_program(group, new, at, now).await?;
            group.share(layer);
            job
        };
        engine.send_programs().await;
        let ready = {
            let mut live = self.live(&call.id);
            let ready = until_ready(&job, &mut live);
            tokio::select! {
                _ = self.cancel.cancelled() => None,
                ready = ready => Some(ready),
            }
        };
        if ready.is_none() {
            let _gate = group.gate.lock().await;
            lock(&group.state).jobs.retain(|j| j.id != job.id);
            group.stop(vec![job]).await;
            bail!(CANCELLED);
        }
        let ended = lock(&job.now).ended.clone();
        if let Some(why) = ended {
            let last = job.last().await;
            lock(&group.state).jobs.retain(|j| j.id != job.id);
            engine.send_programs().await;
            bail!("{last}\n[`{name}` did not keep running: {why}]");
        }
        let ports = lock(&job.now).ports.clone();
        engine.send_programs().await;
        let how = match ports.as_slice() {
            [] => "It runs, but does not listen on a port yet.".to_string(),
            [one] => format!(
                "It runs and listens on port {one}. Your commands reach it at localhost:{one}."
            ),
            more => format!(
                "It runs and listens on {}, at localhost for your commands.",
                list(more)
            ),
        };
        let mut out = format!("{}\n[{how}]", job.news()).trim_start().to_string();
        if tell.is_some() || args.wake {
            self.set_watch(&job, tell, args.wake);
            out.push_str(&format!("\n[{}]", self.watched(&job)));
        }
        if args.show {
            out.push_str(&format!("\n[{}]", self.show_job(&job, &ports).await?));
        }
        Ok(out)
    }

    fn set_watch(&self, job: &Arc<Job>, tell: Option<Regex>, wake: bool) {
        {
            let mut now = lock(&job.now);
            now.tell = tell;
            now.wake = wake && self.engine.opts.by_itself;
        }
        self.engine.watch(job);
    }

    /// What the model can count on, in one or two sentences.
    fn watched(&self, job: &Job) -> String {
        let now = lock(&job.now);
        let lines = match &now.tell {
            Some(tell) => format!("when it prints a line that matches `{tell}` or "),
            None => String::new(),
        };
        let wakes = match now.wake {
            true => " If you are done by then, you are woken for it, once.",
            false => "",
        };
        format!("You are told at your next turn {lines}when it ends by itself.{wakes}")
    }

    /// Asks the user, once for all programs of this session, and says what the model should know.
    async fn show_job(&mut self, job: &Job, ports: &[u16]) -> anyhow::Result<String> {
        if ports.is_empty() {
            return Ok("There is no port to show to the user yet.".into());
        }
        let question = "Let your browser reach the programs that the agent keeps running?";
        let detail = format!(
            "{} listens on {} in the sandbox. It would be at http://127.0.0.1:{}, or another port if that one is taken, for \
             as long as it runs. Only this machine reaches it. The answer counts until you quit.",
            job.name,
            list(ports),
            ports[0]
        );
        let asked = self.approve("programs in the browser".into(), question.into(), detail);
        if let Err(e) = asked.await {
            if self.cancel.is_cancelled() {
                return Err(e);
            }
            return Ok("It runs, but the user did not want it in their browser.".into());
        }
        Ok(match self.engine.open_program(job.id).await {
            Ok(text) => {
                self.engine.notice("In your browser", &text);
                format!("The user can open it: {}", job.addresses().join(" and "))
            }
            Err(e) => format!("It could not be opened for the user: {e:#}"),
        })
    }
}

/// The name it was given, or that of the program.
fn name_of(args: &Args) -> String {
    let given = args
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty());
    let own = || {
        let word = args.command.as_deref()?.split_whitespace().next()?;
        word.rsplit('/').next().filter(|w| !w.is_empty())
    };
    given.or_else(own).unwrap_or("job").to_string()
}

fn pick(group: &Group, name: Option<&str>) -> anyhow::Result<Arc<Job>> {
    let jobs = group.jobs();
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    let found = match (name, jobs.as_slice()) {
        (None, [one]) => Some(one),
        (Some(name), all) => all.iter().find(|j| j.name == name),
        _ => None,
    };
    let found = found.cloned();
    found.with_context(|| format!("Name one of the programs you have: {}.", names(&jobs)))
}

/// Until it listens, has ended, or was quiet for a while. Passes on what it prints meanwhile.
async fn until_ready(job: &Job, live: &mut (dyn FnMut(String) + Send)) {
    let (start, mut shown, mut quiet) = (Instant::now(), 0, Instant::now());
    let mut print = |shown: &mut u64| {
        let (text, total) = job.program().output(*shown);
        let new = total > *shown;
        *shown = total;
        if new {
            live(text);
        }
        new
    };
    loop {
        if print(&mut shown) {
            quiet = Instant::now();
        }
        let listens = !job.look_for_ports().await.is_empty();
        let calm = shown > 0 && quiet.elapsed() > QUIET && start.elapsed() > QUIET * 2;
        if listens {
            // The words that go with it.
            tokio::time::sleep(LOOK).await;
            job.look_for_ports().await;
            print(&mut shown);
        }
        if listens || calm || !job.runs() || start.elapsed() > READY {
            return;
        }
        tokio::time::sleep(LOOK).await;
    }
}
