//! `rewind run`: one prompt or race without the interface.

use anyhow::{Context, Result, bail};
use rw_core::*;
use rw_tui::clean;
use serde_json::json;
use std::{collections::BTreeMap, io::Write, time::Instant};
use tokio::sync::mpsc;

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
}

struct Lane {
    number: u32,
    tip: StepId,
    end: Option<RunState>,
    since: Instant,
}

struct Runner<'a> {
    job: &'a Job,
    out: &'a mut (dyn Write + Send),
    log: &'a mut (dyn Write + Send),
    lanes: BTreeMap<RunId, Lane>,
    winner: Option<StepId>,
    plan: Option<ApplyPlan>,
    applied: Option<u32>,
    /// The last text written to `out` did not end its line.
    mid_line: bool,
}

/// Plays the job to its end and returns the exit code. `stop` ends it early.
pub async fn run(
    job: &Job,
    cmds: mpsc::Sender<Command>,
    mut events: mpsc::Receiver<Event>,
    stop: CancellationToken,
    out: &mut (dyn Write + Send),
    log: &mut (dyn Write + Send),
) -> Result<u8> {
    let mut r = Runner {
        job,
        out,
        log,
        lanes: BTreeMap::new(),
        winner: None,
        plan: None,
        applied: None,
        mid_line: false,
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
            let _ = r.show(&event);
        }
    }
    let code = result?;
    r.finish(code)?;
    Ok(code)
}

