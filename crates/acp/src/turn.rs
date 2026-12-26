//! What happens on a prompt: the model's work or one of the commands, and then the way into the user's folder.

use crate::calls;
use crate::editor::Edit;
use crate::rpc::Outcome;
use crate::session::{Apply, Session, chosen};
use crate::text::{clean, code, files, one_line};
use crate::{patch, prompt};
use rw_core::*;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;
use tokio::time::Instant;

/// Commands of this crate, next to those of the engine: name, arguments and explanation.
pub const OWN: [(&str, &str, &str); 5] = [
    (
        "apply",
        "",
        "Copy the changes of this session into your folder",
    ),
    (
        "apply-only",
        "[files]",
        "Copy only these files into your folder, or all but those that you changed too",
    ),
    (
        "undo",
        "",
        "Put back what the last apply replaced in your folder",
    ),
    ("changes", "", "Show what is not in your folder yet"),
    (
        "rewind",
        "[number]",
        "Go back to an earlier point, with the conversation and the files. Without a number: list them",
    ),
];

/// Some actions have no run and only answer. After that, a run gets this long to show up.
const QUIET: Duration = Duration::from_millis(300);
/// How long the engine may take before a run, for reading the files of a prompt.
const SLOW_START: Duration = Duration::from_secs(25);
/// The engine's words for its limit on turns.
const TOO_LONG: &str = "Stopped after ";
const NOT_COMPLETE: &str = "The reply hit the output limit";

/// More changes than this are only counted.
const MAX_LIST: usize = 40;
/// Bytes of diffs in one card.
const MAX_SHOWN: usize = 4 << 20;

enum End {
    Done,
    Cancelled,
    Failed(String),
}

