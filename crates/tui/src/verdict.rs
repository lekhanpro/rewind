//! What is known about the files at a step: which test or check ran on them, how it ended, and whether anything has
//! changed since.

use crate::{
    app::App,
    draw::{talk::outcome, verbs},
};
use rw_core::*;
use std::collections::HashMap;

/// How a test or check ended, and which one it was.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub ok: bool,
    pub command: String,
}

/// What a bisect tried, for as long as its result is open. It answers one question of its own and never takes the place
/// of what a step says about itself.
#[derive(Clone, Debug, Default)]
pub(crate) struct Bisect {
    pub command: String,
    pub marks: HashMap<StepId, bool>,
}

/// The last thing known on the way to a step.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Last {
    pub verdict: Verdict,
    pub step: StepId,
    /// Files changed after it, so it says nothing about how they are now.
    pub stale: bool,
}

impl App {
    /// How the files were at this step. A check with the same command is the newer answer; one with another command
    /// can only add bad news.
    pub(crate) fn verdict(&self, step: &Step) -> Option<Verdict> {
        match (outcome(step), self.checks.get(&step.id)) {
            (Some(own), Some(c)) if own.command != c.command && !own.ok => Some(own),
            (_, Some(c)) => Some(c.clone()),
            (own, None) => own,
        }
    }

    /// The same for the files at the end of a way through the tree.
    pub(crate) fn last_result(&self, at: StepId) -> Option<Last> {
        let mut stale = false;
        for id in self.tree.path(at).into_iter().rev() {
            let step = self.tree.get(id)?;
            if let Some(verdict) = self.verdict(step) {
                let after = !self.checks.contains_key(&id) && changed_after_test(step);
                return Some(Last {
                    verdict,
                    step: id,
                    stale: stale || after,
                });
            }
            stale |= !step.changes.is_empty();
        }
        None
    }

    /// The last test or check on the way to what is in view failed, whatever else was done since.
    pub(crate) fn went_wrong(&self) -> bool {
        self.last_result(self.anchor())
            .is_some_and(|l| !l.verdict.ok)
    }

    /// The same for the files that a review is about. What came after them without changing any still counts.
    pub(crate) fn result_for(&self, step: StepId) -> Option<Last> {
        let here = self.anchor();
        let ahead = self.tree.path(here).into_iter().rev();
        let untouched = ahead
            .take_while(|&s| s != step)
            .all(|s| self.tree.get(s).is_some_and(|s| s.changes.is_empty()));
        let same = untouched && self.tree.path(here).contains(&step);
        self.last_result(if same { here } else { step })
    }

    /// A bisect is over once somebody goes on.
    pub(crate) fn forget_bisect(&mut self) {
        if !self.live().any(|r| r.state == RunState::Checking) {
            self.bisect = None;
        }
    }
}

/// Files were changed by a call that came after the last test of its own step.
fn changed_after_test(step: &Step) -> bool {
    let calls = step.messages.iter().flat_map(|m| match m {
        Message::Assistant { calls, .. } => calls.as_slice(),
        _ => &[],
    });
    let calls: Vec<&ToolCall> = calls.collect();
    let test = calls.iter().rposition(|c| verbs::is_test(c));
    !step.changes.is_empty()
        && test.is_some_and(|t| {
            let changes = |c: &&&ToolCall| {
                matches!(c.name.as_str(), "write" | "edit") || verbs::command(c).is_some()
            };
            calls[t + 1..].iter().any(|c| changes(&c))
        })
}

/// A command by the test it names, if it names one: "test_five" for "python3 -m unittest test_cart.Prices.test_five".
pub(crate) fn short_command(line: &str) -> &str {
    let last = line.split_whitespace().last().unwrap_or(line);
    let name = match last.rsplit_once("::") {
        Some((_, name)) => name,
        None if last.contains('/') => return line,
        None => last.rsplit_once('.').map_or("", |(_, name)| name),
    };
    let word = |c: char| c.is_alphanumeric() || c == '_';
    if name.chars().count() >= 5 && name.chars().all(word) {
        name
    } else {
        line
    }
}

#[cfg(test)]
#[test]
fn a_command_goes_by_the_test_it_names() {
    for (line, short) in [
        (
            "python3 -m unittest test_cart.Prices.test_five",
            "test_five",
        ),
        ("pytest tests/test_cart.py::test_five", "test_five"),
        ("cargo test cart::tests::five_off", "five_off"),
        ("python3 -m unittest", "python3 -m unittest"),
        ("npm test -- cart.test.js", "npm test -- cart.test.js"),
        ("node tests/cart.js", "node tests/cart.js"),
        ("make check", "make check"),
        ("", ""),
    ] {
        assert_eq!(short_command(line), short, "{line}");
    }
}
