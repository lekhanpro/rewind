//! The agent loop: owns the tree of steps, runs the model and its tools, and talks to the interface through
//! commands and events only.

mod actions;
mod agents;
mod answers;
mod aside;
mod check;
mod code;
mod commits;
mod compact;
mod context;
mod edits;
mod extra;
mod facts;
mod flows;
mod goal;
mod guard;
mod guests;
mod hosts;
mod kept;
mod loops;
mod media;
mod moments;
mod notes;
mod ondemand;
mod outbox;
mod own;
mod part;
mod picked;
mod problems;
mod programs;
mod run;
mod secrets;
mod session;
mod settings;
mod solo;
mod terminals;
mod text;
mod title;
mod tools;
mod watch;
mod whose;

use notes::Notes;
use outbox::Outbox;
use run::Run;
use rw_core::*;
use session::{NewStep, Session};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;

pub use extra::{Approval, Code, Diagnose, ExtraTools, Findings, Models, Repair, Sees};
pub use flows::Workflows;
pub use guests::Guests;
pub use programs::{Place, Program, Programs};
pub use rw_ext::Places;
pub use session::{Said, Summary, begin_with, summary};
pub use settings::{Compaction, Limits};
pub use terminals::Terminal;
pub use title::of_session as session_name;
pub use tools::specs as tool_specs;
pub use tools::web::{SERVICES as SEARCH_SERVICES, SearchService, WebSearch};

const MAX_LANES: u32 = 16;
/// How long runs get to save their open step when the engine stops.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// Checks started by hand or after steps that run at the same time.
const CHECKS_AT_ONCE: usize = 2;
/// How long the first request waits for what the server says about the model.
const MEET: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
pub struct Options {
    pub project: PathBuf,
    /// One step per line. Next to it are `<session_file>.layers`, which keeps layer ids from repeating,
    /// `<session_file>.notes` with summaries, `<session_file>.model` with the model chosen in it,
    /// `<session_file>.salt` with a number that the placeholders of hidden secrets are made with,
    /// `<session_file>.asides` with what side questions used,
    /// `<session_file>.damaged-<time>` where a part could not be read, and the folder `<session_file>.media` with pictures and PDFs.
    pub session_file: PathBuf,
    /// Model replies allowed in one run.
    pub max_turns: u32,
    /// What leads are called, in this order. There are never more of them than names.
    pub company: Vec<String>,
    /// Added to the end of the system prompt. Empty for none.
    pub extra_instructions: String,
    /// Give commands network access without asking.
    pub auto_network: bool,
    /// A check answers for the user where it has no doubt.
    pub auto: bool,
    /// Hosts that commands always reach over HTTP and HTTPS. For others the user is asked.
    pub hosts: Vec<Site>,
    /// The most tokens a request may have. Before it gets there, old tool outputs are shortened in it, and when that is
    /// not enough, older steps are replaced with a summary, as `compaction` says. The tree keeps everything.
    pub context_tokens: usize,
    pub compaction: Compaction,
    pub limits: Limits,
    pub check_timeout_secs: u64,
    /// More tools for the model, such as those of MCP servers.
    pub extra_tools: Option<Arc<dyn ExtraTools>>,
    /// Hides what looks like a credential from the company that runs the model.
    pub hide_secrets: bool,
    /// Searches the web. Without it there is no tool for that.
    pub web_search: Option<WebSearch>,
    /// Makes other models for `SetModel`. Without it the model stays.
    pub models: Option<Arc<dyn Models>>,
    /// The effort the first model was made with, to show it.
    pub effort: Option<String>,
    /// Somebody is there to choose from the list of actions, which is then sent after `Ready` and on change, and to be
    /// asked about hooks, whose answers are kept.
    pub interactive: bool,
    /// Runs may begin without a prompt, as after `/loop`, and whoever shows them can tell.
    pub by_itself: bool,
    /// Where instructions, skills, commands, agents, hooks and notes are found. Without it only AGENTS.md is read.
    pub places: Option<Places>,
    /// Puts right what a crash left behind in the project.
    pub repair: Option<Arc<dyn Repair>>,
    /// Looks at the files that a step has changed.
    pub diagnose: Option<Arc<dyn Diagnose>>,
    /// How long that may hold up the next request to the model.
    pub diagnose_for: Duration,
    /// Answers questions about the code of the project. Without it there is no tool for that.
    pub code: Option<Arc<dyn Code>>,
    /// How long a question waits before hooks hear of it, and how long nothing goes on before they hear of that.
    pub notify_after: Duration,
    pub idle_after: Duration,
    /// Scripts that direct many agents. Without it there is no tool for them.
    pub workflows: Option<Workflows>,
    /// Other agents that can work here, such as Claude Code.
    pub guests: Option<Guests>,
    /// The guest that works instead of the model from the start, as after `guest:`.
    pub guest: Option<String>,
    /// Lets programs run on while work goes on, such as a development server.
    pub programs: Option<Arc<dyn Programs>>,
}

