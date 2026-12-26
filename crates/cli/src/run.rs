//! `rewind run`: one prompt or race without the interface.

use anyhow::{Context, Result, bail};
use rw_core::*;
use rw_tui::clean;
use serde_json::json;
use std::{
    collections::{BTreeMap, HashSet},
    io::Write,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{Instant, timeout_at},
};

/// How long to go on printing for a reader that takes nothing, once the user wants to stop.
const PATIENCE: Duration = Duration::from_secs(1);

/// How often an answer that does not fit its schema is asked for again.
const CORRECTIONS: u32 = 2;

/// New problems shown for each step.
const MAX_PROBLEMS: usize = 5;

pub const OK: u8 = 0;
pub const FAILED: u8 = 1;
pub const SETUP: u8 = 2;
pub const NO_PASS: u8 = 3;
pub const NOT_APPLIED: u8 = 4;
pub const INTERRUPTED: u8 = 130;

pub struct Job {
    pub prompt: String,
    pub session: String,
    pub json: bool,
    pub race: Option<u32>,
    pub check: Option<String>,
    pub apply: bool,
    /// The step to go on from.
    pub at: StepId,
    /// This instead of the prompt.
    pub start: Option<crate::teams::Start>,
    /// What the answer has to look like.
    pub shape: Option<rw_flow::Shape>,
}

struct Lane {
    number: u32,
    tip: StepId,
    end: Option<RunState>,
    since: Instant,
    /// The last it said.
    said: String,
}

pub type Out = Box<dyn Write + Send>;

/// Writes from a thread of its own. A pipe that nobody reads blocks for ever, and must not keep us from hearing that
/// the user wants to stop.
struct Printer {
    /// Whether it is for the log, and the text.
    lines: mpsc::Sender<(bool, String)>,
    finished: oneshot::Receiver<()>,
    failed: Arc<Mutex<Option<std::io::Error>>>,
    stop: CancellationToken,
    /// Set once the user stopped us.
    until: Option<Instant>,
}

impl Printer {
    fn new(mut out: Out, mut log: Out, stop: CancellationToken) -> Self {
        let (lines, mut waiting) = mpsc::channel::<(bool, String)>(256);
        let (done, finished) = oneshot::channel();
        let failed = Arc::new(Mutex::new(None));
        let why = failed.clone();
        std::thread::spawn(move || {
            while let Some((is_log, text)) = waiting.blocking_recv() {
                let to = if is_log { &mut log } else { &mut out };
                if let Err(e) = to.write_all(text.as_bytes()).and_then(|()| to.flush()) {
                    *why.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
                    break;
                }
            }
            drop(waiting);
            let _ = done.send(());
        });
        Self {
            lines,
            finished,
            failed,
            stop,
            until: None,
        }
    }

    /// Gives up without an error when the user stopped us and the reader still takes nothing.
    async fn put(&mut self, log: bool, text: String) -> Result<()> {
        let place = if self.until.is_none() {
            tokio::select! {
                biased;
                place = self.lines.reserve() => Some(place),
                _ = self.stop.cancelled() => {
                    self.until = Some(Instant::now() + PATIENCE);
                    None
                }
            }
        } else {
            None
        };
        let place = match (place, self.until) {
            (Some(place), _) => place,
            (None, until) => {
                let until = until.unwrap_or_else(Instant::now);
                match timeout_at(until, self.lines.reserve()).await {
                    Ok(place) => place,
                    Err(_) => return Ok(()),
                }
            }
        };
        match place {
            Ok(place) => place.send((log, text)),
            Err(_) => return self.check(),
        }
        Ok(())
    }

    fn check(&self) -> Result<()> {
        let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        failed.take().map_or(Ok(()), |e| Err(e.into()))
    }

    /// Waits until everything is written. False when it was given up.
    async fn finish(self) -> Result<bool> {
        let Printer {
            lines,
            mut finished,
            failed,
            stop,
            until,
        } = self;
        drop(lines);
        let late = async {
            stop.cancelled().await;
            tokio::time::sleep_until(until.unwrap_or_else(|| Instant::now() + PATIENCE)).await;
        };
        tokio::select! {
            _ = &mut finished => {}
            _ = late => return Ok(false),
        }
        let failed = failed.lock().unwrap_or_else(PoisonError::into_inner).take();
        failed.map_or(Ok(true), |e| Err(e.into()))
    }
}

