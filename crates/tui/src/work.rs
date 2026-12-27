//! How much it does by itself, and what follows from that when a turn ends.

use crate::{
    app::{App, Tone},
    dial::{Stop, What},
    risk,
};
use rw_core::*;

/// Files the user would have to put right by hand are never copied without a question.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Work {
    /// Works on a copy. What comes of it waits for `/apply`.
    #[default]
    Ask,
    /// Finished work goes into the folder.
    Edits,
    /// That, and a check answers what would be a question, where it has no doubt.
    Auto,
    /// Looks around and writes a plan.
    Plan,
}

impl Work {
    pub(crate) const ALL: [Work; 4] = [Work::Plan, Work::Ask, Work::Edits, Work::Auto];

    pub(crate) fn id(self) -> &'static str {
        match self {
            Work::Ask => "ask",
            Work::Edits => "edits",
            Work::Auto => "auto",
            Work::Plan => "plan",
        }
    }
    pub(crate) fn name(self) -> &'static str {
        match self {
            Work::Ask => "ask first",
            Work::Edits => "accept edits",
            Work::Auto => "auto",
            Work::Plan => "plan",
        }
    }
    /// With the sign that says at a glance whether it goes on by itself.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Work::Ask => "Build",
            Work::Edits => "▸▸ Accept edits",
            Work::Auto => "▸▸ Auto",
            Work::Plan => "‖ Plan",
        }
    }
    pub(crate) fn about(self) -> &'static str {
        match self {
            Work::Ask => "Works on a copy of your project. Nothing arrives before you say /apply",
            Work::Edits => "Finished work goes into your folder by itself. /unapply takes it back",
            Work::Auto => {
                "The same, and a second look decides about the network. It asks when in doubt"
            }
            Work::Plan => "Only reads, and writes a plan for you to agree to",
        }
    }
    pub(crate) fn find(word: &str) -> Option<Work> {
        Some(match word.trim().to_lowercase().as_str() {
            "ask" | "ask first" | "build" | "default" | "manual" | "normal" => Work::Ask,
            "edits" | "edit" | "accept" | "accept edits" | "accept-edits" | "acceptedits" => {
                Work::Edits
            }
            "auto" => Work::Auto,
            "plan" => Work::Plan,
            _ => return None,
        })
    }
    fn applies(self) -> bool {
        matches!(self, Work::Edits | Work::Auto)
    }
}

/// Finished work on its way into the folder.
#[derive(Debug)]
pub(crate) struct Landing {
    step: StepId,
    plan: Option<ApplyPlan>,
}

impl App {
    pub(crate) fn plan(&self) -> bool {
        self.work == Work::Plan
    }

    pub(crate) fn set_work(&mut self, work: Work) {
        if self.work == work {
            return;
        }
        let auto = |w| w == Work::Auto;
        if auto(self.work) != auto(work) {
            self.outbox.push(Command::Auto { on: auto(work) });
        }
        self.work = work;
        self.changed();
    }

    /// shift+tab: from the careful to the free ones, then the plan.
    pub(crate) fn next_work(&mut self) {
        let next = match self.work {
            Work::Ask => Work::Edits,
            Work::Edits => Work::Auto,
            Work::Auto => Work::Plan,
            Work::Plan => Work::Ask,
        };
        self.set_work(next);
        self.say(next.about(), Tone::Plain);
    }

    fn stop_of(work: Work) -> Stop {
        Stop {
            id: work.id().into(),
            name: work.name().into(),
            about: work.about().into(),
        }
    }

    pub(crate) fn dial_mode(&mut self) {
        let at = Work::ALL.iter().position(|w| *w == self.work);
        let stops = Work::ALL.into_iter().map(Self::stop_of).collect();
        self.open_dial(What::Mode, stops, at.unwrap_or(1));
    }

    pub(crate) fn take_mode(&mut self, id: &str) {
        let Some(work) = Work::find(id) else { return };
        self.set_work(work);
        self.say(work.about(), Tone::Good);
    }

    /// A plan is there, and nothing was said since.
    pub(crate) fn has_plan(&self) -> bool {
        let at = self.anchor();
        self.plan()
            && self.planned == Some(at)
            && self.live().next().is_none()
            && self.tree.children(at).next().is_none()
    }