impl Options {
    pub fn new(project: impl Into<PathBuf>, session_file: impl Into<PathBuf>) -> Self {
        Self {
            project: project.into(),
            session_file: session_file.into(),
            max_turns: 100,
            company: agents::COMPANY.map(String::from).to_vec(),
            extra_instructions: String::new(),
            auto_network: false,
            auto: false,
            hosts: vec![],
            context_tokens: 150_000,
            compaction: Compaction::default(),
            limits: Limits::default(),
            check_timeout_secs: 600,
            extra_tools: None,
            hide_secrets: true,
            web_search: None,
            models: None,
            effort: None,
            interactive: false,
            by_itself: false,
            places: None,
            repair: None,
            diagnose: None,
            diagnose_for: Duration::from_secs(3),
            code: None,
            notify_after: Duration::from_secs(6),
            idle_after: Duration::from_secs(60),
            workflows: None,
            guests: None,
            guest: None,
            programs: None,
        }
    }
}

/// Read a session without opening it for work, for example to list or replay it. Nothing is changed on disk.
pub fn load_tree(session_file: &Path) -> anyhow::Result<Tree> {
    let bytes = std::fs::read(session_file)?;
    Ok(session::parse(&bytes)?.tree)
}

/// Must be called inside a tokio runtime. The event channel closes once everything has stopped, after `Quit` or
/// after the command sender is dropped.
pub fn start(
    files: Arc<dyn Files>,
    model: Arc<dyn Provider>,
    opts: Options,
) -> anyhow::Result<(mpsc::Sender<Command>, mpsc::Receiver<Event>)> {
    let runtime = tokio::runtime::Handle::try_current()?;
    opts.compaction.check()?;
    opts.limits.check()?;
    let (session, damage) = Session::open(&opts.session_file)?;
    let next_run = session.tree.steps.iter().map(|s| s.run).max().unwrap_or(0) + 1;
    let (cmd_tx, cmd_rx) = mpsc::channel(64);
    let (event_tx, event_rx) = mpsc::channel(256);
    let (later, later_rx) = mpsc::unbounded_channel();
    let own = opts.places.clone().map(own::Own::load);
    let guest = opts
        .guest
        .as_deref()
        .map(|g| guests::Seat::of(g, opts.guests.as_ref()));
    let guest = guest.transpose()?.map(|seat| guests::Seat {
        effort: opts.effort.clone(),
        ..seat
    });
    let engine = Arc::new(Engine {
        files,
        usual: model.name(),
        edits: Mutex::default(),
        lost: Mutex::default(),
        any_network: AtomicBool::new(false),
        auto: AtomicBool::new(opts.auto),
        given: Mutex::default(),
        leads: Mutex::default(),
        sites: Mutex::default(),
        model: Mutex::new(Choice {
            model,
            asked: None,
            effort: opts.effort.clone(),
            context_tokens: opts.context_tokens,
            sees: opts
                .models
                .as_ref()
                .map_or(Sees::default(), |m| m.sees(None)),
            met: CancellationToken::new(),
            guest,
        }),
        media: Arc::new(media::Store::new(&opts.session_file)),
        secrets: secrets::Secrets::open(&opts.session_file, &session.tree, opts.hide_secrets),
        // Without any, the tool to start them is not there.
        helpers: Semaphore::new(opts.limits.helpers as usize),
        learned: Mutex::default(),
        fixed: Mutex::default(),
        notes: Notes::open(&opts.session_file, &session.tree),
        asides: aside::Asides::open(&opts.session_file),
        book: whose::Book::open(&opts.session_file, &session.tree),
        own,
        greeting: Default::default(),
        resumed: session.tree.steps.len() > 1,
        open: Mutex::default(),
        looping: Mutex::default(),
        last: Mutex::new(session.tree.steps.last().map_or(ROOT, |s| s.id)),
        opts,
        session: Mutex::new(session),
        outbox: Outbox::default(),
        stop: CancellationToken::new(),
        runs: Mutex::default(),
        ended: Mutex::default(),
        asks: Mutex::default(),
        questions: Mutex::default(),
        flows: flows::Flows::default(),
        desk: guests::Desk::default(),
        programs: programs::Stage::default(),
        rack: terminals::Rack::default(),
        next_run: AtomicU32::new(next_run),
        next_id: AtomicU32::new(1),
        approved: tokio::sync::Mutex::default(),
        owed: Mutex::default(),
        auto_check: Mutex::default(),
        goal: Mutex::default(),
        checks: Semaphore::new(CHECKS_AT_ONCE),
        broken: Mutex::default(),
        diagnosing: AtomicBool::new(true),
        noted: Mutex::default(),
        later,
    });
    engine.emit(Event::Ready {
        project: engine.opts.project.clone(),
        model: lock(&engine.model).name(),
        tree: lock(&engine.session).tree.clone(),
    });
    engine.tell_asides();
    if engine.opts.effort.is_some() {
        engine.emit(lock(&engine.model).event());
    }
    engine.send_actions();
    if let Some(damage) = damage {
        engine.notice("Damaged session", damage);
    }
    engine.warn_about_files();
    engine.tell_unfinished();
    engine.take_pick();
    engine.meet_model();
    engine.look_for_workflows();
    let early = engine.clone();
    runtime.spawn(async move { early.greet(false).await });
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
    /// The name of the model the program started with.
    usual: String,
    /// What the user did to the files of the agent, as far as it is known.
    edits: Mutex<edits::Edits>,
    /// Told to the model after a step: work on top of it whose files could not be kept.
    lost: Mutex<Vec<(StepId, String)>>,
    /// The auto mode is on.
    auto: AtomicBool,
    /// Prompts that an agent wrote for another one.
    given: Mutex<HashSet<StepId>>,
    /// The names that leads at work go by.
    leads: Mutex<Vec<String>>,
    /// The user has allowed the network for all commands until the engine stops.
    any_network: AtomicBool,
    /// Hosts that they have allowed for that long.
    sites: Mutex<std::collections::BTreeSet<Site>>,
    /// For new runs. Those under way keep theirs.
    model: Mutex<Choice>,
    opts: Options,
    own: Option<own::Own>,
    /// None until the hooks for the start of the session have run.
    greeting: tokio::sync::Mutex<Option<moments::Greeting>>,
    /// The session is an earlier one.
    resumed: bool,
    /// The user's own runs that are at work, or whose end the command loop has not heard of.
    open: Mutex<HashSet<RunId>>,
    /// There is one at a time.
    looping: Mutex<Option<loops::Loop>>,
    /// Where the last work of the user's own runs ended.
    last: Mutex<StepId>,
    session: Mutex<Session>,
    outbox: Outbox,
    /// Parent of every run's token.
    stop: CancellationToken,
    runs: Mutex<HashMap<RunId, Live>>,
    /// The last step of every run that is over.
    ended: Mutex<HashMap<RunId, StepId>>,
    asks: Mutex<HashMap<u32, oneshot::Sender<bool>>>,
    /// Those of guests, which take more than a yes or no.
    questions: Mutex<HashMap<u32, oneshot::Sender<answers::Said>>>,
    flows: flows::Flows,
    /// Guests that wait for the next prompt.
    desk: guests::Desk,
    programs: programs::Stage,
    rack: terminals::Rack,
    next_run: AtomicU32,
    /// For races and questions.
    next_id: AtomicU32,
    /// What the user said yes to: extra tools and hosts. Held while asking, so the lanes of a race ask once.
    approved: tokio::sync::Mutex<HashSet<String>>,
    notes: Notes,
    asides: aside::Asides,
    /// Who did the work of agents and lanes.
    book: whose::Book,
    media: Arc<media::Store>,
    secrets: Option<secrets::Secrets>,
    /// Places for agents that work for a run.
    helpers: Semaphore,
    /// By name of the model.
    learned: Mutex<HashMap<String, Learned>>,
    /// Tokens of the instructions and tools in the last request.
    fixed: Mutex<Option<(usize, usize)>>,
    /// Used by work that made no step. Counted in the next one.
    owed: Mutex<Usage>,
    /// Run after every step that changes files.
    auto_check: Mutex<Option<String>>,
    /// There is one at a time.
    goal: Mutex<Option<goal::Goal>>,
    checks: Semaphore,
    /// Applies that a crash cut off and that are not restored yet.
    broken: Mutex<Vec<String>>,
    /// Whether changed files are looked at. The user can turn it off for a while.
    diagnosing: AtomicBool,
    /// Why files were not looked at, as far as the user has been told.
    noted: Mutex<HashSet<String>>,
    later: mpsc::UnboundedSender<Later>,
}

