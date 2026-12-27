//! What is known about everything that works at the same time. A plain value: events go in, drawing reads it.

use crate::text::{Cleaner, clean, one_line, spelled};
use rw_core::{Change, ChangeKind, Choice, StepId, Todo, ToolCall, Usage};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf};

pub type JobId = u64;
pub type AgentId = u64;

/// How much of one text and of one tool's output is kept. The session has the rest.
const MOST_TEXT: usize = 48_000;
pub(crate) const MOST_OUTPUT: usize = 6_000;
const MOST_DIFF: usize = 400_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Agents that a conversation started for parts of its work.
    #[default]
    Helpers,
    /// The same prompt several times.
    Race,
    Workflow,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Will come, but has not begun.
    #[default]
    Planned,
    /// The model is thinking or writing.
    Thinking,
    /// A tool runs.
    Working,
    /// Waits for the user.
    Asking,
    Paused,
    Done,
    /// Done, and its check passed.
    Passed,
    Failed,
    /// By the user.
    Stopped,
}

impl State {
    pub fn active(self) -> bool {
        matches!(self, State::Thinking | State::Working | State::Asking)
    }
    pub fn over(self) -> bool {
        matches!(
            self,
            State::Done | State::Passed | State::Failed | State::Stopped
        )
    }
    /// Came to its own end, good or bad, and was not stopped before.
    pub(crate) fn finished(self) -> bool {
        self.over() && self != State::Stopped
    }
    pub fn good(self) -> bool {
        matches!(self, State::Done | State::Passed)
    }
}

/// How a question can be answered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    #[default]
    YesNo,
    Choose(Choices),
    Write,
}

/// Answers to choose from.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choices {
    pub list: Vec<Choice>,
    /// More than one of them can be chosen.
    pub several: bool,
    /// Something else can be said as well.
    pub typed: bool,
}

/// One of them, or something else in the user's words.
impl FromIterator<String> for Choices {
    fn from_iter<T: IntoIterator<Item = String>>(list: T) -> Self {
        let choice = |label| Choice {
            label,
            about: String::new(),
        };
        Choices {
            list: list.into_iter().map(choice).collect(),
            several: false,
            typed: true,
        }
    }
}

/// Everything that can happen. What a run does may come as [`rw_core::Event`] instead, through [`Crew::core`].
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// Work for several agents begins. `phases` are those known in advance.
    Job {
        job: JobId,
        kind: Kind,
        title: String,
        #[serde(default)]
        phases: Vec<String>,
    },
    /// The state of a whole job: Working, Paused, or how it ended. `note` says why, or what came out.
    JobState {
        job: JobId,
        state: State,
        #[serde(default)]
        note: String,
    },
    /// What a workflow is called on disk, and the step it began on. With this it can go on after it was stopped.
    Flow {
        job: JobId,
        id: String,
        from: StepId,
    },
    Phase {
        job: JobId,
        title: String,
    },
    /// A line from the script that directs the job.
    Log {
        job: JobId,
        text: String,
    },
    /// An agent, begun or only planned. `who` is its model or program.
    Agent {
        agent: AgentId,
        job: JobId,
        #[serde(default)]
        phase: Option<String>,
        #[serde(default)]
        parent: Option<AgentId>,
        title: String,
        #[serde(default)]
        who: String,
    },
    /// It leads a part of the work, and goes by this name.
    Lead {
        agent: AgentId,
        name: String,
    },
    /// From now on what the engine says about `run` is about this agent.
    Link {
        agent: AgentId,
        run: u32,
    },
    /// Who works on it from now on, when that is somebody else.
    By {
        agent: AgentId,
        who: String,
    },
    State {
        agent: AgentId,
        state: State,
        #[serde(default)]
        note: String,
    },
    /// Text and thoughts come in pieces.
    Said {
        agent: AgentId,
        text: String,
    },
    Thought {
        agent: AgentId,
        text: String,
    },
    /// What the user said to it. For one that is over this is a comment, and its next end is the answer.
    Told {
        agent: AgentId,
        text: String,
    },
    /// Something the user should know that is not from the agent.
    Note {
        agent: AgentId,
        text: String,
    },
    Tool {
        agent: AgentId,
        call: ToolCall,
    },
    Output {
        agent: AgentId,
        call_id: String,
        text: String,
    },
    ToolDone {
        agent: AgentId,
        call_id: String,
        ok: bool,
        output: String,
    },
    /// A step was kept, with the files it changed.
    Step {
        agent: AgentId,
        #[serde(default)]
        step: Option<StepId>,
        #[serde(default)]
        changes: Vec<Change>,
    },
    /// Its own list of things to do, complete each time.
    Plan {
        agent: AgentId,
        items: Vec<Todo>,
    },
    /// Added to what it used before. `dollars` only where the price is known.
    Spent {
        agent: AgentId,
        usage: Usage,
        #[serde(default)]
        dollars: Option<f64>,
    },
    /// What it hands back, when that is more than its last words.
    Result {
        agent: AgentId,
        text: String,
    },
    /// All its changes as one unified diff, the answer to [`crate::Request::Diff`].
    Diff {
        agent: AgentId,
        text: String,
    },
    Question {
        id: u64,
        agent: AgentId,
        text: String,
        #[serde(default)]
        detail: String,
        #[serde(default)]
        ask: Ask,
    },
    /// Answered here or elsewhere, or no longer of interest.
    Answered {
        id: u64,
    },
    /// The best of a race that ends now.
    Best {
        agent: AgentId,
    },
    /// One result was chosen from several.
    Kept {
        agent: AgentId,
    },
    /// The user has seen how this job ended.
    Seen {
        job: JobId,
    },
    /// The user has seen that this agent failed.
    SeenAgent {
        agent: AgentId,
    },
    /// The job was put back to how it was at `to` and rests there.
    Rewound {
        job: JobId,
        to: u64,
    },
    /// The program ended here. Whatever was at work is no longer.
    CutOff,
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Said(String),
    Thought(String),
    Told(String),
    Tool(Tool),
    /// Files of a step that no tool line stands for, such as those a command changed.
    Note(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tool {
    pub id: String,
    /// "Editing", "Edited" and "src/tax.rs".
    pub now: &'static str,
    pub done: &'static str,
    pub object: String,
    /// Reading and searching, which can share a line.
    pub quiet: bool,
    pub ok: Option<bool>,
    pub ended: Option<u64>,
    pub output: String,
    pub added: u32,
    pub removed: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub at: u64,
    pub what: What,
}

/// A step of the session.
#[derive(Clone, Debug, PartialEq)]
pub struct Kept {
    pub at: u64,
    pub step: Option<StepId>,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, Default)]