/// `/name rest`, if it looks like a command.
fn command(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('/')?;
    let (name, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
    (!name.is_empty() && !name.contains('/')).then_some((name, rest.trim()))
}

fn stop(reason: &str) -> Outcome {
    Ok(json!({ "stopReason": reason }))
}

impl Session {
    pub async fn prompt(&mut self, id: Value, blocks: Vec<crate::wire::Block>) {
        self.now = Some(crate::session::Now {
            id: id.clone(),
            ..Default::default()
        });
        let outcome = match prompt::text(&self.project, blocks) {
            Err(fault) => Err(fault),
            Ok(prompt) => self.turn(prompt.text.clone()).await,
        };
        let worked = outcome.is_ok();
        self.tidy().await;
        if worked {
            self.touched().await;
        }
        self.out.peer.answer(&id, outcome).await;
    }

    async fn turn(&mut self, text: String) -> Outcome {
        self.mend().await;
        let from = self.tip;
        if let Some((name, args)) = command(&text)
            && OWN.iter().any(|o| o.0 == name)
        {
            self.own(name, args).await;
            return stop(if self.cancelled() {
                "cancelled"
            } else {
                "end_turn"
            });
        }
        let action =
            command(&text).filter(|(name, _)| self.actions.iter().any(|a| a.name == *name));
        // Checks are the only ones that work without a run.
        let runs = action.is_none_or(|a| a.0 != "check");
        let work = match action {
            Some((name, args)) => Command::Action {
                at: from,
                name: name.into(),
                args: args.into(),
            },
            None if self.plan => Command::Prompt {
                at: from,
                text: format!("/plan {text}"),
            },
            None => Command::Prompt { at: from, text },
        };
        // A model that was chosen just before is for this prompt.
        let limit = Instant::now() + SLOW_START;
        while self.switching() && !self.cancelled() && Instant::now() < limit {
            self.event_until(Some(limit)).await;
        }
        if self.cancelled() {
            return stop("cancelled");
        }
        self.expecting = true;
        self.send(work).await;
        let end = self.follow(runs).await;
        self.expecting = false;
        let changed = self.tree.path(self.tip).into_iter().filter(|s| *s > from);
        let changed = changed
            .filter_map(|s| self.tree.get(s))
            .any(|s| !s.changes.is_empty());
        let kept = "What it changed so far is in this session and not in your folder. `/changes` shows it, `/apply` copies it.";
        match end {
            End::Done => {
                if changed {
                    self.offer(self.apply).await;
                }
                stop(if self.cancelled() {
                    "cancelled"
                } else {
                    "end_turn"
                })
            }
            End::Cancelled => {
                if changed {
                    self.out.say(kept).await;
                }
                stop("cancelled")
            }
            End::Failed(why) => {
                let limit = [
                    (TOO_LONG, "max_turn_requests"),
                    (NOT_COMPLETE, "max_tokens"),
                ];
                let limit = limit.iter().find(|l| why.starts_with(l.0));
                if limit.is_some() {
                    self.out.say(&why).await;
                }
                if changed {
                    self.out.say(kept).await;
                }
                match limit {
                    Some((_, reason)) => stop(reason),
                    None => Err(anyhow::anyhow!(why).into()),
                }
            }
        }
    }

    /// Until the run that was asked for is over, or whatever else answers.
    async fn follow(&mut self, runs: bool) -> End {
        let mut limit: Option<Instant> = None;
        loop {
            let running = self.now.as_ref().and_then(|n| n.run);
            if running.is_some() {
                limit = None;
            } else if self.cancelled() {
                // A run that is about to start is waited for, or it would go on unseen. A check cannot be stopped, so
                // it goes on, but nobody waits for it.
                limit.get_or_insert(Instant::now() + if runs { SLOW_START } else { QUIET });
            }
            if limit.is_some_and(|l| l <= Instant::now()) {
                return match self.why.take() {
                    _ if self.cancelled() => End::Cancelled,
                    Some(why) => End::Failed(why),
                    None => End::Done,
                };
            }
            let event = self.event_until(limit).await;
            match event {
                Some(Event::RunChanged { run, state, note }) if Some(run) == running => match state
                {
                    RunState::Done { .. } => {
                        // What the engine has on record, such as whether anything was tested. A search says it itself.
                        if !note.trim().is_empty() && self.found.as_ref() != Some(&note) {
                            self.out.say(&clean(&note)).await;
                        }
                        return End::Done;
                    }
                    RunState::Cancelled => return End::Cancelled,
                    RunState::Failed => {
                        let why = self.why.take();
                        return End::Failed(why.unwrap_or_else(|| "The run failed.".into()));
                    }
                    _ => {}
                },
                Some(
                    Event::Notice { .. } | Event::Checked { .. } | Event::Error { run: None, .. },
                ) => {
                    limit = Some(Instant::now() + QUIET);
                }
                None if self.gone() => {
                    return End::Failed("The session has ended unexpectedly.".into());
                }
                _ => {}
            }
        }
    }

    /// Sends a command to the engine and waits for the event that answers it, or for the reason why not.
    async fn request(
        &mut self,
        command: Command,
        done: impl Fn(&Event) -> bool,
    ) -> Result<Event, String> {
        (self.expecting, self.why) = (true, None);
        self.send(command).await;
        let answer = loop {
            match self.event_until(None).await {
                Some(e) if done(&e) => break Ok(e),
                _ => {}
            }
            if let Some(why) = self.why.take() {
                break Err(why);
            }
            if self.gone() {
                break Err("The session has ended.".into());
            }
        };
        self.expecting = false;
        answer
    }

    /// An apply that a crash cut off comes first, since nothing can be applied before it is put right.
    async fn mend(&mut self) {
        for (id, n) in std::mem::take(&mut self.broken) {
            let title = "An earlier apply was cut off halfway";
            let text = format!(
                "It was about {} in your folder, which may be a mix of old and new now. Nothing can be applied until the old \
                 files are back.",
                files(n as usize)
            );
            let card = format!("restore-{}", now_ms());
            let tool = json!({
                "toolCallId": card, "title": title, "kind": "edit", "status": "pending", "content": [calls::text(text)],
            });
            let options = json!([
                {"optionId": "restore", "name": "Put the old files back", "kind": "allow_once"},
                {"optionId": "no", "name": "Not now", "kind": "reject_once"},
            ]);
            let yes = self.permission(tool, options, false).await.as_deref() == Some("restore");
            let undone = |e: &Event| matches!(e, Event::Unapplied { .. });
            let result = match yes {
                true => self
                    .request(Command::Restore { id: id.clone() }, undone)
                    .await
                    .map(|_| "The old files are back."),
                false => Err(
                    "The files were left as they are. You are asked again at the next prompt."
                        .into(),
                ),
            };
            let (status, text) = match &result {
                Ok(text) => ("completed", *text),
                Err(why) => ("failed", why.as_str()),
            };
            if result.is_err() {
                self.broken.push((id, n));
            }
            let update =
                json!({"toolCallId": card, "status": status, "content": [calls::text(text)]});
            self.out.update("tool_call_update", update).await;
        }
    }

    async fn permission(&mut self, tool: Value, options: Value, impatient: bool) -> Option<String> {
        let params = json!({"sessionId": &*self.out.id, "toolCall": tool, "options": options});
        let peer = self.out.peer.clone();
        let ask = async move { peer.ask("session/request_permission", params).await };
        let answer = self.during(ask, impatient).await?;
        chosen(&answer).map(String::from)
    }

    // ------------------------------------------------------------ commands

    async fn own(&mut self, name: &str, args: &str) {
        match name {
            "apply" => {
                if self.review(Some(Apply::Always), true).await == Review::Nothing {
                    self.out.say("There is nothing to apply: your folder has everything from this point.").await;
                }
            }
            "changes" => {
                if self.review(None, true).await == Review::Nothing {
                    self.out
                        .say("Your folder has everything from this point of the session.")
                        .await;
                }
            }
            "apply-only" => self.apply_only(args).await,
            "undo" => self.undo().await,
            _ => self.rewind(args).await,
        }
    }

    /// The engine knows which files these are. Here it is seen to that nothing unsaved in the editor is lost.
    async fn apply_only(&mut self, args: &str) {
        let step = self.tip;
        let planned = |e: &Event| matches!(e, Event::ApplyPlanned { step: s, .. } if *s == step);
        let text = match self.request(Command::PlanApply { step }, planned).await {
            Ok(Event::ApplyPlanned { plan, .. }) => {
                let named = |p: &PathBuf| {
                    let mut words = args
                        .split_whitespace()
                        .map(|w| w.trim_matches(['"', '\'', '@']));
                    args.is_empty() || words.any(|w| p.starts_with(w.trim_start_matches("./")))
                };
                let open: Vec<_> = plan.changes.iter().map(|c| c.path.clone()).collect();
                let mut unsaved = self.unseen(&open).await;
                unsaved.retain(|p| named(p));
                if unsaved.is_empty() {
                    self.copy_part(step, args).await
                } else {
                    Err(format!(
                        "These have text in your editor that is not saved, and it would be lost: {}.",
                        names(&unsaved)
                    ))
                }
            }
            Ok(_) => return,
            Err(why) => Err(why),
        };
        let text = text.unwrap_or_else(|why| format!("Your folder was not touched. {why}"));
        self.out.say(&text).await
    }

    async fn copy_part(&mut self, step: StepId, args: &str) -> Result<String, String> {
        let command = Command::Action {
            at: step,
            name: "apply-only".into(),
            args: args.into(),
        };
        let done = |e: &Event| matches!(e, Event::Applied { step: s, .. } if *s == step);
        let Event::Applied { id, files: n, .. } = self.request(command, done).await? else {
            return Err("The engine gave no answer.".into());
        };
        if !id.is_empty() {
            self.applied.push((id, n));
        }
        Ok(format!(
            "{} {} in your folder now. The rest stays in this session, and `/changes` shows it. `/undo` puts back what was \
             there before.",
            files(n as usize),
            if n == 1 { "is" } else { "are" }
        ))
    }

    async fn undo(&mut self) {
        let Some((id, n)) = self.applied.pop() else {
            let text = "Nothing was applied since this session was opened here, so there is nothing to put back.";
            return self.out.say(text).await;
        };
        let undone = |e: &Event| matches!(e, Event::Unapplied { .. });
        match self
            .request(Command::Unapply { id: id.clone() }, undone)
            .await
        {
            Ok(_) => {
                let text = format!(
                    "{} in your folder {} as before the last apply. The session still has the changes: `/apply` copies them \
                     again.",
                    files(n as usize),
                    if n == 1 { "is" } else { "are" }
                );
                self.out.say(&text).await
            }
            Err(why) => {
                self.applied.push((id, n));
                self.out.say(&format!("Nothing was put back. {why}")).await
            }
        }
    }

    async fn rewind(&mut self, args: &str) {
        let args = args.trim().trim_start_matches('#');
        if args.is_empty() {
            let text = self.points();
            return self.out.say(&text).await;
        }
        let step = args
            .parse()
            .ok()
            .and_then(|id: StepId| self.tree.get(id))
            .filter(|s| s.id != ROOT);
        let Some(step) = step.cloned() else {
            let text = format!("There is no step {}. `/rewind` lists them.", code(args));
            return self.out.say(&text).await;
        };
        let was = self.tip;
        // A prompt is there to be said in another way; anything else to go on from.
        let before = step.kind == StepKind::User && step.layer.is_none();
        let title = one_line(&step.title, 100);
        let place = if before {
            format!("before step {}", step.id)
        } else {
            format!("at step {}", step.id)
        };
        self.tip = if before {
            step.parent.unwrap_or(ROOT)
        } else {
            step.id
        };
        self.editor.forget();
        let mut text = format!(
            "Back {place}: **{title}**. Your next prompt goes on from there; the agent no longer knows what came after, \
             although your editor still shows it."
        );
        if was != self.tip {
            text += &format!("\n\nNothing is lost: `/rewind {was}` returns to where you were.");
        }
        if !self.applied.is_empty() {
            text += "\n\nYour folder stays as it is. `/undo` puts back what was there before the last apply, `/changes` shows how \
                the folder differs from this point.";
        }
        self.out.say(&text).await
    }

    /// The prompts of this line of the conversation, and other lines that were left.
    fn points(&self) -> String {
        let path = self.tree.path(self.tip);
        let steps = || path.iter().filter_map(|id| self.tree.get(*id));
        let mut out = String::new();
        for s in steps().filter(|s| s.kind == StepKind::User) {
            let next = steps()
                .filter(|n| n.id >= s.id)
                .skip(1)
                .take_while(|n| n.kind != StepKind::User);
            let mut paths: Vec<_> = next
                .chain([s])
                .flat_map(|n| &n.changes)
                .map(|c| &c.path)
                .collect();
            paths.sort();
            paths.dedup();
            let changed = match paths.len() {
                0 => String::new(),
                n => format!(" ({} changed)", files(n)),
            };
            out += &format!("- `{}` {}{changed}\n", s.id, one_line(&s.title, 120));
        }
        if out.is_empty() {
            return "Nothing was said yet, so there is nothing to go back to.".into();
        }
        format!("Go back to before one of these with `/rewind` and its number:\n\n{out}")
    }

    // ------------------------------------------------------------ into the user's folder

    /// After a turn that changed files.
    async fn offer(&mut self, how: Apply) {
        if self.review(Some(how), false).await == Review::Failed {
            self.out
                .say("The changes are kept in this session. `/apply` tries again.")
                .await;
        }
    }

    /// Shows what an apply would change, and does it as `how` says. None only shows it.
    async fn review(&mut self, how: Option<Apply>, explicit: bool) -> Review {
        let step = self.tip;
        let planned = |e: &Event| matches!(e, Event::ApplyPlanned { step: s, .. } if *s == step);
        self.commits = CommitPlan::default();
        let plan = match self.request(Command::PlanApply { step }, planned).await {
            Ok(Event::ApplyPlanned { plan, .. }) => plan,
            Ok(_) => return Review::Failed,
            Err(why) => {
                self.out
                    .say(&format!("Your folder was not touched. {why}"))
                    .await;
                return Review::Failed;
            }
        };
        let n = plan.changes.len();
        // Those are only brought when somebody has read what they are, and not by themselves after each turn.
        let mut take = self.commits.take(false);
        if n == 0 && (take.is_empty() || !explicit && how == Some(Apply::Always)) {
            if explicit && !plan.skipped.is_empty() {
                self.out.say(&left_out(&plan)).await;
                return Review::Shown;
            }
            return Review::Nothing;
        }
        if how == Some(Apply::Manual) {
            let text = format!(
                "{} changed in this session {} not in your folder yet. `/changes` shows them, `/apply` copies them.",
                files(n),
                if n == 1 { "is" } else { "are" }
            );
            self.out.say(&text).await;
            return Review::Shown;
        }
        let paths: Vec<PathBuf> = plan.changes.iter().map(|c| c.path.clone()).collect();
        let unsaved = self.unseen(&paths).await;
        let risky = self.risky(step, &plan).await;
        let blocked = !plan.conflicts.is_empty() || !unsaved.is_empty();
        let mut content = self.shown(step, &plan, &unsaved, &risky).await;
        let about = crate::commits::shown(&self.commits);
        if !about.is_empty() {
            let was = content[0]["content"]["text"].as_str().unwrap_or("");
            content[0] = calls::text(format!("{was}\n{about}").trim());
        }
        let what = match (n, take.is_empty()) {
            (_, true) => files(n),
            (0, _) => crate::commits::count(self.commits.commits.len()),
            _ => format!(
                "{} and {}",
                files(n),
                crate::commits::count(self.commits.commits.len())
            ),
        };
        let card = format!("apply-{step}-{}", now_ms());
        let (title, status) = match how {
            None => (format!("{what} not in your folder yet"), "completed"),
            Some(_) if blocked => (
                format!("Not applied: {what}, because of your own changes"),
                "failed",
            ),
            Some(_) => (format!("Apply {what} to your folder"), "pending"),
        };
        let places = paths
            .iter()
            .take(calls::MAX_DIFFS)
            .map(|p| calls::location(&self.project, p, None));
        let tool = json!({
            "toolCallId": card,
            "title": title,
            "kind": "edit",
            "status": status,
            "content": content,
            "locations": places.collect::<Vec<_>>(),
        });
        self.out.update("tool_call", tool.clone()).await;
        let Some(how) = how.filter(|_| !blocked) else {
            return Review::Shown;
        };
        if how == Apply::Ask || !explicit && !risky.is_empty() {
            let options = json!([
                {"optionId": "apply", "name": "Apply to my folder", "kind": "allow_once"},
                {"optionId": "always", "name": "Apply now, and after every turn of this session", "kind": "allow_always"},
                {"optionId": "no", "name": "Not now", "kind": "reject_once"},
            ]);
            match self.permission(tool, options, true).await.as_deref() {
                Some("apply") => {}
                Some("always") => {
                    self.apply = Apply::Always;
                    self.send_options().await;
                }
                _ => {
                    let update = json!({
                        "toolCallId": card,
                        "status": "failed",
                        "title": format!("Not applied: {what}. /apply copies them later"),
                    });
                    self.out.update("tool_call_update", update).await;
                    return Review::Shown;
                }
            }
        } else if !explicit {
            take = Take::default();
        }
        let result = self.copy(step, &paths, take).await;
        let (status, title, text) = match &result {
            Ok(text) => ("completed", format!("Applied {what} to your folder"), text),
            Err(why) => ("failed", format!("Not applied: {what}"), why),
        };
        let was = content[0]["content"]["text"].as_str().unwrap_or("");
        content[0] = calls::text(format!("{text}\n\n{was}"));
        let update =
            json!({"toolCallId": card, "status": status, "title": title, "content": content});
        self.out.update("tool_call_update", update).await;
        match result {
            Ok(_) => Review::Shown,
            Err(_) => Review::Failed,
        }
    }

    /// Copies the files and says how it went.
    async fn copy(
        &mut self,
        step: StepId,
        paths: &[PathBuf],
        take: Take,
    ) -> Result<String, String> {
        // Time has passed while the user was looking at the changes.
        let unsaved = self.unseen(paths).await;
        if !unsaved.is_empty() {
            return Err(format!(
                "You have typed in the editor meanwhile, and that would be lost: {}.",
                names(&unsaved)
            ));
        }
        let (editor, list) = (self.editor.clone(), paths.to_vec());
        let known = async move { editor.known_unsaved(list.iter()).await };
        let Some(known) = self.during(known, false).await else {
            return Err("The turn was stopped before.".into());
        };
        let done = |e: &Event| matches!(e, Event::Applied { step: s, .. } if *s == step);
        self.brought = None;
        let command = match take.is_empty() {
            true => Command::Apply { step },
            false => Command::ApplyWith { step, take },
        };
        let Event::Applied { id, files: n, .. } = self.request(command, done).await? else {
            return Err("The engine gave no answer.".into());
        };
        if !id.is_empty() {
            self.applied.push((id, n));
        }
        let mut text =
            "These files are in your folder now. `/undo` puts back what was there before."
                .to_string();
        if let Some(brought) = self.brought.take() {
            text += &crate::commits::told(&brought);
        }
        let editor = self.editor.clone();
        let stale = async move { editor.refresh(&known).await };
        let stale = self.during(stale, false).await.unwrap_or_default();
        if !stale.is_empty() {
            text += &format!(
                "\n\nYour editor still has older text of these open, which is not saved. The new files hold it already, so \
                 reload them from disk: {}.",
                names(&stale)
            );
        }
        Ok(text)
    }

    /// Files that the user is editing without having saved, and that the agent has not read like that.
    async fn unseen(&mut self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let (editor, paths) = (self.editor.clone(), paths.to_vec());
        let look = async move {
            let mut out = vec![];
            for path in paths {
                if editor.unseen(&path).await {
                    out.push(path);
                }
            }
            out
        };
        self.during(look, false).await.unwrap_or_default()
    }

    /// Files that do something by themselves, or lead elsewhere.
    async fn risky(&self, step: StepId, plan: &ApplyPlan) -> Vec<PathBuf> {
        let layer = self.tree.layers(step).last().copied();
        let diff = match (self.editor.files(), layer) {
            (Some(files), Some(layer)) => files.diff(layer, true).await.unwrap_or_default(),
            _ => String::new(),
        };
        let links: Vec<_> = patch::parse(&diff)
            .into_iter()
            .filter(|p| p.link)
            .map(|p| p.path)
            .collect();
        let there = plan
            .changes
            .iter()
            .filter(|c| c.kind != ChangeKind::Deleted)
            .map(|c| &c.path);
        there
            .filter(|p| calls::acts_alone(p) || links.contains(p))
            .cloned()
            .collect()
    }

    /// The changes in words, and then as diffs against the user's folder.
    async fn shown(
        &self,
        step: StepId,
        plan: &ApplyPlan,
        unsaved: &[PathBuf],
        risky: &[PathBuf],
    ) -> Vec<Value> {
        let mut out = String::new();
        if !plan.conflicts.is_empty() {
            out += &format!(
                "You and the agent changed the same lines of these: {}. The agent hears of it with your next prompt and can \
                 bring both together. `/apply-only` copies all the others now.\n\n",
                names(&plan.conflicts)
            );
        }
        if !unsaved.is_empty() {
            out += &format!(
                "These have text in your editor that is not saved and that the agent has not read. It would be lost, so \
                 nothing is copied: {}. Save them or put that text aside, then use `/apply`.\n\n",
                names(unsaved)
            );
        }
        if !out.is_empty() {
            out += "Nothing was copied. The agent's version is below.\n\n";
        }
        if !risky.is_empty() {
            out += &format!(
                "Look at these first. They can run by themselves, or lead out of the project: {}.\n\n",
                names(risky)
            );
        }
        for c in plan.changes.iter().take(MAX_LIST) {
            out += &format!("- {}\n", calls::line(c));
        }
        if plan.changes.len() > MAX_LIST {
            out += &format!("- and {} more\n", plan.changes.len() - MAX_LIST);
        }
        if !plan.skipped.is_empty() {
            out += &format!("\n{}", left_out(plan));
        }
        let mut content = vec![calls::text(out.trim_end())];
        let (Some(files), Some(layer)) =
            (self.editor.files(), self.tree.layers(step).last().copied())
        else {
            return content;
        };
        let mut room = MAX_SHOWN;
        for c in plan.changes.iter().take(calls::MAX_DIFFS) {
            let real = self.project.join(&c.path);
            let plain = match tokio::fs::symlink_metadata(&real).await {
                Ok(m) => m.is_file().then_some(true),
                Err(_) => Some(false),
            };
            let old = match plain {
                Some(true) => tokio::fs::read(&real)
                    .await
                    .ok()
                    .and_then(calls::string)
                    .map(Some),
                Some(false) => Some(None),
                None => None,
            };
            let new = match c.kind {
                ChangeKind::Deleted => Some(String::new()),
                _ => files
                    .read(layer, &c.path.to_string_lossy())
                    .await
                    .ok()
                    .flatten()
                    .and_then(calls::string),
            };
            let (Some(old), Some(new)) = (old, new) else {
                continue;
            };
            // Folders, permissions and links are only in the list.
            if old.as_ref() == Some(&new) {
                continue;
            }
            let size = old.as_ref().map_or(0, String::len) + new.len();
            if size > room {
                continue;
            }
            room -= size;
            content.push(calls::diff(
                &self.project,
                &Edit {
                    path: c.path.clone(),
                    old,
                    new,
                },
            ));
        }
        content
    }
}

#[derive(PartialEq)]
enum Review {
    /// There is nothing to apply.
    Nothing,
    Shown,
    Failed,
}

fn names(paths: &[PathBuf]) -> String {
    let mut out: Vec<_> = paths
        .iter()
        .take(20)
        .map(|p| code(&p.to_string_lossy()))
        .collect();
    if paths.len() > 20 {
        out.push(format!("and {} more", paths.len() - 20));
    }
    out.join(", ")
}

fn left_out(plan: &ApplyPlan) -> String {
    let line = |(path, why): &(PathBuf, String)| {
        format!(
            "- {}: {}\n",
            code(&path.to_string_lossy()),
            one_line(why, 200)
        )
    };
    let mut out: String = plan.skipped.iter().take(10).map(line).collect();
    if plan.skipped.len() > 10 {
        out += &format!("- and {} more\n", plan.skipped.len() - 10);
    }
    format!("Left out:\n\n{out}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        assert_eq!(command("/apply"), Some(("apply", "")));
        assert_eq!(command("/rewind  3 "), Some(("rewind", "3")));
        for other in ["apply", "/usr/bin/x is broken", "/ x", " /apply"] {
            assert_eq!(command(other), None, "{other}");
        }
    }
}
