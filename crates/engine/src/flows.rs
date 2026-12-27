//! Workflows of `rw_flow` at work: their agents are runs on branches of the session, and what they changed is joined at the
//! end, in a step of its own or in the open layer of the run whose model started it.

use crate::agents::{Brief, Part, WORKER};
use crate::guests::{PREFIX, Worker};
use crate::run::{End, Run};
use crate::session::NewStep;
use crate::text::{cut_middle, one_line};
use crate::tools::CANCELLED;
use crate::tools::search::quote_path;
use crate::{Engine, Prompt, Typed, lock};
use anyhow::{Context, anyhow, bail, ensure};
use async_trait::async_trait;
use futures::FutureExt;
use rw_core::*;
use rw_ext::Ext;
use rw_flow::{
    Act, Again, Beyond, Control, Controls, Done, Failed, Flow, FlowEvent, How, Library, Outcome,
    Owner, Pick, Preview, Request, Running, Say, Start, Task, Touched,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{OnceCell, oneshot, watch};
use tokio::task::JoinSet;

const MAX_WHY: usize = 300;
/// Larger files are not taken from one agent to the next. As much as `Files::read` gives.
const MAX_TAKEN: u64 = 64 << 20;

/// Where workflows come from and where they keep what they did.
#[derive(Clone)]
pub struct Workflows {
    /// Asked each time, since plugins and files come and go.
    pub library: Arc<dyn Fn() -> Library + Send + Sync>,
    /// Belongs to this session, as journals name its steps.
    pub folder: PathBuf,
}

impl std::fmt::Debug for Workflows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Workflows").field(&self.folder).finish()
    }
}

#[derive(Default)]
pub struct Flows {
    /// Those under way, by number.
    live: Mutex<BTreeMap<u32, Controls>>,
    /// The number of each one that ran in this session of the engine.
    numbers: Mutex<HashMap<String, u32>>,
    actions: Mutex<Vec<Action>>,
    /// Those of which the interface has heard that they began and not that they ended.
    open: watch::Sender<HashSet<u32>>,
}

impl Flows {
    pub fn actions(&self) -> Vec<Action> {
        lock(&self.actions).clone()
    }
}

/// What the user wants to start.
pub enum Wish {
    Start {
        name: String,
        args: Option<Value>,
        budget: Option<u64>,
    },
    Resume {
        id: String,
    },
}

/// How a workflow came out.
enum Ran {
    /// The user did not want it.
    Refused,
    Cancelled,
    Over(Over),
}

struct Over {
    live: Live,
    outcome: Arc<Outcome>,
    base: StepId,
    again: bool,
}

/// A flow with the one who runs its agents.
struct Set {
    flow: Flow,
    staff: Arc<Staff>,
    open: Mutex<Option<Open>>,
}

/// As long as this is there, the interface has not heard of the end, and the journal is still being written.
struct Open(Arc<Engine>, u32);

impl Open {
    fn new(engine: &Arc<Engine>, flow: u32) -> Self {
        engine.flows.open.send_modify(|o| {
            o.insert(flow);
        });
        Open(engine.clone(), flow)
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.0.flows.open.send_modify(|o| {
            o.remove(&self.1);
        });
    }
}

/// What became of the files that were to be taken over.
#[derive(Default)]
struct Taken {
    /// Those that are different now.
    changed: Vec<String>,
    /// Those that were left alone, and why.
    left: Vec<String>,
}

// ---------------------------------------------------------------- the user's side

impl Engine {
    /// Looks up the workflows for the list of actions, without holding up the start.
    pub fn look_for_workflows(self: &Arc<Self>) {
        let Some(set) = self.opts.workflows.clone() else {
            return;
        };
        if !self.opts.interactive {
            return;
        }
        let engine = self.clone();
        tokio::task::spawn_blocking(move || {
            let new = (set.library)().actions();
            let changed = {
                let mut old = lock(&engine.flows.actions);
                std::mem::replace(&mut *old, new.clone()) != new
            };
            if changed {
                engine.send_actions();
            }
        });
    }

    /// Adds those of workflows and guests that no other action has the name of.
    pub fn more_actions(&self, all: &mut Vec<Action>) {
        let action = |name: &str, args: &str, about: &str| Action {
            name: name.into(),
            about: about.into(),
            args: args.into(),
            source: "built in".into(),
        };
        let mut more = vec![];
        if self.opts.workflows.is_some() {
            more.push(action(
                "workflow",
                "[name or what to do]",
                "Have a script direct many agents, or list the workflows",
            ));
            more.extend(self.flows.actions());
        }
        if self.opts.guests.is_some() {
            more.push(action(
                "guests",
                "[name|off]",
                "Let another agent do the work, such as Claude Code",
            ));
        }
        for a in more {
            if !all.iter().any(|b| b.name == a.name) {
                all.push(a);
            }
        }
    }

    pub fn steer_flow(&self, flow: u32, control: Control) {
        match lock(&self.flows.live).get(&flow) {
            Some(controls) => controls.send(control),
            None => self.error(None, "This workflow is not under way."),
        }
    }

    /// Back to where only these agents were done.
    pub async fn rewind_flow(&self, flow: u32, keep: Vec<u32>) {
        let back = async {
            let id = {
                let numbers = lock(&self.flows.numbers);
                let known = numbers.iter().find(|n| *n.1 == flow);
                known.map(|n| n.0.clone())
            };
            let id = id.context("This workflow is not of this session.")?;
            if let Some(controls) = lock(&self.flows.live).get(&flow) {
                controls.send(Control::Stop);
            }
            let mut open = self.flows.open.subscribe();
            let _ = open.wait_for(|o| !o.contains(&flow)).await;
            let set = self.flow_with(self.library()?, Arc::new(Nobody))?;
            set.keep_only(&id, &keep)
        };
        match back.await {
            Ok(()) => self.emit(Event::WorkflowRewound { flow }),
            Err(e) => self.error(None, format!("The workflow was not put back: {e:#}")),
        }
    }

    fn library(&self) -> anyhow::Result<Library> {
        let set = self.opts.workflows.as_ref();
        Ok((set.context("Workflows cannot be used here.")?.library)())
    }

    pub fn is_workflow(&self, name: &str) -> bool {
        self.library().is_ok_and(|l| l.find(name).is_ok())
    }

