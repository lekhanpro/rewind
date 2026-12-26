//! Runs without a model taking turns: the user's own command, a summary on request, a search for the step that broke
//! something. They are runs so that they show progress and can be cancelled.

use crate::context;
use crate::run::{End, Run};
use crate::session::NewStep;
use crate::text::one_line;
use crate::tools::{Cx, Tool};
use crate::{Engine, compact, lock};
use anyhow::{Context, anyhow};
use futures::FutureExt;
use rw_core::*;
use serde_json::json;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;
use tokio::task::JoinSet;

pub enum Work {
    Shell(String),
    /// With what the summary must cover above all.
    Compact(String),
    Bisect(String),
}

impl Engine {
    pub fn solo(self: &Arc<Self>, jobs: &mut JoinSet<()>, at: StepId, work: Work) {
        if lock(&self.session).tree.get(at).is_none() {
            return self.error(None, format!("There is no step {at}."));
        }
        if matches!(&work, Work::Shell(line) if line.trim().is_empty()) {
            return self.error(None, "The command is empty.");
        }
        let id = self.next_run.fetch_add(1, Ordering::Relaxed);
        let mut run = self.launch(id, at, None, 0, &self.stop);
        lock(&self.open).insert(id);
        if matches!(work, Work::Shell(_)) {
            run.programs = self.take_programs(at, id);
        }
        jobs.spawn(async move {
            let end = async {
                match work {
                    Work::Shell(line) => run.shell(line).await,
                    Work::Compact(keep) => run.compact(&keep).await,
                    Work::Bisect(line) => run.bisect(line).await,
                }
            };
            let end = AssertUnwindSafe(end).catch_unwind().await;
            let end = end.unwrap_or_else(|_| Err(anyhow!("internal error: the run crashed")));
            let (state, note) = run.outcome(end);
            run.close(state, note).await;
        });
    }
}

impl Run {
    /// Runs a command of the user and keeps it as a step, which the model reads as a message.
    async fn shell(&mut self, line: String) -> anyhow::Result<End> {
        let started = Instant::now();
        let engine = self.engine.clone();
        self.settle_programs().await;
        let layer = engine.open_layer(self.tip).await?;
        self.share_programs(layer);
        let call = ToolCall {
            id: format!("shell_{layer}"),
            name: "bash".into(),
            args: json!({"command": line}),
        };
        self.state(RunState::Working, "");
        engine.emit(Event::ToolStarted {
            run: self.id,
            call: call.clone(),
        });
        let tool = Tool::shell(line.clone(), engine.opts.auto_network);
        let hosts = engine.reachable();
        let cx = Cx {
            files: &*engine.files,
            limits: &engine.opts.limits,
            layer,
            hosts: &hosts,
            cancel: &self.cancel,
        };
        let result = AssertUnwindSafe(tool.run(&cx, self.live(&call.id)));
        let result = result.catch_unwind().await;
        let result = result.unwrap_or_else(|_| Err(anyhow!("internal error: the command crashed")));
        let (_, output) = self.settle(&call, result);
        let changes = match engine.files.commit(layer).await {
            Ok(changes) => changes,
            Err(e) => {
                engine.abandon(layer, Some(self.id)).await;
                return Err(e.context("cannot save the file changes of this command"));
            }
        };
        let text = format!("I ran this command in the project myself:\n\n$ {line}\n\n{output}");
        self.tip = engine.add_step(NewStep {
            parent: self.tip,
            run: self.id,
            kind: StepKind::User,
            title: one_line(&format!("! {line}"), 60),
            messages: vec![Message::User { text }],
            layer: Some(layer),
            changes,
            usage: Usage::default(),
            took_ms: started.elapsed().as_millis() as u64,
            typed: None,
        })?;
        self.keep_programs(true).await;
        Ok(if self.cancel.is_cancelled() {
            End::Cancelled
        } else {
            End::Done(String::new())
        })
    }

    /// Replaces the whole conversation up to here with a summary, for every run that goes on from here.
    async fn compact(&mut self, keep: &str) -> anyhow::Result<End> {
        let parts = self.parts();
        self.tell_hidden();
        let last = parts.last().context("there is nothing to summarise")?.step;
        let size = |note: Option<&compact::Note>| context::size(&context::build(&parts, note));
        let before = size(None);
        anyhow::ensure!(
            before >= 500,
            "The conversation is still short, so there is nothing to gain from a summary."
        );
        if let Some(own) = &self.engine.own {
            // It has no turns, in which this would be done.
            self.ext = Some(self.engine.reload().await.unwrap_or_else(|| own.ext()));
            self.ask_about_hooks().await?;
            self.may_summarise(Some(keep.into())).await?;
        }
        let Some(note) = self
            .summarise(&parts, 0, parts.len() - 1, Some(keep))
            .await?
        else {
            return Ok(End::Cancelled);
        };
        let after = size(Some(&note));
        anyhow::ensure!(
            after < before,
            "The summary came out no shorter than the conversation, so it is not used."
        );
        self.keep_note(last, true);
        self.engine.emit(Event::Compacted {
            run: self.id,
            before: before as u64,
            after: after as u64,
        });
        Ok(End::Done(String::new()))
    }
}
