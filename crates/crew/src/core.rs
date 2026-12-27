//! The engine's own events: races, helpers and workflows need nothing else.

use crate::state::{Agent, AgentId, Ask, Choices, Crew, Event, JobId, Kind, State};
use rw_core::{Event as E, Message, RunId, RunState, Step, StepId, StepKind, Usage};
use std::collections::{HashMap, HashSet};

/// Ids made here stay out of the way of those that others choose.
const OURS: u64 = 1 << 40;

/// Dollars for what a run used in one step. None when nobody knows, or when a plan pays for it.
pub type Price<'a> = &'a dyn Fn(RunId, &Usage) -> Option<f64>;

/// A workflow under way. Its numbers count from one again each time it goes on.
#[derive(Clone, Debug)]
struct Round {
    job: JobId,
    agents: HashMap<u32, AgentId>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Seen {
    model: String,
    /// What the user asked, by step, for the names of races.
    asked: HashMap<StepId, String>,
    /// The step each run began from.
    from: HashMap<RunId, StepId>,
    /// Runs that said something since their last step. For the others the step itself has the words.
    spoke: HashMap<RunId, bool>,
    races: HashMap<u32, JobId>,
    /// By the run that called them.
    helpers: HashMap<RunId, JobId>,
    flows: HashMap<u32, Round>,
    /// Runs that go on with finished work, as long as nobody has said who does it.
    unsure: HashSet<RunId>,
    /// The answers to choose from as the engine wrote them, by its number of the question.
    choices: HashMap<u32, Vec<String>>,
    /// The first thing said in each run.
    prompts: HashMap<RunId, StepId>,
    /// Finished agents that the user said something to.
    pub(crate) told: Vec<AgentId>,
}

impl Crew {
    /// Takes every event of the engine; those that are not about the crew change nothing.
    pub fn core(&mut self, at: u64, event: &E) {
        self.hear(at, event, &|_, _| None);
    }