pub struct Agent {
    pub id: AgentId,
    pub job: JobId,
    /// Which phase of its job, if that has any.
    pub phase: Option<usize>,
    pub parent: Option<AgentId>,
    /// The name it goes by when it leads a part of the work, else empty.
    pub lead: String,
    pub run: Option<u32>,
    pub title: String,
    pub who: String,
    pub state: State,
    pub note: String,
    pub began: Option<u64>,
    pub ended: Option<u64>,
    pub entries: Vec<Entry>,
    pub plan: Vec<Todo>,
    pub files: Vec<Change>,
    pub result: String,
    pub diff: Option<String>,
    pub usage: Usage,
    pub dollars: Option<f64>,
    /// Some of it is not in `dollars`, because its price is not known.
    pub unpriced: bool,
    pub kept: bool,
    pub steps: Vec<Kept>,
    /// Every change of state, oldest first.
    pub trace: Vec<(u64, State)>,
    /// The server asked for patience until then, and why.
    pub wait: Option<(u64, String)>,
    pub(crate) seen: bool,
    /// It works, or worked, on a comment of the user. That is a branch of its own, which its job does not take in.
    pub(crate) aside: bool,
    /// The user waits for the answer to a comment.
    asked: bool,
    /// The answer is there, and was not looked at.
    pub(crate) news: bool,
    /// How it was before somebody asked about it, when it was over by then.
    before: Option<Box<Before>>,
    /// Milliseconds between an end and the next beginning.
    idle: u64,
    cleaner: Cleaner,
}