struct Choice {
    model: Arc<dyn Provider>,
    /// The name the user gave, as `Models` wants it. None for the one the engine started with.
    asked: Option<String>,
    effort: Option<String>,
    context_tokens: usize,
    sees: Sees,
    /// Set once the server has said what it knows about the model, or could not.
    met: CancellationToken,
    /// Works instead of the model.
    guest: Option<guests::Seat>,
}

/// What the answers of a model have shown.
#[derive(Clone, Copy, Default)]
struct Learned {
    /// Set once it turned files down.
    sees: Option<Sees>,
    /// Real tokens for each one guessed.
    scale: Option<f64>,
    /// The most tokens that go into a request, once the server refused one as too long.
    most: Option<usize>,
}

impl Choice {
    fn name(&self) -> String {
        let guest = self.guest.as_ref().map(guests::Seat::shown);
        guest.unwrap_or_else(|| self.model.name())
    }

    fn event(&self) -> Event {
        Event::ModelChanged {
            model: self.name(),
            effort: self.effort.clone(),
        }
    }
}

struct Prompt {
    text: String,
    /// What the user typed, when `text` was made from a file.
    made_from: Option<Typed>,
    /// The file that `text` is made from once the run has begun.
    typed: Option<Typed>,
    /// What the step is called, when not after its text.
    title: Option<String>,
}