struct Runner<'a> {
    job: &'a Job,
    print: Printer,
    lanes: BTreeMap<RunId, Lane>,
    /// Runs that a lane started to do a part of its work.
    agents: HashSet<RunId>,
    winner: Option<StepId>,
    plan: Option<ApplyPlan>,
    commits: Option<CommitPlan>,
    brought: Option<Brought>,
    applied: Option<u32>,
    /// The last text written to `out` did not end its line.
    mid_line: bool,
    /// The plan of the workflow was answered.
    planned: bool,
    /// Its agents, by number.
    labels: BTreeMap<u32, String>,
    /// The model did something that is in the session now.
    did: bool,
    /// Steps changed files.
    changed: bool,
    /// It ended early, and can go on from there.
    cut_off: bool,
    /// The answer in the form that was asked for.
    answer: Option<serde_json::Value>,
}

/// Plays the job to its end and returns the exit code. `stop` ends it early.
pub async fn run(
    job: &Job,
    cmds: mpsc::Sender<Command>,
    mut events: mpsc::Receiver<Event>,
    stop: CancellationToken,
    out: Out,
    log: Out,
) -> Result<u8> {
    let mut r = Runner {
        job,
        print: Printer::new(out, log, stop.clone()),
        lanes: BTreeMap::new(),
        agents: HashSet::new(),
        winner: None,
        plan: None,
        commits: None,
        brought: None,
        applied: None,
        mid_line: false,
        planned: false,
        labels: BTreeMap::new(),
        did: false,
        changed: false,
        cut_off: false,
        answer: None,
    };
    let result = tokio::select! {
        // First, so that a stop at the same moment as the last event still counts as a stop.
        biased;
        _ = stop.cancelled() => Ok(INTERRUPTED),
        code = r.play(&cmds, &mut events) => code,
    };
    // Whatever happened, let the engine save its open steps before the process ends.
    let _ = cmds.send(Command::Quit).await;
    drop(cmds);
    while let Some(event) = events.recv().await {
        r.note(&event);
        if result.is_ok() {
            let _ = r.show(&event).await;
        }
    }
    let code = result?;
    r.finish(code).await?;
    Ok(if r.print.finish().await? {
        code
    } else {
        INTERRUPTED
    })
}