#[derive(Clone, Debug)]
struct Before {
    state: State,
    ended: Option<u64>,
    note: String,
    seen: bool,
    idle: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Job {
    pub id: JobId,
    pub kind: Kind,
    pub title: String,
    pub phases: Vec<String>,
    pub state: State,
    pub note: String,
    pub began: u64,
    pub ended: Option<u64>,
    pub log: Vec<(u64, String)>,
    /// The step all lanes of a race began from.
    pub from: Option<StepId>,
    /// The best lane of a race, if any passed.
    pub winner: Option<AgentId>,
    /// Its name on disk and the step it began on, for a workflow.
    pub flow: Option<(String, StepId)>,
    /// It ended because the program did.
    pub cut: bool,
    /// It was put back to an earlier moment and rests there. The engine has stopped it.
    pub(crate) rewound: bool,
    pub(crate) seen: bool,
    /// Files changed by several agents of one job, by index into `agents`.
    pub(crate) shared: Vec<(PathBuf, Vec<usize>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Question {
    pub id: u64,
    pub agent: AgentId,
    pub at: u64,
    pub text: String,
    pub detail: String,
    pub ask: Ask,
}

/// Something that waits for the user, most urgent first in [`Crew::waiting`].
#[derive(Clone, Copy, Debug)]
pub enum Item<'a> {
    Question(&'a Question),
    /// An agent of a workflow broke off.
    Failed(&'a Agent),
    /// An agent is done with what the user said about its work.
    Answered(&'a Agent),
    /// A race or workflow ended.
    Ended(&'a Job),
}

impl Item<'_> {
    pub fn since(&self) -> u64 {
        match self {
            Item::Question(q) => q.at,
            Item::Failed(a) | Item::Answered(a) => a.ended.unwrap_or(0),
            Item::Ended(j) => j.ended.unwrap_or(0),
        }
    }
    /// Tells one item from another, also over time.
    pub(crate) fn key(&self) -> (u8, u64) {
        match self {
            Item::Question(q) => (0, q.id),
            Item::Failed(a) => (1, a.id),
            Item::Ended(j) => (2, j.id),
            Item::Answered(a) => (3, a.id),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Crew {
    pub jobs: Vec<Job>,
    /// In the order they were made. Never removed, so an index stays good.
    pub agents: Vec<Agent>,
    pub questions: Vec<Question>,
    pub(crate) by_id: HashMap<AgentId, usize>,
    pub(crate) by_run: HashMap<u32, usize>,
    pub(crate) core: crate::core::Seen,
    /// Lines for the file of the session, once that is wanted.
    pub(crate) record: Option<String>,
}

impl Job {
    /// A workflow that was stopped or cut off. Its agents that are done are not asked again.
    pub fn can_go_on(&self) -> bool {
        (self.state == State::Stopped || self.rewound) && self.flow.is_some()
    }
}

impl Crew {
    pub fn job(&self, id: JobId) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }
    pub fn agent(&self, id: AgentId) -> Option<&Agent> {
        self.by_id.get(&id).map(|&i| &self.agents[i])
    }
    /// The one that this run of the engine works for.
    pub fn agent_of(&self, run: u32) -> Option<&Agent> {
        self.by_run.get(&run).map(|&i| &self.agents[i])
    }
    pub fn of(&self, job: JobId) -> impl Iterator<Item = &Agent> + Clone {
        self.agents.iter().filter(move |a| a.job == job)
    }
    /// Nothing to show at all.
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
    /// Something works, waits for the user, or ended and was not looked at.
    pub fn active(&self) -> bool {
        self.jobs.iter().any(|j| !j.state.over())
            || self.agents.iter().any(|a| a.state.active())
            || self.waiting().next().is_some()
    }
    /// Nobody works on it, and the user knows how it ended.
    pub(crate) fn past(&self, j: &Job) -> bool {
        j.state.over()
            && (j.seen || j.kind == Kind::Helpers)
            && !self.of(j.id).any(|a| a.state.active() || a.news)
    }

    /// The inbox: questions first, the oldest on top, then what broke, then what is finished.
    pub fn waiting(&self) -> impl Iterator<Item = Item<'_>> {
        let broke = |a: &&Agent| {
            a.state == State::Failed
                && !a.seen
                && !a.news
                && self
                    .job(a.job)
                    .is_some_and(|j| j.kind == Kind::Workflow && !j.state.over())
        };
        let failed = self.agents.iter().filter(broke);
        let answered = self.agents.iter().filter(|a| a.news);
        let ended = self
            .jobs
            .iter()
            .filter(|j| j.state.over() && !j.seen && j.kind != Kind::Helpers);
        self.questions
            .iter()
            .map(Item::Question)
            .chain(failed.map(Item::Failed))
            .chain(answered.map(Item::Answered))
            .chain(ended.map(Item::Ended))
    }

    /// Files that several agents of a job changed, with their names. In a race that is expected, so there are none.
    pub fn shared(&self, job: JobId) -> impl Iterator<Item = (&PathBuf, Vec<&Agent>)> {
        let list = self.job(job).map_or(&[][..], |j| &j.shared);
        list.iter()
            .map(|(p, who)| (p, who.iter().map(|&i| &self.agents[i]).collect()))
    }

    /// `at` is when it happened, in milliseconds since the epoch, never less than the time before.
    pub fn apply(&mut self, at: u64, event: Event) {
        self.note_down(at, &event);
        self.act(at, event);
    }

    pub(crate) fn act(&mut self, at: u64, event: Event) {
        match event {
            Event::Job {
                job,
                kind,
                title,
                phases,
            } => {
                let phases = phases.iter().map(|p| one_line(p)).collect();
                let new = Job {
                    id: job,
                    kind,
                    title: one_line(&title),
                    phases,
                    state: State::Working,
                    began: at,
                    ..Default::default()
                };
                match self.jobs.iter().position(|j| j.id == job) {
                    // Going on with an earlier one.
                    Some(i) => {
                        self.close_gap(at, job);
                        let j = &mut self.jobs[i];
                        (j.state, j.ended, j.seen, j.cut, j.title) =
                            (State::Working, None, false, false, new.title);
                        j.rewound = false;
                        for a in self.agents.iter_mut().filter(|a| a.job == job) {
                            a.aside = false;
                        }
                    }
                    None => self.jobs.push(new),
                }
            }
            Event::Flow { job, id, from } => {
                if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
                    j.flow = Some((id, from));
                }
            }
            Event::JobState { job, state, note } => self.job_state(at, job, state, &note),
            Event::Phase { job, title } => {
                self.phase(job, &title);
            }
            Event::Log { job, text } => {
                if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
                    j.log.push((at, one_line(&text)));
                }
            }
            Event::Agent {
                agent,
                job,
                phase,
                parent,
                title,
                who,
            } => {
                if self.by_id.contains_key(&agent) {
                    return;
                }
                if self.job(job).is_none() {
                    self.act(
                        at,
                        Event::Job {
                            job,
                            kind: Kind::Helpers,
                            title: String::new(),
                            phases: vec![],
                        },
                    );
                }
                let phase = phase.and_then(|p| self.phase(job, &p));
                self.by_id.insert(agent, self.agents.len());
                self.agents.push(Agent {
                    id: agent,
                    job,
                    phase,
                    parent,
                    title: one_line(&title),
                    who: one_line(&who),
                    ..Default::default()
                });
            }
            Event::Lead { agent, name } => self.with(agent, |a| a.lead = one_line(&name)),
            Event::Link { agent, run } => {
                if let Some(&i) = self.by_id.get(&agent) {
                    // Tried again: the old run says nothing more about it.
                    self.by_run.retain(|_, v| *v != i);
                    self.agents[i].run = Some(run);
                    self.by_run.insert(run, i);
                }
            }
            Event::By { agent, who } => self.with(agent, |a| {
                let who = one_line(&who);
                if a.who != who && !a.entries.is_empty() {
                    a.push(at, What::Note(format!("from here on {who}")));
                }
                a.who = who;
            }),
            Event::State { agent, state, note } => self.with(agent, |a| a.go(at, state, &note)),
            Event::Said { agent, text } => self.with(agent, |a| a.piece(at, &text, false)),
            Event::Thought { agent, text } => self.with(agent, |a| a.piece(at, &text, true)),
            Event::Told { agent, text } => self.with(agent, |a| {
                if a.state.over() {
                    (a.aside, a.asked, a.news) = (true, true, false);
                    // What it handed back then is not its answer to this.
                    let result = std::mem::take(&mut a.result);
                    let said = |e: &Entry| matches!(&e.what, What::Said(s) if s.trim() == result);
                    if !result.is_empty() && !a.entries.iter().any(said) {
                        a.push(at, What::Said(result));
                    }
                }
                a.push(at, What::Told(clean(&text).trim().into()))
            }),
            Event::Note { agent, text } => {
                self.with(agent, |a| a.push(at, What::Note(one_line(&text))))
            }
            Event::Tool { agent, call } => self.with(agent, |a| {
                a.go(at, State::Working, "");
                a.push(at, What::Tool(crate::words::tool(&call)));
            }),
            Event::Output {
                agent,
                call_id,
                text,
            } => self.with(agent, |a| {
                if let Some(t) = a.tool(&call_id) {
                    t.output.push_str(&clean(&text));
                    keep_end(&mut t.output, MOST_OUTPUT);
                }
            }),
            Event::ToolDone {
                agent,
                call_id,
                ok,
                output,
            } => self.with(agent, |a| {
                if let Some(t) = a.tool(&call_id) {
                    (t.ok, t.ended) = (Some(ok), Some(at));
                    t.output = clean(&output);
                    keep_end(&mut t.output, MOST_OUTPUT);
                }
                if a.state == State::Working && !a.busy() {
                    a.go(at, State::Thinking, "");
                }
            }),
            Event::Step {
                agent,
                step,
                changes,
            } => {
                self.with(agent, |a| a.step(at, step, &changes));
                if !changes.is_empty() {
                    self.share(agent);
                }
            }
            Event::Plan { agent, items } => self.with(agent, |a| {
                a.plan = items
                    .into_iter()
                    .map(|t| Todo {
                        text: one_line(&t.text),
                        state: t.state,
                    })
                    .collect();
            }),
            Event::Spent {
                agent,
                usage,
                dollars,
            } => self.with(agent, |a| {
                a.usage += usage;
                match dollars {
                    Some(d) => {
                        a.dollars = Some(a.dollars.unwrap_or(0.0) + d);
                        // Money without tokens is the price of what came before.
                        a.unpriced &= usage != Usage::default();
                    }
                    None => a.unpriced |= usage != Usage::default(),
                }
            }),
            Event::Result { agent, text } => self.with(agent, |a| {
                a.result = clean(&text).trim().to_string();
                keep_start(&mut a.result, MOST_TEXT);
            }),
            Event::Diff { agent, text } => self.with(agent, |a| {
                // Changed files may hide things from the reader; a diff has to show them.
                let mut text = spelled(&text);
                keep_start(&mut text, MOST_DIFF);
                a.diff = Some(text);
            }),
            Event::Question {
                id,
                agent,
                text,
                detail,
                ask,
            } => {
                let ask = match ask {
                    Ask::Choose(mut c) => {
                        for c in &mut c.list {
                            c.label = one_line(&spelled(&c.label));
                            c.about = one_line(&spelled(&c.about));
                        }
                        Ask::Choose(c)
                    }
                    a => a,
                };
                self.questions.retain(|q| q.id != id);
                let (text, detail) = (
                    one_line(&spelled(&text)),
                    spelled(&detail).trim_end().to_string(),
                );
                self.questions.push(Question {
                    id,
                    agent,
                    at,
                    text,
                    detail,
                    ask,
                });
                self.with(agent, |a| a.go(at, State::Asking, ""));
            }
            Event::Answered { id } => {
                let Some(i) = self.questions.iter().position(|q| q.id == id) else {
                    return;
                };
                let agent = self.questions.remove(i).agent;
                if !self.questions.iter().any(|q| q.agent == agent) {
                    self.with(agent, |a| {
                        if a.state != State::Asking {
                        } else if let Some(b) = a.before.take() {
                            // It was over already, and is again.
                            a.trace.push((at, b.state));
                            (a.state, a.ended, a.note) = (b.state, b.ended, b.note);
                            (a.seen, a.idle) = (b.seen, b.idle);
                        } else {
                            let state = if a.busy() {
                                State::Working
                            } else {
                                State::Thinking
                            };
                            a.go(at, state, "");
                        }
                    });
                }
            }
            Event::Best { agent } => {
                let job = self.agent(agent).map(|a| a.job);
                if let Some(j) = self.jobs.iter_mut().find(|j| Some(j.id) == job) {
                    j.winner = Some(agent);
                }
            }
            Event::Kept { agent } => {
                let Some(job) = self.agent(agent).map(|a| a.job) else {
                    return;
                };
                for a in self.agents.iter_mut().filter(|a| a.job == job) {
                    a.kept = a.id == agent;
                }
                self.act(at, Event::Seen { job });
            }
            Event::Seen { job } => {
                if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
                    j.seen = true;
                }
            }
            Event::SeenAgent { agent } => self.with(agent, |a| (a.seen, a.news) = (true, false)),
            Event::Rewound { job, to } => self.rewound(at, job, to),
            Event::CutOff => self.cut_off(at),
        }
    }

    pub(crate) fn with(&mut self, agent: AgentId, f: impl FnOnce(&mut Agent)) {
        if let Some(&i) = self.by_id.get(&agent) {
            f(&mut self.agents[i]);
            let a = &self.agents[i];
            // Whoever is over has no more questions.
            if a.state.over() && self.questions.iter().any(|q| q.agent == agent) {
                self.questions.retain(|q| q.agent != agent);
            }
        }
    }

    fn cut_off(&mut self, at: u64) {
        for a in &mut self.agents {
            if a.state.active() || a.state == State::Paused {
                let asked = a.asked;
                a.go(at, State::Stopped, "cut off");
                a.news |= asked;
            }
        }
        let on = self.jobs.iter().filter(|j| !j.state.over());
        for job in on.map(|j| j.id).collect::<Vec<_>>() {
            self.job_state(at, job, State::Stopped, "");
            if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
                j.cut = true;
            }
        }
        self.questions.clear();
    }

    /// The time in which a job lay still is taken out, so that a night between two rounds does not count as work.
    fn close_gap(&mut self, at: u64, job: JobId) {
        let agents = || self.agents.iter().filter(|a| a.job == job);
        let Some(ended) = self.job(job).and_then(|j| j.ended) else {
            return;
        };
        if agents().any(|a| a.state.active()) {
            return;
        }
        let last = agents().filter_map(|a| a.ended).max().unwrap_or(0);
        let gap = at.saturating_sub(last.max(ended));
        for a in self.agents.iter_mut().filter(|a| a.job == job) {
            a.began.iter_mut().for_each(|t| *t += gap);
            a.ended.iter_mut().for_each(|t| *t += gap);
            a.trace.iter_mut().for_each(|t| t.0 += gap);
            a.steps.iter_mut().for_each(|s| s.at += gap);
            for e in &mut a.entries {
                e.at += gap;
                if let What::Tool(t) = &mut e.what {
                    t.ended.iter_mut().for_each(|t| *t += gap);
                }
            }
        }
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
            j.began += gap;
            j.log.iter_mut().for_each(|l| l.0 += gap);
        }
    }

    fn phase(&mut self, job: JobId, title: &str) -> Option<usize> {
        let title = one_line(title);
        let j = self.jobs.iter_mut().find(|j| j.id == job)?;
        Some(
            j.phases
                .iter()
                .position(|p| *p == title)
                .unwrap_or_else(|| {
                    j.phases.push(title);
                    j.phases.len() - 1
                }),
        )
    }

    fn job_state(&mut self, at: u64, job: JobId, state: State, note: &str) {
        let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) else {
            return;
        };
        let was = j.state;
        (j.state, j.note) = (state, one_line(note));
        j.ended = state.over().then_some(j.ended.unwrap_or(at));
        if !state.over() {
            j.seen = false;
        }
        // Whoever works on a comment does so beside it.
        for a in self.agents.iter_mut().filter(|a| a.job == job && !a.aside) {
            match state {
                // At a pause those at work finish what they do; only nobody new begins.
                s if s.over() && (a.state.active() || a.state == State::Paused) => {
                    a.go(at, State::Stopped, "")
                }
                s if s.active() && was == State::Paused && a.state == State::Paused => {
                    a.go(at, State::Thinking, "")
                }
                _ => {}
            }
        }
        if state.over() {
            let (agents, by_id) = (&self.agents, &self.by_id);
            self.questions.retain(|q| {
                by_id
                    .get(&q.agent)
                    .is_none_or(|&i| agents[i].job != job || agents[i].aside)
            });
        }
    }