    /// The same for a program that knows prices.
    pub fn hear(&mut self, at: u64, event: &E, price: Price) {
        if let Some(run) = run_of(event)
            && self.core.unsure.remove(&run)
            && !matches!(event, E::RunBy { .. })
        {
            // Nobody else was named, so it is the model of the session, whoever did the work before.
            let who = self.core.model.clone();
            self.say(at, run, |agent| Event::By { agent, who });
        }
        match event {
            E::Ready { model, tree, .. } => {
                self.core.model.clone_from(model);
                for s in tree.steps.iter().filter(|s| s.kind == StepKind::User) {
                    self.core.asked.insert(s.id, s.title.clone());
                    self.core.prompts.entry(s.run).or_insert(s.id);
                }
            }
            E::ModelChanged { model, .. } => self.core.model.clone_from(model),
            E::RunStarted {
                run,
                from,
                race,
                lane,
            } => {
                self.core.from.insert(*run, *from);
                if let (Some(race), None) = (race, self.whose(*run)) {
                    let known = self.core.races.get(race).copied();
                    let job = known.unwrap_or_else(|| self.new_job());
                    if known.is_none() {
                        self.core.races.insert(*race, job);
                        let title = self
                            .core
                            .asked
                            .get(from)
                            .cloned()
                            .unwrap_or_else(|| "Race".into());
                        self.apply(
                            at,
                            Event::Job {
                                job,
                                kind: Kind::Race,
                                title,
                                phases: vec![],
                            },
                        );
                        if let Some(j) = self.jobs.last_mut() {
                            j.from = Some(*from);
                        }
                    }
                    self.join(at, job, *run, None, format!("Lane {}", lane + 1));
                }
                self.say(at, *run, |agent| Event::State {
                    agent,
                    state: State::Thinking,
                    note: String::new(),
                });
            }
            E::Delegated {
                parent,
                child,
                title,
            } => {
                if self.whose(*child).is_some() {
                    return;
                }
                match self
                    .whose(*parent)
                    .and_then(|a| self.agent(a))
                    .map(|a| (a.job, a.id))
                {
                    Some((job, id)) => self.join(at, job, *child, Some(id), title.clone()),
                    None => {
                        let known = self.core.helpers.get(parent).copied();
                        let job = known.unwrap_or_else(|| self.new_job());
                        self.core.helpers.insert(*parent, job);
                        if self.job(job).is_none_or(|j| j.state.over()) {
                            let asked = self
                                .core
                                .from
                                .get(parent)
                                .and_then(|s| self.core.asked.get(s));
                            let title = asked.cloned().unwrap_or_else(|| "Helpers".into());
                            self.apply(
                                at,
                                Event::Job {
                                    job,
                                    kind: Kind::Helpers,
                                    title,
                                    phases: vec![],
                                },
                            );
                        }
                        self.join(at, job, *child, None, title.clone());
                    }
                }
            }
            E::Lead { run, name } => {
                if let Some(agent) = self.whose(*run) {
                    let name = name.clone();
                    self.apply(at, Event::Lead { agent, name });
                }
            }
            E::RunChanged { run, state, note } => {
                let state = match state {
                    RunState::Thinking => State::Thinking,
                    RunState::Working | RunState::Checking => State::Working,
                    RunState::Waiting => State::Asking,
                    RunState::Done { passed: None } => State::Done,
                    RunState::Done { passed: Some(true) } => State::Passed,
                    RunState::Done {
                        passed: Some(false),
                    }
                    | RunState::Failed => State::Failed,
                    RunState::Cancelled => State::Stopped,
                };
                let note = match state {
                    State::Working if note.is_empty() && !self.is_busy(*run) => "checking".into(),
                    State::Failed if note.is_empty() => "did not pass".into(),
                    _ => note.clone(),
                };
                if state != State::Asking
                    && let Some(agent) = self.whose(*run)
                {
                    self.questions.retain(|q| q.agent != agent);
                }
                self.say(at, *run, |agent| Event::State { agent, state, note });
                let helpers = self.core.helpers.get(run).copied();
                if let Some(job) = helpers
                    && state.over()
                    && self.job(job).is_some_and(|j| !j.state.over())
                {
                    self.apply(
                        at,
                        Event::JobState {
                            job,
                            state: State::Done,
                            note: String::new(),
                        },
                    );
                }
            }
            E::Text { run, text } => {
                self.core.spoke.insert(*run, true);
                self.say(at, *run, |agent| Event::Said {
                    agent,
                    text: text.clone(),
                });
            }
            E::Thinking { run, text } => self.say(at, *run, |agent| Event::Thought {
                agent,
                text: text.clone(),
            }),
            E::ToolStarted { run, call } => {
                self.core.spoke.insert(*run, true);
                self.say(at, *run, |agent| Event::Tool {
                    agent,
                    call: call.clone(),
                });
            }
            E::ToolOutput { run, call_id, text } => {
                self.say(at, *run, |agent| Event::Output {
                    agent,
                    call_id: call_id.clone(),
                    text: text.clone(),
                });
            }
            E::ToolEnded {
                run,
                call_id,
                ok,
                output,
            } => self.say(at, *run, |agent| Event::ToolDone {
                agent,
                call_id: call_id.clone(),
                ok: *ok,
                output: output.clone(),
            }),
            E::StepAdded { step } => {
                if step.kind == StepKind::User {
                    self.core.asked.insert(step.id, step.title.clone());
                    // The answer to a comment on finished work is a new run of the same agent.
                    let goes_on = |a: &&Agent| {
                        let end = a.last_step().or_else(|| self.core.asked_in(a.run?));
                        step.parent.is_some() && end == step.parent
                    };
                    let on = self
                        .core
                        .told
                        .iter()
                        .filter_map(|&a| self.agent(a))
                        .find(goes_on)
                        .map(|a| a.id);
                    if let (Some(agent), None) = (on, self.whose(step.run)) {
                        self.core.told.retain(|a| *a != agent);
                        self.core.unsure.insert(step.run);
                        self.apply(
                            at,
                            Event::Link {
                                agent,
                                run: step.run,
                            },
                        );
                    }
                    self.core.prompts.entry(step.run).or_insert(step.id);
                    let me = self.whose(step.run).and_then(|a| self.agent(a));
                    let steered = me.is_some_and(|a| !a.entries.is_empty());
                    let known = |text: &str| me.is_some_and(|a| a.was_told(text));
                    let new = step
                        .messages
                        .iter()
                        .filter(|m| matches!(m, Message::User { text } if steered && !known(text)));
                    for m in new.cloned().collect::<Vec<_>>() {
                        if let Message::User { text } = m {
                            self.say(at, step.run, |agent| Event::Told {
                                agent,
                                text: text.clone(),
                            });
                        }
                    }
                } else if !self.core.spoke.remove(&step.run).unwrap_or(false) {
                    self.words_of(at, step);
                }
                self.say(at, step.run, |agent| Event::Step {
                    agent,
                    step: Some(step.id),
                    changes: step.changes.clone(),
                });
                let whose = self
                    .whose(step.run)
                    .filter(|_| step.usage != Usage::default());
                let dollars = whose.and_then(|_| price(step.run, &step.usage));
                self.say(at, step.run, |agent| Event::Spent {
                    agent,
                    usage: step.usage,
                    dollars,
                });
            }
            E::Ask {
                id,
                run,
                question,
                detail,
                ..
            } => self.say(at, *run, |agent| Event::Question {
                id: OURS + *id as u64,
                agent,
                text: question.clone(),
                detail: detail.clone(),
                ask: Default::default(),
            }),
            E::Question {
                id,
                run,
                question,
                detail,
                choices,
                several,
                typed,
            } => {
                let labels = choices.iter().map(|c| c.label.clone()).collect();
                self.core.choices.insert(*id, labels);
                let ask = match choices.is_empty() {
                    true => Ask::Write,
                    false => Ask::Choose(Choices {
                        list: choices.clone(),
                        several: *several,
                        typed: *typed,
                    }),
                };
                self.say(at, *run, |agent| Event::Question {
                    id: OURS + *id as u64,
                    agent,
                    text: question.clone(),
                    detail: detail.clone(),
                    ask,
                });
            }
            E::Answered { id } => {
                self.core.choices.remove(id);
                let id = OURS + *id as u64;
                self.apply(at, Event::Answered { id });
            }
            E::RunBy { run, who, .. } => self.say(at, *run, |agent| Event::By {
                agent,
                who: who.clone(),
            }),
            E::WorkflowStarted {
                flow,
                id,
                run,
                name,
                about,
                phases,
                ..
            } => {
                let same = |j: &&crate::Job| j.flow.as_ref().is_some_and(|f| f.0 == *id);
                let known = self.jobs.iter().find(same).map(|j| (j.id, j.flow.clone()));
                let (job, flow_is) = known.unwrap_or_else(|| (self.new_job(), None));
                let title = match about.is_empty() {
                    true => name.clone(),
                    false => format!("{name}: {about}"),
                };
                let (kind, phases) = (Kind::Workflow, phases.iter().map(|p| p.title.clone()));
                let phases = phases.collect();
                self.apply(
                    at,
                    Event::Job {
                        job,
                        kind,
                        title,
                        phases,
                    },
                );
                if flow_is.is_none() {
                    let from = self.core.from.get(run).copied().unwrap_or(rw_core::ROOT);
                    let id = id.clone();
                    self.apply(at, Event::Flow { job, id, from });
                }
                let agents = HashMap::new();
                self.core.flows.retain(|_, r| r.job != job);
                self.core.flows.insert(*flow, Round { job, agents });
            }
            E::WorkflowPhase { flow, title } => self.of_flow(at, *flow, |job| Event::Phase {
                job,
                title: title.clone(),
            }),
            E::WorkflowLog { flow, text } => self.of_flow(at, *flow, |job| Event::Log {
                job,
                text: text.clone(),
            }),
            E::WorkflowAgent {
                flow,
                agent,
                label,
                phase,
                who,
                ..
            } => self.flow_agent(at, *flow, *agent, label, phase.as_deref(), who),
            E::WorkflowAgentRun { flow, agent, run } => {
                if let Some(agent) = self.in_flow(*flow, *agent) {
                    self.apply(at, Event::Link { agent, run: *run });
                }
            }
            E::WorkflowAgentEnded {
                flow,
                agent,
                state,
                reused,
                text,
                ..
            } => {
                let Some(agent) = self.in_flow(*flow, *agent) else {
                    return;
                };
                let state = ended(*state);
                // What it did then is still here, unless the crew never heard of it.
                if *reused && self.agent(agent).is_some_and(|a| a.state.good()) {
                    return;
                }
                let note = match state {
                    State::Failed => text.clone(),
                    _ if *reused => "done in an earlier round".into(),
                    _ => String::new(),
                };
                if state.good() {
                    let text = text.clone();
                    self.apply(at, Event::Result { agent, text });
                }
                self.apply(at, Event::State { agent, state, note });
            }
            E::WorkflowConflict { flow, conflict: c } => {
                let text = format!(
                    "{} was changed by two. The version of {} stays, that of {} was left out",
                    c.path.display(),
                    c.kept,
                    c.other
                );
                self.of_flow(at, *flow, |job| Event::Log { job, text });
            }
            E::WorkflowPaused { flow, paused } => {
                let state = if *paused {
                    State::Paused
                } else {
                    State::Working
                };
                let note = String::new();
                self.of_flow(at, *flow, |job| Event::JobState { job, state, note });
            }
            E::WorkflowEnded {
                flow,
                state,
                note,
                conflicts,
                ..
            } => {
                let note = match conflicts.len() {
                    0 => note.clone(),
                    n => format!(
                        "{} changed by several to look at. {note}",
                        crate::text::count(n, "file", "files")
                    ),
                };
                let state = ended(*state);
                self.of_flow(at, *flow, |job| Event::JobState { job, state, note });
            }
            E::RaceEnded { race, winner } => {
                let Some(job) = self.core.races.get(race).copied() else {
                    return;
                };
                let all = self.of(job).count();
                let passed = self.of(job).filter(|a| a.state == State::Passed).count();
                let checked = self
                    .of(job)
                    .any(|a| matches!(a.state, State::Passed | State::Failed));
                let note = if checked {
                    format!("{passed} of {all} passed")
                } else {
                    format!("{all} answers to compare")
                };
                self.apply(
                    at,
                    Event::JobState {
                        job,
                        state: State::Done,
                        note,
                    },
                );
                let won = self
                    .of(job)
                    .find(|a| winner.is_some() && a.last_step() == *winner)
                    .map(|a| a.id);
                if let Some(agent) = won {
                    self.apply(at, Event::Best { agent });
                }
            }
            E::Todos { run, items } => self.say(at, *run, |agent| Event::Plan {
                agent,
                items: items.clone(),
            }),
            E::Diff {
                step,
                whole: true,
                text,
            } => {
                let owner = self.agents.iter().find(|a| a.last_step() == Some(*step));
                if let Some(agent) = owner.map(|a| a.id) {
                    self.apply(
                        at,
                        Event::Diff {
                            agent,
                            text: text.clone(),
                        },
                    );
                }
            }
            E::Waiting { run, until, reason } => {
                if let Some(&i) = self.by_run.get(run) {
                    self.agents[i].wait = Some((*until, crate::text::one_line(reason)));
                }
            }
            E::Error {
                run: Some(run),
                text,
            } => {
                // Not always the end: that comes as a change of state.
                self.say(at, *run, |agent| Event::Note {
                    agent,
                    text: text.clone(),
                });
            }
            _ => {}
        }
    }

