//! Going back: how everything stood at a moment, and what returning to it would mean.

use crate::state::{Agent, AgentId, Crew, Job, JobId, State, What};
use rw_core::StepId;

/// The whole crew put back to one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Rewind {
    pub job: JobId,
    pub to: u64,
    /// Were done by then and stay as they are: nothing has to be paid for again.
    pub keep: Vec<AgentId>,
    /// Were at work, and go on from the step they had reached. None: from their beginning.
    pub back: Vec<(AgentId, Option<StepId>)>,
    /// Had not begun.
    pub undo: Vec<AgentId>,
}

impl Agent {
    pub fn state_at(&self, t: u64) -> State {
        let i = self.trace.partition_point(|s| s.0 <= t);
        i.checked_sub(1).map_or(State::Planned, |i| self.trace[i].1)
    }

    pub(crate) fn activity_at(&self, t: u64) -> String {
        match self.state_at(t) {
            State::Planned => String::new(),
            State::Asking => "waits for you".into(),
            State::Paused => "paused".into(),
            s if s.over() => self.activity(),
            _ => self.doing(t),
        }
    }
}

impl Crew {
    /// From the beginning of a job to its end, or to now.
    pub(crate) fn span(&self, job: &Job, now: u64) -> (u64, u64) {
        (job.began, job.ended.unwrap_or(now).max(job.began + 1000))
    }

    pub fn rewind(&self, job: JobId, to: u64) -> Rewind {
        let mut r = Rewind {
            job,
            to,
            keep: vec![],
            back: vec![],
            undo: vec![],
        };
        for a in self.of(job).filter(|a| a.began.is_some()) {
            match a.state_at(to) {
                s if s.over() => r.keep.push(a.id),
                State::Planned => r.undo.push(a.id),
                _ => {
                    let step = a
                        .steps
                        .iter()
                        .rev()
                        .filter(|s| s.at <= to)
                        .find_map(|s| s.step);
                    r.back.push((a.id, step));
                }
            }
        }
        r
    }

    /// The times in a job at which something happened, in order: beginnings, ends, steps, tools.
    pub(crate) fn moments(&self, job: JobId) -> Vec<u64> {
        let mut out: Vec<u64> = self
            .of(job)
            .flat_map(|a| {
                let tools = a
                    .entries
                    .iter()
                    .filter(|e| matches!(e.what, What::Tool(_)))
                    .map(|e| e.at);
                a.trace
                    .iter()
                    .map(|t| t.0)
                    .chain(a.steps.iter().map(|s| s.at))
                    .chain(tools)
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}
