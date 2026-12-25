//! One run: the model and its tools taking turns until the model has nothing left to do. And races, which are
//! several runs from the same step.

use crate::session::NewStep;
use crate::text::{cut_middle, one_line, tail};
use crate::tools::{self, CANCELLED, Cx, Tool, pump};
use crate::{Engine, context, lock, title};
use anyhow::{Context, anyhow};
use futures::FutureExt;
use rw_core::*;
use std::collections::HashSet;
use std::panic::AssertUnwindSafe;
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
    shortened: usize,
    last_failure: Option<(String, serde_json::Value)>,
    failures: u32,
}

enum End {
    /// With a note for the user, usually empty.
    Done(String),
    Cancelled,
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
            shortened: 0,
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
                let checked = AssertUnwindSafe(self.check(check)).catch_unwind().await;
                match checked.unwrap_or_else(|_| Err(anyhow!("internal error: the check crashed")))
                {
                    _ if self.cancel.is_cancelled() => (RunState::Cancelled, String::new()),
                    Ok((passed, note)) => {
                        if passed {
                            lane.changed_lines = Some(self.changed_lines().await);
                        }
                        (
                            RunState::Done {
                                passed: Some(passed),
                            },
                            note,
                        )
                    }
                    Err(e) => {
                        let note = format!("The check could not run: {e:#}");
                        self.engine.error(Some(self.id), &note);
                        (
                            RunState::Done {
                                passed: Some(false),
                            },
                            note,
                        )
                    }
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
        let (layer, parents, messages) = {
            let mut session = lock(&engine.session);
            let layer = session.take_layer()?;
            let tree = &session.tree;
            (layer, tree.layers(self.tip), tree.conversation(self.tip))
        };
        engine
            .files
            .begin(layer, &parents)
            .await
            .context("cannot open a layer for this step")?;
        let draft = match self.work(layer, messages).await {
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
        self.tip = engine.add_step(NewStep {
            parent: self.tip,
            run: self.id,
            kind: StepKind::Model,
            title: draft.title,
            messages: draft.messages,
            layer,
            changes,
            usage: draft.usage,
            took_ms: started.elapsed().as_millis() as u64,
        })?;
        Ok(draft.end)
    }

    async fn abandon(&self, layer: LayerId) {
        if let Err(e) = self.engine.files.abandon(layer).await {
            self.engine
                .error(Some(self.id), format!("cannot discard a layer: {e:#}"));
        }
    }

    /// None when cancelled before the reply was complete, so there is nothing worth keeping.
    async fn work(
        &mut self,
        layer: LayerId,
        messages: Vec<Message>,
    ) -> anyhow::Result<Option<Draft>> {
        let Some(mut reply) = self.ask_model(layer, messages).await? else {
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

    async fn ask_model(
        &mut self,
        layer: LayerId,
        messages: Vec<Message>,
    ) -> anyhow::Result<Option<Reply>> {
        let opts = &self.engine.opts;
        let system = match &self.system {
            Some(s) => s.clone(),
            None => {
                let agents = self.engine.files.read(layer, "AGENTS.md").await;
                let agents = agents.unwrap_or_else(|e| {
                    let text = format!("AGENTS.md was ignored: {e:#}");
                    self.engine.error(Some(self.id), text);
                    None
                });
                let agents = agents.map(|b| String::from_utf8_lossy(&b).into_owned());
                let s = context::system_prompt(
                    &opts.project,
                    agents.as_deref(),
                    &opts.extra_instructions,
                );
                self.system.insert(s).clone()
            }
        };
        let tools = tools::specs();
        let schemas: usize = tools
            .iter()
            .map(|t| t.description.len() + t.schema.to_string().len())
            .sum();
        let mut messages = context::tidy(messages);
        context::fit(
            &mut messages,
            context::estimate(system.len() + schemas),
            opts.context_tokens,
            &mut self.shortened,
        );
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
                Delta::Text(text) => Event::Text { run, text },
                Delta::Thinking(text) => Event::Thinking { run, text },
            })
        });
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Ok(None),
            reply = reply => reply.map(Some),
        }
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
        let result = match tools::parse(call, truncated, &engine.opts.project) {
            Ok(tool) => self.run_tool(layer, call, tool, touched).await,
            Err(e) => Err(e),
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
            match self.allow_network(&bash.command).await {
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
        let mut live = 0;
        tool.run(&cx, |text| {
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
                call_id: call.id.clone(),
                text,
            });
        })
        .await
    }

    /// None when cancelled while waiting.
    async fn allow_network(&self, command: &str) -> Option<bool> {
        let id = self.engine.id();
        let (tx, rx) = oneshot::channel();
        lock(&self.engine.asks).insert(id, tx);
        self.state(RunState::Waiting, "");
        self.engine.emit(Event::Ask {
            id,
            run: self.id,
            question: "Allow network access for this command?".into(),
            detail: command.into(),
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

    /// Runs the race's check on top of the last step, in a layer that is thrown away.
    async fn check(&self, command: String) -> anyhow::Result<(bool, String)> {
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
        let result = cx.exec(command, timeout, false, |_| {}).await;
        self.abandon(layer).await;
        let result = result?;
        let how = match result.code {
            Some(0) => return Ok((true, String::new())),
            _ if result.timed_out => format!("timed out after {timeout} seconds"),
            Some(code) => format!("exit code {code}"),
            None => "killed".into(),
        };
        let end = one_line(tail(result.output.trim(), 300), 300);
        Ok((false, format!("Check failed, {how}. {end}")))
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