    /// The engine's number of a question that came from it.
    pub(crate) fn core_question(id: u64) -> Option<u32> {
        id.checked_sub(OURS).and_then(|id| id.try_into().ok())
    }

    /// The answers to a question of the engine that wants more than a yes or no. Empty when they are to be written.
    pub(crate) fn core_choices(&self, id: u32) -> Option<&Vec<String>> {
        self.core.choices.get(&id)
    }

    /// The number of a workflow under way.
    pub(crate) fn flow_number(&self, job: JobId) -> Option<u32> {
        let mut all = self.core.flows.iter().filter(|f| f.1.job == job);
        all.next().map(|f| *f.0)
    }

    /// What the engine calls this agent: the numbers of its workflow and of itself, since that began or went on in this
    /// session.
    pub fn agent_number(&self, agent: AgentId) -> Option<(u32, u32)> {
        let flow = self.flow_number(self.agent(agent)?.job)?;
        let mut all = self.core.flows[&flow].agents.iter();
        all.find(|a| *a.1 == agent).map(|a| (flow, *a.0))
    }

    fn in_flow(&self, flow: u32, agent: u32) -> Option<AgentId> {
        self.core.flows.get(&flow)?.agents.get(&agent).copied()
    }

    fn of_flow(&mut self, at: u64, flow: u32, event: impl FnOnce(JobId) -> Event) {
        if let Some(job) = self.core.flows.get(&flow).map(|r| r.job) {
            self.apply(at, event(job));
        }
    }