    /// `/workflow` with what was typed after it.
    pub async fn about_workflow(self: &Arc<Self>, jobs: &mut JoinSet<()>, at: StepId, args: &str) {
        let (word, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        let rest = rest.trim();
        let control = |control: Control| {
            let live = lock(&self.flows.live);
            let given = rest.parse::<u32>().ok();
            let flow = given.or_else(|| live.keys().last().copied());
            drop(live);
            match flow {
                Some(flow) => self.steer_flow(flow, control),
                None => self.error(None, "No workflow is under way."),
            }
        };
        match word {
            "" => match self.workflows_text() {
                Ok(text) => self.notice("Workflows", text),
                Err(e) => self.error(None, format!("{e:#}")),
            },
            "pause" => control(Control::Pause),
            "continue" => control(Control::Continue),
            "stop" => control(Control::Stop),
            "resume" => {
                let id = match rest {
                    "" => self.last_unfinished(),
                    id => Some(id.to_string()),
                };
                match id {
                    Some(id) => self.workflow(jobs, at, Wish::Resume { id }),
                    None => self.error(None, "There is no workflow to go on with."),
                }
            }
            "save" => match self.save_workflow(rest) {
                Ok(text) => self.notice("Workflows", text),
                Err(e) => self.error(None, format!("{e:#}")),
            },
            name if self.is_workflow(name) => {
                let wish = Wish::Start {
                    name: name.into(),
                    args: rw_flow::typed(rest),
                    budget: None,
                };
                self.workflow(jobs, at, wish)
            }
            _ if args.contains(char::is_whitespace) => {
                let text = format!(
                    "Use the `workflow` tool for this: read its guide, look at what there is to do, write a script for it and \
                     start it.\n\n{args}"
                );
                let made_from = Some(Typed {
                    name: "workflow".into(),
                    args: args.into(),
                });
                let prompt = Prompt {
                    text,
                    made_from,
                    typed: None,
                    title: None,
                };
                self.begin(jobs, at, prompt, None, VecDeque::new()).await;
            }
            name => match self.library().and_then(|l| l.find(name)) {
                Ok(_) => {}
                Err(e) => self.error(None, format!("{e:#}")),
            },
        }
    }

    fn earlier(&self) -> Vec<rw_flow::Earlier> {
        let Ok(library) = self.library() else {
            return vec![];
        };
        self.flow_with(library, Arc::new(Nobody))
            .map_or(vec![], |f| f.past())
    }

    fn last_unfinished(&self) -> Option<String> {
        let live: HashSet<String> = {
            let live = lock(&self.flows.live);
            let numbers = lock(&self.flows.numbers);
            let live = numbers.iter().filter(|(_, n)| live.contains_key(n));
            live.map(|(id, _)| id.clone()).collect()
        };
        let mut past = self.earlier().into_iter();
        past.find(|p| p.how.as_deref() != Some("done") && !live.contains(&p.id))
            .map(|p| p.id)
    }

    fn workflows_text(&self) -> anyhow::Result<String> {
        let (found, wrong) = self.library()?.list();
        let mut out = String::new();
        for f in &found {
            let from = match &f.owner {
                Owner::Rewind | Owner::User => String::new(),
                Owner::Project => "  (project)".into(),
                Owner::Plugin(name) => format!("  (plugin {name})"),
            };
            out.push_str(&format!(
                "/workflow {}{from}\n    {}\n",
                f.name,
                one_line(&f.script.meta.description, 200)
            ));
        }
        for w in wrong {
            out.push_str(&format!("\nLeft out: {w}"));
        }
        let past = self.earlier();
        if !past.is_empty() {
            out.push_str("\nIn this session, the newest first:\n");
            for p in past.iter().take(10) {
                let how = p.how.as_deref().unwrap_or("not finished");
                out.push_str(&format!("{}  {how}\n", p.id));
            }
            out.push_str("/workflow resume <id> goes on with one. Agents that are done are not asked again.\n");
        }
        out.push_str("\n/workflow <what you want> has the model write a new one.");
        Ok(out)
    }

    fn save_workflow(&self, args: &str) -> anyhow::Result<String> {
        let (id, to) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
        let owner = match to.trim() {
            "project" => Owner::Project,
            "" => Owner::User,
            _ => bail!("Say: /workflow save <id> or /workflow save <id> project"),
        };
        let past = self.earlier();
        let id = match id {
            "" => &past.first().context("No workflow ran in this session.")?.id,
            id => id,
        };
        let library = self.library()?;
        let script = self
            .flow_with(library.clone(), Arc::new(Nobody))?
            .script(id)?;
        let path = library.save(&script, &owner, false)?;
        Ok(format!(
            "Kept as {}. Start it with /workflow {}",
            path.display(),
            script.meta.name
        ))
    }

    fn flow_with(
        &self,
        library: Library,
        agents: Arc<dyn rw_flow::Agents>,
    ) -> anyhow::Result<Flow> {
        let set = self.opts.workflows.as_ref();
        let set = set.context("Workflows cannot be used here.")?;
        let mut limits = rw_flow::Limits::default();
        // The number for helpers is low, as a model starts them by itself. Somebody who changed it had a reason, such as a
        // server of their own that is slow.
        let helpers = self.opts.limits.helpers;
        if helpers != crate::Limits::default().helpers {
            limits.at_once = helpers.max(1) as usize;
        }
        Ok(Flow {
            agents,
            library: Arc::new(library),
            folder: set.folder.clone(),
            limits,
        })
    }

    /// What the user types to go on with one.
    fn go_on_with(&self, id: &str) -> String {
        match self.opts.interactive {
            true => format!("/workflow resume {id}"),
            false => format!("rewind workflow --resume {id}"),
        }
    }

    /// A question to the user for `run`. It is taken back when nobody waits for the answer any more.
    async fn ask_for(&self, run: RunId, question: String, detail: String) -> bool {
        struct Asked<'a>(&'a Engine, u32);
        impl Drop for Asked<'_> {
            fn drop(&mut self) {
                lock(&self.0.asks).remove(&self.1);
                self.0.emit(Event::Answered { id: self.1 });
            }
        }
        let id = self.id();
        let (tx, rx) = oneshot::channel();
        lock(&self.asks).insert(id, tx);
        let _asked = Asked(self, id);
        self.emit(Event::Ask {
            id,
            run,
            question,
            detail,
            more: String::new(),
        });
        rx.await.unwrap_or(false)
    }

    /// Starts one for the user, in a run that shows the plan first.
    pub fn workflow(self: &Arc<Self>, jobs: &mut JoinSet<()>, at: StepId, wish: Wish) {
        if lock(&self.session).tree.get(at).is_none() {
            return self.error(None, format!("There is no step {at}."));
        }
        let id = self.next_run.fetch_add(1, Ordering::Relaxed);
        let mut run = self.launch(id, at, None, 0, &self.stop);
        lock(&self.open).insert(id);
        jobs.spawn(async move {
            let end = AssertUnwindSafe(run.play(wish)).catch_unwind().await;
            let end = end.unwrap_or_else(|_| Err(anyhow!("internal error: the run crashed")));
            let (state, note) = run.outcome(end);
            run.close(state, note).await;
        });
    }

    /// Tokens an agent takes here on average, when no workflow ran before.
    fn usual(&self) -> Option<Usage> {
        let session = lock(&self.session);
        let mut runs = HashSet::new();
        let mut all = Usage::default();
        for s in session
            .tree
            .steps
            .iter()
            .filter(|s| s.kind == StepKind::Model && s.usage.output > 0)
        {
            runs.insert(s.run);
            all += s.usage;
        }
        let n = runs.len() as u64;
        (n > 0 && all.output > 0).then(|| Usage {
            input: all.input / n,
            output: all.output / n,
            cached: all.cached / n,
        })
    }
}