    /// Only the files of one agent have changed, so only those are looked at again.
    pub(crate) fn share(&mut self, agent: AgentId) {
        let Some(&i) = self.by_id.get(&agent) else {
            return;
        };
        let me = &self.agents[i];
        let Some(j) = self
            .jobs
            .iter_mut()
            .find(|j| j.id == me.job && j.kind != Kind::Race)
        else {
            return;
        };
        // Taking paths apart to compare them is slow, and these are all written the same way.
        let same = |a: &Change, b: &Change| a.path.as_os_str() == b.path.as_os_str();
        for f in &me.files {
            let others = self
                .agents
                .iter()
                .enumerate()
                .filter(|(_, a)| a.job == me.job);
            let who: Vec<usize> = others
                .filter(|(_, a)| a.files.iter().any(|o| same(o, f)))
                .map(|(i, _)| i)
                .collect();
            j.shared
                .retain(|(p, _)| p.as_os_str() != f.path.as_os_str());
            if who.len() > 1 {
                j.shared.push((f.path.clone(), who));
            }
        }
    }

    fn rewound(&mut self, at: u64, job: JobId, to: u64) {
        if self.job(job).is_none() {
            return;
        }
        let mut touched = vec![];
        for a in self.agents.iter_mut().filter(|a| a.job == job) {
            if a.began.is_none() || a.ended.is_some_and(|e| e <= to) {
                continue;
            }
            touched.push(a.id);
            a.entries.retain(|e| e.at <= to);
            a.steps.retain(|s| s.at <= to);
            a.files.clear();
            for s in &a.steps {
                add_files(&mut a.files, &s.changes);
            }
            a.trace.retain(|t| t.0 <= to);
            (a.result, a.diff, a.ended, a.kept, a.wait) = (String::new(), None, None, false, None);
            a.note.clear();
            if a.began.is_some_and(|b| b > to) {
                (a.state, a.began) = (State::Planned, None);
            } else {
                // What was in the middle of something starts that again.
                a.entries
                    .retain(|e| !matches!(&e.what, What::Tool(t) if t.ok.is_none()));
                a.trace.push((at, State::Paused));
                a.state = State::Paused;
            }
        }
        self.questions.retain(|q| !touched.contains(&q.agent));
        if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
            (j.state, j.ended, j.seen) = (State::Paused, None, false);
            (j.cut, j.rewound) = (false, true);
            j.note.clear();
            j.log.retain(|l| l.0 <= to);
            j.shared.clear();
        }
        for a in touched {
            self.share(a);
        }
    }
}

