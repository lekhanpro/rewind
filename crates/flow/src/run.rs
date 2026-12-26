//! Carries out a workflow: starts the agents a script asks for, hands it their answers one by one, and keeps the journal.

use crate::Library;
use crate::join::{self, Conflict, Files, Pick, Touched, Work};
use crate::journal::{Ended, Head, Journal, Past, Record};
use crate::js::{self, Ask, Call};
use crate::player::{Play, Player};
use crate::preview::{Agreed, Beyond};
use crate::schema::Shape;
use crate::script::{Phase, Script};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use futures::FutureExt;
use futures::future::BoxFuture;
use rw_core::{CancellationToken, Change, RunId, Usage, now_ms};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;

/// How long agents get to save what they have when the workflow is stopped.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// So many failures in a row, for the same reason and without one success, mean that nothing works at the moment.
const HOPELESS: u32 = 8;

const FOR_A_SCRIPT: &str = "\n\nYour last reply goes to the script that started you, not to a person, and nobody can \
answer questions. Make it the result itself.";

// ---------------------------------------------------------------- what runs agents

/// The program around workflows: it knows models, guests, layers and steps.
#[async_trait]
pub trait Agents: Send + Sync + 'static {
    /// Works on the task until the last reply. Several of these run at the same time. After `cancel` it saves what there
    /// is and returns soon.
    async fn run(&self, task: Task, say: Say, cancel: CancellationToken) -> Result<Done, Failed>;

    /// Whether there is somebody of this kind and model, both as the script says them, and if not, why. Asked for the
    /// preview, so that nobody agrees to a plan that cannot work.
    fn check(&self, _kind: Option<&str>, _model: Option<&str>) -> Result<(), String> {
        Ok(())
    }

    /// The script wants more than the user agreed to, see `Flow::start_agreed`. No agent starts until this is answered.
    /// With false the workflow is stopped.
    async fn beyond(&self, _more: Beyond) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    /// Counts from 1 in each workflow. The same agent keeps it when it is asked again.
    pub id: u32,
    pub label: String,
    /// Complete, with what is to be said about the form of the answer.
    pub prompt: String,
    /// For models that can be held to a schema. The answer is checked here in any case.
    pub schema: Option<Value>,
    /// As the script says it, so it can be a short name such as `opus`, or one that does not exist here.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The name of a subagent or guest.
    pub kind: Option<String>,
    /// The step the workflow started from.
    pub base: Work,
    /// The files that are not as they were there: each is to be taken from another agent's work.
    pub files: Vec<Pick>,
    /// Go on after this work instead, with its conversation and files.
    pub continues: Option<Work>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Done {
    /// The last reply.
    pub text: String,
    /// Names what the agent did, for `Pick::from` and `Task::continues`. The number of its last step does well.
    pub work: Work,
    /// Every file that is not as this run found it.
    pub touched: Vec<Touched>,
    /// Of this run alone. With 0 for the output it counts as not reported, since every answer takes some.
    pub usage: Usage,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Failed {
    /// One line for the user.
    pub why: String,
    pub usage: Usage,
}

/// What an agent is doing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum Act {
    /// The model has begun to answer.
    Began,
    /// Under this number its text and tools can be followed.
    Run { run: RunId },
    /// One line, such as the tool it uses.
    Doing { text: String },
    /// All it has used so far in this run.
    Usage { usage: Usage },
    /// It waits for the user.
    Asks { question: String },
    /// It changed this file, but the change cannot be taken over. All else it did still counts.
    Left { path: PathBuf, why: String },
}

/// A file that an agent changed and that is not in the result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Left {
    pub path: PathBuf,
    /// The label of the agent.
    pub by: String,
    pub why: String,
}

/// For telling what an agent is doing.
#[derive(Clone)]
pub struct Say {
    id: u32,
    to: mpsc::UnboundedSender<(u32, Act)>,
}

impl Say {
    pub fn act(&self, act: Act) {
        let _ = self.to.send((self.id, act));
    }

    pub fn doing(&self, text: impl Into<String>) {
        self.act(Act::Doing { text: text.into() });
    }
}

// ---------------------------------------------------------------- what the interface sees

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    Done,
    Failed,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "flow", rename_all = "snake_case")]