/// For looking at earlier workflows only.
struct Nobody;

#[async_trait]
impl rw_flow::Agents for Nobody {
    async fn run(&self, _: Task, _: Say, _: CancellationToken) -> Result<Done, Failed> {
        Err(Failed::default())
    }
}

// ---------------------------------------------------------------- one workflow

fn plan_text(plan: &Preview, unknown: &[String]) -> String {
    let mut out = format!("{}\n", plan.about.trim());
    for stage in plan.stages.iter().filter(|s| s.agents.most > 0) {
        let title = match stage.title.is_empty() {
            true => "Agents",
            false => &stage.title,
        };
        let mut about: Vec<String> = vec![format!(
            "about {} {}",
            stage.agents,
            if stage.agents.most == 1 {
                "agent"
            } else {
                "agents"
            }
        )];
        about.extend(stage.models.iter().map(|m| format!("model {m}")));
        about.extend(stage.kinds.iter().cloned());
        out.push_str(&format!("\n{title}: {}", about.join(", ")));
        if !stage.detail.is_empty() {
            out.push_str(&format!(". {}", one_line(&stage.detail, 160)));
        }
    }
    out.push_str(&format!(
        "\n\nIn all {}. {}\n{}",
        plan.agents_text(),
        plan.cost(),
        plan.promise()
    ));
    if let Some(e) = &plan.unsure {
        out.push_str(&format!(
            "\nIt could not be tried to its end with made-up answers, so there may be more: {}",
            one_line(&e.to_string(), 200)
        ));
    }
    if !unknown.is_empty() {
        out.push_str(&format!(
            "\nThe script names models that are not known here by that name ({}), so its agents get the one of the session.",
            unknown.join(", ")
        ));
    }
    out.push_str("\nIts agents work on branches of their own. Your folder does not change.");
    out
}

/// Short names such as `opus` are those of another program.
fn is_whole(model: &str) -> bool {
    model.starts_with(PREFIX) || model.contains(['/', '-'])
}

/// Our own kinds, which work with the model of the session.
fn is_ours(kind: &str) -> bool {
    [
        "explorer",
        "explore",
        "Explore",
        "worker",
        "general-purpose",
    ]
    .contains(&kind)
}

impl Run {
    /// The workflow tool, for a run that may start one.
    pub fn offer_workflows(&mut self) {
        let opts = &self.engine.opts;
        if self.plan || self.agent.is_some() || opts.limits.helpers == 0 {
            return;
        }
        if let Some(set) = &opts.workflows {
            let mut tool = (set.library)().tool();
            let guests = self.engine.guests_note();
            if !guests.is_empty() {
                let more = format!(
                    "\n\nOther agents of the user that can take a part, only when the user asks for them:\n{guests}"
                );
                tool.description.push_str(&more);
                if let Some(task) = self.tools.iter_mut().find(|t| t.name == "task") {
                    task.description.push_str(&more);
                }
            }
            self.tools.push(tool);
        }
    }

    pub fn tell_began(&self) {
        if let Some(say) = self.agent.as_ref().and_then(|a| a.say.as_ref()) {
            say.act(Act::Began);
        }
    }

    pub fn tell_use(&self) {
        let Some(say) = self.agent.as_ref().and_then(|a| a.say.as_ref()) else {
            return;
        };
        let usage = self.engine.used_by(self.id);
        say.act(Act::Usage { usage });
    }

    fn set(&self) -> anyhow::Result<Set> {
        let (seen_to, seen) = watch::channel(HashSet::new());
        let staff = Arc::new(Staff {
            engine: self.engine.clone(),
            run: self.id,
            flow: AtomicU32::new(0),
            ext: self.ext.clone(),
            told: self.told.clone(),
            seen,
            seen_to,
            joined: Mutex::default(),
        });
        let library = self.engine.library()?;
        let flow = self.engine.flow_with(library, staff.clone())?;
        let open = Mutex::default();
        Ok(Set { flow, staff, open })
    }