    /// An agent of a workflow is announced. When the workflow goes on after an earlier round the agent may be known, by
    /// what it is called and not by its number.
    fn flow_agent(
        &mut self,
        at: u64,
        flow: u32,
        number: u32,
        label: &str,
        phase: Option<&str>,
        who: &str,
    ) {
        let Some(round) = self.core.flows.get(&flow) else {
            return;
        };
        let job = round.job;
        let title = crate::text::one_line(label);
        let place = phase.map(crate::text::one_line);
        let phases = self.job(job).map_or(&[][..], |j| &j.phases);
        let same = |a: &&Agent| {
            a.parent.is_none()
                && a.title == title
                && a.phase.map(|p| &phases[p]) == place.as_ref()
                && !round.agents.values().any(|b| *b == a.id)
        };
        let who = match who {
            "" => self.core.model.clone(),
            who => who.into(),
        };
        let known = self.of(job).find(same).map(|a| (a.id, a.state));
        let agent = known.map_or_else(|| self.new_agent(), |a| a.0);
        if let Some(round) = self.core.flows.get_mut(&flow) {
            round.agents.insert(number, agent);
        }
        match known {
            // The answer it gave is used again, or it did not finish and gets another turn.
            Some((_, state)) if state.good() => {}
            Some(_) => {
                self.apply(at, Event::By { agent, who });
                let (state, note) = (State::Planned, String::new());
                self.apply(at, Event::State { agent, state, note });
            }
            None => self.apply(
                at,
                Event::Agent {
                    agent,
                    job,
                    phase: phase.map(String::from),
                    parent: None,
                    title,
                    who,
                },
            ),
        }
    }