impl Runner<'_> {
    async fn play(
        &mut self,
        cmds: &mpsc::Sender<Command>,
        events: &mut mpsc::Receiver<Event>,
    ) -> Result<u8> {
        let mut code = self
            .attempt(cmds, events, self.job.at, self.job.prompt.clone())
            .await?;
        if let Some(shape) = &self.job.shape {
            let mut left = CORRECTIONS;
            while code == OK {
                let lane = self.lanes.values().next();
                let Some((at, said)) = lane.map(|l| (l.tip, l.said.clone())) else {
                    break;
                };
                match shape.answer(&said) {
                    Ok(answer) => {
                        self.answer = Some(answer);
                        break;
                    }
                    Err(why) if left == 0 => {
                        let why = format!("error: the answer still does not fit the schema: {why}");
                        self.say(why).await?;
                        return Ok(FAILED);
                    }
                    Err(why) => {
                        left -= 1;
                        self.say(format!(
                            "the answer does not fit the schema, so it is asked for again: {why}"
                        ))
                        .await?;
                        self.lanes.clear();
                        self.winner = None;
                        code = self.attempt(cmds, events, at, shape.again(&why)).await?;
                    }
                }
            }
        }
        let send = async |c| cmds.send(c).await.context("the engine stopped");
        let Some(step) = self.result().filter(|_| code == OK) else {
            return Ok(code);
        };

        // The plan also tells which files would change, so it is made even when nothing is to be applied.
        send(Command::PlanApply { step }).await?;
        loop {
            match self.next(events).await? {
                Event::ApplyPlanned { .. } => break,
                Event::Error { run: None, .. } => {
                    return Ok(if self.job.apply { NOT_APPLIED } else { OK });
                }
                _ => {}
            }
        }
        if !self.job.apply {
            return Ok(OK);
        }
        // The flag is the yes to the commits as well. New branches and tags are only named.
        let take = self.commits.as_ref().map(|c| c.take(false));
        send(match take.filter(|t| !t.is_empty()) {
            Some(take) => Command::ApplyWith { step, take },
            None => Command::Apply { step },
        })
        .await?;
        loop {
            match self.next(events).await? {
                Event::Applied { .. } => return Ok(OK),
                Event::Error { run: None, .. } => return Ok(NOT_APPLIED),
                _ => {}
            }
        }
    }

    /// Sends one prompt, or whatever the job starts with, and gives the exit code for how that ended.
    async fn attempt(
        &mut self,
        cmds: &mpsc::Sender<Command>,
        events: &mut mpsc::Receiver<Event>,
        at: StepId,
        text: String,
    ) -> Result<u8> {
        let send = async |c| cmds.send(c).await.context("the engine stopped");
        // A single attempt with a check is a race of one.
        let racing = self.job.race.is_some() || self.job.check.is_some();
        send(if let Some(start) = &self.job.start {
            start.command.clone()
        } else if racing {
            Command::Race {
                at,
                text,
                lanes: self.job.race.unwrap_or(1),
                check: self.job.check.clone(),
            }
        } else {
            Command::Prompt { at, text }
        })
        .await?;

        loop {
            let event = self.next(events).await?;
            match event {
                Event::Error { run: None, .. } if self.lanes.is_empty() => return Ok(FAILED),
                Event::Ask { id, question, .. }
                    if self.job.start.is_some()
                        && (!self.planned
                            || question.starts_with("Let the workflow go further")) =>
                {
                    // The first question is about the plan, which has just been shown. Later ones are about more than that.
                    let first = !std::mem::replace(&mut self.planned, true);
                    let agreed = self.job.start.as_ref().is_some_and(|s| s.yes);
                    let ask = if first { "Start it?" } else { "Go further?" };
                    let yes = agreed
                        || tokio::task::spawn_blocking(|| crate::mcp::confirm(ask)).await??;
                    send(Command::Answer { id, yes }).await?;
                    if !yes && first {
                        self.say("Not started. Use --yes to start without being asked.")
                            .await?;
                        return Ok(FAILED);
                    }
                }
                Event::Question { id, .. } => {
                    self.say("Nobody can answer here, so it goes on without an answer.")
                        .await?;
                    send(Command::Answer { id, yes: false }).await?;
                }
                Event::Ask { id, question, .. } => {
                    let asked = question.to_lowercase();
                    let how = if asked.contains("mcp server") {
                        " Use --allow-tool to allow it."
                    } else if asked.contains("network")
                        || asked.contains("web pages")
                        || asked.contains("search the web")
                    {
                        " Use --allow-network to allow it."
                    } else if asked.contains("work in this project?") {
                        " `rewind guests allow <name>` agrees to it beforehand."
                    } else {
                        ""
                    };
                    let no = format!("Nobody can answer here, so the answer is no.{how}");
                    self.say(no).await?;
                    send(Command::Answer { id, yes: false }).await?;
                }
                Event::RaceEnded { .. } => break,
                Event::RunChanged { .. }
                    if !racing
                        && !self.lanes.is_empty()
                        && self.lanes.values().all(|l| l.end.is_some()) =>
                {
                    break;
                }
                _ => {}
            }
        }

        let done = |l: &Lane| matches!(l.end, Some(RunState::Done { .. }));
        let checked = self.job.check.is_some();
        Ok(
            if self
                .lanes
                .values()
                .any(|l| l.end == Some(RunState::Cancelled))
            {
                INTERRUPTED
            } else if !self.lanes.values().any(done) {
                FAILED
            } else if checked && self.winner.is_none() {
                NO_PASS
            } else {
                OK
            },
        )
    }

    /// The step this job came to, if there is exactly one.
    fn result(&self) -> Option<StepId> {
        self.winner.or(match self.lanes.values().next() {
            Some(lane) if self.lanes.len() == 1 && self.job.check.is_none() => Some(lane.tip),
            _ => None,
        })
    }

    async fn next(&mut self, events: &mut mpsc::Receiver<Event>) -> Result<Event> {
        let Some(event) = events.recv().await else {
            bail!("the engine stopped unexpectedly");
        };
        self.note(&event);
        self.show(&event).await?;
        Ok(event)
    }

    fn note(&mut self, event: &Event) {
        match event {
            Event::Delegated { child, .. } => {
                self.agents.insert(*child);
            }
            Event::RunStarted {
                run, from, lane, ..
            } if !self.agents.contains(run) => {
                let lane = Lane {
                    number: lane + 1,
                    tip: *from,
                    end: None,
                    since: Instant::now(),
                    said: String::new(),
                };
                self.lanes.insert(*run, lane);
            }
            Event::StepAdded { step } => {
                self.did |= step.kind == StepKind::Model;
                self.changed |= !step.changes.is_empty();
                if let Some(lane) = self.lanes.get_mut(&step.run) {
                    lane.tip = step.id;
                    if let Some(Message::Assistant { text, .. }) = step.messages.first() {
                        lane.said.clone_from(text);
                    }
                }
            }
            Event::RunChanged { run, state, .. } => {
                if let Some(lane) = self.lanes.get_mut(run)
                    && matches!(
                        state,
                        RunState::Done { .. } | RunState::Failed | RunState::Cancelled
                    )
                {
                    lane.end = Some(*state);
                }
            }
            Event::WorkflowAgent { agent, label, .. } => {
                self.labels.insert(*agent, label.clone());
            }
            Event::RaceEnded { winner, .. } => self.winner = *winner,
            Event::ApplyPlanned { plan, .. } => self.plan = Some(plan.clone()),
            Event::Applied { files, .. } => self.applied = Some(*files),
            Event::CommitsPlanned { plan, .. } => self.commits = Some(plan.clone()),
            Event::CommitsBrought { brought, .. } => self.brought = Some(brought.clone()),
            _ => {}
        }
    }

    /// Progress for people goes to `log`, so that `out` holds only the answer.
    async fn say(&mut self, line: impl AsRef<str>) -> Result<()> {
        if std::mem::take(&mut self.mid_line) {
            self.print.put(false, "\n".into()).await?;
        }
        self.print.put(true, clean(line.as_ref()) + "\n").await
    }

    async fn show(&mut self, event: &Event) -> Result<()> {
        if self.job.json {
            return self.print.put(false, json_line(event)).await;
        }
        let several = self.job.race.is_some_and(|n| n > 1);
        let tag = |run: &RunId| match self.lanes.get(run) {
            Some(l) if several => format!("[{}] ", l.number),
            None if self.agents.contains(run) => "[agent] ".into(),
            _ => String::new(),
        };
        match event {
            Event::Ready { model, .. } => {
                self.say(format!("model {model}, session {}", self.job.session))
                    .await
            }
            // It is printed once it fits.
            Event::Text { .. } if self.job.shape.is_some() => Ok(()),
            // Several answers at once would be unreadable; each is kept in the session.
            Event::Text { run, text } if !several && !self.agents.contains(run) => {
                let text = clean(text);
                if let Some(last) = text.chars().last() {
                    self.mid_line = last != '\n';
                }
                self.print.put(false, text).await
            }
            Event::ToolStarted { run, call } => {
                let mut args = call.args.to_string();
                if let Some(first) = ["command", "pattern", "path"]
                    .iter()
                    .find_map(|k| call.args[k].as_str())
                {
                    args = first.lines().next().unwrap_or_default().into();
                }
                let args: String = args.chars().take(100).collect();
                self.say(format!("{}{} {args}", tag(run), call.name)).await
            }
            Event::ToolEnded {
                run,
                ok: false,
                output,
                ..
            } => {
                // The reason is usually on the last line, before the exit code the tool adds.
                let mut lines = output
                    .lines()
                    .rev()
                    .filter(|l| !l.trim().is_empty())
                    .peekable();
                let code = lines.next_if(|l| l.starts_with("[exit code"));
                let last = lines.next().or(code).unwrap_or_default();
                let last: String = last.chars().take(200).collect();
                self.say(format!("{}  failed: {last}", tag(run))).await
            }
            Event::RunChanged { run, state, note } => {
                let took = self
                    .lanes
                    .get(run)
                    .map_or(0.0, |l| l.since.elapsed().as_secs_f32());
                let what = match state {
                    RunState::Checking => "checking".into(),
                    RunState::Done { passed: Some(true) } => {
                        format!("passed the check in {took:.1} s")
                    }
                    RunState::Done {
                        passed: Some(false),
                    } => format!("did not pass the check in {took:.1} s"),
                    RunState::Done { passed: None } if several => format!("done in {took:.1} s"),
                    RunState::Cancelled => "stopped".into(),
                    // An error event with the full text comes along with a failure.
                    RunState::Done { passed: None } if !note.is_empty() => "done".into(),
                    _ => return Ok(()),
                };
                let note = match note.as_str() {
                    "" => String::new(),
                    note => format!(": {note}"),
                };
                self.say(format!("{}{what}{note}", tag(run))).await
            }
            Event::Waiting { run, until, reason } => {
                let seconds = until.saturating_sub(now_ms()).div_ceil(1000);
                self.say(format!(
                    "{}waiting {seconds} s, then it goes on: {reason}",
                    tag(run)
                ))
                .await
            }
            Event::Diagnostics { items, .. } => {
                let shown = items.iter().take(MAX_PROBLEMS).map(|d| {
                    let kind = match d.severity {
                        Severity::Error => "error",
                        Severity::Warning => "warning",
                        Severity::Hint => "hint",
                    };
                    let first = d.message.lines().next().unwrap_or_default();
                    let place = format!("{}:{}", d.path.display(), d.line);
                    format!("  new {kind} in {place}: {first}")
                });
                let mut lines: Vec<_> = shown.collect();
                if items.len() > MAX_PROBLEMS {
                    lines.push(format!("  and {} more", items.len() - MAX_PROBLEMS));
                }
                for line in lines {
                    self.say(line).await?;
                }
                Ok(())
            }
            Event::Goal { goal: Some(g) } if g.round > 1 => {
                self.say(format!("goal: round {} of {}", g.round, g.rounds))
                    .await
            }
            Event::WorkflowPhase { title, .. } => self.say(format!("phase {title}")).await,
            Event::WorkflowLog { text, .. } => self.say(format!("  {text}")).await,
            Event::WorkflowAgentEnded {
                agent,
                state,
                reused,
                files,
                text,
                ..
            } => {
                let label = self.labels.get(agent).cloned().unwrap_or_default();
                let how = match state {
                    RunState::Done { .. } if *reused => "done before".to_string(),
                    RunState::Done { .. } => format!("done, {files} files changed"),
                    RunState::Cancelled => "stopped".into(),
                    _ => format!("failed: {}", text.lines().next().unwrap_or_default()),
                };
                self.say(format!("  agent {agent}, {label}: {how}")).await
            }
            Event::WorkflowEnded { note, .. } => self.say(format!("workflow: {note}")).await,
            Event::Question {
                run,
                question,
                detail,
                ..
            } => {
                let text = format!("{}{question} {detail}", tag(run));
                self.say(text).await
            }
            Event::Notice { title, text } => self.say(format!("{title}: {text}")).await,
            Event::Ask {
                run,
                question,
                detail,
                ..
            } => {
                let text = format!("{}{question} {detail}", tag(run));
                self.say(text).await
            }
            Event::Error { run, text } => {
                let tag = run.as_ref().map(tag).unwrap_or_default();
                // That is for a conversation. Here a command goes on, and it is named at the end.
                let (text, goes_on) = without_go_on(text);
                self.cut_off |= goes_on;
                self.say(format!("{tag}error: {text}")).await
            }
            _ => Ok(()),
        }
    }

    async fn finish(&mut self, code: u8) -> Result<()> {
        let step = self.result();
        if self.job.json {
            let line = json!({
                "event": "finished",
                "exit_code": code,
                "session": self.job.session,
                "step": step,
                "changes": self.plan.as_ref().and_then(|p| serde_json::to_value(&p.changes).ok()),
                "applied": self.applied,
                "commits": self.commits,
                "brought": self.brought,
                "cost": crate::purse::spent(),
            });
            return self.print.put(false, format!("{line}\n")).await;
        }
        if let Some(answer) = self.answer.take() {
            self.print.put(false, format!("{answer}\n")).await?;
        }
        if let Some(plan) = self.plan.take() {
            if let Some(lane) = self.lanes.values().find(|l| Some(l.tip) == self.winner)
                && self.lanes.len() > 1
            {
                let number = lane.number;
                self.say(format!("attempt {number} won")).await?;
            }
            for c in &plan.changes {
                let sign = match c.kind {
                    ChangeKind::Added => 'A',
                    ChangeKind::Modified => 'M',
                    ChangeKind::Deleted => 'D',
                };
                self.say(format!(
                    "  {sign} {}  +{} -{}",
                    c.path.display(),
                    c.added,
                    c.removed
                ))
                .await?;
            }
            let commits = self.commits.clone().unwrap_or_default();
            for line in crate::commits::planned(&commits) {
                self.say(line).await?;
            }
            for (path, why) in &plan.skipped {
                // What became of the commits is said above.
                if path.as_os_str() == ".git" && !commits.is_empty() {
                    continue;
                }
                self.say(format!("  left out {}: {why}", path.display()))
                    .await?;
            }
            for path in plan.conflicts.iter().filter(|_| !self.job.apply) {
                self.say(format!(
                    "  you and the agent changed the same lines of {}, so applying would be refused",
                    path.display()
                ))
                .await?;
            }
            if plan.changes.is_empty() {
                self.say("no files changed").await?;
            }
            self.changed = !plan.changes.is_empty() || commits.offers();
            if self.applied.is_some() {
                let session = &self.job.session;
                for line in crate::commits::brought(&commits, self.brought.as_ref(), session) {
                    self.say(line).await?;
                }
            }
        }
        if let Some(cost) = crate::purse::said() {
            self.say(cost).await?;
        }
        if self.cut_off && self.did {
            let session = &self.job.session;
            let how = format!(
                "what was done is kept; to go on: rewind run --session {session} \"go on\""
            );
            self.say(how).await?;
        }
        match (code, self.applied) {
            (_, Some(n)) => {
                self.say(format!(
                    "applied {n} file{} to your folder",
                    if n == 1 { "" } else { "s" }
                ))
                .await
            }
            (INTERRUPTED, _) => {
                self.say("interrupted; your folder was not changed by this run")
                    .await
            }
            // Nothing to look at, and nothing to apply.
            _ if !self.changed => Ok(()),
            _ => {
                self.say(format!(
                    "nothing was applied; look at it with: rewind --session {}",
                    self.job.session
                ))
                .await
            }
        }
    }
}

