//! The agent loop: owns the tree of steps, runs the model and its tools, and talks to the interface through
//! commands and events only.

mod compact;
mod context;
mod extra;
mod outbox;
mod run;
mod session;
mod text;
mod title;
mod tools;

use outbox::Outbox;
use rw_core::*;
use session::{NewStep, Session};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{OnceCell, mpsc, oneshot};
use tokio::task::JoinSet;

pub use extra::{Approval, ExtraTools};
pub use tools::specs as tool_specs;

const MAX_LANES: u32 = 16;
/// How long runs get to save their open step when the engine stops.
const STOP_GRACE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Options {
    pub project: PathBuf,
    /// One step per line. A small `<session_file>.layers` file next to it keeps layer ids from repeating.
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
    let engine = Arc::new(Engine {
        files,
        model,
        opts,
        session: Mutex::new(session),
        outbox: Outbox::default(),
        stop: CancellationToken::new(),
        runs: Mutex::default(),
        asks: Mutex::default(),
        next_run: AtomicU32::new(next_run),
        next_id: AtomicU32::new(1),
        applying: tokio::sync::Mutex::new(()),
        approved: tokio::sync::Mutex::default(),
        notes: Mutex::default(),
    });
    engine.emit(Event::Ready {
        project: engine.opts.project.clone(),
        model: engine.model.name(),
        tree: lock(&engine.session).tree.clone(),
    });
    let out = engine.clone();
    runtime.spawn(async move { out.outbox.forward(event_tx, &out.stop).await });
    runtime.spawn(engine.serve(cmd_rx));
    Ok((cmd_tx, event_rx))
}

/// A panic elsewhere must not take the session down with it, so poisoning is ignored.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Engine {
    files: Arc<dyn Files>,
    model: Arc<dyn Provider>,
    opts: Options,
    session: Mutex<Session>,
    outbox: Outbox,
    /// Parent of every run's token.
    stop: CancellationToken,
    runs: Mutex<HashMap<RunId, CancellationToken>>,
    asks: Mutex<HashMap<u32, oneshot::Sender<bool>>>,
    next_run: AtomicU32,
    /// For races and questions.
    next_id: AtomicU32,
    applying: tokio::sync::Mutex<()>,
    /// Keys of extra tools the user said yes to. Held while asking, so the lanes of a race ask once.
    approved: tokio::sync::Mutex<HashSet<String>>,
    /// Summaries of everything up to a step, shared by all runs that come after it.
    notes: Mutex<HashMap<StepId, Arc<OnceCell<String>>>>,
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

    fn id(&self) -> u32 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Announces the step while the tree is still locked, so events come in the order of step ids.
    fn add_step(&self, new: NewStep) -> anyhow::Result<StepId> {
        let mut session = lock(&self.session);
        let step = session.append(new)?;
        let id = step.id;
        self.emit(Event::StepAdded { step });
        Ok(id)
    }

    /// The layer holding the files as they are at `step`, or None when nothing has changed them yet.
    fn layer_at(&self, step: StepId) -> anyhow::Result<Option<LayerId>> {
        let session = lock(&self.session);
        anyhow::ensure!(session.tree.get(step).is_some(), "There is no step {step}.");
        Ok(session.tree.layers(step).last().copied())
    }

    async fn serve(self: Arc<Self>, mut commands: mpsc::Receiver<Command>) {
        let mut jobs = JoinSet::new();
        // Kept apart because these write to the user's real folder and must never be aborted halfway.
        let mut applies = JoinSet::new();
        loop {
            let command = tokio::select! {
                _ = self.stop.cancelled() => break,
                c = commands.recv() => c,
                Some(_) = jobs.join_next() => continue,
                Some(_) = applies.join_next() => continue,
            };
            let engine = self.clone();
            match command {
                None | Some(Command::Quit) => break,
                Some(Command::Prompt { at, text }) => self.begin(&mut jobs, at, text, None),
                Some(Command::Race {
                    at,
                    text,
                    lanes,
                    check,
                }) => {
                    let check = check.filter(|c| !c.trim().is_empty());
                    self.begin(&mut jobs, at, text, Some((lanes, check)));
                }
                Some(Command::Cancel { run }) => {
                    if let Some(token) = lock(&self.runs).get(&run) {
                        token.cancel();
                    }
                }
                Some(Command::Answer { id, yes }) => {
                    if let Some(ask) = lock(&self.asks).remove(&id) {
                        let _ = ask.send(yes);
                    }
                }
                Some(Command::Diff { step, whole }) => {
                    jobs.spawn(async move { engine.report(engine.diff(step, whole).await) });
                }
                Some(Command::PlanApply { step }) => {
                    jobs.spawn(async move { engine.report(engine.plan(step).await) });
                }
                Some(Command::Apply { step }) => {
                    applies.spawn(async move { engine.report(engine.apply(step).await) });
                }
                Some(Command::Unapply { id }) => {
                    applies.spawn(async move { engine.report(engine.unapply(id).await) });
                }
                Some(_) => self.error(None, "Not available yet"),
            }
        }
        self.stop.cancel();
        let all = async { while jobs.join_next().await.is_some() {} };
        if tokio::time::timeout(STOP_GRACE, all).await.is_err() {
            jobs.shutdown().await;
        }
        while applies.join_next().await.is_some() {}
        lock(&self.session).close();
        self.outbox.close();
    }

    /// Start one run, or one per lane of a race.
    fn begin(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        at: StepId,
        text: String,
        race: Option<(u32, Option<String>)>,
    ) {
        let lanes = race.as_ref().map_or(1, |r| r.0);
        if !(1..=MAX_LANES).contains(&lanes) {
            return self.error(None, format!("A race needs 1 to {MAX_LANES} lanes."));
        }
        let first = self.next_run.fetch_add(lanes, Ordering::Relaxed);
        let from = match self.add_prompt(at, text, first) {
            Ok(id) => id,
            Err(e) => return self.error(None, format!("{e:#}")),
        };
        let race_id = race.as_ref().map(|_| self.id());
        let runs: Vec<_> = (0..lanes)
            .map(|lane| {
                let run = first + lane;
                let cancel = self.stop.child_token();
                lock(&self.runs).insert(run, cancel.clone());
                self.emit(Event::RunStarted {
                    run,
                    from,
                    race: race_id,
                    lane,
                });
                run::Run::new(self.clone(), run, lane, cancel, from)
            })
            .collect();
        let check = race.and_then(|r| r.1);
        jobs.spawn(run::drive(self.clone(), runs, race_id, check));
    }

    /// Adds the user's message to the tree. An empty prompt on an unanswered step means "carry on from here",
    /// which is how to retry after a failure without repeating the prompt.
    fn add_prompt(&self, at: StepId, text: String, run: RunId) -> anyhow::Result<StepId> {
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
        self.add_step(NewStep {
            parent: at,
            run,
            kind: StepKind::User,
            title: title::of_prompt(&text),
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

    async fn apply(&self, step: StepId) -> anyhow::Result<Event> {
        let _one_at_a_time = self.applying.lock().await;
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
        let _one_at_a_time = self.applying.lock().await;
        // The empty id is what applying nothing returns.
        if !id.is_empty() {
            self.files.unapply(&id).await?;
        }
        Ok(Event::Unapplied { id })
    }
}
