//! The agent loop: owns the tree of steps, runs the model and its tools, and talks to the interface through
//! commands and events only.

mod actions;
mod agents;
mod check;
mod compact;
mod context;
mod extra;
mod notes;
mod outbox;
mod own;
mod run;
mod session;
mod solo;
mod text;
mod title;
mod tools;

use notes::Notes;
use outbox::Outbox;
use run::Run;
use rw_core::*;
use session::{NewStep, Session};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;

pub use extra::{Approval, ExtraTools, Models, Repair};
pub use rw_ext::Places;
pub use tools::specs as tool_specs;

const MAX_LANES: u32 = 16;
/// How long runs get to save their open step when the engine stops.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// Checks started by hand or after steps that run at the same time.
const CHECKS_AT_ONCE: usize = 2;

#[derive(Clone, Debug)]
pub struct Options {
    pub project: PathBuf,
    /// One step per line. Next to it are `<session_file>.layers`, which keeps layer ids from repeating, and
    /// `<session_file>.notes` with summaries.
    pub session_file: PathBuf,
    /// Model replies allowed in one run.
    pub max_turns: u32,
    /// Added to the end of the system prompt. Empty for none.
    pub extra_instructions: String,
    /// Give commands network access without asking.
    pub auto_network: bool,
    /// Above this many (roughly estimated) tokens, old tool outputs are shortened in the request. When that
    /// is not enough, the model summarises the older steps. The tree keeps everything.
    pub context_tokens: usize,
    pub check_timeout_secs: u64,
    /// More tools for the model, such as those of MCP servers.
    pub extra_tools: Option<Arc<dyn ExtraTools>>,
    /// Makes other models for `SetModel`. Without it the model stays.
    pub models: Option<Arc<dyn Models>>,
    /// The effort the first model was made with, to show it.
    pub effort: Option<String>,
    /// Somebody is there to choose from the list of actions, which is then sent after `Ready` and on change, and to be
    /// asked about hooks, whose answers are kept.
    pub interactive: bool,
    /// Where instructions, skills, commands, agents, hooks and notes are found. Without it only AGENTS.md is read.
    pub places: Option<Places>,
    /// Puts right what a crash left behind in the project.
    pub repair: Option<Arc<dyn Repair>>,
}

impl Options {
    pub fn new(project: impl Into<PathBuf>, session_file: impl Into<PathBuf>) -> Self {
        Self {
            project: project.into(),
            session_file: session_file.into(),
            max_turns: 100,
            extra_instructions: String::new(),
            auto_network: false,
            context_tokens: 150_000,
            check_timeout_secs: 600,
            extra_tools: None,
            models: None,
            effort: None,
            interactive: false,
            places: None,
            repair: None,
        }
    }
}

/// Read a session without opening it for work, for example to list or replay it. Nothing is changed on disk.
pub fn load_tree(session_file: &Path) -> anyhow::Result<Tree> {
    let bytes = std::fs::read(session_file)?;
    Ok(session::parse(&bytes)?.0)
}

/// Must be called inside a tokio runtime. The event channel closes once everything has stopped, after `Quit` or
/// after the command sender is dropped.
pub fn start(
    files: Arc<dyn Files>,
    model: Arc<dyn Provider>,
    opts: Options,
) -> anyhow::Result<(mpsc::Sender<Command>, mpsc::Receiver<Event>)> {
    let runtime = tokio::runtime::Handle::try_current()?;
    let session = Session::open(&opts.session_file)?;
    let next_run = session.tree.steps.iter().map(|s| s.run).max().unwrap_or(0) + 1;
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    let (event_tx, event_rx) = mpsc::channel(256);
    let (later, later_rx) = mpsc::unbounded_channel();
    let own = opts.places.clone().map(own::Own::load);
    let engine = Arc::new(Engine {
        files,
        model: Mutex::new(Choice {
            model,
            asked: None,
            effort: opts.effort.clone(),
            context_tokens: opts.context_tokens,
        }),
        notes: Notes::open(&opts.session_file, &session.tree),
        own,
        opts,
        session: Mutex::new(session),
        outbox: Outbox::default(),
        stop: CancellationToken::new(),
        runs: Mutex::default(),
        ended: Mutex::default(),
        asks: Mutex::default(),
        next_run: AtomicU32::new(next_run),
        next_id: AtomicU32::new(1),
        approved: tokio::sync::Mutex::default(),
        owed: Mutex::default(),
        auto_check: Mutex::default(),
        checks: Semaphore::new(CHECKS_AT_ONCE),
        broken: Mutex::default(),
        later,
    });
    engine.emit(Event::Ready {
        project: engine.opts.project.clone(),
        model: lock(&engine.model).model.name(),
        tree: lock(&engine.session).tree.clone(),
    });
    if engine.opts.effort.is_some() {
        engine.emit(lock(&engine.model).event());
    }
    engine.send_actions();
    engine.warn_about_files();
    let out = engine.clone();
    runtime.spawn(async move { out.outbox.forward(event_tx, &out.stop).await });
    runtime.spawn(engine.serve(cmd_rx, later_rx));
    Ok((cmd_tx, event_rx))
}