    fn new_job(&self) -> JobId {
        free(self.jobs.iter().map(|j| j.id))
    }

    fn new_agent(&self) -> AgentId {
        free(self.agents.iter().map(|a| a.id))
    }

    pub(crate) fn whose(&self, run: RunId) -> Option<AgentId> {
        self.by_run.get(&run).map(|&i| self.agents[i].id)
    }

    fn is_busy(&self, run: RunId) -> bool {
        self.by_run
            .get(&run)
            .is_some_and(|&i| self.agents[i].busy())
    }

    fn join(&mut self, at: u64, job: JobId, run: RunId, parent: Option<AgentId>, title: String) {
        let (agent, who) = (self.new_agent(), self.core.model.clone());
        self.apply(
            at,
            Event::Agent {
                agent,
                job,
                phase: None,
                parent,
                title,
                who,
            },
        );
        self.apply(at, Event::Link { agent, run });
    }

    fn say(&mut self, at: u64, run: RunId, event: impl FnOnce(AgentId) -> Event) {
        if let Some(agent) = self.whose(run) {
            self.apply(at, event(agent));
        }
    }

    /// Nothing came while it was written, as from a program that only reports whole turns.
    fn words_of(&mut self, at: u64, step: &Step) {
        for m in &step.messages {
            match m {
                Message::Assistant { text, calls, .. } => {
                    if !text.trim().is_empty() {
                        self.say(at, step.run, |agent| Event::Said {
                            agent,
                            text: text.clone(),
                        });
                    }
                    for call in calls {
                        self.say(at, step.run, |agent| Event::Tool {
                            agent,
                            call: call.clone(),
                        });
                    }
                }
                Message::Tool {
                    call_id,
                    output,
                    ok,
                } => self.say(at, step.run, |agent| Event::ToolDone {
                    agent,
                    call_id: call_id.clone(),
                    ok: *ok,
                    output: output.clone(),
                }),
                _ => {}
            }
        }
    }
}

impl Seen {
    fn asked_in(&self, run: RunId) -> Option<StepId> {
        self.prompts.get(&run).copied()
    }
}

/// The next number of ours.
fn free(all: impl Iterator<Item = u64>) -> u64 {
    let ours = all.filter(|id| (OURS..2 * OURS).contains(id));
    ours.max().unwrap_or(OURS) + 1
}

fn ended(state: RunState) -> State {
    match state {
        RunState::Cancelled => State::Stopped,
        RunState::Failed
        | RunState::Done {
            passed: Some(false),
        } => State::Failed,
        RunState::Done { passed: Some(true) } => State::Passed,
        _ => State::Done,
    }
}

/// The run that says who it is, or does something. Its beginning does neither.
fn run_of(event: &E) -> Option<RunId> {
    match event {
        E::RunBy { run, .. }
        | E::RunChanged { run, .. }
        | E::Text { run, .. }
        | E::Thinking { run, .. }
        | E::ToolStarted { run, .. }
        | E::Ask { run, .. }
        | E::Question { run, .. } => Some(*run),
        E::StepAdded { step } if step.kind == StepKind::Model => Some(step.run),
        _ => None,
    }
}