    /// Shows the plan, asks, and directs the agents until the end.
    async fn direct(&mut self, set: &Set, what: Request) -> anyhow::Result<Ran> {
        let engine = self.engine.clone();
        let (script, args, budget) = match &what {
            Request::Guide => bail!("internal error: a guide is not a workflow"),
            Request::Start {
                script,
                args,
                budget,
            } => (script, args.clone(), *budget),
            Request::Resume { id, script, again } => {
                let past = set.flow.past().into_iter().find(|p| p.id == *id);
                let args = again.args.clone().or(past.and_then(|p| p.args));
                (script, args, again.budget)
            }
        };
        let mut plan = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return Ok(Ran::Cancelled),
            plan = set.flow.preview(script, args, budget) => plan?,
        };
        ensure!(
            plan.problems.is_empty(),
            "The workflow {} was not started, since not all of its agents could work: {}",
            plan.name,
            plan.problems.join(" ")
        );
        plan.typical = plan.typical.or_else(|| engine.usual());
        let shown = |name: String| match engine.guest_named(&name) {
            Some(Ok(seat)) => seat.shown(),
            _ => name,
        };
        plan.silent = std::mem::take(&mut plan.silent)
            .into_iter()
            .map(shown)
            .collect();
        let models: BTreeSet<_> = plan.stages.iter().flat_map(|s| &s.models).collect();
        let unknown: Vec<_> = models
            .into_iter()
            .filter(|m| !is_whole(m))
            .cloned()
            .collect();
        let question = match &what {
            Request::Resume { .. } => format!("Go on with the workflow {}?", plan.name),
            _ => format!("Start the workflow {}?", plan.name),
        };
        let mut detail = plan_text(&plan, &unknown);
        if let Request::Resume { .. } = &what {
            detail.push_str(" Agents that are done are not asked again and cost nothing.");
        }
        match self.ask(question, detail).await {
            None => return Ok(Ran::Cancelled),
            Some(false) => return Ok(Ran::Refused),
            Some(true) => {}
        }
        let (mut running, base, again) = match what {
            Request::Guide => unreachable!("refused above"),
            Request::Start {
                script,
                args,
                budget,
            } => {
                let start = Start {
                    args,
                    budget,
                    base: self.tip.to_string(),
                };
                let (agreed, cancel) = (plan.agreed(), self.cancel.clone());
                let running = set.flow.start_agreed(&script, start, agreed, cancel)?;
                (running, self.tip, false)
            }
            Request::Resume { id, again, .. } => {
                let past = set.flow.past().into_iter().find(|p| p.id == id);
                let base = past.and_then(|p| p.base.parse::<StepId>().ok());
                let known = |s: &StepId| lock(&engine.session).tree.get(*s).is_some();
                let base = base.filter(known);
                let base =
                    base.context("The step this workflow began from is not in this session.")?;
                let (agreed, cancel) = (plan.agreed(), self.cancel.clone());
                let running = set.flow.resume_agreed(&id, again, agreed, cancel)?;
                (running, base, true)
            }
        };
        let flow = *lock(&engine.flows.numbers)
            .entry(running.id.clone())
            .or_insert_with(|| engine.id());
        set.staff.flow.store(flow, Ordering::Relaxed);
        *lock(&set.open) = Some(Open::new(&engine, flow));
        lock(&engine.flows.live).insert(flow, running.controls.clone());
        let mut live = Live {
            engine: engine.clone(),
            flow,
            told: true,
        };
        let outcome = self.follow(set, &mut running, &mut live).await?;
        lock(&engine.flows.live).remove(&flow);
        Ok(Ran::Over(Over {
            live,
            outcome,
            base,
            again,
        }))
    }

    /// Passes on what happens in it.
    async fn follow(
        &mut self,
        set: &Set,
        running: &mut Running,
        live: &mut Live,
    ) -> anyhow::Result<Arc<Outcome>> {
        let engine = self.engine.clone();
        let flow = live.flow;
        let (mut all, mut over) = (0u32, 0u32);
        let mut phase = String::new();
        let mut last = None;
        while let Some(event) = running.events.recv().await {
            let state = |how: How| match how {
                How::Done => RunState::Done { passed: None },
                How::Failed => RunState::Failed,
                How::Stopped => RunState::Cancelled,
            };
            match event {
                FlowEvent::Started {
                    id,
                    name,
                    about,
                    phases,
                    again,
                } => {
                    live.told = false;
                    engine.emit(Event::WorkflowStarted {
                        flow,
                        id,
                        run: self.id,
                        name,
                        about,
                        phases: phases
                            .into_iter()
                            .map(|p| WorkflowPhase {
                                title: p.title,
                                detail: p.detail,
                            })
                            .collect(),
                        again,
                    })
                }
                FlowEvent::Phase { title, .. } => {
                    phase = title.clone();
                    engine.emit(Event::WorkflowPhase { flow, title });
                }
                FlowEvent::Log { text, inside } => engine.emit(Event::WorkflowLog {
                    flow,
                    text: match inside {
                        Some(inside) => format!("{inside}: {text}"),
                        None => text,
                    },
                }),
                FlowEvent::Agent {
                    agent,
                    label,
                    phase,
                    model,
                    kind,
                    prompt,
                    ..
                } => {
                    all += 1;
                    let guest = kind.as_deref().and_then(|k| engine.guest_named(k));
                    let guest = guest.and_then(Result::ok).map(|s| s.shown());
                    let who = guest.or(model.filter(|m| is_whole(m))).unwrap_or_default();
                    engine.emit(Event::WorkflowAgent {
                        flow,
                        agent,
                        label,
                        phase,
                        who,
                        prompt,
                    });
                }
                FlowEvent::AgentStarted { agent, .. } => {
                    set.staff.seen_to.send_modify(|seen| {
                        seen.insert(agent);
                    });
                }
                FlowEvent::AgentDoes { .. } => {}
                FlowEvent::AgentEnded {
                    agent,
                    how,
                    reused,
                    usage,
                    files,
                    text,
                } => {
                    over += 1;
                    engine.emit(Event::WorkflowAgentEnded {
                        flow,
                        agent,
                        state: state(how),
                        reused,
                        usage,
                        files,
                        text,
                    });
                }
                FlowEvent::Conflict(c) => engine.emit(Event::WorkflowConflict {
                    flow,
                    conflict: conflict(&c),
                }),
                FlowEvent::Paused { paused } => {
                    engine.emit(Event::WorkflowPaused { flow, paused });
                    last = None;
                    if paused {
                        self.state(RunState::Working, "Paused");
                        continue;
                    }
                }
                // Said once the files are joined.
                FlowEvent::Ended { .. } => {}
            }
            // For interfaces that show no more than this.
            let now = match phase.is_empty() {
                true => format!("{over} of {all} agents done"),
                false => format!("{phase}: {over} of {all} agents done"),
            };
            if last.as_ref() != Some(&now) {
                self.state(RunState::Working, now.clone());
                last = Some(now);
            }
        }
        running.outcome().await
    }

    fn tell_ended(&self, live: &mut Live, outcome: &Outcome, step: Option<StepId>, taken: &Taken) {
        let state = match outcome.how {
            How::Done => RunState::Done { passed: None },
            How::Failed => RunState::Failed,
            How::Stopped => RunState::Cancelled,
        };
        let note = match outcome.how {
            How::Failed => one_line(&outcome.error, MAX_WHY),
            _ => {
                let mut note = format!("{} agents", outcome.done);
                if !outcome.failures.is_empty() {
                    note.push_str(&format!(" and {} that failed", outcome.failures.len()));
                }
                note.push_str(&match taken.changed.len() {
                    0 => ", no files changed".into(),
                    n => format!(", {n} files changed"),
                });
                if !taken.left.is_empty() {
                    note.push_str(&format!(", {} not joined", taken.left.len()));
                }
                note
            }
        };
        live.told = true;
        self.engine.emit(Event::WorkflowEnded {
            flow: live.flow,
            state,
            note,
            step,
            changes: outcome.changes.clone(),
            conflicts: outcome.conflicts.iter().map(conflict).collect(),
        });
    }

    /// The `workflow` tool. Its agents begin with the files of the last step, and their changes join those of this one.
    pub async fn workflow_tool(
        &mut self,
        layer: LayerId,
        args: &Value,
        touched: &mut bool,
    ) -> anyhow::Result<String> {
        let set = self.set()?;
        let what = rw_flow::request(&set.flow, args)?;
        if let Request::Guide = what {
            return Ok(rw_flow::GUIDE.into());
        }
        ensure!(
            !*touched,
            "Not started: this reply already changed files, which its agents could not see. Start it in a reply of its own."
        );
        let mut over = match self.direct(&set, what).await? {
            Ran::Refused => bail!(
                "The user did not want this workflow, so nothing was started. Ask what should be different, or do the work \
                 without it."
            ),
            Ran::Cancelled => bail!(CANCELLED),
            Ran::Over(over) => over,
        };
        let outcome = over.outcome.clone();
        *touched |= !outcome.files.is_empty();
        let known = over.again.then_some((over.base, self.tip));
        let taken = self.engine.take_files(layer, &outcome, known).await;
        // What the agents found out counts in any case.
        let taken = taken.unwrap_or_else(Taken::broken);
        self.written.extend(taken.changed.iter().cloned());
        self.tell_ended(&mut over.live, &outcome, None, &taken);
        let mut report = outcome.report();
        report.push_str(&taken.text("yours"));
        Ok(report)
    }

    /// One that the user started: what they typed and what came out of it become two steps.
    async fn play(&mut self, wish: Wish) -> anyhow::Result<End> {
        self.begin_own().await?;
        let set = self.set()?;
        let (typed, what) = match wish {
            Wish::Start { name, args, budget } => {
                let script = set.flow.library.find(name.trim_start_matches('/'))?.script;
                let shown = match &args {
                    None => String::new(),
                    Some(Value::String(s)) => format!(" {s}"),
                    Some(other) => format!(" {other}"),
                };
                let what = Request::Start {
                    script,
                    args,
                    budget,
                };
                (format!("/workflow {name}{shown}"), what)
            }
            Wish::Resume { id } => {
                let script = set.flow.script(&id)?;
                let typed = format!("/workflow resume {id}");
                let again = Again::default();
                (typed, Request::Resume { id, script, again })
            }
        };
        let at = self.tip;
        let started = std::time::Instant::now();
        let mut over = match self.direct(&set, what).await? {
            Ran::Refused => return Ok(End::Cancelled),
            Ran::Cancelled => return Ok(End::Cancelled),
            Ran::Over(over) => over,
        };
        let outcome = over.outcome.clone();
        let engine = self.engine.clone();
        let title = one_line(&typed, 60);
        self.tip = engine.add_titled(at, title, typed, vec![], self.id)?;
        let known = over.again.then_some((over.base, at));
        let (layer, changes, taken) = if outcome.files.is_empty() {
            (None, vec![], Taken::default())
        } else {
            match engine.open_layer(self.tip).await {
                Ok(layer) => {
                    let done = async {
                        let taken = engine.take_files(layer, &outcome, known).await?;
                        Ok::<_, anyhow::Error>((engine.files.commit(layer).await?, taken))
                    };
                    match done.await {
                        Ok((changes, taken)) => (Some(layer), changes, taken),
                        Err(e) => {
                            engine.abandon(layer, Some(self.id)).await;
                            (None, vec![], Taken::broken(e))
                        }
                    }
                }
                Err(e) => (None, vec![], Taken::broken(e)),
            }
        };
        let go_on = engine.go_on_with(&outcome.id);
        let mut text = outcome.summary(&go_on);
        text.push_str(&taken.text("the project"));
        engine.emit(Event::Text {
            run: self.id,
            text: text.clone(),
        });
        // Each agent has its own tokens in its own steps.
        self.tip = engine.add_step(NewStep {
            parent: self.tip,
            run: self.id,
            kind: StepKind::Model,
            title: one_line(&format!("Workflow {}", outcome.name), 60),
            messages: vec![Message::Assistant {
                text,
                calls: vec![],
                opaque: None,
            }],
            layer,
            changes,
            usage: Usage::default(),
            took_ms: started.elapsed().as_millis() as u64,
            typed: None,
        })?;
        self.tell_ended(&mut over.live, &outcome, Some(self.tip), &taken);
        Ok(match outcome.how {
            How::Done => End::Done(String::new()),
            How::Stopped => End::Cancelled,
            How::Failed => End::Unfinished(format!(
                "The workflow failed: {}. What was done is kept. Go on with: {go_on}",
                one_line(&outcome.error, MAX_WHY).trim_end_matches('.')
            )),
        })
    }
}

