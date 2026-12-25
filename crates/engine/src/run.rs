//! One run: the model and its tools taking turns until the model has nothing left to do. And races, which are
//! several runs from the same step.

use crate::compact::{self, Note, Part};
use crate::session::NewStep;
use crate::text::{cut_middle, last_lines, one_line};
use crate::tools::{self, CANCEL_GRACE, CANCELLED, Cx, Tool, pump};
use crate::{Engine, ExtraTools, context, lock, title};
use anyhow::{Context, anyhow};
use futures::FutureExt;
use rw_core::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

/// Live output shown per tool call. The result still has the end of anything longer.
const MAX_LIVE: usize = 256_000;
const MAX_RESULT: usize = 48_000;
const STUCK_AFTER: u32 = 3;

pub struct Run {
    engine: Arc<Engine>,
    id: RunId,
    lane: u32,
    cancel: CancellationToken,
    tip: StepId,
    /// Built on the first turn and kept, so the provider's cache stays valid for the whole run.
    system: Option<String>,
    /// Kept for the same reason.
    tools: Vec<ToolSpec>,
    /// Only look around and answer with a plan.
    plan: bool,
    /// Takes the place of the older steps in the request.
    note: Option<Note>,
    /// How many old tool outputs after the note are shortened.
    shortened: usize,
    /// Used by summaries and not yet counted in a step.
    spent: Usage,
    /// Text of a reply that is not in the tree yet.
    unsaved: String,
    /// Files the tools of this step wrote.
    written: Vec<String>,
    /// Told to the model after the results of a step: files that will not reach the user.
    skipped: Vec<(StepId, PathBuf, String)>,
    /// Approvals the user did not give. Not asked again in this run.
    refused: HashSet<String>,
    last_failure: Option<(String, Value)>,
    failures: u32,
}

enum End {
    /// With a note for the user, usually empty.
    Done(String),
    Cancelled,
}

struct Checked {
    passed: bool,
    /// For the user, when it failed.
    note: String,
    output: String,
}

/// The parts of a step before it is added to the tree.
struct Draft {
    title: String,
    messages: Vec<Message>,
    usage: Usage,
    touched: bool,
    end: Option<End>,
}

struct Lane {
    tip: StepId,
    /// Set when it passed the check.
    changed_lines: Option<u64>,
    took_ms: u128,
    lane: u32,
}

/// Runs everything started by one command, and picks the winner if it was a race.
pub async fn drive(engine: Arc<Engine>, runs: Vec<Run>, race: Option<u32>, check: Option<String>) {
    let mut lanes = JoinSet::new();
    for run in runs {
        let check = check.clone();
        lanes.spawn(run.finish(check));
    }
    let mut passed = vec![];
    while let Some(lane) = lanes.join_next().await {
        passed.extend(lane.ok().filter(|l| l.changed_lines.is_some()));
    }
    if let Some(race) = race {
        let winner = passed
            .iter()
            .min_by_key(|l| (l.changed_lines, l.took_ms, l.lane))
            .map(|l| l.tip);
        engine.emit(Event::RaceEnded { race, winner });
    }
}

impl Run {
    pub fn new(
        engine: Arc<Engine>,
        id: RunId,
        lane: u32,
        cancel: CancellationToken,
        tip: StepId,
    ) -> Self {
        Self {
            engine,
            id,
            lane,
            cancel,
            tip,
            system: None,
            tools: vec![],
            plan: false,
            note: None,
            shortened: 0,
            spent: Usage::default(),
            unsaved: String::new(),
            written: vec![],
            skipped: vec![],
            refused: HashSet::new(),
            last_failure: None,
            failures: 0,
        }
    }

    fn state(&self, state: RunState, note: impl Into<String>) {
        self.engine.emit(Event::RunChanged {
            run: self.id,
            state,
            note: note.into(),
        });
    }