/// A panic elsewhere must not take the session down with it, so poisoning is ignored.
fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Engine {
    files: Arc<dyn Files>,
    /// For new runs. Those under way keep theirs.
    model: Mutex<Choice>,
    opts: Options,
    own: Option<own::Own>,
    session: Mutex<Session>,
    outbox: Outbox,
    /// Parent of every run's token.
    stop: CancellationToken,
    runs: Mutex<HashMap<RunId, Live>>,
    /// The last step of every run that is over.
    ended: Mutex<HashMap<RunId, StepId>>,
    asks: Mutex<HashMap<u32, oneshot::Sender<bool>>>,
    next_run: AtomicU32,
    /// For races and questions.
    next_id: AtomicU32,
    /// What the user said yes to: extra tools and hosts. Held while asking, so the lanes of a race ask once.
    approved: tokio::sync::Mutex<HashSet<String>>,
    notes: Notes,
    /// Used by work that made no step. Counted in the next one.
    owed: Mutex<Usage>,
    /// Run after every step that changes files.
    auto_check: Mutex<Option<String>>,
    checks: Semaphore,
    /// Applies that a crash cut off and that are not restored yet.
    broken: Mutex<Vec<String>>,
    later: mpsc::UnboundedSender<Later>,
}

struct Choice {
    model: Arc<dyn Provider>,
    /// The name the user gave, as `Models` wants it. None for the one the engine started with.
    asked: Option<String>,
    effort: Option<String>,
    context_tokens: usize,
}

impl Choice {
    fn event(&self) -> Event {
        Event::ModelChanged {
            model: self.model.name(),
            effort: self.effort.clone(),
        }
    }
}

struct Prompt {
    text: String,
    /// What the user typed, when `text` was made from it.
    title: Option<String>,
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self { text, title: None }
    }
}

/// A run under way.
struct Live {
    cancel: CancellationToken,
    /// Passed on at its next turn.
    steers: Vec<String>,
    /// Sent when it ends.
    queue: VecDeque<String>,
}

/// Work that comes out of runs and is started by the command loop.
enum Later {
    Prompts { at: StepId, texts: VecDeque<String> },
    Check { step: StepId, line: String },
}

impl Engine {
    fn emit(&self, event: Event) {
        self.outbox.push(event);
    }

    fn error(&self, run: Option<RunId>, text: impl Into<String>) {
        self.emit(Event::Error {
            run,
            text: text.into(),
        });
    }

    fn notice(&self, title: impl Into<String>, text: impl Into<String>) {
        self.emit(Event::Notice {
            title: title.into(),
            text: text.into(),
        });
    }

    fn id(&self) -> u32 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Announces the step while the tree is still locked, so events come in the order of step ids.
    fn add_step(&self, mut new: NewStep) -> anyhow::Result<StepId> {
        let mut session = lock(&self.session);
        if new.kind == StepKind::Model {
            new.usage += std::mem::take(&mut *lock(&self.owed));
        }
        let usage = new.usage;
        let step = session
            .append(new)
            .inspect_err(|_| *lock(&self.owed) += usage)?;
        let (id, changed) = (step.id, !step.changes.is_empty());
        self.emit(Event::StepAdded { step });
        if changed && let Some(line) = lock(&self.auto_check).clone() {
            let _ = self.later.send(Later::Check { step: id, line });
        }
        Ok(id)
    }

    /// The layer holding the files as they are at `step`, or None when nothing has changed them yet.
    fn layer_at(&self, step: StepId) -> anyhow::Result<Option<LayerId>> {
        let session = lock(&self.session);
        anyhow::ensure!(session.tree.get(step).is_some(), "There is no step {step}.");
        Ok(session.tree.layers(step).last().copied())
    }