pub enum FlowEvent {
    /// Sent first.
    Started {
        /// For `Flow::resume`.
        id: String,
        name: String,
        about: String,
        phases: Vec<Phase>,
        /// It goes on after an earlier round.
        again: bool,
    },
    Phase {
        title: String,
        inside: Option<String>,
    },
    Log {
        text: String,
        /// The inner workflow that says it.
        inside: Option<String>,
    },
    /// The script asked for an agent. It may have to wait for a place.
    Agent {
        agent: u32,
        label: String,
        phase: Option<String>,
        inside: Option<String>,
        model: Option<String>,
        kind: Option<String>,
        prompt: String,
    },
    AgentStarted {
        agent: u32,
        /// 1 for the first time.
        attempt: u32,
    },
    AgentDoes {
        agent: u32,
        act: Act,
    },
    AgentEnded {
        agent: u32,
        how: How,
        /// The answer is from an earlier round and cost nothing now.
        reused: bool,
        usage: Usage,
        files: u32,
        /// The answer, or why there is none.
        text: String,
    },
    /// Two agents changed the same file at the same time.
    Conflict(Conflict),
    Paused {
        paused: bool,
    },
    Ended {
        how: How,
        note: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Control {
    /// Agents at work finish what they do. No others start.
    Pause,
    Continue,
    /// Ends all agents. What is done stays in the journal.
    Stop,
    /// The script gets null for this one.
    StopAgent(u32),
    /// Starts an agent that is at work from the beginning.
    Retry(u32),
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Outcome {
    pub id: String,
    pub name: String,
    pub how: How,
    /// What the script returned.
    pub result: Value,
    /// Why it failed, with the line of the script. Also why it was stopped, when that was not by hand.
    pub error: String,
    /// The joined files: what to take from which work to have all changes together. Also filled when the workflow was
    /// stopped or failed, with what was done by then.
    pub files: Vec<Pick>,
    pub changes: Vec<Change>,
    /// Files that several agents changed. The version of the first is in `files`.
    pub conflicts: Vec<Conflict>,
    /// Files that are in nobody's version, because they could not be taken over.
    pub left: Vec<Left>,
    /// Work on branches that the script never joined.
    pub aside: Vec<Aside>,
    pub done: u32,
    pub reused: u32,
    /// The label of each agent that failed, and why.
    pub failures: Vec<(String, String)>,
    /// Used by this round, as far as it is known.
    pub usage: Usage,
    /// How many agents got done in this round without telling what they used.
    pub silent: u32,
    /// Used by earlier rounds and not paid again.
    pub saved: Usage,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Aside {
    pub branch: String,
    pub files: Vec<Pick>,
}

// ---------------------------------------------------------------- starting

#[derive(Clone, Debug)]
pub struct Limits {
    /// Agents that work at the same time.
    pub at_once: usize,
    /// Agents of one workflow in all.
    pub agents: u32,
    /// Items in one `parallel()` or `pipeline()`.
    pub items: u32,
    /// Bytes for the script.
    pub memory: usize,
    /// How long the script may compute without waiting for an agent.
    pub busy: Duration,
    /// When several agents begin alike, the others wait until the first is being answered, and this long at most. Then
    /// the provider can read what they have in common from its cache, which is faster and costs a tenth. Zero for never.
    pub share: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        Self {
            at_once: cores.clamp(4, 16),
            agents: 1000,
            items: 4096,
            memory: 64 << 20,
            busy: Duration::from_secs(5),
            share: Duration::from_secs(5),
        }
    }
}

impl Limits {
    pub(crate) fn js(&self) -> js::Limits {
        js::Limits {
            memory: self.memory,
            busy: self.busy,
            agents: self.agents,
            items: self.items,
        }
    }
}

/// How to start a workflow.
#[derive(Clone, Debug, Default)]
pub struct Start {
    /// Undefined in the script when None.
    pub args: Option<Value>,
    /// Output tokens for all agents together, those of earlier rounds included. Agents that are at work when it is used
    /// up still finish.
    pub budget: Option<u64>,
    /// The step the agents start from.
    pub base: Work,
}

/// What to change when going on. Everything else is as before.
#[derive(Clone, Debug, Default)]
pub struct Again {
    pub script: Option<Script>,
    pub args: Option<Value>,
    pub budget: Option<u64>,
}

/// A workflow under way. It goes on when this is dropped; the token given at the start ends it.
pub struct Running {
    pub id: String,
    pub events: mpsc::UnboundedReceiver<FlowEvent>,
    pub controls: Controls,
    end: watch::Receiver<Option<Arc<Outcome>>>,
}

#[derive(Clone)]
pub struct Controls(mpsc::UnboundedSender<Control>);

impl Controls {
    /// Does nothing when the workflow is over.
    pub fn send(&self, control: Control) {
        let _ = self.0.send(control);
    }
}

impl Running {
    /// Waits for the end. All events have been sent by then.
    pub async fn outcome(&mut self) -> Result<Arc<Outcome>> {
        let end = self.end.wait_for(Option::is_some).await;
        let end = end.context("The workflow broke off because of an internal error")?;
        Ok(end.clone().expect("waited for it"))
    }
}

/// A workflow that was started before.
#[derive(Clone, Debug, PartialEq)]
pub struct Earlier {
    pub id: String,
    pub name: String,
    pub at: u64,
    /// None when it is under way or was cut off.
    pub how: Option<String>,
    pub args: Option<Value>,
    pub base: Work,
}

/// Runs workflows and keeps what they did in a folder, one below it for each.
pub struct Flow {
    pub agents: Arc<dyn Agents>,
    pub library: Arc<Library>,
    pub folder: PathBuf,
    pub limits: Limits,
}

impl Flow {
    /// Has to be called inside a tokio runtime.
    pub fn start(
        &self,
        script: &Script,
        start: Start,
        cancel: CancellationToken,
    ) -> Result<Running> {
        self.begin(script, start, None, cancel)
    }

    /// The same, and `Agents::beyond` is asked when it goes further than the user agreed to, see `Preview::agreed`.
    pub fn start_agreed(
        &self,
        script: &Script,
        start: Start,
        agreed: Agreed,
        cancel: CancellationToken,
    ) -> Result<Running> {
        self.begin(script, start, Some(agreed), cancel)
    }

    fn begin(
        &self,
        script: &Script,
        start: Start,
        agreed: Option<Agreed>,
        cancel: CancellationToken,
    ) -> Result<Running> {
        std::fs::create_dir_all(&self.folder)?;
        let at = now_ms();
        let id = (0..1000).find_map(|n| {
            let id = format!("{}-{:x}", script.meta.name, at + n);
            std::fs::create_dir(self.folder.join(&id))
                .is_ok()
                .then_some(id)
        });
        let id =
            id.with_context(|| format!("Cannot make a folder in {}", self.folder.display()))?;
        let head = Head {
            name: script.meta.name.clone(),
            base: start.base,
            args: start.args,
            budget: start.budget,
            at,
            ..Head::default()
        };
        self.go(id, script, head, None, agreed, cancel)
    }

    /// Goes on with a workflow that was stopped, failed or cut off, or repeats one with a changed script.
    pub fn resume(&self, id: &str, again: Again, cancel: CancellationToken) -> Result<Running> {
        self.go_on(id, again, None, cancel)
    }

    /// The same, as with `start_agreed`. Only agents that are asked now count.
    pub fn resume_agreed(
        &self,
        id: &str,
        again: Again,
        agreed: Agreed,
        cancel: CancellationToken,
    ) -> Result<Running> {
        self.go_on(id, again, Some(agreed), cancel)
    }

    fn go_on(
        &self,
        id: &str,
        again: Again,
        agreed: Option<Agreed>,
        cancel: CancellationToken,
    ) -> Result<Running> {
        let folder = self.of(id)?;
        let past = Past::read(&folder.join("journal.jsonl"))?;
        let script = match again.script {
            Some(script) => script,
            None => self.script(id)?,
        };
        let head = Head {
            args: again.args.or(past.head.args),
            budget: again.budget.or(past.head.budget),
            at: now_ms(),
            ..past.head
        };
        self.go(id.into(), &script, head, Some(past.records), agreed, cancel)
    }

    /// Puts one that is not under way back to where only these agents of its last round were done.
    pub fn keep_only(&self, id: &str, keep: &[u32]) -> Result<()> {
        crate::journal::keep_only(&self.of(id)?.join("journal.jsonl"), keep)
    }

    /// The script of an earlier run, for showing, editing or saving it.
    pub fn script(&self, id: &str) -> Result<Script> {
        let folder = self.of(id)?;
        let source = std::fs::read_to_string(folder.join("script.js"))
            .with_context(|| format!("There is no workflow `{id}` to go on with"))?;
        let name = id.rsplit_once('-').map_or(id, |(name, _)| name);
        Ok(Script::parse(&format!("{name}.js"), &source)?)
    }

    /// Where that script is.
    pub fn script_file(&self, id: &str) -> Result<PathBuf> {
        Ok(self.of(id)?.join("script.js"))
    }

    /// Earlier runs, the newest first.
    pub fn past(&self) -> Vec<Earlier> {
        let folders = std::fs::read_dir(&self.folder)
            .into_iter()
            .flatten()
            .flatten();
        let mut all: Vec<_> = folders
            .filter_map(|f| {
                let past = Past::read(&f.path().join("journal.jsonl")).ok()?;
                Some(Earlier {
                    id: f.file_name().into_string().ok()?,
                    name: past.head.name,
                    at: past.head.at,
                    how: past.over,
                    args: past.head.args,
                    base: past.head.base,
                })
            })
            .collect();
        all.sort_by_key(|p| std::cmp::Reverse(p.at));
        all
    }

    /// Output and all tokens an agent took on average in earlier runs of this workflow, or of any when it is new. None
    /// when there were none, and then nothing can be said about the cost.
    pub fn typical(&self, name: &str) -> Option<Usage> {
        typical(&self.folder, name).usage
    }

    fn of(&self, id: &str) -> Result<PathBuf> {
        let plain = id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
        if id.is_empty() || !plain {
            bail!("There is no workflow `{id}` to go on with");
        }
        Ok(self.folder.join(id))
    }

    fn go(
        &self,
        id: String,
        script: &Script,
        head: Head,
        old: Option<Vec<Record>>,
        agreed: Option<Agreed>,
        cancel: CancellationToken,
    ) -> Result<Running> {
        let runtime = tokio::runtime::Handle::try_current()?;
        let folder = self.folder.join(&id);
        // Held as long as the workflow is under way.
        let lock = std::fs::File::create(folder.join("lock"))?;
        if lock.try_lock().is_err() {
            bail!("The workflow {id} is still under way");
        }
        std::fs::write(folder.join("script.js"), script.source.as_bytes())?;
        let journal = Journal::create(
            &folder.join("journal.jsonl"),
            head.clone(),
            old.as_deref().unwrap_or_default(),
        )?;

        let play = Play {
            script,
            args: head.args.as_ref(),
            budget: head.budget,
            limits: self.limits.js(),
        };
        let player = Player::start(play, self.library.clone())?;
        let (events_to, events) = mpsc::unbounded_channel();
        let (controls_to, controls) = mpsc::unbounded_channel();
        let (acts_to, acts) = mpsc::unbounded_channel();
        let (end_to, end) = watch::channel(None);
        let _ = events_to.send(FlowEvent::Started {
            id: id.clone(),
            name: script.meta.name.clone(),
            about: script.meta.description.clone(),
            phases: script.meta.phases.clone(),
            again: old.is_some(),
        });
        let round = Round {
            agents: self.agents.clone(),
            limits: self.limits.clone(),
            total: head.budget,
            base: head.base,
            events: events_to,
            journal,
            old: old
                .unwrap_or_default()
                .into_iter()
                .map(|record| Old {
                    record,
                    call: None,
                    given: false,
                })
                .collect(),
            player,
            agreed,
            fresh: 0,
            asking: None,
            acts: acts_to,
            cancel,
            open: HashMap::new(),
            queue: VecDeque::new(),
            ready: VecDeque::new(),
            working: JoinSet::new(),
            alike: HashMap::new(),
            trunk: Files::default(),
            branches: BTreeMap::new(),
            paused: false,
            streak: (String::new(), 0),
            spent: 0,
            lost: 0,
            out: Outcome {
                id: id.clone(),
                name: script.meta.name.clone(),
                how: How::Done,
                result: Value::Null,
                error: String::new(),
                files: vec![],
                changes: vec![],
                conflicts: vec![],
                left: vec![],
                aside: vec![],
                done: 0,
                reused: 0,
                failures: vec![],
                usage: Usage::default(),
                silent: 0,
                saved: Usage::default(),
            },
        };
        runtime.spawn(async move {
            let outcome = round.all(controls, acts).await;
            // Free before anybody hears of the end, so that it can be resumed at once.
            drop(lock);
            let _ = end_to.send(Some(Arc::new(outcome)));
        });
        Ok(Running {
            id,
            events,
            controls: Controls(controls_to),
            end,
        })
    }
}

// ---------------------------------------------------------------- one round

struct Round {
    agents: Arc<dyn Agents>,
    limits: Limits,
    total: Option<u64>,
    base: Work,
    events: mpsc::UnboundedSender<FlowEvent>,
    journal: Journal,
    old: Vec<Old>,
    player: Player,
    /// How far the user agreed to go. None when nobody asked them.
    agreed: Option<Agreed>,
    /// Agents of this round that are not known from an earlier one.
    fresh: u32,
    /// Whether it may go further than that is being asked.
    asking: Option<BoxFuture<'static, bool>>,
    acts: mpsc::UnboundedSender<(u32, Act)>,
    cancel: CancellationToken,
    /// Agents the script waits for.
    open: HashMap<u32, Open>,
    /// Those that have not started.
    queue: VecDeque<u32>,
    /// Those that are done and whose answer the script does not have yet.
    ready: VecDeque<(u32, Ended)>,
    working: JoinSet<(u32, Ended)>,
    /// Until when agents that begin like another one wait for it.
    alike: HashMap<String, Instant>,
    trunk: Files,
    /// As they are, and as they began.
    branches: BTreeMap<String, (Files, Files)>,
    paused: bool,
    streak: (String, u32),
    /// Output tokens, as the script knows it.
    spent: u64,
    /// And those of attempts that were given up, of which it does not hear.
    lost: u64,
    out: Outcome,
}

struct Old {
    record: Record,
    /// The same call in this round.
    call: Option<u32>,
    given: bool,
}

struct Open {
    ask: Ask,
    alike: String,
    files: Vec<Pick>,
    cancel: CancellationToken,
    attempt: u32,
    at_work: bool,
    /// Output tokens so far.
    live: u64,
    left: Vec<Left>,
    then: Then,
}

/// What follows when an agent at work ends.
#[derive(PartialEq)]
enum Then {
    Answer,
    Retry,
    Stopped,
}

impl Round {
    async fn all(
        mut self,
        mut controls: mpsc::UnboundedReceiver<Control>,
        mut acts: mpsc::UnboundedReceiver<(u32, Act)>,
    ) -> Outcome {
        let mut end = None;
        while end.is_none() {
            let beyond = self.beyond();
            let held = self.paused || beyond.is_some();
            if beyond.is_none() {
                // Those it was about have been stopped.
                self.asking = None;
            }
            // Only when the script waits is it known how much it wants.
            if let Some(more) = beyond
                && self.asking.is_none()
                && !self.paused
                && !self.player.busy()
            {
                self.log(format!("Waiting for an answer: {more}"));
                let agents = self.agents.clone();
                let ask = AssertUnwindSafe(async move { agents.beyond(more).await });
                self.asking = Some(ask.catch_unwind().map(|yes| yes.unwrap_or(false)).boxed());
            }
            if !held && !self.player.busy() {
                self.give();
            }
            if !held {
                self.start_agents();
            }
            let idle = self.queue.is_empty() && self.working.is_empty() && self.ready.is_empty();
            if idle && !self.player.busy() && !held {
                end = Some(Err(anyhow::anyhow!(
                    "The script waits for something that never comes. Only agent(), parallel(), pipeline(), workflow() and \
                     join() can be waited for."
                )));
                break;
            }
            let wake = self.wake();
            tokio::select! {
                biased;
                _ = self.cancel.cancelled() => break,
                Some(c) = controls.recv() => {
                    if c == Control::Stop {
                        break;
                    }
                    self.control(c);
                }
                Some((agent, act)) = acts.recv() => self.act(agent, act),
                turn = self.player.turn(), if self.player.busy() => {
                    for call in turn.calls {
                        self.call(call);
                    }
                    for name in turn.ignored {
                        self.log(format!("The option `{name}` of agent() has no effect in Rewind."));
                    }
                    end = turn.end.map(|e| e.map_err(anyhow::Error::from));
                }
                yes = async { self.asking.as_mut().expect("checked").await }, if self.asking.is_some() => {
                    self.asking = None;
                    if !yes {
                        self.out.error = "it wanted to go further than was agreed to".into();
                        break;
                    }
                    self.agree();
                }
                Some(done) = self.working.join_next() => {
                    // Panics are caught, so this only fails when the whole program is about to end.
                    let Ok((id, ended)) = done else { break };
                    // What it said last can still be on its way.
                    while let Ok((agent, act)) = acts.try_recv() {
                        self.act(agent, act);
                    }
                    self.ended(id, ended);
                    if self.streak.1 >= HOPELESS {
                        let why = &self.streak.0;
                        end = Some(Err(anyhow::anyhow!(
                            "{HOPELESS} agents in a row failed for the same reason, so the rest was not started: {why}"
                        )));
                    }
                }
                _ = tokio::time::sleep_until(wake.unwrap_or_else(Instant::now)), if wake.is_some() => {}
            }
        }
        self.finish(end, acts).await
    }

    async fn finish(
        mut self,
        end: Option<Result<Value>>,
        mut acts: mpsc::UnboundedReceiver<(u32, Act)>,
    ) -> Outcome {
        self.player.stop();
        let left = self.working.len() + self.queue.len();
        if left > 0 && matches!(end, Some(Ok(_))) {
            self.log(format!(
                "The script ended without waiting for {left} of its agents, so they were stopped."
            ));
        }
        for open in self.open.values() {
            open.cancel.cancel();
        }
        let deadline = Instant::now() + STOP_GRACE;
        while let Ok(Some(done)) = tokio::time::timeout_at(deadline, self.working.join_next()).await
        {
            while let Ok((agent, act)) = acts.try_recv() {
                self.act(agent, act);
            }
            // One that got done anyway need not be asked again.
            match done {
                Ok((id, ended @ Ended::Done { .. })) => self.ended(id, ended),
                Ok((id, ended)) => {
                    self.out.usage += ended.usage();
                    self.told_end(
                        id,
                        &Ended::Stopped {
                            usage: ended.usage(),
                        },
                        false,
                    );
                }
                Err(_) => {}
            }
        }
        self.working.shutdown().await;
        for id in std::mem::take(&mut self.queue) {
            self.told_end(
                id,
                &Ended::Stopped {
                    usage: Usage::default(),
                },
                false,
            );
        }
        let mut out = self.out;
        (out.how, out.error) = match end {
            Some(Ok(result)) => {
                out.result = result;
                match &out.failures[..] {
                    [(label, why), ..] if out.done == 0 => {
                        let all = match out.failures.len() {
                            1 => "Its only agent did not get done".into(),
                            n => format!("None of its {n} agents got done"),
                        };
                        (How::Failed, format!("{all}. {label}: {why}"))
                    }
                    _ => (How::Done, String::new()),
                }
            }
            Some(Err(e)) => (How::Failed, format!("{e:#}")),
            None => (How::Stopped, out.error),
        };
        out.files = self.trunk.picks();
        out.changes = self.trunk.changes();
        let aside = self
            .branches
            .into_iter()
            .filter(|(_, (now, began))| !now.since(began).is_empty());
        out.aside = aside
            .map(|(branch, (now, _))| Aside {
                branch,
                files: now.picks(),
            })
            .collect();
        let how = json!(out.how);
        let _ = self.journal.over(how.as_str().unwrap_or_default());
        let _ = self.events.send(FlowEvent::Ended {
            how: out.how,
            note: out.error.clone(),
        });
        out
    }

    fn emit(&self, event: FlowEvent) {
        let _ = self.events.send(event);
    }

    fn log(&self, text: String) {
        self.emit(FlowEvent::Log { text, inside: None });
    }

    /// A workflow goes on without its journal, but then it cannot be resumed.
    fn note(&mut self, write: impl FnOnce(&mut Journal) -> Result<()>) {
        if let Err(e) = write(&mut self.journal) {
            self.log(format!("{e:#}"));
        }
    }

    fn call(&mut self, call: Call) {
        match call {
            Call::Phase { title, inside } => self.emit(FlowEvent::Phase { title, inside }),
            Call::Log { text, inside } => self.emit(FlowEvent::Log { text, inside }),
            Call::Caught(e) => self.log(format!("null instead of a result: {e}")),
            Call::Join { id, branch } => {
                let answer = self.join(&branch);
                self.settle(id, answer);
            }
            Call::Agent { id, ask } => self.agent(id, ask),
        }
    }

    fn agent(&mut self, id: u32, ask: Ask) {
        let files = match &ask.branch {
            None => &self.trunk,
            Some(name) => {
                let trunk = &self.trunk;
                &self
                    .branches
                    .entry(name.clone())
                    .or_insert_with(|| (trunk.clone(), trunk.clone()))
                    .0
            }
        };
        let alike = json!([ask.model, ask.effort, ask.kind, ask.schema]).to_string();
        let key = json!([ask.prompt, alike, ask.branch, ask.discard, files.mark()]).to_string();
        let key = blake3::hash(key.as_bytes()).to_hex()[..32].to_string();
        let files = files.picks();
        self.emit(FlowEvent::Agent {
            agent: id,
            label: ask.label.clone(),
            phase: ask.phase.clone(),
            inside: ask.inside.clone(),
            model: ask.model.clone(),
            kind: ask.kind.clone(),
            prompt: ask.prompt.clone(),
        });
        let label = ask.label.clone();
        let who = [&ask.kind, &ask.model].into_iter().flatten().cloned();
        let who = who.collect();
        self.note(|j| j.start(id, &key, &label, who));
        self.open.insert(
            id,
            Open {
                ask,
                alike,
                files,
                cancel: self.cancel.child_token(),
                attempt: 0,
                at_work: false,
                live: 0,
                left: vec![],
                then: Then::Answer,
            },
        );
        if self.total.is_some_and(|total| self.spent >= total) {
            return self.no_budget(id);
        }
        let known = self
            .old
            .iter()
            .position(|o| o.call.is_none() && o.record.key == key);
        if let Some(at) = known {
            let old = &mut self.old[at];
            old.call = Some(id);
            if old.record.done.is_some() {
                return;
            }
        } else if self.old.iter().any(|o| o.call.is_none()) {
            // From here on this is another workflow than before.
            self.old.retain(|o| o.call.is_some());
            self.note(|j| j.changed());
        }
        self.fresh += 1;
        self.queue.push_back(id);
    }

    /// What of the agents that are to start is not in the plan.
    fn beyond(&self) -> Option<Beyond> {
        let agreed = self.agreed.as_ref()?;
        let new = |name: fn(&Ask) -> &Option<String>, known: &BTreeSet<String>| {
            let queued = self.queue.iter().filter_map(|id| self.open.get(id));
            let names = queued.filter_map(|o| name(&o.ask).clone());
            names.filter(|n| !known.contains(n)).collect()
        };
        let more = Beyond {
            agents: self.fresh,
            agreed: agreed.agents,
            models: new(|a| &a.model, &agreed.models),
            kinds: new(|a| &a.kind, &agreed.kinds),
        };
        let fits = more.agents <= more.agreed && more.models.is_empty() && more.kinds.is_empty();
        (!fits && !self.queue.is_empty()).then_some(more)
    }

    fn agree(&mut self) {
        let Some(more) = self.beyond() else {
            return;
        };
        if let Some(agreed) = &mut self.agreed {
            agreed.models.extend(more.models);
            agreed.kinds.extend(more.kinds);
            if more.agents > agreed.agents {
                // Not for each one from here on.
                agreed.agents = more.agents.saturating_mul(2);
            }
        }
    }

    fn no_budget(&mut self, id: u32) {
        let total = self.total.unwrap_or_default();
        self.ended(
            id,
            Ended::Failed {
                why: format!("the budget of {total} output tokens is used up"),
                throws: true,
                usage: Usage::default(),
            },
        );
    }

    fn join(&mut self, branch: &str) -> Result<Value, String> {
        let Some((now, began)) = self.branches.get_mut(branch) else {
            return Err(format!("no agent has worked on the branch `{branch}`"));
        };
        let conflicts = self.trunk.join(now, began);
        let mut files = now.since(began);
        files.retain(|f| !conflicts.iter().any(|c| c.path == *f));
        // What was joined does not count again.
        *began = now.clone();
        let paths: Vec<_> = conflicts.iter().map(|c| c.path.clone()).collect();
        self.conflicts(conflicts);
        Ok(json!({"files": files, "conflicts": paths}))
    }

    fn conflicts(&mut self, conflicts: Vec<Conflict>) {
        for c in conflicts {
            self.emit(FlowEvent::Conflict(c.clone()));
            self.out.conflicts.push(c);
        }
    }

    /// Hands the script one answer if there is one, first those of earlier rounds.
    fn give(&mut self) {
        let old = self
            .old
            .iter_mut()
            .find(|o| !o.given && o.call.is_some() && o.record.done.is_some());
        let (id, ended, reused) = match old {
            Some(old) => {
                old.given = true;
                let (Some(id), Some(done)) = (old.call, old.record.done.clone()) else {
                    return;
                };
                self.note(|j| j.end(id, &done));
                self.told_end(id, &done, true);
                (id, done, true)
            }
            None => match self.ready.pop_front() {
                Some((id, ended)) => (id, ended, false),
                None => return,
            },
        };
        self.note(|j| j.given(id));
        let Some(open) = self.open.remove(&id) else {
            return;
        };
        self.spent += ended.usage().output;
        if reused {
            self.out.saved += ended.usage();
        }
        let answer = match ended {
            Ended::Done {
                value,
                work,
                touched,
                left,
                usage,
            } => {
                self.out.done += 1;
                self.out.reused += u32::from(reused);
                if usage.output == 0 && !reused {
                    self.out.silent += 1;
                    if self.out.silent == 1 && self.total.is_some() {
                        self.log(format!(
                            "The budget does not hold for `{}`, which does not say how many tokens it uses.",
                            open.ask.label
                        ));
                    }
                }
                self.out.left.extend(left);
                let files = match &open.ask.branch {
                    _ if open.ask.discard => None,
                    Some(name) => self.branches.get_mut(name).map(|b| &mut b.0),
                    None => Some(&mut self.trunk),
                };
                let conflicts = files.map(|f| f.add(&open.ask.label, &work, &touched));
                self.conflicts(conflicts.unwrap_or_default());
                Ok(value)
            }
            Ended::Failed { why, throws, .. } => {
                self.out.failures.push((open.ask.label, why.clone()));
                if throws { Err(why) } else { Ok(Value::Null) }
            }
            Ended::Stopped { .. } => Ok(Value::Null),
        };
        self.settle(id, answer);
    }

    fn settle(&mut self, id: u32, answer: Result<Value, String>) {
        self.player.settle(id, answer, self.spent);
    }

    fn start_agents(&mut self) {
        let now = Instant::now();
        while self.working.len() < self.limits.at_once {
            // Behind the first of its kind an agent waits, and others can pass.
            let next = self.queue.iter().position(|id| {
                let alike = self.open.get(id).and_then(|o| self.alike.get(&o.alike));
                alike.is_none_or(|until| *until <= now)
            });
            let Some(id) = next.and_then(|n| self.queue.remove(n)) else {
                return;
            };
            let live: u64 = self.open.values().map(|o| o.live).sum();
            if self
                .total
                .is_some_and(|total| self.spent + self.lost + self.unknown() + live >= total)
            {
                self.no_budget(id);
                continue;
            }
            let Some(open) = self.open.get_mut(&id) else {
                continue;
            };
            self.alike
                .entry(open.alike.clone())
                .or_insert(now + self.limits.share);
            open.attempt += 1;
            open.at_work = true;
            open.live = 0;
            let attempt = open.attempt;
            let task = Task {
                id,
                label: open.ask.label.clone(),
                prompt: open.ask.prompt.clone(),
                schema: open.ask.schema.clone(),
                model: open.ask.model.clone(),
                effort: open.ask.effort.clone(),
                kind: open.ask.kind.clone(),
                base: self.base.clone(),
                files: open.files.clone(),
                continues: None,
            };
            let say = Say {
                id,
                to: self.acts.clone(),
            };
            let (agents, cancel) = (self.agents.clone(), open.cancel.clone());
            self.working.spawn(async move {
                let work = AssertUnwindSafe(work(&*agents, task, say, cancel)).catch_unwind();
                let ended = work.await.unwrap_or_else(|_| Ended::Failed {
                    why: "an internal error in Rewind".into(),
                    throws: false,
                    usage: Usage::default(),
                });
                (id, ended)
            });
            self.emit(FlowEvent::AgentStarted { agent: id, attempt });
        }
    }

    /// Output tokens of agents that are done, of which the script has not heard.
    fn unknown(&self) -> u64 {
        self.ready.iter().map(|(_, e)| e.usage().output).sum()
    }

    /// When an agent that waits for one like it can start anyway.
    fn wake(&self) -> Option<Instant> {
        if self.paused || self.working.len() >= self.limits.at_once {
            return None;
        }
        let waiting = self.queue.iter().filter_map(|id| self.open.get(id));
        waiting
            .filter_map(|o| self.alike.get(&o.alike).copied())
            .min()
    }

    fn act(&mut self, agent: u32, act: Act) {
        let Some(open) = self.open.get_mut(&agent) else {
            return;
        };
        match &act {
            Act::Usage { usage } => open.live = usage.output,
            Act::Run { .. } | Act::Asks { .. } => {}
            Act::Left { path, why } => {
                open.left.retain(|l| l.path != *path);
                open.left.push(Left {
                    path: path.clone(),
                    by: open.ask.label.clone(),
                    why: why.clone(),
                });
            }
            // It is being answered, so the cache is there.
            Act::Began | Act::Doing { .. } => {
                self.alike.insert(open.alike.clone(), Instant::now());
            }
        }
        self.emit(FlowEvent::AgentDoes { agent, act });
    }

    fn ended(&mut self, id: u32, mut ended: Ended) {
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        open.live = 0;
        let lost = std::mem::take(&mut open.left);
        if let Ended::Done { left, .. } = &mut ended {
            *left = lost;
        }
        self.out.usage += ended.usage();
        if open.at_work {
            open.at_work = false;
            self.alike.insert(open.alike.clone(), Instant::now());
            match std::mem::replace(&mut open.then, Then::Answer) {
                Then::Answer => {}
                Then::Retry => {
                    self.lost += ended.usage().output;
                    open.cancel = self.cancel.child_token();
                    return self.queue.push_front(id);
                }
                Then::Stopped => {
                    ended = Ended::Stopped {
                        usage: ended.usage(),
                    }
                }
            }
        }
        match &ended {
            Ended::Done { .. } => self.streak = (String::new(), 0),
            Ended::Failed {
                why, throws: false, ..
            } if *why == self.streak.0 => self.streak.1 += 1,
            Ended::Failed {
                why, throws: false, ..
            } => self.streak = (why.clone(), 1),
            _ => {}
        }
        self.note(|j| j.end(id, &ended));
        self.told_end(id, &ended, false);
        self.ready.push_back((id, ended));
    }

    fn told_end(&self, agent: u32, ended: &Ended, reused: bool) {
        let (how, text, files) = match ended {
            Ended::Done { value, touched, .. } => {
                let text = value
                    .as_str()
                    .map_or_else(|| value.to_string(), String::from);
                (How::Done, text, touched.len() as u32)
            }
            Ended::Failed { why, .. } => (How::Failed, why.clone(), 0),
            Ended::Stopped { .. } => (How::Stopped, String::new(), 0),
        };
        self.emit(FlowEvent::AgentEnded {
            agent,
            how,
            reused,
            usage: ended.usage(),
            files,
            text,
        });
    }

    fn control(&mut self, control: Control) {
        match control {
            Control::Pause | Control::Continue => {
                let paused = control == Control::Pause;
                if paused != self.paused {
                    self.paused = paused;
                    self.emit(FlowEvent::Paused { paused });
                }
            }
            Control::Stop => {}
            Control::StopAgent(id) | Control::Retry(id) => {
                let retry = control == Control::Retry(id);
                let Some(open) = self.open.get_mut(&id) else {
                    return;
                };
                if open.at_work {
                    open.then = if retry { Then::Retry } else { Then::Stopped };
                    open.cancel.cancel();
                } else if !retry && let Some(at) = self.queue.iter().position(|q| *q == id) {
                    self.queue.remove(at);
                    self.ended(
                        id,
                        Ended::Stopped {
                            usage: Usage::default(),
                        },
                    );
                }
            }
        }
    }
}

/// What earlier agents used on average.
#[derive(Default)]
pub(crate) struct Typical {
    pub usage: Option<Usage>,
    /// Kinds and models that never said what they used. Empty text stands for agents of which the script named neither.
    pub silent: BTreeSet<String>,
}

pub(crate) fn typical(folder: &Path, name: &str) -> Typical {
    let folders = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let journals = folders.filter_map(|f| {
        let path = f.path().join("journal.jsonl");
        Some((path.metadata().ok()?.modified().ok()?, path))
    });
    // The newest say enough, and there can be hundreds.
    let mut journals: Vec<_> = journals.collect();
    journals.sort_by(|a, b| b.cmp(a));
    let (mut own, mut any) = ((Usage::default(), 0), (Usage::default(), 0));
    let (mut silent, mut spoke) = (BTreeSet::new(), BTreeSet::new());
    for (_, path) in journals.into_iter().take(20) {
        let Ok(past) = Past::read(&path) else {
            continue;
        };
        for record in past.records {
            let Some(done) = record.done else {
                continue;
            };
            let mut who = record.who;
            if who.is_empty() {
                who.push(String::new());
            }
            let usage = done.usage();
            if usage.output == 0 {
                silent.extend(who);
                continue;
            }
            spoke.extend(who);
            let count = |sum: &mut (Usage, u64)| {
                sum.0 += usage;
                sum.1 += 1;
            };
            count(&mut any);
            if past.head.name == name {
                count(&mut own);
            }
        }
    }
    let (sum, n) = if own.1 > 0 { own } else { any };
    Typical {
        usage: (n > 0).then(|| Usage {
            input: sum.input / n,
            output: sum.output / n,
            cached: sum.cached / n,
        }),
        silent: &silent - &spoke,
    }
}

/// One agent, asked once more when its answer does not have the right form.
async fn work(agents: &dyn Agents, mut task: Task, say: Say, cancel: CancellationToken) -> Ended {
    let mut usage = Usage::default();
    let fail = |why: String, throws: bool, usage: Usage| Ended::Failed { why, throws, usage };
    let shape = match task.schema.as_ref().map(Shape::new).transpose() {
        Ok(shape) => shape,
        Err(e) => return fail(format!("{e:#}"), true, usage),
    };
    task.prompt.push_str(FOR_A_SCRIPT);
    if let Some(shape) = &shape {
        task.prompt.push_str(&shape.ask());
    }
    let mut touched = vec![];
    for again in [false, true] {
        let done = match agents.run(task.clone(), say.clone(), cancel.clone()).await {
            Ok(done) => done,
            Err(e) => {
                usage += e.usage;
                return fail(e.why, false, usage);
            }
        };
        usage += done.usage;
        touched = join::after(touched, done.touched);
        let value = match &shape {
            None => Ok(done.text.into()),
            Some(shape) => shape.answer(&done.text),
        };
        let problem = match value {
            Ok(value) => {
                return Ended::Done {
                    value,
                    work: done.work,
                    touched,
                    left: vec![],
                    usage,
                };
            }
            Err(problem) => problem,
        };
        if again {
            return fail(
                format!("the answer did not fit the schema, also when asked again: {problem}"),
                true,
                usage,
            );
        }
        say.doing("Asked again, since the answer did not fit the schema");
        task.continues = Some(done.work);
        task.prompt = format!(
            "Your last reply could not be used: {problem}. Reply with only the JSON, corrected so that it fits this schema:\n{}",
            task.schema.as_ref().unwrap_or(&Value::Null)
        );
    }
    unreachable!("the second round returns")
}

/// Whether a path is inside a folder once links are followed.
pub(crate) fn within(path: &Path, folder: &Path) -> bool {
    match (path.canonicalize(), folder.canonicalize()) {
        (Ok(path), Ok(folder)) => path.starts_with(folder),
        _ => false,
    }
}