fn conflict(c: &rw_flow::Conflict) -> FileConflict {
    FileConflict {
        path: c.path.clone(),
        kept: c.kept.clone(),
        other: c.other.clone(),
        step: c.work.parse().ok(),
    }
}

/// A workflow of which the interface has heard. It hears of the end too, whatever happens.
struct Live {
    engine: Arc<Engine>,
    flow: u32,
    told: bool,
}

impl Drop for Live {
    fn drop(&mut self) {
        lock(&self.engine.flows.live).remove(&self.flow);
        if !self.told {
            self.engine.emit(Event::WorkflowEnded {
                flow: self.flow,
                state: RunState::Failed,
                note: "It broke off".into(),
                step: None,
                changes: vec![],
                conflicts: vec![],
            });
        }
    }
}

impl Taken {
    fn broken(e: anyhow::Error) -> Self {
        let left = vec![format!("- not everything could be taken over: {e:#}")];
        Self {
            left,
            ..Self::default()
        }
    }

    fn text(&self, whose: &str) -> String {
        let mut out = String::new();
        if !self.changed.is_empty() {
            let all = cut_middle(self.changed.join(", "), 4000);
            out.push_str(&format!("\n\n[Its changes are now in {whose}: {all}]"));
        }
        if !self.left.is_empty() {
            let all = cut_middle(self.left.join("\n"), 4000);
            out.push_str(&format!(
                "\n\nLEFT OUT. These files are as they were before:\n{all}"
            ));
        }
        out
    }
}