    /// Enter on an empty line below a plan: who carries it out, and how freely.
    pub(crate) fn dial_build(&mut self) {
        let stops = [Work::Ask, Work::Edits, Work::Auto].map(Self::stop_of);
        self.open_dial(What::Build, stops.to_vec(), 0);
    }

    pub(crate) fn build_plan(&mut self, id: &str) {
        let Some(work) = Work::find(id) else { return };
        self.set_work(work);
        self.planned = None;
        self.prompt("Carry out the plan above.".into());
    }

    /// ctrl+s: puts the draft aside, or brings back the one that was.
    pub(crate) fn stash(&mut self) {
        let here = !self.editor.is_empty();
        let old = self.stash.take();
        if here {
            self.stash = Some(self.editor.take());
        }
        let said = match (here, old) {
            (false, None) => "Nothing is put aside. ctrl+s does that with what you write",
            (true, None) => "Put aside. ctrl+s brings it back",
            (here, Some(old)) => {
                self.editor.set(&old);
                match here {
                    true => "The two have changed places",
                    false => "Here it is again",
                }
            }
        };
        self.refresh_popup();
        self.say(said, Tone::Plain);
    }

    /// The leads at work, with their names.
    pub(crate) fn leads(&self) -> Vec<(RunId, &'static str, &str)> {
        let at_work = self.runs.values().filter(|r| r.active());
        at_work
            .filter_map(|r| Some((r.id, r.lead?.name(), r.title.as_str())))
            .collect()
    }

    /// "@Mochi use the old names" goes to that lead alone. False when nobody at work has that name.
    pub(crate) fn tell_lead(&mut self, line: &str) -> bool {
        let Some((name, text)) = line
            .strip_prefix('@')
            .and_then(|l| l.split_once(char::is_whitespace))
        else {
            return false;
        };
        let name = name.trim_end_matches([':', ',']);
        let leads = self.leads();
        let Some(&(run, name, _)) = leads.iter().find(|l| l.1.eq_ignore_ascii_case(name)) else {
            return false;
        };
        let text = text.trim().to_string();
        if text.is_empty() {
            return false;
        }
        self.outbox.push(Command::Steer { run, text });
        self.say(format!("{name} reads it next"), Tone::Good);
        true
    }

    /// A turn of the user's own has ended well, at `last`.
    pub(crate) fn turn_ended(&mut self, last: StepId) {
        if self.plan() {
            self.planned = Some(last);
        }
        if !self.work.applies() || self.unapplied() == 0 || self.anchor() != last {
            return;
        }
        if self.went_wrong() {
            return self.say(
                "The last test failed, so nothing went into your folder. /apply does it anyway",
                Tone::Plain,
            );
        }
        self.landing = Some(Landing {
            step: last,
            plan: None,
        });
        self.outbox.push(Command::PlanApply { step: last });
        self.ask_diff(last, true);
    }

    pub(crate) fn landing_planned(&mut self, step: StepId, plan: &ApplyPlan) {
        if let Some(l) = self.landing.as_mut().filter(|l| l.step == step) {
            l.plan = Some(plan.clone());
        }
        self.land();
    }

    /// Copies the files once it is known what they are, unless one of them deserves a look.
    pub(crate) fn land(&mut self) {
        let Some(l) = &self.landing else { return };
        let (step, Some(plan)) = (l.step, &l.plan) else {
            return;
        };
        let Some(diff) = self.diffs.get(&(step, true)) else {
            return;
        };
        // The user is reading it already, or has gone elsewhere, or changed their mind.
        if self.page.is_some() || self.anchor() != step || !self.work.applies() {
            self.landing = None;
            return;
        }
        let name = |c: &Change| c.path.to_string_lossy().into_owned();
        let risky = plan.changes.iter().find(|c| {
            let file = diff.iter().find(|f| f.path == name(c));
            !risk::by_itself(c, file).is_empty()
        });
        let stop = if let Some(c) = plan.conflicts.first() {
            let c = crate::clean::visible_name(&c.to_string_lossy());
            Some(format!("You changed {c} as well, so nothing was copied"))
        } else {
            risky.map(|c| {
                let c = crate::clean::visible_name(&name(c));
                format!("{c} can start something by itself, so nothing was copied")
            })
        };
        let empty = plan.changes.is_empty();
        self.landing = None;
        match stop {
            Some(why) => self.say(format!("{why}. /apply shows it"), Tone::Plain),
            None if empty => {}
            None => self.outbox.push(Command::Apply { step }),
        }
    }
}