    async fn finish(mut self, check: Option<String>) -> Lane {
        let started = Instant::now();
        // A panic in one run must still end it for the interface and for its race.
        let end = AssertUnwindSafe(self.turns()).catch_unwind().await;
        let end = end.unwrap_or_else(|_| Err(anyhow!("internal error: the run crashed")));
        if !matches!(end, Ok(End::Done(_))) {
            self.keep_unsaved();
        }
        let mut lane = Lane {
            tip: self.tip,
            changed_lines: None,
            took_ms: started.elapsed().as_millis(),
            lane: self.lane,
        };
        let (state, note) = match (end, check) {
            (Ok(End::Done(note)), None) => (RunState::Done { passed: None }, note),
            (Ok(End::Done(_)), Some(check)) => {
                self.state(RunState::Checking, one_line(&check, 80));
                let checked = self.show_check(check).await;
                if self.cancel.is_cancelled() {
                    (RunState::Cancelled, String::new())
                } else {
                    if checked.passed {
                        lane.changed_lines = Some(self.changed_lines().await);
                    }
                    let passed = Some(checked.passed);
                    (RunState::Done { passed }, checked.note)
                }
            }
            (Ok(End::Cancelled), _) => (RunState::Cancelled, String::new()),
            (Err(e), _) => {
                let text = format!("{e:#}");
                self.engine.error(Some(self.id), &text);
                (RunState::Failed, one_line(&text, 200))
            }
        };
        lock(&self.engine.runs).remove(&self.id);
        self.state(state, note);
        let file = lock(&self.engine.session).handle();
        if let Some(file) = file {
            let _ = tokio::task::spawn_blocking(move || file.sync_data()).await;
        }
        lane
    }

    /// Text the user has seen of a reply that broke off becomes a step of its own instead of getting lost.
    fn keep_unsaved(&mut self) {
        let text = std::mem::take(&mut self.unsaved);
        if text.trim().is_empty() {
            return;
        }
        let added = self.engine.add_step(NewStep {
            parent: self.tip,
            run: self.id,
            kind: StepKind::Model,
            title: format!("Cut off: {}", title::of_reply(&text, &[])),
            messages: vec![Message::Assistant {
                text,
                calls: vec![],
                opaque: Some(context::cut_off()),
            }],
            layer: None,
            changes: vec![],
            usage: std::mem::take(&mut self.spent),
            took_ms: 0,
        });
        match added {
            Ok(id) => self.tip = id,
            Err(e) => {
                let text = format!("cannot keep the unfinished reply: {e:#}");
                self.engine.error(Some(self.id), text);
            }
        }
    }

    async fn turns(&mut self) -> anyhow::Result<End> {
        for _ in 0..self.engine.opts.max_turns {
            if self.cancel.is_cancelled() {
                return Ok(End::Cancelled);
            }
            self.state(RunState::Thinking, "");
            if let Some(end) = self.turn().await? {
                return Ok(end);
            }
        }
        anyhow::bail!(
            "Stopped after {} turns, the limit for one run. The work so far is kept; prompt again from the last step to \
             go on.",
            self.engine.opts.max_turns
        )
    }

    /// One model reply and its tool calls, saved as one step.
    async fn turn(&mut self) -> anyhow::Result<Option<End>> {
        let started = Instant::now();
        let engine = self.engine.clone();
        let (layer, parents, parts) = {
            let mut session = lock(&engine.session);
            let layer = session.take_layer()?;
            let tree = &session.tree;
            (layer, tree.layers(self.tip), self.parts(tree))
        };
        engine
            .files
            .begin(layer, &parents)
            .await
            .context("cannot open a layer for this step")?;
        let draft = match self.work(layer, parts).await {
            Ok(Some(draft)) => draft,
            other => {
                self.abandon(layer).await;
                return other.map(|_| Some(End::Cancelled));
            }
        };
        let (layer, changes) = if draft.touched {
            match engine.files.commit(layer).await {
                Ok(changes) => (Some(layer), changes),
                Err(e) => {
                    self.abandon(layer).await;
                    return Err(e.context("cannot save the file changes of this step"));
                }
            }
        } else {
            self.abandon(layer).await;
            (None, vec![])
        };
        let skipped = match layer {
            Some(layer) => self.skipped(layer, &changes).await,
            None => vec![],
        };
        let mut usage = draft.usage;
        usage += std::mem::take(&mut self.spent);
        self.tip = engine.add_step(NewStep {
            parent: self.tip,
            run: self.id,
            kind: StepKind::Model,
            title: draft.title,
            messages: draft.messages,
            layer,
            changes,
            usage,
            took_ms: started.elapsed().as_millis() as u64,
        })?;
        self.unsaved.clear();
        let told = skipped.into_iter().map(|(path, why)| (self.tip, path, why));
        self.skipped.extend(told);
        Ok(draft.end)
    }