// ---------------------------------------------------------------- its agents

/// Runs the agents of one workflow as runs of the session.
struct Staff {
    engine: Arc<Engine>,
    /// The run that directs them.
    run: RunId,
    flow: AtomicU32,
    ext: Option<Arc<Ext>>,
    told: HashSet<PathBuf>,
    /// The interface has heard of these agents, so their runs can be announced.
    seen: watch::Receiver<HashSet<u32>>,
    seen_to: watch::Sender<HashSet<u32>>,
    /// Layers with the files that several agents start from.
    joined: Mutex<HashMap<String, Arc<OnceCell<Joined>>>>,
}

type Joined = (LayerId, Vec<Change>);

#[async_trait]
impl rw_flow::Agents for Staff {
    async fn run(&self, task: Task, say: Say, cancel: CancellationToken) -> Result<Done, Failed> {
        let mut seen = self.seen.clone();
        let _ = seen.wait_for(|s| s.contains(&task.id)).await;
        let fail = |why: String, usage: Usage| Failed {
            why: one_line(&why, MAX_WHY),
            usage,
        };
        let (run, looks) = match self.hire(&task, say, &cancel).await {
            Ok(run) => run,
            Err(e) => return Err(fail(format!("{e:#}"), Usage::default())),
        };
        let (id, from) = (run.id, run.tip);
        let tell = say_of(&run);
        let lane = run.finish(None).await;
        let usage = self.engine.used_by(id);
        match lane.state {
            RunState::Done { .. } => {}
            RunState::Cancelled => return Err(fail("stopped".into(), usage)),
            _ => return Err(fail(lane.note, usage)),
        }
        let text = {
            let session = lock(&self.engine.session);
            let last = session.tree.get(lane.tip).and_then(|s| s.messages.first());
            match last {
                Some(Message::Assistant { text, .. }) => text.trim().to_string(),
                _ => String::new(),
            }
        };
        let touched = match looks {
            true => vec![],
            false => match self.engine.touched(from, lane.tip).await {
                Ok((touched, left)) => {
                    for (path, why) in left {
                        tell(Act::Left { path, why });
                    }
                    touched
                }
                // Its answer still counts.
                Err(e) => {
                    let why = format!("its files cannot be read: {e:#}");
                    let path = "all files it changed".into();
                    tell(Act::Left { path, why });
                    vec![]
                }
            },
        };
        Ok(Done {
            text,
            work: lane.tip.to_string(),
            touched,
            usage,
        })
    }

    fn check(&self, kind: Option<&str>, model: Option<&str>) -> Result<(), String> {
        let engine = &self.engine;
        let known = || -> anyhow::Result<()> {
            if let Some(kind) = kind.map(str::trim).filter(|k| !k.is_empty()) {
                let part = engine.part(kind, false)?;
                if part.guest.is_some() && !model.is_some_and(|m| m.starts_with(PREFIX)) {
                    return Ok(());
                }
            }
            engine.worker(model.filter(|m| is_whole(m)), None)?;
            Ok(())
        };
        known().map_err(|e| format!("{e:#}"))
    }

    async fn beyond(&self, more: Beyond) -> bool {
        let engine = &self.engine;
        // Others are done by the model of the session, as the plan says.
        let more = Beyond {
            models: more.models.into_iter().filter(|m| is_whole(m)).collect(),
            kinds: more.kinds.into_iter().filter(|k| !is_ours(k)).collect(),
            ..more
        };
        if more.agents <= more.agreed && more.models.is_empty() && more.kinds.is_empty() {
            return true;
        }
        let state = |state| {
            engine.emit(Event::RunChanged {
                run: self.run,
                state,
                note: String::new(),
            })
        };
        state(RunState::Waiting);
        let question = "Let the workflow go further than its plan?".to_string();
        let detail =
            format!("{more}\nWithout it the workflow stops here, and what is done is kept.");
        let yes = engine.ask_for(self.run, question, detail).await;
        state(RunState::Working);
        yes
    }
}

/// For telling what an agent did after its run is over.
fn say_of(run: &Run) -> impl Fn(Act) + use<> {
    let say = run.agent.as_ref().and_then(|a| a.say.clone());
    move |act| {
        if let Some(say) = &say {
            say.act(act);
        }
    }
}

impl Staff {
    async fn hire(
        &self,
        task: &Task,
        say: Say,
        cancel: &CancellationToken,
    ) -> anyhow::Result<(Run, bool)> {
        let engine = &self.engine;
        let step = |work: &str| -> anyhow::Result<StepId> {
            let id = work.parse::<StepId>().ok();
            let known = |id: &StepId| lock(&engine.session).tree.get(*id).is_some();
            id.filter(known).context("The step it starts from is gone.")
        };
        let base = step(&task.base)?;
        let kind = task
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|k| !k.is_empty());
        let Part {
            leads,
            worker,
            about,
            own,
            guest,
        } = match kind {
            Some(kind) => engine.part(kind, false)?,
            None => Part {
                leads: false,
                worker: true,
                about: WORKER.into(),
                own: None,
                guest: None,
            },
        };
        ensure!(
            !leads,
            "A workflow directs its agents itself, so it has no `lead`. Use `worker`."
        );
        let effort = task.effort.as_deref();
        let own_model = own
            .as_ref()
            .filter(|o| o.origin == rw_ext::Origin::User)
            .and_then(|o| o.model.as_deref());
        let model = task.model.as_deref().or(own_model).filter(|m| is_whole(m));
        let hired = match (guest, model) {
            (Some(mut seat), model) => {
                seat.effort = effort.map(String::from);
                if let Some(model) = model.filter(|m| !m.starts_with(PREFIX)) {
                    seat.model = Some(model.into());
                }
                Some(Worker::Guest(Box::new(seat)))
            }
            (None, model) => engine.worker(model, effort)?,
        };
        let (at, layer, changes) = match &task.continues {
            Some(work) => (step(work)?, None, vec![]),
            None if task.files.is_empty() => (base, None, vec![]),
            None => {
                let (layer, changes) = self.start_files(base, &task.files).await?;
                (base, Some(layer), changes)
            }
        };
        let id = engine.next_run.fetch_add(1, Ordering::Relaxed);
        let prompt = task.prompt.trim();
        let prompt = match prompt.starts_with('/') {
            true => format!("Your task: {prompt}"),
            false => prompt.to_string(),
        };
        let from = engine.add_step(NewStep {
            parent: at,
            run: id,
            kind: StepKind::User,
            title: one_line(&task.label, 80),
            messages: vec![Message::User { text: prompt }],
            layer,
            changes,
            usage: Usage::default(),
            took_ms: 0,
            typed: None,
        })?;
        let flow = self.flow.load(Ordering::Relaxed);
        engine.emit(Event::WorkflowAgentRun {
            flow,
            agent: task.id,
            run: id,
        });
        engine.emit(Event::Delegated {
            parent: self.run,
            child: id,
            title: one_line(&task.label, 80),
        });
        say.act(Act::Run { run: id });
        let mut run = engine.launch(id, from, None, 0, cancel);
        run.ext = self.ext.clone();
        run.told = self.told.clone();
        if let Some(hired) = hired {
            run.work_with(hired);
        }
        if let Some(own) = &own {
            run.max_turns = run.max_turns.min(own.max_turns.unwrap_or(u32::MAX));
        }
        run.agent = Some(Brief {
            base,
            shared: None,
            looks: !worker,
            leads: false,
            say: Some(say),
            about,
            own,
        });
        Ok((run, !worker))
    }

    /// The files of the project with the work of other agents in it. Made once for all that start from the same.
    async fn start_files(&self, base: StepId, files: &[Pick]) -> anyhow::Result<Joined> {
        let key = format!("{base} {}", serde_json::to_string(files)?);
        let cell = lock(&self.joined).entry(key).or_default().clone();
        let engine = &self.engine;
        let made = cell.get_or_try_init(async || {
            let layer = engine.open_layer(base).await?;
            let done = async {
                let taken = engine.take(layer, files, None).await?;
                ensure!(taken.left.is_empty(), "{}", taken.left.join("; "));
                engine.files.commit(layer).await
            };
            match done.await {
                Ok(changes) => Ok((layer, changes)),
                Err(e) => {
                    engine.abandon(layer, None).await;
                    Err(e.context("the work of the agents before it cannot be brought together"))
                }
            }
        });
        made.await.cloned()
    }
}

