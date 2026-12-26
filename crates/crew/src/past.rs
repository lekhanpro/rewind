//! What the crew did before the program was closed. The session keeps the steps; the lines written here say whose they
//! are, and how everything went.

use crate::state::{Agent, AgentId, Crew, Event, MOST_OUTPUT, State, What, keep_end};
use rw_core::{Message, Step, Tree};

impl Crew {
    /// Brings back everything that [`Crew::unsaved`] wrote in earlier times. `tree` is the session. Call it once, before
    /// any event and also for a new session with nothing saved: only then there is something for `unsaved` to say. What
    /// was still at work when the program ended is shown as cut off.
    pub fn recall(&mut self, saved: &str, tree: &Tree) {
        let mut last = 0;
        for line in saved.lines() {
            // A crash can cut off a line. The others still count.
            let Ok((at, event)) = serde_json::from_str(line) else {
                continue;
            };
            last = at;
            match event {
                Event::Step { agent, step, .. } => {
                    if let Some(step) = step.and_then(|s| tree.get(s)) {
                        self.with(agent, |a| a.remember(at, step));
                    }
                }
                event => self.act(at, event),
            }
        }
        for agent in self.agents.iter().map(|a| a.id).collect::<Vec<_>>() {
            self.share(agent);
        }
        // A run that left no step has a number that may be given again.
        let most = tree.steps.iter().map(|s| s.run).max().unwrap_or(0);
        self.by_run.retain(|run, _| *run <= most);
        let whole = saved.is_empty() || saved.ends_with('\n');
        self.record = Some(if whole { "" } else { "\n" }.into());
        let on = |s: State| s.active() || s == State::Paused;
        if self.jobs.iter().any(|j| !j.state.over()) || self.agents.iter().any(|a| on(a.state)) {
            self.apply(last, Event::CutOff);
        }
    }

    /// What to add to the file of the crew, which lies beside the session: whole lines, or nothing.
    pub fn unsaved(&mut self) -> String {
        self.record.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Words, tools and files are in the session already, and questions end with the program.
    pub(crate) fn note_down(&mut self, at: u64, event: &Event) {
        if self.record.is_none() {
            return;
        }
        let known = |a: &AgentId| self.agent(*a);
        let line = match event {
            Event::Said { .. }
            | Event::Thought { .. }
            | Event::Tool { .. }
            | Event::Output { .. }
            | Event::ToolDone { .. }
            | Event::Diff { .. }
            | Event::Question { .. }
            | Event::Answered { .. }
            | Event::Step { step: None, .. } => return,
            Event::Spent { usage, dollars, .. }
                if *usage == Default::default() && dollars.is_none() =>
            {
                return;
            }
            Event::State { agent, state, note }
                if known(agent).is_none_or(|a| a.state == *state && a.note == *note) =>
            {
                return;
            }
            Event::Step { agent, step, .. } => {
                let (agent, step, changes) = (*agent, *step, vec![]);
                let step = Event::Step {
                    agent,
                    step,
                    changes,
                };
                serde_json::to_string(&(at, step))
            }
            event => serde_json::to_string(&(at, event)),
        };
        if let (Ok(line), Some(record)) = (line, &mut self.record) {
            record.push_str(&line);
            record.push('\n');
        }
    }
}

impl Agent {
    /// A step of the session, as if it happened now. When exactly each tool ran is not known any more.
    fn remember(&mut self, at: u64, step: &Step) {
        let before = self.entries.last().map_or(0, |e| e.at);
        let began = at.saturating_sub(step.took_ms).max(before).min(at);
        for m in &step.messages {
            match m {
                Message::Assistant { text, calls, .. } => {
                    let text = crate::text::clean(text);
                    if !text.trim().is_empty() {
                        self.push(began, What::Said(text));
                    }
                    for call in calls {
                        let mut tool = crate::words::tool(call);
                        (tool.ok, tool.ended) = (Some(false), Some(at));
                        self.push(began, What::Tool(tool));
                    }
                }
                Message::Tool {
                    call_id,
                    output,
                    ok,
                } => {
                    if let Some(t) = self.tool(call_id) {
                        (t.ok, t.output) = (Some(*ok), crate::text::clean(output));
                        keep_end(&mut t.output, MOST_OUTPUT);
                    }
                }
                _ => {}
            }
        }
        self.step(at, Some(step.id), &step.changes);
    }
}