    async fn serve(
        self: Arc<Self>,
        mut commands: mpsc::Receiver<Command>,
        mut later: mpsc::UnboundedReceiver<Later>,
    ) {
        self.look_for_broken().await;
        let mut jobs = JoinSet::new();
        // Kept apart because these write to the user's real folder, so they happen one by one in the order they were
        // sent and must never be aborted halfway.
        let (to_folder, folder) = mpsc::unbounded_channel();
        let folder = tokio::spawn(self.clone().keep_folder(folder));
        loop {
            tokio::select! {
                _ = self.stop.cancelled() => break,
                c = commands.recv() => match c {
                    None | Some(Command::Quit) => break,
                    Some(
                        c @ (Command::PlanApply { .. }
                        | Command::Apply { .. }
                        | Command::Unapply { .. }
                        | Command::Restore { .. }),
                    ) => drop(to_folder.send(c)),
                    Some(c) => self.command(c, &mut jobs),
                },
                Some(l) = later.recv() => match l {
                    Later::Prompts { at, texts } => self.prompts(&mut jobs, at, texts),
                    Later::Check { step, line } => self.check_step(&mut jobs, step, line),
                },
                Some(_) = jobs.join_next() => {}
            }
        }
        self.stop.cancel();
        let all = async { while jobs.join_next().await.is_some() {} };
        if tokio::time::timeout(STOP_GRACE, all).await.is_err() {
            jobs.shutdown().await;
        }
        drop(to_folder);
        let _ = folder.await;
        lock(&self.session).close();
        self.outbox.close();
    }

    fn command(self: &Arc<Self>, command: Command, jobs: &mut JoinSet<()>) {
        let engine = self.clone();
        match command {
            Command::RetryNow { .. } => lock(&self.model).model.hurry(),
            Command::Prompt { at, text } => {
                self.begin(jobs, at, text.into(), None, VecDeque::new());
            }
            Command::Race {
                at,
                text,
                lanes,
                check,
            } => {
                let check = check.filter(|c| !c.trim().is_empty());
                self.begin(jobs, at, text.into(), Some((lanes, check)), VecDeque::new());
            }
            Command::Cancel { run } => {
                if let Some(live) = lock(&self.runs).get(&run) {
                    live.cancel.cancel();
                }
            }
            Command::Answer { id, yes } => {
                if let Some(ask) = lock(&self.asks).remove(&id) {
                    let _ = ask.send(yes);
                }
            }
            Command::Diff { step, whole } => {
                jobs.spawn(async move { engine.report(engine.diff(step, whole).await) });
            }
            Command::Steer { run, text } => self.hand_over(jobs, run, text, true),
            Command::Queue { run, text } => self.hand_over(jobs, run, text, false),
            Command::Shell { at, line } => self.solo(jobs, at, solo::Work::Shell(line)),
            Command::Compact { at } => self.solo(jobs, at, solo::Work::Compact),
            Command::Bisect { at, line } => self.solo(jobs, at, solo::Work::Bisect(line)),
            Command::Check { step, line } => self.check_step(jobs, step, line),
            Command::AutoCheck { line } => {
                *lock(&self.auto_check) = line.filter(|l| !l.trim().is_empty());
            }
            Command::SetModel { model, effort } => {
                // Right here, so that a prompt sent after it gets the new model.
                self.set_model(model, effort);
            }
            Command::Action { at, name, args } => self.act(jobs, at, name, args),
            Command::PlanApply { .. }
            | Command::Apply { .. }
            | Command::Unapply { .. }
            | Command::Restore { .. }
            | Command::Quit => unreachable!("taken care of by the loop"),
        }
    }

    async fn keep_folder(self: Arc<Self>, mut commands: mpsc::UnboundedReceiver<Command>) {
        while let Some(command) = commands.recv().await {
            let engine = self.clone();
            let work = async move {
                engine.report(match command {
                    Command::PlanApply { step } => engine.plan(step).await,
                    Command::Apply { step } => engine.apply(step).await,
                    Command::Unapply { id } => engine.unapply(id).await,
                    Command::Restore { id } => engine.restore(id).await,
                    _ => return,
                })
            };
            // In a task of its own, so that a crash does not end this one.
            if tokio::spawn(work).await.is_err() {
                self.error(None, "internal error: working on your folder crashed");
            }
        }
    }