/// A command with what stands after it.
pub(crate) struct Typed {
    pub name: String,
    pub args: String,
}

impl Typed {
    pub fn line(&self) -> String {
        format!("/{} {}", self.name, self.args.trim())
            .trim_end()
            .into()
    }
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self {
            text,
            made_from: None,
            title: None,
            typed: None,
        }
    }
}

/// A run under way.
struct Live {
    cancel: CancellationToken,
    /// The one that is answering, which can be another than for new runs.
    model: Arc<dyn Provider>,
    /// It waits for its server.
    waiting: bool,
    /// Passed on at its next turn.
    steers: Vec<String>,
    /// Sent when it ends.
    queue: VecDeque<String>,
    /// Tells a guest that there is something in `steers`.
    nudge: Arc<tokio::sync::Notify>,
    /// Ends a wait of the engine's own.
    hurry: Arc<tokio::sync::Notify>,
}

/// Work that comes out of runs and is started by the command loop.
enum Later {
    Prompts {
        /// Whose end they waited for. Whoever did that goes on.
        run: Option<RunId>,
        at: StepId,
        texts: VecDeque<String>,
    },
    Check {
        step: StepId,
        line: String,
    },
    /// A question that hooks want to hear of.
    Asked {
        id: u32,
        text: String,
    },
    /// A program has something that the agent wants to be woken for.
    News,
    /// A run of the user is over.
    Over {
        run: RunId,
    },
}