impl Runner<'_> {
    async fn play(
        &mut self,
        cmds: &mpsc::Sender<Command>,
        events: &mut mpsc::Receiver<Event>,
    ) -> Result<u8> {
        let send = async |c| cmds.send(c).await.context("the engine stopped");
        let text = self.job.prompt.clone();
        // A single attempt with a check is a race of one.
        let racing = self.job.race.is_some() || self.job.check.is_some();
        send(if racing {
            Command::Race {
                at: ROOT,
                text,
                lanes: self.job.race.unwrap_or(1),
                check: self.job.check.clone(),
            }
        } else {
            Command::Prompt { at: ROOT, text }
        })
        .await?;

        loop {
            let event = self.next(events).await?;
            match event {
                Event::Error { run: None, .. } if self.lanes.is_empty() => return Ok(FAILED),
                Event::Ask { id, .. } => {
                    self.say("Nobody can answer here, so the answer is no. Use --allow-network to allow it.")?;
                    send(Command::Answer { id, yes: false }).await?;
                }
                Event::RaceEnded { .. } => break,
                Event::RunChanged { .. }
                    if !racing && self.lanes.values().all(|l| l.end.is_some()) =>
                {
                    break;
                }
                _ => {}
            }
        }

        let done = |l: &Lane| matches!(l.end, Some(RunState::Done { .. }));
        let checked = self.job.check.is_some();
        let code = if self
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
        };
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
        send(Command::Apply { step }).await?;
        loop {
            match self.next(events).await? {
                Event::Applied { .. } => return Ok(OK),
                Event::Error { run: None, .. } => return Ok(NOT_APPLIED),
                _ => {}
            }
        }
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
        self.show(&event)?;
        Ok(event)
    }

    fn note(&mut self, event: &Event) {
        match event {
            Event::RunStarted {
                run, from, lane, ..
            } => {
                let lane = Lane {
                    number: lane + 1,
                    tip: *from,
                    end: None,
                    since: Instant::now(),
                };
                self.lanes.insert(*run, lane);
            }
            Event::StepAdded { step } => {
                if let Some(lane) = self.lanes.get_mut(&step.run) {
                    lane.tip = step.id;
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
            Event::RaceEnded { winner, .. } => self.winner = *winner,
            Event::ApplyPlanned { plan, .. } => self.plan = Some(plan.clone()),
            Event::Applied { files, .. } => self.applied = Some(*files),
            _ => {}
        }
    }

    /// Progress for people goes to `log`, so that `out` holds only the answer.
    fn say(&mut self, line: impl AsRef<str>) -> Result<()> {
        if std::mem::take(&mut self.mid_line) {
            writeln!(self.out)?;
            self.out.flush()?;
        }
        writeln!(self.log, "{}", clean(line.as_ref()))?;
        Ok(())
    }

    fn show(&mut self, event: &Event) -> Result<()> {
        if self.job.json {
            writeln!(self.out, "{}", serde_json::to_string(event)?)?;
            self.out.flush()?;
            return Ok(());
        }
        let several = self.job.race.is_some_and(|n| n > 1);
        let tag = |run: &RunId| match self.lanes.get(run) {
            Some(l) if several => format!("[{}] ", l.number),
            _ => String::new(),
        };
        match event {
            Event::Ready { model, .. } => {
                self.say(format!("model {model}, session {}", self.job.session))
            }
            // Several answers at once would be unreadable; each is kept in the session.
            Event::Text { text, .. } if !several => {
                let text = clean(text);
                write!(self.out, "{text}")?;
                self.out.flush()?;
                if let Some(last) = text.chars().last() {
                    self.mid_line = last != '\n';
                }
                Ok(())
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
                self.say(format!("{}{} {args}", tag(run), call.name))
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
                self.say(format!("{}  failed: {last}", tag(run)))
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
                // After a failed check this is the end of its output, whose own end says the most.
                let start = note.char_indices().rev().nth(119).map_or(0, |(i, _)| i);
                let note = match (note.is_empty(), start) {
                    (true, _) => String::new(),
                    (_, 0) => format!(": {note}"),
                    _ => format!(": ...{}", &note[start..]),
                };
                self.say(format!("{}{what}{note}", tag(run)))
            }
            Event::Ask {
                run,
                question,
                detail,
                ..
            } => self.say(format!("{}{question} {detail}", tag(run))),
            Event::Error { run, text } => {
                let tag = run.as_ref().map(tag).unwrap_or_default();
                self.say(format!("{tag}error: {text}"))
            }
            _ => Ok(()),
        }
    }

    fn finish(&mut self, code: u8) -> Result<()> {
        let step = self.result();
        if self.job.json {
            let line = json!({
                "event": "finished",
                "exit_code": code,
                "session": self.job.session,
                "step": step,
                "changes": self.plan.as_ref().map(|p| &p.changes),
                "applied": self.applied,
            });
            writeln!(self.out, "{line}")?;
            return Ok(self.out.flush()?);
        }
        if let Some(plan) = self.plan.take() {
            if let Some(lane) = self.lanes.values().find(|l| Some(l.tip) == self.winner)
                && self.lanes.len() > 1
            {
                let number = lane.number;
                self.say(format!("attempt {number} won"))?;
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
                ))?;
            }
            for (path, why) in &plan.skipped {
                self.say(format!("  left out {}: {why}", path.display()))?;
            }
            for path in plan.conflicts.iter().filter(|_| !self.job.apply) {
                self.say(format!(
                    "  you changed {} meanwhile, so applying would be refused",
                    path.display()
                ))?;
            }
            if plan.changes.is_empty() {
                self.say("no files changed")?;
            }
        }
        match (code, self.applied) {
            (_, Some(n)) => self.say(format!(
                "applied {n} file{} to your folder",
                if n == 1 { "" } else { "s" }
            )),
            (INTERRUPTED, _) => self.say("interrupted; your folder was not changed by this run"),
            _ => self.say(format!(
                "nothing was applied; look at it with: rewind --session {}",
                self.job.session
            )),
        }
    }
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
        };
        let stop = CancellationToken::new();
        if s.stop {
            stop.cancel();
        }
        let (mut out, mut log) = (vec![], vec![]);
        let code = run(&job, cmd_tx, event_rx, stop, &mut out, &mut log)
            .await
            .unwrap();
        let text = |v| String::from_utf8(v).unwrap();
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
}
