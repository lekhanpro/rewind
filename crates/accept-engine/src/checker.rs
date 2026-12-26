//! Judges the stream of events. Keeps its own model of the tree, the runs, the races and the files.

use crate::{FileMap, MemFiles, shell};
use rw_core::*;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;

/// Is this a conversation real model APIs accept? `request` adds what they ask of a whole request.
pub fn check_conversation(messages: &[Message], request: bool) -> Result<(), String> {
    let mut ids = HashSet::new();
    let mut waiting: Vec<&str> = vec![];
    for (i, m) in messages.iter().enumerate() {
        match m {
            Message::Tool { call_id, .. } => match waiting.iter().position(|w| w == call_id) {
                Some(at) => drop(waiting.remove(at)),
                None => {
                    return Err(format!(
                        "message {i} is a result for {call_id}, which nothing waits for"
                    ));
                }
            },
            _ if !waiting.is_empty() => {
                return Err(format!(
                    "message {i} comes before the results of {waiting:?}"
                ));
            }
            Message::Files { files } => {
                let after = i.checked_sub(1).and_then(|i| messages.get(i));
                if !matches!(after, Some(Message::User { .. } | Message::Tool { .. })) {
                    return Err(format!("the files of message {i} belong to nothing"));
                }
                if files.is_empty() {
                    return Err(format!("message {i} has no files"));
                }
            }
            Message::User { text } => {
                if request && text.trim().is_empty() {
                    return Err(format!("message {i} is an empty user message"));
                }
            }
            Message::Assistant {
                text,
                calls,
                opaque,
            } => {
                if request && i == 0 {
                    return Err("starts with the assistant".into());
                }
                // With provider data it is up to the provider what an empty message means.
                if request && calls.is_empty() && text.trim().is_empty() && opaque.is_none() {
                    return Err(format!("message {i} is an empty assistant message"));
                }
                for c in calls {
                    if !ids.insert(&c.id) {
                        return Err(format!("call id {} is used twice", c.id));
                    }
                    waiting.push(&c.id);
                }
            }
        }
    }
    if !waiting.is_empty() {
        return Err(format!("ends without the results of {waiting:?}"));
    }
    if request
        && !matches!(
            messages.last(),
            Some(Message::User { .. } | Message::Tool { .. } | Message::Files { .. })
        )
    {
        return Err("does not end with the user or a tool result".into());
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub struct Run {
    pub from: StepId,
    pub race: Option<u32>,
    pub lane: u32,
    pub state: RunState,
    pub note: String,
    /// Where the conversation of this run is.
    pub last: StepId,
    pub text: String,
    /// Live tool calls, and their results once ended.
    calls: BTreeMap<String, Option<(bool, String)>>,
    explained: bool,
    /// The user's own command, a summary on request or a search, where no model takes turns.
    pub solo: bool,
    /// Said into it and not in the tree yet.
    steered: VecDeque<String>,
}

pub fn is_final(s: RunState) -> bool {
    matches!(
        s,
        RunState::Done { .. } | RunState::Failed | RunState::Cancelled
    )
}

#[derive(Clone, Debug)]
pub struct Ask {
    pub id: u32,
    pub run: RunId,
}

pub struct Checker {
    files: Arc<MemFiles>,
    pub tree: Tree,
    /// Files at each step, by replaying its tool calls.
    replay: Vec<FileMap>,
    pub runs: BTreeMap<RunId, Run>,
    /// Races that ended, with the winner.
    pub races: BTreeMap<u32, Option<StepId>>,
    pub asks: Vec<Ask>,
    ask_ids: HashSet<u32>,
    ready: bool,
    /// New user steps, and whether their run started.
    pub prompts: BTreeMap<StepId, bool>,
    /// Runs of the session that was opened.
    resumed: HashSet<RunId>,
    /// Errors that belong to no run, and answers to Diff, PlanApply, Apply and Unapply.
    pub replies: usize,
    /// Steps where the user sent a command that starts a run without a prompt.
    solos: Vec<StepId>,
    /// Steps that the user wants carried on without another word.
    blanks: Vec<StepId>,
    /// Checks that were reported, and searches that came to an end.
    pub checked: Vec<(StepId, String, bool)>,
    pub bisects: Vec<Option<StepId>>,
    /// Messages that wait for a run to end.
    pub queued: Vec<(RunId, String)>,
    pub errors: Vec<(Option<RunId>, String)>,
    log: VecDeque<String>,
    pub events: usize,
}

macro_rules! check {
    ($me:expr, $ok:expr, $($why:tt)*) => {
        if !$ok {
            $me.fail(&format!($($why)*));
        }
    };
}

impl Checker {
    pub fn new(files: Arc<MemFiles>) -> Self {
        Self {
            files,
            tree: Tree::default(),
            replay: vec![],
            runs: BTreeMap::new(),
            races: BTreeMap::new(),
            asks: vec![],
            ask_ids: HashSet::new(),
            ready: false,
            prompts: BTreeMap::new(),
            resumed: HashSet::new(),
            replies: 0,
            solos: vec![],
            blanks: vec![],
            checked: vec![],
            bisects: vec![],
            queued: vec![],
            errors: vec![],
            log: VecDeque::new(),
            events: 0,
        }
    }

    /// Told of every command before it is sent.
    pub fn sending(&mut self, c: &Command) {
        self.note(format!("-> {c:?}"));
        match c {
            Command::Shell { at, .. } | Command::Compact { at } | Command::Bisect { at, .. } => {
                self.solos.push(*at)
            }
            Command::Action { at, name, .. } if ["compact", "bisect"].contains(&name.as_str()) => {
                self.solos.push(*at)
            }
            _ => {}
        }
        if let Command::Prompt { at, text } = c
            && text.trim().is_empty()
        {
            self.blanks.push(*at);
        }
    }

    pub fn note(&mut self, line: String) {
        let mut line = line;
        if line.len() > 600 {
            line.truncate((0..=600).rev().find(|i| line.is_char_boundary(*i)).unwrap());
            line.push_str("...");
        }
        self.log.push_back(line);
        if self.log.len() > 60 {
            self.log.pop_front();
        }
    }

    #[track_caller]
    pub fn fail(&self, why: &str) -> ! {
        let log: Vec<_> = self.log.iter().map(String::as_str).collect();
        panic!(
            "{why}\n--- last commands and events ---\n{}\n--- {why}",
            log.join("\n")
        );
    }

    /// The live run, or a failure when it is unknown or already over.
    fn live(&mut self, run: RunId, what: &str) -> &mut Run {
        match self.runs.get(&run).map(|r| r.state) {
            None => self.fail(&format!("{what} for unknown run {run}")),
            Some(s) if is_final(s) => {
                self.fail(&format!("{what} for run {run} after it was {s:?}"))
            }
            _ => self.runs.get_mut(&run).unwrap(),
        }
    }

    pub fn on(&mut self, event: &Event) {
        self.events += 1;
        self.note(format!("<- {event:?}"));
        check!(
            self,
            self.ready != matches!(event, Event::Ready { .. }),
            "Ready must come first, and once"
        );
        match event {
            Event::Ready { tree, .. } => {
                self.ready = true;
                check!(self, !tree.steps.is_empty(), "the tree has no root");
                for s in &tree.steps {
                    self.step(s);
                    self.resumed.insert(s.run);
                }
            }
            Event::RunStarted {
                run,
                from,
                race,
                lane,
            } => {
                check!(
                    self,
                    !self.runs.contains_key(run),
                    "run {run} started twice"
                );
                check!(
                    self,
                    !self.resumed.contains(run),
                    "run id {run} was already used in the resumed session"
                );
                // An empty prompt starts a run on a step that still waits for the model, without a new user step.
                let last = self.tree.get(*from).and_then(|s| s.messages.last());
                let fresh = self.prompts.get(from) == Some(&false);
                let solo = self.solos.iter().position(|s| s == from && !fresh);
                // When both kinds were sent for one step, nobody can tell which this is.
                if let Some(i) = solo.filter(|_| !self.blanks.contains(from)) {
                    self.solos.remove(i);
                }
                check!(
                    self,
                    solo.is_some()
                        || matches!(
                            last,
                            Some(
                                Message::User { .. } | Message::Tool { .. } | Message::Files { .. }
                            )
                        ),
                    "run {run} starts from step {from}, which needs no reply: {last:?}"
                );
                if let Some(started) = self.prompts.get_mut(from) {
                    *started = true;
                }
                if let Some(r) = race {
                    check!(
                        self,
                        !self.races.contains_key(r),
                        "run {run} joins race {r} after its end"
                    );
                    check!(
                        self,
                        !self
                            .runs
                            .values()
                            .any(|o| o.race == *race && o.lane == *lane),
                        "lane {lane} of race {r} started twice"
                    );
                }
                let new = Run {
                    from: *from,
                    race: *race,
                    lane: *lane,
                    state: RunState::Thinking,
                    note: String::new(),
                    last: *from,
                    text: String::new(),
                    calls: BTreeMap::new(),
                    explained: false,
                    solo: solo.is_some(),
                    steered: VecDeque::new(),
                };
                self.runs.insert(*run, new);
            }
            Event::RunChanged { run, state, note } => {
                let r = self.live(*run, "RunChanged");
                r.state = *state;
                r.note = note.clone();
                let r = r.clone();
                match state {
                    RunState::Done { passed } => {
                        let last = self.tree.get(r.last);
                        check!(
                            self,
                            r.solo || last.is_some_and(|s| s.kind == StepKind::Model),
                            "run {run} is done without a reply"
                        );
                        check!(
                            self,
                            r.race.is_some() || passed.is_none(),
                            "run {run} is no race but passed is {passed:?}"
                        );
                    }
                    RunState::Failed => check!(
                        self,
                        r.explained || !note.is_empty(),
                        "run {run} failed without saying why"
                    ),
                    _ => {}
                }
                if is_final(*state) {
                    let open: Vec<_> = r
                        .calls
                        .iter()
                        .filter(|c| c.1.is_none())
                        .map(|c| c.0)
                        .collect();
                    check!(
                        self,
                        open.is_empty(),
                        "run {run} ended while tools {open:?} still look busy"
                    );
                    self.asks.retain(|a| a.run != *run);
                }
            }
            Event::Text { run, text } => self.live(*run, "Text").text.push_str(text),
            Event::Thinking { run, .. } => drop(self.live(*run, "Thinking")),
            Event::ToolStarted { run, call } => {
                let old = self
                    .live(*run, "ToolStarted")
                    .calls
                    .insert(call.id.clone(), None);
                check!(self, old.is_none(), "tool call {} started twice", call.id);
            }
            Event::ToolOutput { run, call_id, .. } => {
                let state = self.live(*run, "ToolOutput").calls.get(call_id).cloned();
                check!(
                    self,
                    state == Some(None),
                    "output of tool call {call_id}, which is not running: {state:?}"
                );
            }
            Event::ToolEnded {
                run,
                call_id,
                ok,
                output,
            } => {
                let old = self
                    .live(*run, "ToolEnded")
                    .calls
                    .insert(call_id.clone(), Some((*ok, output.clone())));
                check!(
                    self,
                    old == Some(None),
                    "tool call {call_id} ended but was not running: {old:?}"
                );
            }
            // The prompt's step comes first and its run then starts on top of it. A race shares one such step.
            Event::StepAdded { step }
                if step.kind == StepKind::User && self.runs.contains_key(&step.run) =>
            {
                let r = self.live(step.run, "StepAdded");
                let (last, solo) = (r.last, r.solo && step.layer.is_some());
                // What sends it back to work for a goal is said by the engine.
                let goal = matches!(&step.messages[0], Message::User { text } if text.starts_with("[Rewind: goal, "));
                let said = if solo || goal {
                    None
                } else {
                    r.steered.pop_front()
                };
                r.last = step.id;
                check!(
                    self,
                    step.parent == Some(last),
                    "step {} should follow step {last} of its run",
                    step.id
                );
                check!(
                    self,
                    solo || goal
                        || matches!(&step.messages[0], Message::User { text } if Some(text) == said.as_ref()),
                    "step {} should be {said:?}, which was said into its run",
                    step.id
                );
                check!(
                    self,
                    solo == step.layer.is_some(),
                    "step {} of the user has layer {:?}",
                    step.id,
                    step.layer
                );
                self.step(step);
            }
            Event::StepAdded { step } if step.kind == StepKind::User => {
                check!(
                    self,
                    !self.runs.contains_key(&step.run) && !self.resumed.contains(&step.run),
                    "step {} reuses run {}",
                    step.id,
                    step.run
                );
                check!(
                    self,
                    self.prompts.insert(step.id, false).is_none(),
                    "step {} came twice",
                    step.id
                );
                self.step(step);
            }
            Event::StepAdded { step } => {
                let r = self.live(step.run, "StepAdded").clone();
                check!(
                    self,
                    step.parent == Some(r.last),
                    "step {} should follow step {} of its run",
                    step.id,
                    r.last
                );
                self.step(step);
                if let Some(Message::Assistant { text, calls, .. }) = step.messages.first() {
                    // Blank text of a reply that came to nothing may stand before the one that took its place.
                    check!(
                        self,
                        *text == r.text
                            || (r.text.ends_with(text.as_str()) && text.trim() == r.text.trim()),
                        "step {} says {text:?} but the live text was {:?}",
                        step.id,
                        r.text
                    );
                    for (c, m) in calls.iter().zip(&step.messages[1..]) {
                        let Message::Tool { ok, output, .. } = m else {
                            unreachable!()
                        };
                        let live = r.calls.get(&c.id);
                        // A call skipped after a cancel never started.
                        check!(
                            self,
                            (live.is_none() && !ok) || live == Some(&Some((*ok, output.clone()))),
                            "call {} of step {} is {ok} {output:?} but the live one was {live:?}",
                            c.id,
                            step.id
                        );
                    }
                }
                let r = self.live(step.run, "StepAdded");
                r.last = step.id;
                r.text.clear();
                r.calls.clear();
            }
            Event::Ask { id, run, .. } => {
                self.live(*run, "Ask");
                check!(
                    self,
                    self.ask_ids.insert(*id),
                    "question id {id} used twice"
                );
                self.asks.push(Ask { id: *id, run: *run });
            }
            Event::RaceEnded { race, winner } => {
                check!(
                    self,
                    !self.races.contains_key(race),
                    "race {race} ended twice"
                );
                let lanes: Vec<_> = self
                    .runs
                    .values()
                    .filter(|r| r.race == Some(*race))
                    .cloned()
                    .collect();
                check!(self, !lanes.is_empty(), "unknown race {race} ended");
                check!(
                    self,
                    lanes.iter().all(|r| is_final(r.state)),
                    "race {race} ended before all of its lanes"
                );
                let good: Vec<_> = lanes
                    .iter()
                    .filter(|r| r.state == RunState::Done { passed: Some(true) })
                    .map(|r| r.last)
                    .collect();
                match winner {
                    Some(_) => check!(
                        self,
                        good.contains(&winner.unwrap()),
                        "race {race} was won by {winner:?}, but the lanes that passed end at {good:?}"
                    ),
                    None => check!(
                        self,
                        good.is_empty(),
                        "race {race} has no winner although {good:?} passed"
                    ),
                }
                self.races.insert(*race, *winner);
            }
            Event::Diff { step, .. }
            | Event::ApplyPlanned { step, .. }
            | Event::Applied { step, .. } => {
                self.replies += 1;
                check!(
                    self,
                    self.tree.get(*step).is_some(),
                    "answer about unknown step {step}"
                );
            }
            Event::Unapplied { .. } => self.replies += 1,
            Event::Todos { run, .. } => drop(self.live(*run, "Todos")),
            Event::Context { run, .. } => drop(self.live(*run, "Context")),
            Event::Compacted { run, before, after } => {
                self.live(*run, "Compacted");
                check!(
                    self,
                    after < before,
                    "compacting run {run} went from {before} to {after} tokens"
                );
            }
            Event::Error { run, text } => {
                check!(self, !text.trim().is_empty(), "an error without words");
                self.errors.push((*run, text.clone()));
                match run {
                    Some(r) => match self.runs.get_mut(r) {
                        Some(r) => r.explained = true,
                        None => self.fail(&format!("Error for unknown run {r}")),
                    },
                    None => self.replies += 1,
                }
            }
            Event::Queued { run, text, steered } => {
                if *steered {
                    self.live(*run, "Queued").steered.push_back(text.clone());
                } else {
                    self.live(*run, "Queued");
                    self.queued.push((*run, text.clone()));
                }
            }
            Event::Waiting { run, reason, .. } => {
                self.live(*run, "Waiting");
                check!(self, !reason.is_empty(), "run {run} waits without a reason");
            }
            Event::Checked {
                step,
                command,
                passed,
                note,
            } => {
                self.replies += 1;
                check!(
                    self,
                    self.tree.get(*step).is_some(),
                    "a check of unknown step {step}"
                );
                check!(
                    self,
                    *passed || !note.is_empty(),
                    "a check failed without saying why"
                );
                self.checked.push((*step, command.clone(), *passed));
            }
            Event::BisectEnded { from, step, note } => {
                let path = self.tree.path(*from);
                check!(
                    self,
                    step.is_none_or(|s| path.contains(&s)),
                    "{step:?} is not on the way to {from}"
                );
                check!(self, !note.is_empty(), "a search ended without a word");
                self.bisects.push(*step);
            }
            Event::ModelChanged { .. } | Event::Notice { .. } => self.replies += 1,
            Event::Actions { list } => {
                let names: HashSet<_> = list.iter().map(|a| &a.name).collect();
                check!(self, names.len() == list.len(), "an action is listed twice");
            }
            // Later parts of the contract, which this suite does not send commands for.
            _ => {}
        }
        self.fakes();
    }

    /// Reports what the fakes noticed.
    pub fn fakes(&self) {
        if let [first, ..] = &self.files.violations.take()[..] {
            self.fail(first);
        }
    }

    /// Checks one new step and adds it to the tree.
    fn step(&mut self, s: &Step) {
        let id = s.id;
        self.tree.steps.push(s.clone());
        check!(
            self,
            id as usize + 1 == self.tree.steps.len(),
            "step {id} is number {} in the tree",
            self.tree.steps.len() - 1
        );
        match (s.kind, s.parent) {
            (StepKind::Root, None) if id == ROOT => {}
            (StepKind::Root, _) | (_, None) => self.fail(&format!(
                "step {id} is {:?} with parent {:?}",
                s.kind, s.parent
            )),
            (_, Some(p)) => check!(self, p < id, "step {id} has parent {p}"),
        }
        check!(
            self,
            !s.title.contains('\n'),
            "the title of step {id} has several lines: {:?}",
            s.title
        );
        match (s.kind, &s.messages[..]) {
            (StepKind::Root, [])
            | (
                StepKind::User,
                [Message::User { .. }] | [Message::User { .. }, Message::Files { .. }],
            )
            | (StepKind::Model, [Message::Assistant { .. }, ..]) => {}
            (kind, m) => self.fail(&format!("step {id} is {kind:?} but holds {m:?}")),
        }
        // Valid alone, so valid on every path; the path also shows ids used twice.
        for m in [s.messages.clone(), self.tree.conversation(id)] {
            if let Err(e) = check_conversation(&m, false) {
                self.fail(&format!("the conversation at step {id} is broken: {e}"));
            }
        }
        check!(
            self,
            s.kind != StepKind::Root || (s.layer.is_none() && s.changes.is_empty()),
            "step {id} is {:?} but has files",
            s.kind
        );
        if let Some(l) = s.layer {
            let again = self.tree.steps[..id as usize]
                .iter()
                .find(|o| o.layer == Some(l));
            check!(
                self,
                again.is_none(),
                "step {id} shares layer {l} with step {}",
                again.unwrap().id
            );
        }

        let before = s
            .parent
            .map_or_else(|| self.files.base(), |p| self.replay[p as usize].clone());
        let actual = match self.tree.layers(id).last() {
            Some(l) => match self.files.committed_view(*l) {
                Some(v) => v,
                None => self.fail(&format!(
                    "step {id} points at layer {l}, which is not committed"
                )),
            },
            None => self.files.base(),
        };
        let possible = match (&s.messages[..], s.layer) {
            // The user's own command. How far it got is up to the user.
            ([Message::User { text }], Some(_)) => {
                let line = text.split_once("\n$ ").and_then(|t| t.1.split_once("\n\n"));
                let Some((line, _)) = line else {
                    self.fail(&format!("step {id} does not show its command: {text:?}"))
                };
                shell::states(&before, line)
            }
            _ => outcomes(&before, &s.messages),
        };
        check!(
            self,
            possible.contains(&actual),
            "the files at step {id} are\n{}\nbut its tool calls make\n{}",
            show(&actual),
            show(&possible[possible.len() - 1])
        );
        let changed: HashSet<_> = before
            .keys()
            .chain(actual.keys())
            .filter(|p| before.get(*p) != actual.get(*p))
            .cloned()
            .collect();
        let listed: HashSet<_> = s
            .changes
            .iter()
            .map(|c| c.path.to_string_lossy().into_owned())
            .collect();
        check!(
            self,
            changed == listed,
            "step {id} lists changes {listed:?} but changed {changed:?}"
        );
        self.replay.push(actual);
    }

    /// Everything that started has ended.
    pub fn idle(&self) -> bool {
        self.ready
            && self
                .runs
                .values()
                .all(|r| is_final(r.state) && r.race.is_none_or(|n| self.races.contains_key(&n)))
    }
}

fn show(files: &FileMap) -> String {
    files
        .iter()
        .map(|(p, d)| format!("  {p}: {:?}", String::from_utf8_lossy(d)))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Every state the files may be in after a reply and its tools. A call that worked did all it says; one that failed
/// may have stopped anywhere, since a command can be cancelled halfway.
fn outcomes(before: &FileMap, messages: &[Message]) -> Vec<FileMap> {
    let Some(Message::Assistant { calls, .. }) = messages.first() else {
        return vec![before.clone()];
    };
    let mut now = vec![before.clone()];
    for c in calls {
        let ok = messages
            .iter()
            .any(|m| matches!(m, Message::Tool { call_id, ok: true, .. } if *call_id == c.id));
        now = now
            .iter()
            .flat_map(|f| {
                let mut s = states(f, c);
                if ok { s.split_off(s.len() - 1) } else { s }
            })
            .collect();
        now.dedup();
    }
    now
}

fn states(files: &FileMap, call: &ToolCall) -> Vec<FileMap> {
    let arg = |k: &str| call.args[k].as_str().unwrap_or_default().to_string();
    let path = arg("path").trim_start_matches("./").to_string();
    let mut after = files.clone();
    match call.name.as_str() {
        "bash" => return shell::states(files, &arg("command")),
        "write" => drop(after.insert(path, arg("content").into_bytes())),
        "edit" => {
            let (old, new) = (arg("old"), arg("new"));
            let text = files
                .get(&path)
                .map(|d| String::from_utf8_lossy(d).into_owned())
                .unwrap_or_default();
            if !old.is_empty() && text.contains(&old) {
                let all = call.args["replace_all"] == true;
                after.insert(
                    path,
                    if all {
                        text.replace(&old, &new)
                    } else {
                        text.replacen(&old, &new, 1)
                    }
                    .into_bytes(),
                );
            }
        }
        _ => {}
    }
    vec![files.clone(), after]
}
