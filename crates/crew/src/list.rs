//! The rows of the tree: jobs, phases, agents. In a big phase what is done and what is still to come takes one line
//! each, so that sixty agents are as easy to read as six.

use crate::{
    state::{Agent, AgentId, Crew, Job, JobId, State},
    view::View,
};

/// A phase with more agents than this folds.
const BIG: usize = 8;
/// So long an agent that is done stays in its place before it joins the others.
const LINGER: u64 = 4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    Job(JobId),
    Phase(JobId, usize),
    Agent(AgentId),
    /// The agents of a phase that are done, as one line. The phase is `usize::MAX` for those without one.
    Done(JobId, usize),
    Planned(JobId, usize),
    /// Jobs that ended and were looked at.
    Earlier,
}

impl Key {
    pub fn exists(self, crew: &Crew) -> bool {
        match self {
            Key::Job(j) | Key::Phase(j, _) | Key::Done(j, _) | Key::Planned(j, _) => {
                crew.job(j).is_some()
            }
            Key::Agent(a) => crew.agent(a).is_some(),
            Key::Earlier => true,
        }
    }
}

pub(crate) enum Row<'a> {
    Gap,
    /// The title of a job. It only has a row of its own when there are several.
    Job(&'a Job, bool),
    Phase {
        job: &'a Job,
        index: usize,
        agents: Vec<&'a Agent>,
        folds: bool,
    },
    Agent(&'a Agent, u16),
    Fold {
        key: Key,
        agents: Vec<&'a Agent>,
        open: bool,
    },
    Earlier(usize, bool),
}

impl Row<'_> {
    pub fn key(&self) -> Option<Key> {
        Some(match self {
            Row::Gap => return None,
            Row::Job(j, _) => Key::Job(j.id),
            Row::Phase { job, index, .. } => Key::Phase(job.id, *index),
            Row::Agent(a, _) => Key::Agent(a.id),
            Row::Fold { key, .. } => *key,
            Row::Earlier(..) => Key::Earlier,
        })
    }
    /// Takes up a line of the list.
    pub fn shown(&self) -> bool {
        !matches!(self, Row::Job(_, false))
    }
}

pub(crate) fn matches(a: &Agent, find: &str) -> bool {
    let state = match a.state {
        State::Planned => "to come planned",
        State::Thinking | State::Working => "working",
        State::Asking => "asks waiting",
        State::Paused => "paused",
        State::Done | State::Passed => "done passed",
        State::Failed => "failed",
        State::Stopped => "stopped",
    };
    let hay = format!("{} {} {state}", a.title, a.who).to_lowercase();
    find.to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

pub(crate) fn rows<'a>(crew: &'a Crew, view: &View, now: u64) -> Vec<Row<'a>> {
    let mut out = vec![];
    let past = |j: &&Job| crew.past(j);
    let mut current: Vec<&Job> = crew.jobs.iter().filter(|j| !past(j)).collect();
    let mut earlier: Vec<&Job> = crew.jobs.iter().filter(past).collect();
    // There is always something to look at.
    if current.is_empty() {
        current.extend(earlier.pop());
    }
    let open = view.folds.get(&Key::Earlier).copied().unwrap_or(false);
    let several = current.len() > 1 || open && !earlier.is_empty();
    let find = view.find.as_deref().filter(|f| !f.trim().is_empty());
    let add = |out: &mut Vec<Row<'a>>, job: &'a Job| {
        if several && out.iter().any(Row::shown) {
            out.push(Row::Gap);
        }
        out.push(Row::Job(job, several));
        // By phase, in one pass.
        let mut groups: Vec<(usize, Vec<&Agent>)> = vec![(usize::MAX, vec![])];
        groups.extend((0..job.phases.len()).map(|i| (i, vec![])));
        for a in crew
            .of(job.id)
            .filter(|a| find.is_none_or(|f| matches(a, f)))
        {
            groups[a.phase.map_or(0, |p| p + 1)].1.push(a);
        }
        // Helpers stay below their lead for as long as they can all be seen.
        let team = groups
            .iter()
            .any(|g| g.1.iter().any(|a| !a.lead.is_empty()));
        let crowd = groups.iter().map(|g| g.1.len()).sum::<usize>() > 2 * BIG;
        for (index, agents) in groups {
            if agents.is_empty() && (index == usize::MAX || find.is_some()) {
                continue;
            }
            let big = if team { 3 * BIG } else { BIG };
            let folds =
                (agents.len() > big || crowd && !team && agents.len() > 3) && find.is_none();
            if index != usize::MAX {
                if out.last().is_some_and(|r| r.shown()) {
                    out.push(Row::Gap);
                }
                out.push(Row::Phase {
                    job,
                    index,
                    agents: agents.clone(),
                    folds,
                });
                if view
                    .folds
                    .get(&Key::Phase(job.id, index))
                    .copied()
                    .unwrap_or(false)
                {
                    continue;
                }
            }
            group(out, view, job, index, &agents, folds, now);
        }
    };
    for j in current {
        add(&mut out, j);
    }
    if !earlier.is_empty() && find.is_none() {
        out.push(Row::Gap);
        out.push(Row::Earlier(earlier.len(), open));
        if open {
            for j in earlier.into_iter().rev() {
                add(&mut out, j);
            }
        }
    }
    out
}

fn group<'a>(
    out: &mut Vec<Row<'a>>,
    view: &View,
    job: &Job,
    index: usize,
    agents: &[&'a Agent],
    folds: bool,
    now: u64,
) {
    let is_open = |k: Key| view.folds.get(&k).copied().unwrap_or(false);
    let (done, planned) = (Key::Done(job.id, index), Key::Planned(job.id, index));
    let hidden = |a: &Agent| -> Option<Key> {
        if !folds || view.chosen == Some(Key::Agent(a.id)) {
            return None;
        }
        // Going through time everything keeps its place.
        match a.state {
            State::Planned => Some(planned),
            s if s.good()
                && !a.news
                && a.ended
                    .is_none_or(|e| now >= e + LINGER || view.time.is_some()) =>
            {
                Some(done)
            }
            _ => None,
        }
    };
    let here = |id: AgentId| agents.iter().any(|a| a.id == id);
    // Children stand below the agent that called them.
    fn walk<'a>(
        out: &mut Vec<Row<'a>>,
        agents: &[&'a Agent],
        a: &'a Agent,
        depth: u16,
        skip: &dyn Fn(&Agent) -> bool,
    ) {
        if !skip(a) {
            out.push(Row::Agent(a, depth));
        }
        if depth < 6 {
            for c in agents
                .iter()
                .filter(|c| c.parent == Some(a.id) && c.id != a.id)
            {
                walk(out, agents, c, depth + 1, skip);
            }
        }
    }
    let any_children = agents.iter().any(|a| a.parent.is_some());
    for a in agents
        .iter()
        .filter(|a| !any_children || a.parent.is_none_or(|p| !here(p)))
    {
        if any_children {
            walk(out, agents, a, 0, &|a| hidden(a).is_some());
        } else if hidden(a).is_none() {
            out.push(Row::Agent(a, 0));
        }
    }
    for key in [done, planned] {
        let list: Vec<&Agent> = agents
            .iter()
            .copied()
            .filter(|a| hidden(a) == Some(key))
            .collect();
        if !list.is_empty() {
            let open = is_open(key);
            out.push(Row::Fold {
                key,
                agents: list.clone(),
                open,
            });
            if open {
                out.extend(list.into_iter().map(|a| Row::Agent(a, 1)));
            }
        }
    }
}