    /// Start one run, or one per lane of a race. False when it could not be started.
    fn begin(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        at: StepId,
        prompt: Prompt,
        race: Option<(u32, Option<String>)>,
        queue: VecDeque<String>,
    ) -> bool {
        let lanes = race.as_ref().map_or(1, |r| r.0);
        if !(1..=MAX_LANES).contains(&lanes) {
            self.error(None, format!("A race needs 1 to {MAX_LANES} lanes."));
            return false;
        }
        let first = self.next_run.fetch_add(lanes, Ordering::Relaxed);
        let hooked = Some(prompt.text.clone()).filter(|t| !t.trim().is_empty());
        let from = match self.add_prompt(at, prompt, first) {
            Ok(id) => id,
            Err(e) => {
                self.error(None, format!("{e:#}"));
                return false;
            }
        };
        let race_id = race.as_ref().map(|_| self.id());
        let stop = &self.stop;
        let runs = (0..lanes).map(|l| {
            let mut run = self.launch(first + l, from, race_id, l, stop);
            run.prompt = hooked.clone();
            run
        });
        let runs: Vec<_> = runs.collect();
        if let Some(live) = lock(&self.runs).get_mut(&first) {
            for text in &queue {
                self.emit(Event::Queued {
                    run: first,
                    text: text.clone(),
                    steered: false,
                });
            }
            live.queue = queue;
        }
        let check = race.and_then(|r| r.1);
        jobs.spawn(run::drive(self.clone(), runs, race_id, check));
        true
    }

    fn launch(
        self: &Arc<Self>,
        run: RunId,
        from: StepId,
        race: Option<u32>,
        lane: u32,
        parent: &CancellationToken,
    ) -> Run {
        let cancel = parent.child_token();
        let live = Live {
            cancel: cancel.clone(),
            steers: vec![],
            queue: VecDeque::new(),
        };
        lock(&self.runs).insert(run, live);
        self.emit(Event::RunStarted {
            run,
            from,
            race,
            lane,
        });
        Run::new(self.clone(), run, lane, cancel, from)
    }

    /// Prompts that waited for a run: the first one now, the others behind it.
    fn prompts(self: &Arc<Self>, jobs: &mut JoinSet<()>, at: StepId, mut texts: VecDeque<String>) {
        while let Some(text) = texts.pop_front() {
            if self.begin(jobs, at, text.into(), None, texts.clone()) {
                return;
            }
        }
    }

    /// Gives a message to a run under way. If it ended just before, the message goes on top of where it ended.
    fn hand_over(self: &Arc<Self>, jobs: &mut JoinSet<()>, run: RunId, text: String, steer: bool) {
        if text.trim().is_empty() {
            return self.error(None, "The message is empty.");
        }
        if let Some(live) = lock(&self.runs).get_mut(&run) {
            if steer {
                live.steers.push(text);
            } else {
                live.queue.push_back(text.clone());
                self.emit(Event::Queued {
                    run,
                    text,
                    steered: false,
                });
            }
            return;
        }
        let ended = lock(&self.ended).get(&run).copied();
        match ended {
            Some(at) => self.prompts(jobs, at, VecDeque::from([text])),
            None => self.error(
                None,
                format!("There is no run {run}, so this was not sent: {text}"),
            ),
        }
    }

    /// Adds the user's message to the tree. An empty prompt on an unanswered step means "carry on from here",
    /// which is how to retry after a failure without repeating the prompt.
    fn add_prompt(&self, at: StepId, prompt: Prompt, run: RunId) -> anyhow::Result<StepId> {
        let Prompt { text, title } = prompt;
        {
            let session = lock(&self.session);
            let Some(step) = session.tree.get(at) else {
                anyhow::bail!("There is no step {at}.");
            };
            if text.trim().is_empty() {
                let open = matches!(
                    step.messages.last(),
                    Some(Message::User { .. } | Message::Tool { .. })
                );
                anyhow::ensure!(open, "The prompt is empty.");
                return Ok(at);
            }
            anyhow::ensure!(
                !context::bare_plan(&text),
                "Say what to plan, such as: /plan add a dark theme"
            );
        }
        let title = title.unwrap_or_else(|| title::of_prompt(&text));
        self.add_titled(at, title, text, run)
    }

    fn add_message(&self, at: StepId, text: String, run: RunId) -> anyhow::Result<StepId> {
        self.add_titled(at, title::of_prompt(&text), text, run)
    }