impl Agent {
    fn go(&mut self, at: u64, state: State, note: &str) {
        if state == State::Planned {
            // Its turn comes again.
            (self.began, self.idle) = (None, 0);
        } else {
            self.began.get_or_insert(at);
        }
        if state != self.state {
            // The same moment counts once.
            match self.trace.last_mut() {
                Some(t) if t.0 == at => t.1 = state,
                _ => self.trace.push((at, state)),
            }
        }
        if state != State::Asking {
            self.before = None;
        } else if self.state.over() {
            self.before = Some(Box::new(Before {
                state: self.state,
                ended: self.ended,
                note: self.note.clone(),
                seen: self.seen,
                idle: self.idle,
            }));
        }
        if self.state.over() && !state.over() {
            self.seen = false;
            self.idle += self.ended.map_or(0, |e| at.saturating_sub(e));
        }
        if state.over() && !self.state.over() {
            self.seen = false;
            // The user knows what he stopped himself.
            self.news |= std::mem::take(&mut self.asked) && state != State::Stopped;
        }
        self.ended = state.over().then_some(self.ended.unwrap_or(at));
        self.state = state;
        self.note = one_line(note);
        // The engine says why twice: as an error, and shortened as the end. Once is enough, and all of it.
        let short = self.note.trim_end_matches(['.', '…']);
        if let (State::Failed, Some(What::Note(full)), false) = (
            state,
            self.entries.last().map(|e| &e.what),
            short.is_empty(),
        ) && full.starts_with(short)
        {
            self.note.clone_from(full);
            self.entries.pop();
        }
        self.wait = None;
    }

