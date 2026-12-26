//! Checks: a shell command on the files of one step, in a layer that is thrown away. And finding the step that broke
//! one.

use crate::run::{End, Run};
use crate::text::{cut_middle, last_lines, one_line};
use crate::tools::Cx;
use crate::{Engine, lock};
use anyhow::Context;
use futures::FutureExt;
use rw_core::*;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use tokio::task::JoinSet;

pub struct Checked {
    pub passed: bool,
    /// For the user, when it failed.
    pub note: String,
    pub output: String,
}

impl Engine {
    /// A new layer on top of the files at `step`.
    pub async fn open_layer(&self, step: StepId) -> anyhow::Result<LayerId> {
        let parents = lock(&self.session).tree.layers(step);
        self.open_on(parents).await
    }

    /// The same on any committed layers, root first.
    pub async fn open_on(&self, parents: Vec<LayerId>) -> anyhow::Result<LayerId> {
        let layer = lock(&self.session).take_layer()?;
        let opened = self.files.begin(layer, &parents).await;
        opened.context("cannot open a layer for this step")?;
        Ok(layer)
    }

    pub async fn abandon(&self, layer: LayerId, run: Option<RunId>) {
        if let Err(e) = self.files.abandon(layer).await {
            self.error(run, format!("cannot discard a layer: {e:#}"));
        }
    }

    pub async fn check(
        &self,
        step: StepId,
        command: String,
        cancel: &CancellationToken,
        mut live: impl FnMut(String) + Send,
    ) -> anyhow::Result<Checked> {
        let layer = self.open_layer(step).await?;
        self.share_programs(step, layer);
        let hosts = self.reachable();
        let cx = Cx {
            files: &*self.files,
            limits: &self.opts.limits,
            layer,
            hosts: &hosts,
            cancel,
        };
        let timeout = self.opts.check_timeout_secs;
        let result = cx.exec(command, timeout, false, |(_, text)| live(text));
        let result = result.await;
        self.abandon(layer, None).await;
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
        let output = cut_middle(result.output, self.opts.limits.result_bytes());
        let output = format!("{}\n[{how}]", output.trim_end());
        Ok(Checked {
            passed,
            note,
            output: output.trim_start_matches('\n').into(),
        })
    }

    /// Checks one step in the background and says how it went.
    pub fn check_step(self: &Arc<Self>, jobs: &mut JoinSet<()>, step: StepId, line: String) {
        if line.trim().is_empty() {
            return self.error(
                None,
                "The check is empty. Give a command, such as: make test",
            );
        }
        if lock(&self.session).tree.get(step).is_none() {
            return self.error(None, format!("There is no step {step}."));
        }
        let engine = self.clone();
        jobs.spawn(async move {
            let Ok(_turn) = engine.checks.acquire().await else {
                return;
            };
            if engine.stop.is_cancelled() {
                return;
            }
            let check = engine.check(step, line.clone(), &engine.stop, |_| {});
            let checked = AssertUnwindSafe(check).catch_unwind().await;
            match checked {
                _ if engine.stop.is_cancelled() => {}
                Ok(Ok(c)) => engine.emit(Event::Checked {
                    step,
                    command: line,
                    passed: c.passed,
                    note: c.note,
                }),
                Ok(Err(e)) => engine.error(None, format!("The check could not run: {e:#}")),
                Err(_) => engine.error(None, "internal error: the check crashed"),
            }
        });
    }
}

impl Run {
    /// Finds the first step on the way here whose files fail the check while those before it pass.
    pub async fn bisect(&mut self, line: String) -> anyhow::Result<End> {
        anyhow::ensure!(
            !line.trim().is_empty(),
            "Give the command that fails now, such as: make test"
        );
        let from = self.tip;
        // Steps that changed no files are like the ones before them.
        let steps: Vec<StepId> = {
            let session = lock(&self.engine.session);
            let path = session.tree.path(from).into_iter();
            let steps = path.filter_map(|id| session.tree.get(id));
            let steps = steps.filter(|s| s.layer.is_some() || s.id == ROOT);
            steps.map(|s| s.id).collect()
        };
        let ended = |step: Option<StepId>, note: String| {
            self.engine.emit(Event::BisectEnded {
                from,
                step,
                note: note.clone(),
            });
            Ok(End::Done(note))
        };
        // The files before the first step are the last ones known to be good, so both ends are looked at first.
        let (mut good, mut bad) = (0, steps.len() - 1);
        let mut why = match self.try_step(steps[bad], &line).await? {
            None => return Ok(End::Cancelled),
            Some(c) if c.passed => {
                return ended(
                    None,
                    "The check passes here, so there is nothing to find.".into(),
                );
            }
            Some(c) => c.note,
        };
        match if bad == good {
            None
        } else {
            self.try_step(steps[good], &line).await?
        } {
            _ if self.cancel.is_cancelled() => return Ok(End::Cancelled),
            Some(c) if c.passed => {}
            _ => {
                let note = "The check already fails on your project as it is, before any step.";
                return ended(None, note.into());
            }
        }
        while bad - good > 1 {
            let middle = good + (bad - good) / 2;
            match self.try_step(steps[middle], &line).await? {
                None => return Ok(End::Cancelled),
                Some(c) if c.passed => good = middle,
                Some(c) => (bad, why) = (middle, c.note),
            }
        }
        ended(Some(steps[bad]), why)
    }

    /// None when cancelled.
    async fn try_step(&self, step: StepId, line: &str) -> anyhow::Result<Option<Checked>> {
        let note = format!("step {step}: {}", one_line(line, 80));
        self.state(RunState::Checking, note);
        let checked = self.engine.check(step, line.into(), &self.cancel, |_| {});
        let checked = checked.await;
        if self.cancel.is_cancelled() {
            return Ok(None);
        }
        let checked = checked?;
        self.engine.emit(Event::Checked {
            step,
            command: line.into(),
            passed: checked.passed,
            note: checked.note.clone(),
        });
        Ok(Some(checked))
    }
}