    fn add_titled(
        &self,
        at: StepId,
        title: String,
        text: String,
        run: RunId,
    ) -> anyhow::Result<StepId> {
        self.add_step(NewStep {
            parent: at,
            run,
            kind: StepKind::User,
            title,
            messages: vec![Message::User { text }],
            layer: None,
            changes: vec![],
            usage: Usage::default(),
            took_ms: 0,
        })
    }

    fn report(&self, result: anyhow::Result<Event>) {
        match result {
            Ok(event) => self.emit(event),
            Err(e) => self.error(None, format!("{e:#}")),
        }
    }

    fn set_model(&self, model: Option<String>, effort: Option<String>) {
        let mut now = lock(&self.model);
        let result = (|| {
            let models = self.opts.models.as_ref();
            let models = models.ok_or(anyhow::anyhow!("The model cannot be changed here."))?;
            let asked = model.or(now.asked.clone());
            let effort = match effort.as_deref().map(str::trim) {
                None => now.effort.clone(),
                Some("" | "default" | "auto") => None,
                Some(e) => Some(e.to_string()),
            };
            let model = models.connect(asked.as_deref(), effort.as_deref())?;
            let limit = models.context_tokens(asked.as_deref());
            *now = Choice {
                context_tokens: limit.unwrap_or(self.opts.context_tokens),
                model,
                asked,
                effort,
            };
            Ok(now.event())
        })();
        self.report(result);
    }

    async fn diff(&self, step: StepId, whole: bool) -> anyhow::Result<Event> {
        let mut layer = self.layer_at(step)?;
        if !whole {
            // Only what the step did itself, and not the layer it stands on.
            layer = lock(&self.session).tree.get(step).and_then(|s| s.layer);
        }
        let text = match layer {
            Some(layer) => self.files.diff(layer, whole).await?,
            None => String::new(),
        };
        Ok(Event::Diff { step, whole, text })
    }

    async fn plan(&self, step: StepId) -> anyhow::Result<Event> {
        let plan = match self.layer_at(step)? {
            Some(layer) => self.files.plan_apply(layer).await?,
            None => ApplyPlan::default(),
        };
        Ok(Event::ApplyPlanned { step, plan })
    }

    async fn look_for_broken(&self) {
        let Some(repair) = &self.opts.repair else {
            return;
        };
        match repair.interrupted().await {
            Ok(list) => {
                for (id, files) in list {
                    lock(&self.broken).push(id.clone());
                    self.emit(Event::Interrupted { id, files });
                }
            }
            Err(e) => self.error(None, format!("cannot look for an unfinished apply: {e:#}")),
        }
    }

    /// Half of an apply is still in the folder, and another one on top would make it impossible to take back.
    fn is_whole(&self) -> anyhow::Result<()> {
        let broken = lock(&self.broken).first().cloned();
        if let Some(id) = broken {
            anyhow::bail!(
                "An earlier apply ({id}) was cut off halfway. Put its files back first, with restore."
            );
        }
        Ok(())
    }

    async fn apply(&self, step: StepId) -> anyhow::Result<Event> {
        self.is_whole()?;
        let Some(layer) = self.layer_at(step)? else {
            return Ok(Event::Applied {
                step,
                id: String::new(),
                files: 0,
            });
        };
        let plan = self.files.plan_apply(layer).await?;
        if !plan.conflicts.is_empty() {
            let names: Vec<_> = plan
                .conflicts
                .iter()
                .map(|p| p.display().to_string())
                .collect();
            anyhow::bail!(
                "Not applied: you changed these files since the agent first touched them: {}",
                names.join(", ")
            );
        }
        let id = self.files.apply(layer).await?;
        Ok(Event::Applied {
            step,
            id,
            files: plan.changes.len() as u32,
        })
    }

    async fn unapply(&self, id: String) -> anyhow::Result<Event> {
        self.is_whole()?;
        // The empty id is what applying nothing returns.
        if !id.is_empty() {
            self.files.unapply(&id).await?;
        }
        Ok(Event::Unapplied { id })
    }

    async fn restore(&self, id: String) -> anyhow::Result<Event> {
        anyhow::ensure!(
            lock(&self.broken).contains(&id),
            "There is no unfinished apply {id}."
        );
        let repair = self.opts.repair.clone();
        let repair = repair.ok_or(anyhow::anyhow!("This cannot be restored here."))?;
        repair.restore(&id).await?;
        lock(&self.broken).retain(|b| *b != id);
        Ok(Event::Unapplied { id })
    }
}