    pub(crate) fn push(&mut self, at: u64, what: What) {
        self.cleaner = Cleaner::default();
        self.entries.push(Entry { at, what });
    }

    fn piece(&mut self, at: u64, text: &str, thought: bool) {
        if !self.state.active() || self.state == State::Working && !self.busy() {
            self.go(at, State::Thinking, "");
        }
        self.wait = None;
        let same = match self.entries.last() {
            Some(Entry {
                what: What::Said(_),
                ..
            }) => !thought,
            Some(Entry {
                what: What::Thought(_),
                ..
            }) => thought,
            _ => false,
        };
        if !same {
            let what = if thought {
                What::Thought(String::new())
            } else {
                What::Said(String::new())
            };
            self.push(at, what);
        }
        if let Some(Entry {
            what: What::Said(s) | What::Thought(s),
            ..
        }) = self.entries.last_mut()
        {
            self.cleaner.push(text, s);
            keep_end(s, MOST_TEXT);
        }
    }

    pub(crate) fn tool(&mut self, id: &str) -> Option<&mut Tool> {
        self.entries
            .iter_mut()
            .rev()
            .find_map(|e| match &mut e.what {
                What::Tool(t) if t.id == id => Some(t),
                _ => None,
            })
    }

    /// Whether any tool still runs.
    pub fn busy(&self) -> bool {
        self.entries
            .iter()
            .rev()
            .take(24)
            .any(|e| matches!(&e.what, What::Tool(t) if t.ok.is_none()))
    }