    /// The conversation so far, step by step, in the words the model gets.
    fn parts(&self, tree: &Tree) -> Vec<Part> {
        let path = tree.path(self.tip);
        let steps = path.into_iter().filter_map(|id| tree.get(id));
        let mut parts: Vec<Part> = steps
            .map(|s| Part {
                step: s.id,
                messages: s.messages.iter().cloned().map(context::for_model).collect(),
                changed: s
                    .changes
                    .iter()
                    .map(|c| c.path.display().to_string())
                    .collect(),
            })
            .collect();
        for (step, path, why) in &self.skipped {
            let part = parts.iter_mut().find(|p| p.step == *step);
            if let Some(Message::Tool { output, .. }) = part.and_then(|p| p.messages.last_mut()) {
                output.push_str(&format!(
                    "\n[Note: {} is {why}. You can use it here, but it is not listed as a change and will not be copied to \
                     the user's folder. Tell the user if they need it.]",
                    path.display()
                ));
            }
        }
        parts
    }

    /// Files written in this step that applying leaves out, each only once in a run. Looked up only when something
    /// written is missing from the changes, which is rare.
    async fn skipped(&self, layer: LayerId, changes: &[Change]) -> Vec<(PathBuf, String)> {
        let mut missing: Vec<&Path> = self.written.iter().map(Path::new).collect();
        missing.retain(|p| {
            !changes.iter().any(|c| c.path == *p)
                && !self.skipped.iter().any(|(_, old, _)| old == p)
        });
        missing.sort();
        missing.dedup();
        if missing.is_empty() {
            return vec![];
        }
        let Ok(plan) = self.engine.files.plan_apply(layer).await else {
            return vec![];
        };
        let why = |path: &Path| plan.skipped.iter().find(|(p, _)| path.starts_with(p));
        let found = missing
            .iter()
            .filter_map(|p| Some((p.to_path_buf(), why(p)?.1.clone())));
        found.collect()
    }

    async fn abandon(&self, layer: LayerId) {
        if let Err(e) = self.engine.files.abandon(layer).await {
            self.engine
                .error(Some(self.id), format!("cannot discard a layer: {e:#}"));
        }
    }

    /// None when cancelled before the reply was complete, so there is nothing worth keeping.
    async fn work(&mut self, layer: LayerId, parts: Vec<Part>) -> anyhow::Result<Option<Draft>> {
        self.unsaved.clear();
        self.written.clear();
        let Some(mut reply) = self.ask_model(layer, parts).await? else {
            return Ok(None);
        };
        fix_ids(&mut reply.calls, layer);
        let title = title::of_reply(&reply.text, &reply.calls);
        let mut draft = Draft {
            title,
            messages: vec![],
            usage: reply.usage,
            touched: false,
            end: None,
        };
        if reply.calls.is_empty() {
            draft.end = Some(End::Done(if reply.truncated {
                "The reply hit the output limit and may be cut off. Ask it to continue.".into()
            } else if reply.text.trim().is_empty() {
                "The model sent an empty reply.".into()
            } else {
                String::new()
            }));
        }
        draft.messages.push(Message::Assistant {
            text: reply.text,
            calls: reply.calls.clone(),
            opaque: reply.opaque,
        });
        if !reply.calls.is_empty() {
            self.state(RunState::Working, "");
        }
        for call in reply.calls {
            let (ok, output) = if self.cancel.is_cancelled() {
                (false, CANCELLED.to_string())
            } else {
                self.call(layer, &call, reply.truncated, &mut draft.touched)
                    .await
            };
            draft.messages.push(Message::Tool {
                call_id: call.id,
                output,
                ok,
            });
        }
        if draft.end.is_none() && self.cancel.is_cancelled() {
            draft.end = Some(End::Cancelled);
        }
        Ok(Some(draft))
    }