/// The error without the advice to say "go on", and whether that was in it.
fn without_go_on(text: &str) -> (&str, bool) {
    let advice = ["What was done is kept.", "Say \"go on\""];
    let at = advice.iter().filter_map(|a| text.find(a)).min();
    match at.filter(|_| text.contains("\"go on\"")) {
        Some(at) => (text[..at].trim_end(), true),
        None => (text, false),
    }
}

/// One event for a program. One that JSON cannot hold, such as a path that is not UTF-8, is replaced and not fatal.
fn json_line(event: &Event) -> String {
    let line = serde_json::to_string(event).unwrap_or_else(|e| {
        let text = format!("an event could not be printed: {e}");
        json!({"event": "error", "run": null, "text": text}).to_string()
    });
    line + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Script {
        json: bool,
        race: Option<u32>,
        check: bool,
        apply: bool,
        /// Events to send after each command.
        answers: Vec<Vec<Event>>,
        stop: bool,
    }

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(data)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn started(run: RunId, lane: u32) -> Event {
        Event::RunStarted {
            run,
            from: 1,
            race: None,
            lane,
        }
    }
    fn ended(run: RunId, state: RunState) -> Event {
        Event::RunChanged {
            run,
            state,
            note: String::new(),
        }
    }
    fn planned(conflict: bool) -> Event {
        let conflicts = if conflict { vec!["a".into()] } else { vec![] };
        Event::ApplyPlanned {
            step: 1,
            plan: ApplyPlan {
                conflicts,
                ..ApplyPlan::default()
            },
        }
    }
    fn error(run: Option<RunId>) -> Event {
        Event::Error {
            run,
            text: "bad\x1b[2J".into(),
        }
    }
    const DONE: RunState = RunState::Done { passed: None };
    const PASS: RunState = RunState::Done { passed: Some(true) };
    const FAIL: RunState = RunState::Done {
        passed: Some(false),
    };

    async fn play(s: Script) -> (u8, String, String, Vec<Command>) {
        let (cmd_tx, mut cmd_rx) = mpsc::channel(8);
        let (event_tx, event_rx) = mpsc::channel(64);
        let engine = tokio::spawn(async move {
            let mut answers = s.answers.into_iter();
            let mut seen = vec![];
            while let Some(c) = cmd_rx.recv().await {
                let quit = matches!(c, Command::Quit);
                seen.push(c);
                if quit {
                    break;
                }
                for event in answers.next().unwrap_or_default() {
                    event_tx.send(event).await.unwrap();
                }
            }
            seen
        });
        let job = Job {
            prompt: "p".into(),
            session: "s".into(),
            json: s.json,
            race: s.race,
            check: s.check.then(|| "true".into()),
            apply: s.apply,
            at: 3,
            start: None,
            shape: None,
        };
        let stop = CancellationToken::new();
        if s.stop {
            stop.cancel();
        }
        let (out, log) = (Shared::default(), Shared::default());
        let to = |s: &Shared| -> Out { Box::new(s.clone()) };
        let code = run(&job, cmd_tx, event_rx, stop, to(&out), to(&log));
        let code = code.await.unwrap();
        let text = |v: Shared| String::from_utf8(v.0.lock().unwrap().clone()).unwrap();
        (code, text(out), text(log), engine.await.unwrap())
    }

    #[tokio::test]
    async fn exit_codes() {
        let race = |winner, states: [RunState; 2]| {
            vec![
                started(1, 0),
                started(2, 1),
                ended(1, states[0]),
                ended(2, states[1]),
                Event::RaceEnded { race: 1, winner },
            ]
        };
        let applied = Event::Applied {
            step: 1,
            id: "x".into(),
            files: 2,
        };
        let one = |answers| Script {
            answers,
            ..Script::default()
        };
        let two = |answers| Script {
            race: Some(2),
            check: true,
            answers,
            ..Script::default()
        };
        let cases = [
            (
                OK,
                one(vec![
                    vec![started(1, 0), ended(1, DONE)],
                    vec![planned(false)],
                ]),
            ),
            (
                FAILED,
                one(vec![vec![
                    started(1, 0),
                    error(Some(1)),
                    ended(1, RunState::Failed),
                ]]),
            ),
            (FAILED, one(vec![vec![error(None)]])),
            (
                INTERRUPTED,
                one(vec![vec![started(1, 0), ended(1, RunState::Cancelled)]]),
            ),
            (
                INTERRUPTED,
                Script {
                    stop: true,
                    ..Script::default()
                },
            ),
            (
                OK,
                two(vec![race(Some(1), [FAIL, PASS]), vec![planned(false)]]),
            ),
            (NO_PASS, two(vec![race(None, [FAIL, RunState::Failed])])),
            (
                FAILED,
                two(vec![race(None, [RunState::Failed, RunState::Failed])]),
            ),
            (
                OK,
                Script {
                    race: Some(2),
                    answers: vec![race(None, [DONE, DONE])],
                    ..Script::default()
                },
            ),
            (
                OK,
                Script {
                    apply: true,
                    ..two(vec![
                        race(Some(1), [FAIL, PASS]),
                        vec![planned(false)],
                        vec![applied],
                    ])
                },
            ),
            (
                NOT_APPLIED,
                Script {
                    apply: true,
                    ..two(vec![
                        race(Some(1), [FAIL, PASS]),
                        vec![planned(true)],
                        vec![error(None)],
                    ])
                },
            ),
        ];
        for (i, (want, script)) in cases.into_iter().enumerate() {
            let apply = script.apply;
            let (code, _, _, seen) = play(script).await;
            assert_eq!(code, want, "case {i}");
            assert!(
                apply || !seen.iter().any(|c| matches!(c, Command::Apply { .. })),
                "case {i} applied"
            );
        }
    }

    #[tokio::test]
    async fn questions_get_a_no() {
        let ask = Event::Ask {
            id: 7,
            run: 1,
            question: "Network?".into(),
            detail: "curl".into(),
            more: String::new(),
        };
        let answers = vec![
            vec![started(1, 0), ask],
            vec![ended(1, DONE)],
            vec![planned(false)],
        ];
        let (code, _, log, seen) = play(Script {
            answers,
            ..Script::default()
        })
        .await;
        assert_eq!(code, OK);
        assert!(
            seen.iter()
                .any(|c| matches!(c, Command::Answer { id: 7, yes: false }))
        );
        assert!(log.contains("--allow-network"), "{log}");
    }

    #[tokio::test]
    async fn output() {
        let events = || {
            let text = Event::Text {
                run: 1,
                text: "hi\x1b]0;x\x07".into(),
            };
            vec![
                vec![started(1, 0), text, error(Some(1)), ended(1, DONE)],
                vec![planned(false)],
            ]
        };
        let (_, out, log, _) = play(Script {
            answers: events(),
            ..Script::default()
        })
        .await;
        assert_eq!(out, "hi\n");
        assert!(log.contains("error: bad"), "{log}");
        assert!(!log.contains('\x1b'));

        let (_, out, log, _) = play(Script {
            json: true,
            answers: events(),
            ..Script::default()
        })
        .await;
        assert_eq!(log, "");
        let lines: Vec<serde_json::Value> = out
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["event"], "run_started");
        let last = lines.last().unwrap();
        assert_eq!(
            (&last["event"], &last["exit_code"]),
            (&json!("finished"), &json!(0))
        );
    }
    #[tokio::test]
    async fn what_agents_say_is_not_the_answer() {
        let text = |run, text: &str| Event::Text {
            run,
            text: text.into(),
        };
        let agent = Event::Delegated {
            parent: 1,
            child: 2,
            title: "t".into(),
        };
        let events = vec![
            started(1, 0),
            agent,
            started(2, 0),
            text(2, "inner"),
            ended(2, DONE),
            text(1, "outer"),
            ended(1, DONE),
        ];
        let answers = vec![events, vec![planned(false)]];
        let (code, out, ..) = play(Script {
            answers,
            ..Script::default()
        })
        .await;
        assert_eq!((code, out.as_str()), (OK, "outer\n"));
    }

    #[tokio::test]
    async fn the_end_only_names_what_there_is() {
        let step = |kind, changes: usize| {
            let change = Change {
                path: "a".into(),
                kind: ChangeKind::Added,
                added: 1,
                removed: 0,
                by_shell: false,
            };
            Event::StepAdded {
                step: Step {
                    id: 4,
                    parent: Some(3),
                    run: 1,
                    kind,
                    title: String::new(),
                    messages: vec![],
                    layer: None,
                    changes: vec![change; changes],
                    usage: Usage::default(),
                    at: 0,
                    took_ms: 0,
                    typed: None,
                },
            }
        };
        let broken = || Event::Error {
            run: Some(1),
            text: "connection failed. What was done is kept. Say \"go on\" to continue from here."
                .into(),
        };
        let failed = |steps: Vec<Event>| {
            let mut all = vec![started(1, 0)];
            all.extend(steps);
            all.extend([broken(), ended(1, RunState::Failed)]);
            Script {
                answers: vec![all],
                ..Script::default()
            }
        };
        // Nothing was done, so there is nothing to look at and nothing to go on with.
        let (_, _, log, seen) = play(failed(vec![step(StepKind::User, 0)])).await;
        assert!(matches!(seen[0], Command::Prompt { at: 3, .. }));
        assert_eq!(log, "error: connection failed.\n");
        let (_, _, log, _) = play(failed(vec![step(StepKind::Model, 1)])).await;
        assert!(
            log.contains("rewind run --session s \"go on\"") && log.contains("nothing was applied"),
            "{log}"
        );

        let answers = vec![
            vec![started(1, 0), step(StepKind::Model, 0), ended(1, DONE)],
            vec![planned(false)],
        ];
        let (_, _, log, _) = play(Script {
            answers,
            ..Script::default()
        })
        .await;
        assert_eq!(log, "no files changed\n");
    }

    #[test]
    fn an_event_that_json_cannot_hold_is_replaced() {
        use std::os::unix::ffi::OsStringExt;
        let line = json_line(&Event::Ready {
            project: std::ffi::OsString::from_vec(vec![0xff]).into(),
            model: "m".into(),
            tree: Tree::default(),
        });
        let line: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(line["event"], "error");
    }
}