// ---------------------------------------------------------------- files

/// A file as a step has it.
#[derive(Clone, PartialEq)]
enum Look {
    /// Nothing, or a folder, which is there only with what is in it.
    None,
    File {
        program: bool,
        size: u64,
        hash: String,
    },
    /// Where it leads, in base64.
    Link(String),
    /// Something that cannot be read, or that is no file.
    Odd,
}

/// Says for each path what `Look` has, without reading a file into our memory.
const LOOK: &str = r#"look() {
  if [ -L "$1" ]; then echo "L $(readlink -n -- "$1" | base64 -w0)"
  elif [ -f "$1" ]; then
    k=F; [ -x "$1" ] && k=X
    echo "$k $(stat -c %s -- "$1") $(sha256sum < "$1" | cut -c1-64)"
  elif [ -d "$1" ] || [ ! -e "$1" ]; then echo -
  else echo '?'
  fi 2>/dev/null
}"#;

impl Look {
    fn read(line: &str) -> Look {
        let parts: Vec<&str> = line.split_whitespace().collect();
        match parts[..] {
            ["-"] => Look::None,
            ["L", lead] => Look::Link(lead.into()),
            [kind @ ("F" | "X"), size, hash] => size.parse().map_or(Look::Odd, |size| Look::File {
                program: kind == "X",
                size,
                hash: hash.into(),
            }),
            _ => Look::Odd,
        }
    }

    /// For `Touched`. Files are the same when this is.
    fn mark(&self) -> Option<String> {
        match self {
            Look::None => None,
            Look::File { program, hash, .. } => {
                Some(format!("{}{hash}", if *program { "x" } else { "" }))
            }
            Look::Link(lead) => Some(format!("l{lead}")),
            Look::Odd => Some("?".into()),
        }
    }
}

type Left = Vec<(PathBuf, String)>;

impl Engine {
    pub fn used_by(&self, run: RunId) -> Usage {
        let session = lock(&self.session);
        let mut all = Usage::default();
        for s in session.tree.steps.iter().rev().filter(|s| s.run == run) {
            all += s.usage;
        }
        all
    }

    /// These files as they are in an open layer.
    async fn look_in(&self, layer: LayerId, paths: &[&str]) -> anyhow::Result<Vec<Look>> {
        let cancel = CancellationToken::new();
        let mut out = vec![];
        // A command line can only be so long, and so can what it says.
        for part in paths.chunks(100) {
            let lines = part.iter().map(|p| format!("\nlook {}", quote_path(p)));
            let command = LOOK.to_string() + &lines.collect::<String>();
            let result = self.exec_in(layer, command, &cancel).await?;
            let looks: Vec<_> = result.output.lines().map(Look::read).collect();
            ensure!(
                looks.len() == part.len(),
                "cannot look at its files: {}",
                one_line(&result.output, MAX_WHY)
            );
            out.extend(looks);
        }
        Ok(out)
    }

    /// The same as they are at `step`.
    async fn look_at(&self, step: StepId, paths: &[&str]) -> anyhow::Result<Vec<Look>> {
        if paths.is_empty() {
            return Ok(vec![]);
        }
        let layer = self.open_layer(step).await?;
        let result = self.look_in(layer, paths).await;
        self.abandon(layer, None).await;
        result
    }

    /// Every file that is not at `tip` as it was at `from`, and those of them that cannot be taken over, with the reason.
    async fn touched(&self, from: StepId, tip: StepId) -> anyhow::Result<(Vec<Touched>, Left)> {
        let paths: BTreeSet<PathBuf> = {
            let session = lock(&self.session);
            let steps = session.tree.path(tip).into_iter().filter(|id| *id > from);
            let steps = steps.filter_map(|id| session.tree.get(id));
            steps
                .flat_map(|s| s.changes.iter().map(|c| c.path.clone()))
                .collect()
        };
        let mut left: Left = vec![];
        let mut names = vec![];
        for path in &paths {
            match path.to_str() {
                Some(name) => names.push(name),
                None => left.push((path.clone(), "its name is not UTF-8 text".into())),
            }
        }
        let (before, after) = (
            self.look_at(from, &names).await?,
            self.look_at(tip, &names).await?,
        );
        let mut touched = vec![];
        for (name, (before, after)) in names.iter().zip(before.iter().zip(&after)) {
            let path = PathBuf::from(name);
            match after {
                _ if before == after => {}
                Look::Odd => {
                    left.push((path, "it cannot be read, or it is no ordinary file".into()))
                }
                Look::File { size, .. } if *size > MAX_TAKEN => {
                    let why = format!("it is larger than {} MB", MAX_TAKEN >> 20);
                    left.push((path, why));
                }
                _ => touched.push(Touched {
                    path,
                    before: before.mark(),
                    after: after.mark(),
                }),
            }
        }
        Ok((touched, left))
    }