    /// Settles what stays the same for the whole run.
    async fn prepare(&mut self, layer: LayerId, parts: &[Part]) -> String {
        let engine = self.engine.clone();
        let agents = engine.files.read(layer, "AGENTS.md").await;
        let agents = agents.unwrap_or_else(|e| {
            engine.error(Some(self.id), format!("AGENTS.md was ignored: {e:#}"));
            None
        });
        let agents = agents.map(|b| String::from_utf8_lossy(&b).into_owned());
        let opts = &engine.opts;
        let mut system =
            context::system_prompt(&opts.project, agents.as_deref(), &opts.extra_instructions);
        self.tools = tools::specs();
        self.plan = {
            // The latest thing the user said, as they typed it.
            let session = lock(&engine.session);
            let steps = parts.iter().rev().filter_map(|p| session.tree.get(p.step));
            let mut said = steps.flat_map(|s| &s.messages).filter_map(|m| match m {
                Message::User { text } => Some(context::wants_plan(text)),
                _ => None,
            });
            said.next().unwrap_or(false)
        };
        if self.plan {
            self.tools.retain(|t| tools::only_looks(&t.name));
            system.push_str(context::PLAN_MODE);
        } else if let Some(extra) = &opts.extra_tools {
            let mut names: HashSet<_> = self.tools.iter().map(|t| t.name.clone()).collect();
            let specs = extra.specs().into_iter();
            self.tools
                .extend(specs.filter(|t| names.insert(t.name.clone())));
            let about = extra.about();
            if !about.trim().is_empty() {
                system.push_str(&format!("\n\n# Additional tools\n\n{}", about.trim()));
            }
        }
        system
    }

