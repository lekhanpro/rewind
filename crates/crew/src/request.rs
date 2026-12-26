//! What the user wants done. The view never does it itself.

use crate::{
    state::{Agent, AgentId, Crew, Event, Job, JobId, Kind, State},
    time::Rewind,
};
use rw_core::{Command, StepId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Agent(AgentId),
    Job(JobId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Yes,
    No,
    /// One of the choices, from 0.
    Choice(usize),
    /// Those of them, in their order, where more than one is allowed.
    Several(Vec<usize>),
    Text(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Bound to one exact question.
    Answer {
        question: u64,
        reply: Reply,
    },
    /// To a working agent at its next turn. A finished one goes on with it from where it ended, on a branch of its own.
    /// It has to be the same one: its words and files must not go to another model or company without a question.
    Say {
        agent: AgentId,
        text: String,
    },
    /// Only asked for in workflows, like the next two and `Rewind`. Always a whole job: agents at work finish, no other
    /// begins.
    Pause(Target),
    /// Also for one that was stopped or cut off: those of its agents that are done are not asked again.
    Resume(Target),
    /// Start over with an agent at work. When the workflow is over: go on with it, asking again those that did not finish.
    Retry(AgentId),
    Stop(Target),
    /// This result and not the others.
    Keep(AgentId),
    /// Show the agent in the conversation, at this step or where it is now.
    Open {
        agent: AgentId,
        step: Option<StepId>,
    },
    /// All changes of the agent as one diff, to be answered with [`Event::Diff`].
    Diff(AgentId),
    /// Only when [`View::rewinds`](crate::View::rewinds) is on.
    Rewind(Rewind),
    /// The user has looked at how a job ended, or at an agent that broke off.
    Seen(Target),
    /// Back to the conversation.
    Close,
}

impl Request {
    /// What to send to the engine, where the engine alone can do it. None means the program around has to: `Keep`, `Open`,
    /// `Close`, `Rewind`, and whatever is about work that the engine did not announce.
    pub fn commands(&self, crew: &Crew) -> Option<Vec<Command>> {
        let run = |id: AgentId| crew.agent(id)?.run;
        let job = |t: &Target| match t {
            Target::Job(j) => crew.job(*j),
            Target::Agent(a) => crew.job(crew.agent(*a)?.job),
        };
        let go_on = |j: &Job| {
            let (id, at) = j.flow.clone()?;
            Some(vec![Command::ResumeWorkflow { at, id }])
        };
        Some(match self {
            Request::Answer { question, reply } => {
                let id = Crew::core_question(*question)?;
                if let Some(labels) = crew.core_choices(id) {
                    let said = match reply {
                        Reply::Yes => return None,
                        Reply::No => return Some(vec![Command::Answer { id, yes: false }]),
                        Reply::Choice(i) => vec![labels.get(*i)?.clone()],
                        Reply::Several(all) => {
                            let said = all.iter().map(|i| labels.get(*i).cloned());
                            said.collect::<Option<Vec<_>>>()?
                        }
                        Reply::Text(text) => vec![text.clone()],
                    };
                    return Some(vec![Command::Reply { id, said }]);
                }
                match reply {
                    Reply::Yes => vec![Command::Answer { id, yes: true }],
                    Reply::No => vec![Command::Answer { id, yes: false }],
                    // The engine only knows yes and no: refuse, and say why.
                    Reply::Text(text) => {
                        let run = run(crew.questions.iter().find(|q| q.id == *question)?.agent)?;
                        vec![
                            Command::Steer {
                                run,
                                text: text.clone(),
                            },
                            Command::Answer { id, yes: false },
                        ]
                    }
                    Reply::Choice(_) | Reply::Several(_) => return None,
                }
            }
            Request::Say { agent, text } => vec![Command::Steer {
                run: run(*agent)?,
                text: text.clone(),
            }],
            Request::Pause(t) => {
                let flow = crew.flow_number(job(t)?.id)?;
                let paused = true;
                vec![Command::PauseWorkflow { flow, paused }]
            }
            Request::Resume(t) if job(t)?.can_go_on() => go_on(job(t)?)?,
            Request::Resume(t) => {
                let flow = crew.flow_number(job(t)?.id)?;
                let paused = false;
                vec![Command::PauseWorkflow { flow, paused }]
            }
            Request::Retry(a) if job(&Target::Agent(*a))?.state.over() => {
                go_on(job(&Target::Agent(*a))?)?
            }
            Request::Retry(a) => {
                let (flow, agent) = crew.agent_number(*a)?;
                vec![Command::RetryAgent { flow, agent }]
            }
            Request::Stop(Target::Agent(a)) => {
                // What it does about a comment is no part of the workflow.
                let part = |a: &Agent| {
                    !a.aside
                        && crew
                            .job(a.job)
                            .is_some_and(|j| j.kind == Kind::Workflow && !j.state.over())
                };
                if part(crew.agent(*a)?) {
                    let (flow, agent) = crew.agent_number(*a)?;
                    vec![Command::StopAgent { flow, agent }]
                } else {
                    vec![Command::Cancel { run: run(*a)? }]
                }
            }
            Request::Stop(Target::Job(j)) if crew.job(*j)?.kind == Kind::Workflow => {
                let flow = crew.flow_number(*j)?;
                vec![Command::StopWorkflow { flow }]
            }
            Request::Stop(Target::Job(j)) => {
                let on = crew.of(*j).filter(|a| a.state.active());
                on.filter_map(|a| a.run)
                    .map(|run| Command::Cancel { run })
                    .collect()
            }
            Request::Diff(a) => vec![Command::Diff {
                step: crew.agent(*a)?.last_step()?,
                whole: true,
            }],
            Request::Seen(_) => vec![],
            _ => return None,
        })
    }
}

impl Crew {
    /// Call it once a request is on its way, so that the view shows it at once.
    pub fn sent(&mut self, at: u64, request: &Request) {
        match request {
            Request::Answer { question, .. } => self.apply(at, Event::Answered { id: *question }),
            Request::Say { agent, text } => {
                if self.agent(*agent).is_some_and(|a| a.state.over()) {
                    self.core.told.push(*agent);
                }
                self.apply(
                    at,
                    Event::Told {
                        agent: *agent,
                        text: text.clone(),
                    },
                );
                self.apply(at, Event::SeenAgent { agent: *agent });
            }
            Request::Keep(agent) => self.apply(at, Event::Kept { agent: *agent }),
            // It asks first, and says when it goes on.
            Request::Retry(agent)
                if self
                    .agent(*agent)
                    .and_then(|a| self.job(a.job))
                    .is_some_and(|j| j.state.over()) => {}
            Request::Resume(Target::Job(job)) if self.job(*job).is_some_and(|j| j.state.over()) => {
                self.apply(at, Event::Seen { job: *job })
            }
            Request::Retry(agent) => {
                self.apply(
                    at,
                    Event::State {
                        agent: *agent,
                        state: State::Thinking,
                        note: "starts again".into(),
                    },
                );
            }
            Request::Seen(Target::Job(job)) => self.apply(at, Event::Seen { job: *job }),
            Request::Seen(Target::Agent(agent)) => {
                self.apply(at, Event::SeenAgent { agent: *agent })
            }
            _ => {}
        }
    }
}