    /// Brings the joined files of a workflow into the open `layer`. For one that went on, `again` holds the step it began
    /// from and the one below `layer`: what somebody else changed since is not written over.
    async fn take_files(
        &self,
        layer: LayerId,
        outcome: &Outcome,
        again: Option<(StepId, StepId)>,
    ) -> anyhow::Result<Taken> {
        let known = again.map(|(base, tip)| {
            let session = lock(&self.session);
            // Earlier rounds left their files in the steps that name it.
            let named = |s: &&Step| {
                s.messages.iter().any(|m| match m {
                    Message::Assistant { text, .. } => text.contains(&outcome.id),
                    Message::Tool { output, .. } => output.contains(&outcome.id),
                    _ => false,
                })
            };
            let path = session.tree.path(tip).into_iter();
            let steps = path.filter_map(|id| session.tree.get(id)).filter(named);
            [base]
                .into_iter()
                .chain(steps.map(|s| s.id))
                .collect::<Vec<_>>()
        });
        self.take(layer, &outcome.files, known).await
    }

    async fn take(
        &self,
        layer: LayerId,
        files: &[Pick],
        known: Option<Vec<StepId>>,
    ) -> anyhow::Result<Taken> {
        let mut taken = Taken::default();
        let mut gone: Vec<&str> = vec![];
        let mut from: BTreeMap<StepId, Vec<&str>> = BTreeMap::new();
        for pick in files {
            let Some(path) = pick.path.to_str() else {
                continue;
            };
            match &pick.from {
                None => gone.push(path),
                Some(work) => {
                    let step = work.parse().context("internal error: not a step")?;
                    from.entry(step).or_default().push(path);
                }
            }
        }
        let mut wanted: Vec<(&str, Look, Option<StepId>)> = vec![];
        wanted.extend(gone.iter().map(|p| (*p, Look::None, None)));
        for (step, paths) in &from {
            let looks = self.look_at(*step, paths).await?;
            let looks = paths.iter().zip(looks);
            wanted.extend(looks.map(|(p, look)| (*p, look, Some(*step))));
        }
        wanted.sort_by_key(|w| w.0);
        if let Some(known) = known {
            let paths: Vec<&str> = wanted.iter().map(|w| w.0).collect();
            let ours = self.look_in(layer, &paths).await?;
            let mut befores: Vec<Vec<Look>> = vec![];
            for step in known {
                befores.push(self.look_at(step, &paths).await?);
            }
            let mut n = 0;
            wanted.retain(|(path, want, _)| {
                let ours = &ours[n];
                let fits = ours == want || befores.iter().any(|b| b[n] == *ours);
                n += 1;
                if !fits {
                    let why = format!("- {path}: it was changed since the workflow began");
                    taken.left.push(why);
                }
                fits
            });
        }
        let cancel = CancellationToken::new();
        let run = async |lines: Vec<String>| -> anyhow::Result<()> {
            // A command line can only be so long.
            for part in lines.chunks(200) {
                let result = self.exec_in(layer, part.join(" && "), &cancel).await?;
                ensure!(result.code == Some(0), "{}", result.output.trim());
            }
            Ok(())
        };
        // First what goes, as something else can be in its place, also a folder that is empty then.
        let (gone, there): (Vec<_>, Vec<_>) = wanted.iter().partition(|w| w.2.is_none());
        let remove = |w: &&(&str, Look, _)| format!("rm -f -- {}", quote_path(w.0));
        run(gone.iter().map(remove).collect()).await?;
        if !gone.is_empty() {
            let room = |w: &&(&str, Look, _)| {
                let p = quote_path(w.0);
                format!(
                    "if [ -d {p} ] && [ ! -L {p} ]; then find {p} -depth -type d -empty -delete; fi"
                )
            };
            run(there.iter().map(room).collect()).await?;
        }
        taken.changed.extend(gone.iter().map(|w| w.0.to_string()));
        let ours = self
            .look_in(layer, &there.iter().map(|w| w.0).collect::<Vec<_>>())
            .await?;
        for step in from.keys() {
            let mine = there.iter().zip(&ours).filter(|(w, _)| w.2 == Some(*step));
            let source = self.open_layer(*step).await?;
            for ((path, want, _), ours) in mine {
                let done = match want == ours {
                    true => Ok(()),
                    false => self.put(source, layer, path, want, ours).await,
                };
                match done {
                    Ok(()) => taken.changed.push(path.to_string()),
                    Err(e) => taken.left.push(format!("- {path}: {e:#}")),
                }
            }
            self.abandon(source, None).await;
        }
        taken.changed.sort();
        Ok(taken)
    }

    /// Makes one file in `to` as it is in `from`.
    async fn put(
        &self,
        from: LayerId,
        to: LayerId,
        path: &str,
        want: &Look,
        ours: &Look,
    ) -> anyhow::Result<()> {
        let quoted = quote_path(path);
        let run = async |line: String| -> anyhow::Result<()> {
            let result = self.exec_in(to, line, &CancellationToken::new()).await?;
            ensure!(
                result.code == Some(0),
                "{}",
                one_line(&result.output, MAX_WHY)
            );
            Ok(())
        };
        match want {
            Look::Link(lead) => {
                run(format!(
                    "mkdir -p -- \"$(dirname -- {quoted})\" && ln -sfn -- \"$(printf %s {lead} | base64 -d)\" {quoted}"
                ))
                .await
            }
            Look::File { program, .. } => {
                let data = self.files.read(from, path).await?;
                let data = data.context("it is gone")?;
                // Writing goes through a link.
                if let Look::Link(_) = ours {
                    run(format!("rm -f -- {quoted}")).await?;
                }
                self.files.write(to, path, &data).await?;
                match program {
                    true => run(format!("{{ [ -x {quoted} ] || chmod +x -- {quoted}; }}")).await,
                    false if matches!(ours, Look::File { program: true, .. }) => {
                        run(format!("chmod -x -- {quoted}")).await
                    }
                    false => Ok(()),
                }
            }
            Look::None | Look::Odd => bail!("it cannot be read"),
        }
    }
}