    async fn ask_model(
        &mut self,
        layer: LayerId,
        parts: Vec<Part>,
    ) -> anyhow::Result<Option<Reply>> {
        let system = match &self.system {
            Some(s) => s.clone(),
            None => {
                let s = self.prepare(layer, &parts).await;
                self.system.insert(s).clone()
            }
        };
        let tools = self.tools.clone();
        let schemas = tools
            .iter()
            .map(|t| t.description.len() + t.schema.to_string().len());
        let fixed = context::estimate(system.len() + schemas.sum::<usize>());
        let Some(messages) = self.fitting(&parts, fixed).await else {
            return Ok(None);
        };
        let request = Request {
            system,
            messages,
            tools,
            lane: self.lane,
        };
        let (tx, rx) = mpsc::channel(64);
        let run = self.id;
        let reply = self.engine.model.reply(request, tx, self.cancel.clone());
        let reply = pump(reply, rx, |delta| {
            self.engine.emit(match delta {
                Delta::Text(text) => {
                    self.unsaved.push_str(&text);
                    Event::Text { run, text }
                }
                Delta::Thinking(text) => Event::Thinking { run, text },
            })
        });
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Ok(None),
            reply = reply => reply.map(Some),
        }
    }

    /// The conversation made to fit: first old outputs are shortened, then older steps give way to a summary. None
    /// when cancelled.
    async fn fitting(&mut self, parts: &[Part], fixed: usize) -> Option<Vec<Message>> {
        let engine = self.engine.clone();
        let limit = engine.opts.context_tokens;
        let budget = limit.saturating_sub(fixed) / 4;
        // Each round moves the note forward, so this ends.
        loop {
            let mut messages = context::build(parts, self.note.as_ref());
            if !context::shorten(&mut messages, fixed, limit, &mut self.shortened) {
                return Some(messages);
            }
            let from = compact::after(parts, self.note.as_ref());
            let last = parts.len().saturating_sub(1);
            let known = {
                let notes = lock(&engine.notes);
                let old = parts.get(from..last).unwrap_or_default().iter().rev();
                let mut old = old.filter_map(|p| Some((p.step, notes.get(&p.step)?.get()?)));
                old.next().map(|(step, text)| Note {
                    step,
                    text: text.clone(),
                })
            };
            let note = match (known, compact::cut(parts, from, budget, limit)) {
                (Some(note), _) => note,
                (None, Some(cut)) => self.summarise(parts, from, cut).await?,
                (None, None) => {
                    context::squeeze(&mut messages, fixed, limit);
                    return Some(messages);
                }
            };
            (self.note, self.shortened) = (Some(note), 0);
        }
    }

    /// Replaces `parts[from..=cut]` and the note before them. None when cancelled.
    async fn summarise(&mut self, parts: &[Part], from: usize, cut: usize) -> Option<Note> {
        self.state(RunState::Thinking, "Summarising older steps to make room");
        let engine = self.engine.clone();
        let (step, old) = (parts[cut].step, &parts[from..=cut]);
        // At three bytes per token: the old steps fill most of one request, the note an eighth.
        let limit = engine.opts.context_tokens;
        let max = limit * 3 / 8;
        let cell = lock(&engine.notes).entry(step).or_default().clone();
        let mut spent = Usage::default();
        let write = cell.get_or_try_init(async || {
            let text = compact::transcript(self.note.as_ref(), old, limit * 2);
            let request = Request {
                system: compact::SYSTEM.into(),
                messages: vec![Message::User {
                    text: format!("{text}\n\nWrite the handover note for the conversation above."),
                }],
                tools: vec![],
                lane: self.lane,
            };
            let (tx, rx) = mpsc::channel(64);
            let reply = engine.model.reply(request, tx, self.cancel.clone());
            let reply = pump(reply, rx, |_| {}).await?;
            spent += reply.usage;
            anyhow::ensure!(!reply.text.trim().is_empty(), "the summary was empty");
            Ok(compact::note(&reply.text, &parts[..=cut], max))
        });
        // Lanes that need the same summary wait here for the first of them to write it.
        let written = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => return None,
            written = write => written.cloned(),
        };
        self.spent += spent;
        // An error because of a cancel is no reason to complain.
        if self.cancel.is_cancelled() {
            return None;
        }
        let text = written.unwrap_or_else(|e| {
            let why = format!(
                "Older steps could not be summarised, so the model only gets an outline of them: {e:#}"
            );
            engine.error(Some(self.id), why);
            let outline = compact::outline(self.note.as_ref(), old, max);
            compact::note(&outline, &parts[..=cut], max)
        });
        self.state(RunState::Thinking, "");
        Some(Note { step, text })
    }

    /// Runs one call and reports it. `touched` is set once it may have changed files.
    async fn call(
        &mut self,
        layer: LayerId,
        call: &ToolCall,
        truncated: bool,
        touched: &mut bool,
    ) -> (bool, String) {
        let (engine, run) = (self.engine.clone(), self.id);
        engine.emit(Event::ToolStarted {
            run,
            call: call.clone(),
        });
        let result = match self.source(&call.name) {
            Err(e) => Err(e),
            Ok(Some(extra)) => self.run_extra(&*extra, call, truncated).await,
            Ok(None) => match tools::parse(call, truncated, &engine.opts.project) {
                Ok(tool) => {
                    let writes = tool.writes().map(String::from);
                    let result = self.run_tool(layer, call, tool, touched).await;
                    self.written.extend(writes.filter(|_| result.is_ok()));
                    result
                }
                Err(e) => Err(e),
            },
        };
        let (ok, output) = match result {
            Ok(output) => (true, output),
            Err(e) => (false, format!("{e:#}")),
        };
        let mut output = cut_middle(output, MAX_RESULT);
        if ok {
            (self.last_failure, self.failures) = (None, 0);
        } else {
            let same =
                matches!(&self.last_failure, Some((n, a)) if *n == call.name && *a == call.args);
            self.failures = if same { self.failures + 1 } else { 1 };
            self.last_failure = Some((call.name.clone(), call.args.clone()));
            if self.failures >= STUCK_AFTER {
                output.push_str(&format!(
                    "\n[This exact call has now failed {} times in a row. Do not repeat it. Find out why it fails, try \
                     another way, or explain to the user what is blocking you.]",
                    self.failures
                ));
            }
        }
        engine.emit(Event::ToolEnded {
            run,
            call_id: call.id.clone(),
            ok,
            output: output.clone(),
        });
        (ok, output)
    }

    /// None for a built-in tool, an error when the model does not have it.
    fn source(&self, name: &str) -> anyhow::Result<Option<Arc<dyn ExtraTools>>> {
        let built_in = tools::specs().iter().any(|t| t.name == name);
        if self.tools.iter().any(|t| t.name == name) {
            let extra = self.engine.opts.extra_tools.clone();
            return Ok(extra.filter(|_| !built_in));
        }
        let names: Vec<_> = self.tools.iter().map(|t| t.name.as_str()).collect();
        let names = names.join(", ");
        if self.plan {
            anyhow::bail!(
                "`{name}` is not available in plan mode, so nothing was done. The tools are: {names}. Finish with the plan."
            );
        }
        anyhow::bail!("There is no tool `{name}`. The tools are: {names}.")
    }

    /// These work outside the layers, so the step does not count as touched.
    async fn run_extra(
        &mut self,
        extra: &dyn ExtraTools,
        call: &ToolCall,
        truncated: bool,
    ) -> anyhow::Result<String> {
        let name = call.name.as_str();
        let args = tools::args(call, truncated)?;
        anyhow::ensure!(
            args.is_object(),
            "The arguments of `{name}` must be a JSON object."
        );
        if let Some(approval) = extra.approval(name) {
            const NO: &str = "The user did not allow this tool, so nothing was done. Work without it, or explain why \
                              it is needed.";
            anyhow::ensure!(!self.refused.contains(&approval.key), NO);
            let engine = self.engine.clone();
            let mut approved = tokio::select! {
                _ = self.cancel.cancelled() => anyhow::bail!(CANCELLED),
                approved = engine.approved.lock() => approved,
            };
            if !approved.contains(&approval.key) {
                let detail = format!("{name} {}", cut_middle(args.to_string(), 2000));
                match self.ask(approval.question, detail).await {
                    Some(true) => approved.insert(approval.key),
                    Some(false) => {
                        self.refused.insert(approval.key);
                        anyhow::bail!(NO)
                    }
                    None => anyhow::bail!(CANCELLED),
                };
            }
        }
        let late = async {
            self.cancel.cancelled().await;
            tokio::time::sleep(CANCEL_GRACE).await;
        };
        let (text, ok) = tokio::select! {
            r = extra.call(name, &args, self.cancel.clone()) => r?,
            _ = late => anyhow::bail!(CANCELLED),
        };
        anyhow::ensure!(ok, text);
        Ok(text)
    }

    async fn run_tool(
        &self,
        layer: LayerId,
        call: &ToolCall,
        tool: Tool,
        touched: &mut bool,
    ) -> anyhow::Result<String> {
        if let Tool::Bash(bash) = &tool
            && bash.network
            && !self.engine.opts.auto_network
        {
            const QUESTION: &str = "Allow network access for this command?";
            match self.ask(QUESTION.into(), bash.command.clone()).await {
                Some(true) => {}
                Some(false) => anyhow::bail!(
                    "The user refused network access, so the command did not run. Work without the network, or explain why \
                     it is needed."
                ),
                None => anyhow::bail!(CANCELLED),
            }
        }
        *touched |= tool.changes_files();
        let cx = Cx {
            files: &*self.engine.files,
            layer,
            cancel: &self.cancel,
        };
        tool.run(&cx, self.live(&call.id)).await
    }

    /// Passes output on to the interface as it comes, up to a limit.
    fn live<'a>(&'a self, call_id: &'a str) -> impl FnMut(String) + Send + 'a {
        let mut live = 0;
        move |text| {
            if live > MAX_LIVE {
                return;
            }
            live += text.len();
            let text = if live > MAX_LIVE {
                "\n[too much output to show live]\n".into()
            } else {
                text
            };
            self.engine.emit(Event::ToolOutput {
                run: self.id,
                call_id: call_id.into(),
                text,
            });
        }
    }

    /// Puts a yes or no question to the user. None when cancelled while waiting.
    async fn ask(&self, question: String, detail: String) -> Option<bool> {
        let id = self.engine.id();
        let (tx, rx) = oneshot::channel();
        lock(&self.engine.asks).insert(id, tx);
        self.state(RunState::Waiting, "");
        self.engine.emit(Event::Ask {
            id,
            run: self.id,
            question,
            detail,
        });
        let answer = tokio::select! {
            _ = self.cancel.cancelled() => None,
            yes = rx => Some(yes.unwrap_or(false)),
        };
        lock(&self.engine.asks).remove(&id);
        if answer.is_some() {
            self.state(RunState::Working, "");
        }
        answer
    }

    /// The check looks like a tool call to the interface, but is not part of the conversation.
    async fn show_check(&self, command: String) -> Checked {
        let run = self.id;
        let call = ToolCall {
            id: format!("check_{run}"),
            name: "check".into(),
            args: json!({"command": command}),
        };
        let call_id = call.id.clone();
        self.engine.emit(Event::ToolStarted { run, call });
        let checked = AssertUnwindSafe(self.check(command, &call_id)).catch_unwind();
        let checked = checked.await;
        let checked = checked.unwrap_or_else(|_| Err(anyhow!("internal error: the check crashed")));
        let checked = checked.unwrap_or_else(|e| {
            let note = format!("The check could not run: {e:#}");
            if !self.cancel.is_cancelled() {
                self.engine.error(Some(run), &note);
            }
            Checked {
                passed: false,
                output: note.clone(),
                note,
            }
        });
        self.engine.emit(Event::ToolEnded {
            run,
            call_id,
            ok: checked.passed,
            output: checked.output.clone(),
        });
        checked
    }

    /// Runs the race's check on top of the last step, in a layer that is thrown away.
    async fn check(&self, command: String, call_id: &str) -> anyhow::Result<Checked> {
        let engine = &self.engine;
        let (layer, parents) = {
            let mut session = lock(&engine.session);
            (session.take_layer()?, session.tree.layers(self.tip))
        };
        engine.files.begin(layer, &parents).await?;
        let cx = Cx {
            files: &*engine.files,
            layer,
            cancel: &self.cancel,
        };
        let timeout = engine.opts.check_timeout_secs;
        let mut live = self.live(call_id);
        let result = cx.exec(command, timeout, false, |(_, text)| live(text));
        let result = result.await;
        self.abandon(layer).await;
        let result = result?;
        let passed = result.code == Some(0) && !result.timed_out;
        let how = match result.code {
            _ if result.timed_out => format!("timed out after {timeout} seconds"),
            Some(code) => format!("exit code {code}"),
            None => "killed".into(),
        };
        let note = match last_lines(&result.output, 300) {
            _ if passed => String::new(),
            end if end.is_empty() => format!("Check failed, {how}."),
            end => format!("Check failed, {how}. {end}"),
        };
        let output = cut_middle(result.output, MAX_RESULT);
        let output = format!("{}\n[{how}]", output.trim_end());
        Ok(Checked {
            passed,
            note,
            output: output.trim_start_matches('\n').into(),
        })
    }

    /// The size of the result compared with the real project. Work that was undone again does not count, which
    /// adding up the steps would get wrong.
    async fn changed_lines(&self) -> u64 {
        let sum = |changes: &[Change]| -> u64 {
            let lines = changes.iter().map(|c| c.added as u64 + c.removed as u64);
            lines.sum()
        };
        let Ok(Some(layer)) = self.engine.layer_at(self.tip) else {
            return 0;
        };
        match self.engine.files.plan_apply(layer).await {
            Ok(plan) => sum(&plan.changes),
            Err(_) => {
                let session = lock(&self.engine.session);
                let path = session.tree.path(self.tip);
                let steps = path.iter().filter_map(|id| session.tree.get(*id));
                steps.map(|s| sum(&s.changes)).sum()
            }
        }
    }
}

/// Results are matched to calls by id, and some local servers send none or repeat them.
fn fix_ids(calls: &mut [ToolCall], layer: LayerId) {
    let mut seen = HashSet::new();
    for (i, call) in calls.iter_mut().enumerate() {
        if call.id.is_empty() || !seen.insert(call.id.clone()) {
            call.id = format!("call_{layer}_{i}");
            seen.insert(call.id.clone());
        }
    }
}