impl Engine {
    fn emit(&self, event: Event) {
        self.asked(&event);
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
        // When hooks hear that nothing goes on.
        let mut idle: Option<tokio::time::Instant> = None;
        let mut left = false;
        // When the agent is woken for news of its programs.
        let mut wake: Option<tokio::time::Instant> = None;
        loop {
            let until = async |at: Option<tokio::time::Instant>| match at {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            };
            let (quiet, round) = (until(idle), until(self.next_round_at()));
            let news = until(wake.filter(|_| lock(&self.open).is_empty()));
            tokio::select! {
                _ = self.stop.cancelled() => break,
                _ = quiet => {
                    idle = None;
                    self.tell_idle();
                }
                _ = round => self.begin_round(&mut jobs).await,
                _ = news => {
                    wake = None;
                    self.wake(&mut jobs).await;
                }
                c = commands.recv() => match c {
                    None => break,
                    Some(Command::Quit) => {
                        left = self.opts.interactive && lock(&self.runs).is_empty();
                        break;
                    }
                    Some(
                        c @ (Command::PlanApply { .. }
                        | Command::Apply { .. }
                        | Command::ApplyWith { .. }
                        | Command::Unapply { .. }
                        | Command::Restore { .. }),
                    ) => drop(to_folder.send(c)),
                    Some(c @ Command::Action { .. }) if part::is_apply_only(&c) => {
                        drop(to_folder.send(c));
                    }
                    Some(c) => {
                        // Lists are asked for by the interface itself.
                        if !matches!(c, Command::ListJobs | Command::ListGuests) {
                            idle = None;
                        }
                        self.command(c, &mut jobs).await;
                    }
                },
                Some(l) = later.recv() => match l {
                    Later::Prompts { run, at, texts } => match run {
                        Some(run) => self.go_on(&mut jobs, run, at, texts).await,
                        None => self.prompts(&mut jobs, at, texts).await,
                    },
                    Later::Check { step, line } => self.check_step(&mut jobs, step, line),
                    Later::News => wake = wake.or_else(|| self.wake_at()),
                    Later::Asked { id, text } => self.tell_question(id, text),
                    Later::Over { run } => {
                        lock(&self.open).remove(&run);
                        self.let_user_first();
                        wake = self.wake_at();
                        idle = self.idle_from_now();
                    }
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
        self.say_goodbye(left).await;
        self.close_terminals().await;
        self.close_programs().await;
        problems::shutdown(&self).await;
        self.desk.close().await;
        lock(&self.session).close();
        self.outbox.close();
    }

    async fn command(self: &Arc<Self>, command: Command, jobs: &mut JoinSet<()>) {
        let engine = self.clone();
        match command {
            Command::RetryNow { run } => {
                let mut runs = lock(&self.runs);
                let live = runs.get_mut(&run).filter(|l| l.waiting);
                if let Some(live) = live {
                    live.waiting = false;
                    live.model.hurry();
                    live.hurry.notify_waiters();
                    self.emit(Event::RunChanged {
                        run,
                        state: RunState::Thinking,
                        note: "Trying again".into(),
                    });
                }
            }
            Command::Prompt { at, text } => {
                self.begin(jobs, at, text.into(), None, VecDeque::new())
                    .await;
            }
            Command::Race {
                at,
                text,
                lanes,
                check,
            } => {
                let check = check.filter(|c| !c.trim().is_empty());
                let race = Some((lanes, check));
                self.begin(jobs, at, text.into(), race, VecDeque::new())
                    .await;
            }
            Command::Cancel { run } => {
                if let Some(live) = lock(&self.runs).get(&run) {
                    live.cancel.cancel();
                }
            }
            Command::Answer { id, yes } => {
                if let Some(ask) = lock(&self.asks).remove(&id) {
                    let _ = ask.send(yes);
                } else {
                    self.said(id, answers::Said::of(yes));
                }
            }
            Command::AnswerAlways { id } => self.said(id, answers::Said::Always),
            Command::Reply { id, said } => self.said(id, answers::Said::Words(said)),
            Command::RaceWith {
                at,
                text,
                lanes,
                check,
            } => {
                let check = check.filter(|c| !c.trim().is_empty());
                let race = Some((lanes.len() as u32, check));
                let workers = lanes.iter().map(|w| self.worker(w.as_deref(), None));
                match workers.collect::<anyhow::Result<Vec<_>>>() {
                    Ok(workers) => {
                        self.begin_with(jobs, at, text.into(), race, VecDeque::new(), workers)
                            .await;
                    }
                    Err(e) => self.error(None, format!("The race cannot start: {e:#}")),
                }
            }
            Command::ListGuests => {
                jobs.spawn(async move { engine.send_guests().await });
            }
            Command::ListJobs => {
                jobs.spawn(async move { engine.send_programs().await });
            }
            Command::StopJob { id } => {
                jobs.spawn(async move { engine.answer(engine.stop_program(id).await) });
            }
            Command::OpenJob { id } => {
                jobs.spawn(async move { engine.answer(engine.browse_program(id).await) });
            }
            Command::TakeJob { id, rows, columns } => {
                if let Err(e) = self.take_terminal(id, rows, columns) {
                    self.error(None, format!("{e:#}"));
                }
            }
            Command::TypeJob { id, keys } => {
                if let Err(e) = self.type_in_terminal(id, &keys) {
                    self.error(None, format!("{e:#}"));
                }
            }
            Command::HandBackJob { id } => self.hand_back(id),
            Command::Auto { on } => self.set_mode(on),
            Command::ForgetGuest { id } => {
                jobs.spawn(async move { engine.forget_guest(&id).await });
            }
            Command::StartWorkflow {
                at,
                name,
                args,
                budget,
            } => self.workflow(jobs, at, flows::Wish::Start { name, args, budget }),
            Command::ResumeWorkflow { at, id } => {
                self.workflow(jobs, at, flows::Wish::Resume { id })
            }
            Command::PauseWorkflow { flow, paused } => self.steer_flow(
                flow,
                if paused {
                    rw_flow::Control::Pause
                } else {
                    rw_flow::Control::Continue
                },
            ),
            Command::StopWorkflow { flow } => self.steer_flow(flow, rw_flow::Control::Stop),
            Command::RewindWorkflow { flow, keep } => {
                jobs.spawn(async move { engine.rewind_flow(flow, keep).await });
            }
            Command::StopAgent { flow, agent } => {
                self.steer_flow(flow, rw_flow::Control::StopAgent(agent))
            }
            Command::RetryAgent { flow, agent } => {
                self.steer_flow(flow, rw_flow::Control::Retry(agent))
            }
            Command::Diff { step, whole } => {
                jobs.spawn(async move { engine.report(engine.diff(step, whole).await) });
            }
            Command::Steer { run, text } => self.hand_over(jobs, run, text, true).await,
            Command::Queue { run, text } => self.hand_over(jobs, run, text, false).await,
            Command::Shell { at, line } => self.solo(jobs, at, solo::Work::Shell(line)),
            Command::Compact { at } => self.solo(jobs, at, solo::Work::Compact(String::new())),
            Command::Bisect { at, line } => self.solo(jobs, at, solo::Work::Bisect(line)),
            Command::Check { step, line } => self.check_step(jobs, step, line),
            Command::AutoCheck { line } => {
                *lock(&self.auto_check) = line.filter(|l| !l.trim().is_empty());
            }
            Command::SetModel { model, effort } => {
                // Right here, so that a prompt sent after it gets the new model.
                self.set_model(model, effort);
            }
            Command::Action { at, name, args } => self.act(jobs, at, name, args).await,
            Command::Aside { id, at, text } => self.aside(jobs, id, at, text),
            Command::StopAside { id } => self.stop_aside(id),
            Command::PlanApply { .. }
            | Command::Apply { .. }
            | Command::ApplyWith { .. }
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
                    Command::Apply { step } => engine.apply(step, &Take::default()).await,
                    Command::ApplyWith { step, take } => engine.apply(step, &take).await,
                    Command::Unapply { id } => engine.unapply(id).await,
                    Command::Restore { id } => engine.restore(id).await,
                    Command::Action { at, args, .. } => engine.apply_only(at, &args).await,
                    _ => return,
                })
            };
            // In a task of its own, so that a crash does not end this one.
            if tokio::spawn(work).await.is_err() {
                self.error(None, "internal error: working on your folder crashed");
            }
            self.wake_programs().await;
        }
    }

