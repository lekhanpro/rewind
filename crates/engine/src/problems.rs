//! What language servers and compilers say about the files a step has changed. New problems go back to the model with
//! the results of that step; what is found later goes with those of a later one, and at the latest when the model
//! believes that it is done.

use crate::run::Run;
use crate::text::cut_middle;
use crate::{Diagnose, Engine, Findings, lock};
use rw_core::*;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Once the model is done, the last look may take this long, or the usual time if that is more.
const LAST_LOOK: Duration = Duration::from_secs(10);
/// A step that changed nothing only picks up what is there.
const PICK_UP: Duration = Duration::from_millis(300);
const QUIET: Duration = Duration::from_millis(400);
/// How often a run is sent back to work because of errors.
const MAX_AGAIN: u32 = 2;
/// Less than what commands may return: these come on top.
const MAX_TEXT: usize = 8_000;

#[derive(Default)]
pub struct Problems {
    /// Changed files that nobody has looked at to the end.
    open: BTreeSet<PathBuf>,
    /// What was reported for the last step that changed files.
    told: Option<(StepId, Vec<Diagnostic>)>,
    again: u32,
    /// Why nobody looked at the last changes to the end.
    pub left: Option<String>,
}

impl Engine {
    /// None when it is turned off or not there.
    pub fn diagnose(&self) -> Option<&Arc<dyn Diagnose>> {
        let on = self.diagnosing.load(Ordering::Relaxed);
        self.opts.diagnose.as_ref().filter(|_| on)
    }

    /// The answer to `/diagnostics`.
    pub fn about_diagnose(&self, args: &str) -> String {
        let Some(tools) = &self.opts.diagnose else {
            return "Changed files are not checked for problems here. In your config, [diagnostics] turns it on.".into();
        };
        match args {
            "" => {}
            "on" | "off" => self.diagnosing.store(args == "on", Ordering::Relaxed),
            _ => return "Use /diagnostics, /diagnostics on or /diagnostics off.".into(),
        }
        if !self.diagnosing.load(Ordering::Relaxed) {
            return "Off until you quit. /diagnostics on turns it on again.".into();
        }
        format!(
            "On: after each step the model hears of new problems in the files it changed. /diagnostics off turns it \
             off.\n\n{}",
            tools.status()
        )
    }
}

impl Run {
    /// The model has read this file, so it may change it next.
    pub fn may_change(&self, layer: LayerId, path: &str) {
        let looks = self.plan || self.agent.as_ref().is_some_and(|a| a.shared.is_some());
        if let Some(tools) = self.engine.diagnose().filter(|_| !looks) {
            tools.prepare(layer, &[path.into()]);
        }
    }

    async fn find_problems(&mut self, layer: LayerId, budget: Duration) -> Option<Findings> {
        let tools = self.engine.diagnose()?.clone();
        let paths: Vec<PathBuf> = self.problems.open.iter().cloned().collect();
        let work = async {
            let work = tools.after(layer, &paths, budget);
            tokio::pin!(work);
            // Most answers are there at once, and need no word about them.
            if let Ok(found) = tokio::time::timeout(QUIET, &mut work).await {
                return found;
            }
            self.state(
                RunState::Working,
                "Looking for problems in the changed files",
            );
            work.await
        };
        let found = tokio::select! {
            _ = self.cancel.cancelled() => return None,
            found = work => found,
        };
        if found.complete {
            self.problems.open.clear();
        }
        Some(found)
    }

    /// Looks at the files after a step, whose layer is closed by now, and adds what is new to its last result. The
    /// answer is for `report`, once the step has its number.
    pub async fn look_after(
        &mut self,
        layer: Option<LayerId>,
        changes: &[Change],
        messages: &mut [Message],
    ) -> Option<Findings> {
        self.engine.diagnose()?;
        let paths = changes.iter().map(|c| c.path.clone());
        self.problems.open.extend(paths);
        if self.problems.open.is_empty() || self.cancel.is_cancelled() {
            return None;
        }
        // Steps without a layer have the files of the one before.
        let layer = match layer {
            Some(layer) => layer,
            None => self.engine.layer_at(self.tip).ok()??,
        };
        let budget = match changes.is_empty() {
            true => PICK_UP,
            false => self.engine.opts.diagnose_for,
        };
        let found = self.find_problems(layer, budget).await?;
        if !found.items.is_empty()
            && let Some(output) = last_result(messages)
        {
            output.push_str(&format!("\n\n[{}]\n{}", heading(&found), text(&found)));
        }
        Some(found)
    }

    /// Tells the interface. All that is reported about the same files is one list, on the step that changed them last.
    pub fn report(&mut self, found: Option<Findings>, step: StepId, changed: bool) {
        if changed || self.problems.told.is_none() {
            self.problems.told = Some((step, vec![]));
        }
        let Some(found) = found else { return };
        let looked = found.complete && !found.checked.is_empty();
        if found.items.is_empty() && !(changed && looked) {
            return;
        }
        if let Some((step, items)) = &mut self.problems.told {
            items.extend(found.items);
            let (step, items) = (*step, items.clone());
            self.engine.emit(Event::Diagnostics { step, items });
        }
    }

    /// The model is done. If nobody has looked at its last changes to the end, there is a bit more time for that now.
    /// True when there are errors it does not know of and it has to go on.
    pub async fn finish_problems(&mut self) -> anyhow::Result<bool> {
        self.problems.left = None;
        if self.problems.open.is_empty() || self.engine.diagnose().is_none() {
            return Ok(false);
        }
        let Some(layer) = self.engine.layer_at(self.tip)? else {
            return Ok(false);
        };
        let budget = match self.engine.opts.diagnose_for {
            // The user wants no waiting at all.
            Duration::ZERO => PICK_UP,
            usual => usual.max(LAST_LOOK),
        };
        let Some(found) = self.find_problems(layer, budget).await else {
            return Ok(false);
        };
        // Whatever is still open belongs to nobody after this.
        self.problems.open.clear();
        let news = |note: &String| lock(&self.engine.noted).insert(note.clone());
        self.problems.left =
            Some(found.note.clone()).filter(|n| !found.complete && !n.is_empty() && news(n));
        let errors = found.items.iter().any(|d| d.severity == Severity::Error);
        let message = format!(
            "[Not from the user: {}]\n{}\nFix those that come from your changes. If one can stay, say why.",
            heading(&found),
            text(&found)
        );
        self.report(Some(found), self.tip, false);
        if !errors || self.problems.again >= MAX_AGAIN {
            return Ok(false);
        }
        self.problems.again += 1;
        self.tip = self.engine.add_titled(
            self.tip,
            "New problems in the changed files".into(),
            message,
            vec![],
            self.id,
        )?;
        Ok(true)
    }
}

fn heading(found: &Findings) -> String {
    match found.checked.is_empty() {
        true => "New problems after these changes, found so far".into(),
        false => format!(
            "New problems after these changes, found by {}",
            found.checked.join(" and ")
        ),
    }
}

fn text(found: &Findings) -> String {
    cut_middle(found.text.trim_end().to_string(), MAX_TEXT)
}

/// The output of the last tool. Pictures may come after it.
pub fn last_result(messages: &mut [Message]) -> Option<&mut String> {
    messages.iter_mut().rev().find_map(|m| match m {
        Message::Tool { output, .. } => Some(output),
        _ => None,
    })
}

/// So that nothing that runs beside the engine outlives it for long.
pub async fn shutdown(engine: &Engine) {
    if let Some(tools) = &engine.opts.diagnose {
        let _ = tokio::time::timeout(Duration::from_secs(3), tools.shutdown()).await;
    }
}