    pub(crate) fn step(&mut self, at: u64, step: Option<StepId>, changes: &[Change]) {
        let since = self.steps.last().map_or(0, |s| s.at);
        self.steps.push(Kept {
            at,
            step,
            changes: changes.to_vec(),
        });
        add_files(&mut self.files, changes);
        for c in changes {
            let path = one_line(&c.path.to_string_lossy());
            // The numbers go on the line of the tool that made the change; a command's changes get their own.
            let line = self
                .entries
                .iter_mut()
                .rev()
                .take_while(|e| e.at >= since)
                .find_map(|e| match &mut e.what {
                    What::Tool(t)
                        if !t.quiet
                            && (t.object == path || t.object.ends_with(&format!("/{path}"))) =>
                    {
                        Some(t)
                    }
                    _ => None,
                });
            match line {
                Some(t) => (t.added, t.removed) = (c.added, c.removed),
                None => self.push(
                    at,
                    What::Note(format!("changed {path}  +{} -{}", c.added, c.removed)),
                ),
            }
        }
        // The diff that was asked for is out of date.
        if !changes.is_empty() {
            self.diff = None;
        }
    }

    /// What it is doing, or how it went, in a few words.
    pub fn activity(&self) -> String {
        match self.state {
            State::Planned => String::new(),
            State::Paused => "paused".into(),
            State::Stopped if self.note.is_empty() => "stopped".into(),
            State::Failed if self.note.is_empty() => "broke off".into(),
            State::Failed | State::Stopped => self.note.clone(),
            State::Done | State::Passed => self.outcome(),
            _ if !self.note.is_empty() => self.note.clone(),
            _ => self.doing(u64::MAX),
        }
    }