    /// Start one run, or one per lane of a race. False when it could not be started.
    async fn begin(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        at: StepId,
        prompt: Prompt,
        race: Option<(u32, Option<String>)>,
        queue: VecDeque<String>,
    ) -> bool {
        self.begin_with(jobs, at, prompt, race, queue, vec![]).await
    }

    /// `workers` run the lanes, None for the model of the session.
    async fn begin_with(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        at: StepId,
        prompt: Prompt,
        race: Option<(u32, Option<String>)>,
        queue: VecDeque<String>,
        workers: Vec<Option<guests::Worker>>,
    ) -> bool {
        let lanes = race.as_ref().map_or(1, |r| r.0);
        if !(1..=MAX_LANES).contains(&lanes) {
            self.error(None, format!("A race needs 1 to {MAX_LANES} lanes."));
            return false;
        }
        let goal = match (&prompt.made_from, &prompt.typed) {
            (None, None) => self.wish(&prompt.text, race.is_some()),
            _ => Ok(None),
        };
        let goal = match goal {
            Ok(goal) => goal,
            Err(e) => {
                self.error(None, format!("{e:#}"));
                return false;
            }
        };
        let first = self.next_run.fetch_add(lanes, Ordering::Relaxed);
        let (mut typed, mut hooked) = (None, None);
        let from = match prompt.typed {
            // Its text is not there yet, so there is nothing to add.
            Some(t) => {
                typed = Some(t);
                match lock(&self.session).tree.get(at) {
                    Some(_) => Ok(at),
                    None => Err(anyhow::anyhow!("There is no step {at}.")),
                }
            }
            None => {
                let by_hand = prompt.made_from.as_ref().map_or(&prompt.text, |m| &m.args);
                let files = self.attach(at, &prompt.text, by_hand).await;
                let said = |t: &String| !t.trim().is_empty() && !context::is_added(t);
                hooked = Some(prompt.text.clone()).filter(said);
                self.add_prompt(at, prompt, files, first)
            }
        };
        let from = match from {
            Ok(id) => id,
            Err(e) => {
                self.error(None, format!("{e:#}"));
                return false;
            }
        };
        let race_id = race.as_ref().map(|_| self.id());
        let mut workers = workers.into_iter();
        let stop = &self.stop;
        let runs = (0..lanes).map(|l| {
            let mut run = self.launch(first + l, from, race_id, l, stop);
            lock(&self.open).insert(run.id);
            run.prompt = hooked.clone();
            run.typed = typed.take();
            run.programs = self.take_programs(from, run.id);
            if let Some(worker) = workers.next().flatten() {
                run.work_with(worker);
                run.follows = true;
            }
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
        if let Some(wish) = goal {
            self.set_goal(first, wish);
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
            model: lock(&self.model).model.clone(),
            waiting: false,
            steers: vec![],
            queue: VecDeque::new(),
            nudge: Arc::default(),
            hurry: Arc::default(),
        };
        lock(&self.runs).insert(run, live);
        self.emit(Event::RunStarted {
            run,
            from,
            race,
            lane,
        });
        let mut run = Run::new(self.clone(), run, lane, cancel, from);
        run.shared = race.is_some();
        run
    }

    /// Prompts that waited for a run: the first one now, the others behind it.
    async fn prompts(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        at: StepId,
        mut texts: VecDeque<String>,
    ) {
        while let Some(text) = texts.pop_front() {
            let next = self.begin(jobs, at, text.into(), None, texts.clone());
            if next.await {
                return;
            }
        }
    }

    /// Gives a message to a run under way. If it ended just before, the message goes on top of where it ended.
    async fn hand_over(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        run: RunId,
        text: String,
        steer: bool,
    ) {
        if text.trim().is_empty() {
            return self.error(None, "The message is empty.");
        }
        if let Some(live) = lock(&self.runs).get_mut(&run) {
            if steer {
                live.steers.push(text);
                live.nudge.notify_one();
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
        match self.end_of(run) {
            Some(at) => self.go_on(jobs, run, at, VecDeque::from([text])).await,
            None => self.error(
                None,
                format!("There is no run {run}, so this was not sent: {text}"),
            ),
        }
    }

    /// Adds the user's message to the tree. An empty prompt on an unanswered step means "carry on from here",
    /// which is how to retry after a failure without repeating the prompt.
    fn add_prompt(
        &self,
        at: StepId,
        prompt: Prompt,
        files: Vec<Media>,
        run: RunId,
    ) -> anyhow::Result<StepId> {
        let Prompt {
            text,
            made_from,
            title,
            ..
        } = prompt;
        {
            let session = lock(&self.session);
            let Some(step) = session.tree.get(at) else {
                anyhow::bail!("There is no step {at}.");
            };
            if text.trim().is_empty() {
                let open = matches!(
                    step.messages.last(),
                    Some(Message::User { .. } | Message::Tool { .. } | Message::Files { .. })
                );
                anyhow::ensure!(open, "The prompt is empty.");
                return Ok(at);
            }
            anyhow::ensure!(
                !context::bare_plan(&text),
                "Say what to plan, such as: /plan add a dark theme"
            );
            anyhow::ensure!(
                !context::bare_team(&text),
                "Say what the team should do, such as: /team 3 add accounts with a login page"
            );
        }
        let typed = made_from.map(|m| m.line());
        let title = match &typed {
            _ if title.is_some() => title.unwrap_or_default(),
            Some(line) => text::one_line(line, 60),
            None => title::of_prompt(&text),
        };
        self.add_said(at, title, text, files, run, typed)
    }

    fn add_message(&self, at: StepId, text: String, run: RunId) -> anyhow::Result<StepId> {
        self.add_titled(at, title::of_prompt(&text), text, vec![], run)
    }

    fn add_titled(
        &self,
        at: StepId,
        title: String,
        text: String,
        files: Vec<Media>,
        run: RunId,
    ) -> anyhow::Result<StepId> {
        self.add_said(at, title, text, files, run, None)
    }

    fn add_said(
        &self,
        at: StepId,
        title: String,
        text: String,
        files: Vec<Media>,
        run: RunId,
        typed: Option<String>,
    ) -> anyhow::Result<StepId> {
        let mut messages = vec![Message::User { text }];
        if !files.is_empty() {
            messages.push(Message::Files { files });
        }
        self.add_step(NewStep {
            parent: at,
            run,
            kind: StepKind::User,
            title,
            messages,
            layer: None,
            changes: vec![],
            usage: Usage::default(),
            took_ms: 0,
            typed,
        })
    }

    fn answer(&self, result: anyhow::Result<String>) {
        match result {
            Ok(text) => self.notice("Programs that keep running", text),
            Err(e) => self.error(None, format!("{e:#}")),
        }
    }

    fn report(&self, result: anyhow::Result<Event>) {
        match result {
            Ok(event) => self.emit(event),
            Err(e) => self.error(None, format!("{e:#}")),
        }
    }

    fn set_model(self: &Arc<Self>, model: Option<String>, effort: Option<String>) {
        let result = self.change_model(model, effort);
        if result.is_ok() {
            self.keep_pick();
        }
        self.report(result);
    }

    fn change_model(
        self: &Arc<Self>,
        model: Option<String>,
        effort: Option<String>,
    ) -> anyhow::Result<Event> {
        if let Some(result) = self.set_guest(model.as_deref(), effort.as_deref()) {
            return result;
        }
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
            let sees = models.sees(asked.as_deref());
            // Chosen again, it may have been given more.
            if let Some(known) = lock(&self.learned).get_mut(&model.name()) {
                known.most = None;
            }
            *now = Choice {
                sees,
                context_tokens: limit.unwrap_or(self.opts.context_tokens),
                model,
                asked,
                effort,
                met: CancellationToken::new(),
                guest: None,
            };
            Ok(now.event())
        })();
        drop(now);
        if result.is_ok() {
            self.meet_model();
        }
        result
    }

    /// Has the server say how large the model is and what it can do. Runs that start meanwhile wait for it a little.
    fn meet_model(self: &Arc<Self>) {
        let (model, asked, met) = {
            let now = lock(&self.model);
            (now.model.clone(), now.asked.clone(), now.met.clone())
        };
        let Some(models) = self.opts.models.clone() else {
            return met.cancel();
        };
        let engine = self.clone();
        tokio::spawn(async move {
            let asked = asked.as_deref();
            let warnings = tokio::select! {
                _ = engine.stop.cancelled() => return,
                warnings = models.inspect(asked) => warnings,
            };
            let mut now = lock(&engine.model);
            // Another one may have been chosen since.
            let same = Arc::ptr_eq(&now.model, &model);
            if same {
                now.context_tokens = models.context_tokens(asked).unwrap_or(now.context_tokens);
                now.sees = models.sees(asked);
            }
            drop(now);
            if same && !warnings.is_empty() {
                engine.notice(model.name(), warnings.join("\n"));
            }
            met.cancel();
        });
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
            Some(layer) => {
                let plan = self.files.plan_apply(layer).await?;
                self.tell_commits(step, layer).await;
                plan
            }
            None => ApplyPlan::default(),
        };
        Ok(Event::ApplyPlanned { step, plan })
    }

    /// Says so when the program ended in the middle of an answer the last time.
    fn tell_unfinished(&self) {
        let session = lock(&self.session);
        let Some(last) = session.tree.steps.last() else {
            return;
        };
        if self.opts.interactive && last.kind != StepKind::Root && !session::answered(last) {
            let text = format!(
                "The last run ended before it was done, after \"{}\". Everything up to there is kept. Say \"go on\" to \
                 continue.",
                last.title
            );
            drop(session);
            self.notice("Picking up", text);
        }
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

    async fn apply(&self, step: StepId, take: &Take) -> anyhow::Result<Event> {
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
            let next = match self.opts.interactive {
                true => {
                    ". You both changed the same lines. The agent hears of it with your next prompt and can bring them \
                     together. /apply-only copies all the others."
                }
                false => "",
            };
            anyhow::bail!(
                "Not applied: you changed these files since the agent first touched them: {}{next}",
                names.join(", ")
            );
        }
        let id = self.copy(step, layer, take).await?;
        Ok(Event::Applied {
            step,
            id,
            files: plan.changes.len() as u32,
        })
    }

    async fn unapply(&self, id: String) -> anyhow::Result<Event> {
        self.is_whole()?;
        // The empty id is what applying nothing returns.
        if !id.is_empty()
            && let Some(note) = self.files.unapply_all(&id).await?
        {
            self.notice("Commits", note);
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