    /// What it was doing at `at`, from the line it was on.
    pub(crate) fn doing(&self, at: u64) -> String {
        match self
            .entries
            .iter()
            .rev()
            .find(|e| e.at <= at)
            .map(|e| &e.what)
        {
            Some(What::Tool(t)) if t.ended.is_none_or(|e| e > at) => t.running(),
            Some(What::Said(s)) => match last_line(s) {
                l if l.is_empty() => "thinking".into(),
                l => l,
            },
            _ => "thinking".into(),
        }
    }

    fn said_last(&self) -> Option<&str> {
        self.entries.iter().rev().find_map(|e| match &e.what {
            What::Said(s) if !s.trim().is_empty() => Some(s.as_str()),
            _ => None,
        })
    }

    /// What it answered, rather than what is known about it.
    pub(crate) fn last_words(&self) -> String {
        self.said_last().map_or_else(|| self.outcome(), first_line)
    }

    /// The result in a few words: what it handed back, what was noted, or what it said last.
    pub fn outcome(&self) -> String {
        if !self.note.is_empty() {
            return self.note.clone();
        }
        let said = self.said_last();
        // An answer in JSON is for the script, not for people.
        let result =
            Some(self.result.as_str()).filter(|r| !r.is_empty() && !r.starts_with(['{', '[']));
        match result.or(said) {
            Some(s) => first_line(s),
            None if self.state == State::Passed => "passed".into(),
            None => "done".into(),
        }
    }

    pub fn last_step(&self) -> Option<StepId> {
        self.steps.iter().rev().find_map(|s| s.step)
    }

    pub(crate) fn was_told(&self, text: &str) -> bool {
        let text = clean(text);
        self.entries
            .iter()
            .any(|e| matches!(&e.what, What::Told(t) if t == text.trim()))
    }

    pub fn tokens(&self) -> u64 {
        self.usage.input + self.usage.output
    }

    /// How long it has worked, or how long it took.
    pub fn took(&self, now: u64) -> Option<u64> {
        self.began.map(|b| {
            self.ended
                .unwrap_or(now.max(b))
                .saturating_sub(b + self.idle)
        })
    }
}

impl Tool {
    pub fn running(&self) -> String {
        if self.object.is_empty() {
            self.now.to_lowercase()
        } else {
            format!("{} {}", self.now.to_lowercase(), self.object)
        }
    }
}

fn add_files(files: &mut Vec<Change>, changes: &[Change]) {
    for c in changes {
        match files.iter_mut().find(|f| f.path == c.path) {
            Some(f) => {
                (f.added, f.removed, f.by_shell) = (
                    f.added + c.added,
                    f.removed + c.removed,
                    f.by_shell || c.by_shell,
                );
                if f.kind != ChangeKind::Added || c.kind == ChangeKind::Deleted {
                    f.kind = c.kind;
                }
            }
            None => files.push(c.clone()),
        }
    }
}

/// Without the marks of markdown, and no longer than any row.
fn bare(line: &str) -> String {
    let line = line.trim();
    let end = line.char_indices().nth(400).map_or(line.len(), |(i, _)| i);
    line[..end]
        .trim_start_matches(['#', '-', '*', ' '])
        .replace(['`', '*'], "")
}

fn first_line(s: &str) -> String {
    s.lines()
        .map(bare)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

fn last_line(s: &str) -> String {
    s.lines()
        .rev()
        .map(bare)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
}

pub(crate) fn keep_end(s: &mut String, most: usize) {
    if s.len() > most * 2 {
        let mut from = s.len() - most;
        while !s.is_char_boundary(from) {
            from += 1;
        }
        s.replace_range(..from, "…");
    }
}

fn keep_start(s: &mut String, most: usize) {
    if s.len() > most {
        let mut to = most;
        while !s.is_char_boundary(to) {
            to -= 1;
        }
        s.truncate(to);
        s.push_str("\n… the rest is too long to show here");
    }
}
