//! `/goal`: the model is sent back to work until something holds. A command decides that, or the model says so and
//! names what shows it.

use crate::run::{End, Run};
use crate::text::{cut_middle, one_line, plain};
use crate::tools;
use crate::{Engine, lock};
use anyhow::{Context, ensure};
use rw_core::*;
use serde::Deserialize;
use serde_json::json;

/// The tool with which the model says whether it is there.
pub const TOOL: &str = "goal";
/// Begins a message that sends the model on.
pub const MARK: &str = "[Rewind: goal, ";
const ROUNDS: u32 = 10;
const MOST_ROUNDS: u32 = 100;
/// So often in a row may the same thing go wrong.
const SAME: u32 = 3;
const MAX_TEXT: usize = 4_000;

/// What the user wants.
#[derive(Clone, Debug, PartialEq)]
pub struct Wish {
    pub rounds: u32,
    /// In the user's words, or the command.
    pub text: String,
    /// `text` is a command whose exit code decides.
    pub check: bool,
}

/// A goal that a run works on.
pub struct Goal {
    pub run: RunId,
    pub wish: Wish,
    /// From 1.
    round: u32,
    /// What went wrong last, and how often in a row.
    last: Option<(Miss, u32)>,
    /// What the model said about it in this round: whether it is reached, and what shows that.
    word: Option<(bool, String)>,
    /// Files changed after it said so.
    stale: bool,
}

/// What comes after `/goal`.
pub fn read(args: &str) -> anyhow::Result<Wish> {
    let args = args.trim();
    let (first, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
    let (rounds, text) = match first.parse::<u32>() {
        Ok(n) => (n, rest.trim()),
        Err(_) => (ROUNDS, args),
    };
    ensure!(
        !text.is_empty(),
        "Say what is to be reached, such as: /goal the parser accepts trailing commas, or: /goal check: make test"
    );
    ensure!(
        (1..=MOST_ROUNDS).contains(&rounds),
        "A goal can have 1 to {MOST_ROUNDS} rounds."
    );
    let command = text
        .get(..6)
        .filter(|t| t.eq_ignore_ascii_case("check:"))
        .map(|_| text[6..].trim());
    ensure!(
        command != Some(""),
        "Name the command that decides, such as: /goal check: make test"
    );
    ensure!(
        text.len() <= MAX_TEXT,
        "The goal is too long. Say the most important in up to {MAX_TEXT} bytes, and the rest in a prompt before it."
    );
    Ok(Wish {
        rounds,
        text: command.unwrap_or(text).into(),
        check: command.is_some(),
    })
}

/// What the model gets instead of the line that the user typed.
pub fn for_model(args: &str) -> String {
    match read(args) {
        Ok(Wish {
            text, check: true, ..
        }) => format!(
            "Work until this command succeeds: `{text}`\n\nIt is run on your files whenever you say that you are done, and \
             only its exit code decides."
        ),
        Ok(wish) => format!("Work until this goal is reached:\n\n{}", wish.text),
        Err(_) => args.into(),
    }
}

fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.into(),
        description: "Say whether the goal of the user is reached. Look at the result or run it first, and call this in a \
                      reply of its own, before your last answer. Without it you are sent back to work."
            .into(),
        schema: json!({
            "type": "object",
            "properties": {
                "reached": {"type": "boolean"},
                "evidence": {
                    "type": "string",
                    "description": "What shows it, such as a command you ran and its result. If it is not reached: what is \
                                    missing.",
                },
            },
            "required": ["reached", "evidence"],
            "additionalProperties": false,
        }),
    }
}

/// An output without what is different every time it runs, such as how long it took.
fn steady(output: &str) -> String {
    let units = [
        "s", "ms", "us", "µs", "ns", "sec", "secs", "second", "seconds", "min",
    ];
    let number =
        |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_digit() || ".:,".contains(c));
    let text = plain(output);
    let words: Vec<&str> = text.split_whitespace().collect();
    let bare = |w: &str| {
        w.trim_matches(|c: char| !c.is_alphanumeric() && c != 'µ')
            .to_string()
    };
    let mut out: Vec<&str> = vec![];
    for (n, word) in words.iter().enumerate() {
        let w = bare(word);
        let digits = w.trim_end_matches(|c: char| c.is_alphabetic());
        let took = number(digits) && units.contains(&&w[digits.len()..]);
        let next = || {
            words
                .get(n + 1)
                .is_some_and(|u| units.contains(&bare(u).as_str()))
        };
        let clock = number(&w) && w.matches(':').count() == 2;
        let address = w.starts_with("0x");
        if !(took || number(&w) && next() || clock || address) {
            out.push(word);
        }
    }
    out.join(" ")
}

fn rounds(n: u32) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{n} round{s}")
}

impl Wish {
    fn shown(&self) -> String {
        let text = one_line(&self.text, 200);
        match self.check {
            true => format!("`{text}` succeeds"),
            false => text,
        }
    }
}

impl Goal {
    fn info(&self) -> GoalInfo {
        GoalInfo {
            run: self.run,
            text: self.wish.text.clone(),
            check: self.wish.check,
            round: self.round,
            rounds: self.wish.rounds,
        }
    }
}

impl Engine {
    /// The goal in a prompt, when it is one that can start now.
    pub fn wish(&self, text: &str, race: bool) -> anyhow::Result<Option<Wish>> {
        let Some(args) = crate::context::goal(text) else {
            return Ok(None);
        };
        let wish = read(args)?;
        ensure!(
            !race,
            "A race has no goal. Give it a check instead, and the lane that passes wins."
        );
        ensure!(
            lock(&self.goal).is_none(),
            "The agent works on a goal already. /goal shows it, and /goal off ends it."
        );
        ensure!(
            wish.check || lock(&self.model).guest.is_none(),
            "A guest cannot say whether a goal is reached. Name a command that decides, such as: /goal check: make test"
        );
        Ok(Some(wish))
    }

    pub fn set_goal(&self, run: RunId, wish: Wish) {
        let goal = Goal {
            run,
            wish,
            round: 1,
            last: None,
            word: None,
            stale: false,
        };
        let info = goal.info();
        *lock(&self.goal) = Some(goal);
        self.emit(Event::Goal { goal: Some(info) });
    }

    /// Takes the goal away from `run`, or from whoever has it.
    pub fn drop_goal(&self, run: Option<RunId>) -> Option<Goal> {
        let gone = lock(&self.goal).take_if(|g| run.is_none_or(|r| r == g.run))?;
        self.emit(Event::Goal { goal: None });
        Some(gone)
    }

    /// For a run that ended while its goal was still on.
    pub fn end_goal(&self, run: RunId, state: RunState) {
        let Some(goal) = self.drop_goal(Some(run)) else {
            return;
        };
        let why = match state {
            RunState::Cancelled => "you stopped the agent",
            _ => "the agent could not go on",
        };
        let text = format!(
            "It ended in round {} of {}, because {why}: {}",
            goal.round,
            goal.wish.rounds,
            goal.wish.shown()
        );
        self.notice("The goal is off", text);
    }

    /// `/goal` alone and `/goal off`. False for anything else.
    pub fn about_goal(&self, args: &str) -> bool {
        let text = match args {
            "" => match &*lock(&self.goal) {
                None => "No goal is set. `/goal <text>` has the agent work until it is reached, and `/goal check: <command>` until \
                         that command succeeds. `/goal 20 <text>` allows 20 rounds instead of 10."
                    .into(),
                Some(goal) => {
                    let last = goal.last.as_ref();
                    let last = last.map_or(String::new(), |(m, _)| format!(" The last one: {}", m.why));
                    format!(
                        "{}\nRound {} of {}.{last}\n/goal off ends it, and esc stops the agent as well.",
                        goal.wish.shown(),
                        goal.round,
                        goal.wish.rounds
                    )
                }
            },
            "off" => match self.drop_goal(None) {
                Some(goal) => format!(
                    "It is off, in round {}. The agent finishes what it is at and is not sent back to work.",
                    goal.round
                ),
                None => "No goal is set.".into(),
            },
            _ => return false,
        };
        self.notice("Goal", text);
        true
    }
}

/// What came out of a round that did not reach it.
#[derive(Clone)]
struct Miss {
    /// Without what differs every time, so it is the same for two rounds that went wrong in the same way.
    key: String,
    /// In one sentence, for the user.
    why: String,
    /// For the model.
    say: String,
}

impl Run {
    pub fn offer_goal(&mut self) {
        let goal = lock(&self.engine.goal);
        // With a command the model has no say.
        self.judges = goal
            .as_ref()
            .is_some_and(|g| g.run == self.id && !g.wish.check);
        drop(goal);
        if self.judges {
            self.tools.push(spec());
        }
    }

    pub fn say_goal(&self, call: &ToolCall, truncated: bool) -> anyhow::Result<String> {
        #[derive(Deserialize)]
        struct Args {
            reached: bool,
            evidence: String,
        }
        let args: Args = serde_json::from_value(tools::args(call, truncated)?)
            .with_context(|| format!("Wrong arguments for `{TOOL}`"))?;
        let evidence = one_line(&args.evidence, 1000);
        ensure!(
            !evidence.is_empty(),
            "`evidence` is empty. Say what shows it, such as a command you ran and its result."
        );
        let mut goal = lock(&self.engine.goal);
        let Some(goal) = goal.as_mut().filter(|g| g.run == self.id) else {
            return Ok("The user has taken the goal back. Finish with your answer.".into());
        };
        (goal.word, goal.stale) = (Some((args.reached, evidence)), false);
        Ok(match args.reached {
            true => "Noted. Finish with your answer to the user.",
            false => "Noted. Go on with what is missing.",
        }
        .into())
    }

    /// Files are different now from what the model spoke about.
    pub fn goal_stale(&self) {
        if let Some(goal) = lock(&self.engine.goal)
            .as_mut()
            .filter(|g| g.run == self.id)
        {
            goal.stale |= goal.word.is_some();
        }
    }

    /// The model is done. How the run ends, or None when it is sent back to work.
    pub async fn finish_goal(&mut self) -> anyhow::Result<Option<End>> {
        let engine = self.engine.clone();
        let of_mine = |goal: &Option<Goal>| {
            goal.as_ref()
                .filter(|g| g.run == self.id)
                .map(|g| g.wish.clone())
        };
        let done = || Ok(Some(End::Done(String::new())));
        let Some(wish) = of_mine(&lock(&engine.goal)) else {
            return done();
        };
        let result = match wish.check {
            true => {
                self.state(RunState::Checking, one_line(&wish.text, 80));
                let checked = self.run_check(wish.text.clone()).await;
                if self.cancel.is_cancelled() {
                    return Ok(Some(End::Cancelled));
                }
                let checked = checked.context("The check of the goal could not run")?;
                match checked.passed {
                    true => Ok(format!("`{}` succeeds", one_line(&wish.text, 80))),
                    false => Err(self.missed_check(&wish, checked.note, &checked.output)),
                }
            }
            false => self.verdict(&wish),
        };
        let miss = match result {
            Ok(how) => {
                let Some(goal) = engine.drop_goal(Some(self.id)) else {
                    return done();
                };
                let mut facts = self.facts();
                if wish.check {
                    // The one that decides has just been run.
                    facts = facts.replace("No test or build was run.", "");
                }
                let note = format!("Goal reached in {}: {how}. {facts}", rounds(goal.round));
                return Ok(Some(End::Done(note.trim_end().into())));
            }
            Err(miss) => miss,
        };
        let (round, again) = {
            let mut goal = lock(&engine.goal);
            let Some(goal) = goal.as_mut().filter(|g| g.run == self.id) else {
                // Taken back while the check ran.
                return done();
            };
            let before = goal.last.take().filter(|(m, _)| m.key == miss.key);
            let again = before.map_or(1, |(_, n)| n + 1);
            goal.last = Some((miss.clone(), again));
            (goal.round, again)
        };
        let why = if again >= SAME {
            format!(
                "Stopped in round {round} of {}, because the same went wrong {SAME} times in a row.",
                wish.rounds
            )
        } else if round >= wish.rounds {
            format!("The goal was not reached in {}.", rounds(round))
        } else {
            String::new()
        };
        if !why.is_empty() {
            engine.drop_goal(Some(self.id));
            return Ok(Some(End::Unfinished(format!("{why} {}", miss.why))));
        }
        self.next_round(miss.say)?;
        Ok(None)
    }

    fn next_round(&mut self, say: String) -> anyhow::Result<()> {
        let engine = self.engine.clone();
        let info = {
            let mut goal = lock(&engine.goal);
            let Some(goal) = goal.as_mut().filter(|g| g.run == self.id) else {
                return Ok(());
            };
            goal.round += 1;
            (goal.word, goal.stale) = (None, false);
            goal.info()
        };
        let (round, rounds) = (info.round, info.rounds);
        engine.emit(Event::Goal { goal: Some(info) });
        let text = format!("{MARK}round {round} of {rounds}]\n{say}");
        let title = format!("Goal, round {round} of {rounds}");
        self.tip = engine.add_titled(self.tip, title, text, vec![], self.id)?;
        Ok(())
    }

    fn missed_check(&self, wish: &Wish, note: String, output: &str) -> Miss {
        let most = self.engine.opts.limits.output_bytes / 2;
        Miss {
            key: steady(output),
            why: note,
            say: format!(
                "`{}` does not succeed yet:\n\n{}\n\nGo on until it does. Fix the cause, and leave the check itself as it is.",
                one_line(&wish.text, 1000),
                cut_middle(output.trim().into(), most)
            ),
        }
    }

    /// What the model itself says about the goal.
    fn verdict(&self, wish: &Wish) -> Result<String, Miss> {
        let (word, stale) = match &*lock(&self.engine.goal) {
            Some(goal) => (goal.word.clone(), goal.stale),
            None => (None, false),
        };
        let goal = one_line(&wish.text, 1000);
        let how = format!(
            "The goal: {goal}\nIf it is reached, look at the result and call `{TOOL}` with what shows it, in a reply of its own. \
             If not, go on with the work."
        );
        Err(match word {
            Some((true, evidence)) if !stale => return Ok(evidence.trim_end_matches('.').into()),
            Some((true, _)) => Miss {
                key: "stale".into(),
                why: "The agent changed files after it had said that the goal is reached.".into(),
                say: format!(
                    "Files changed after you had looked, so what you said may no longer hold.\n{how}"
                ),
            },
            Some((false, missing)) => Miss {
                key: steady(&missing),
                why: format!("The agent says what is missing: {missing}"),
                say: format!("You said that the goal is not reached yet: {missing}\n{how}"),
            },
            None => Miss {
                key: String::from("silent"),
                why: "The agent did not say whether it is reached.".into(),
                say: format!("You stopped without saying whether the goal is reached.\n{how}"),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goals_are_read() {
        let wish = |rounds, text: &str, check| Wish {
            rounds,
            text: text.into(),
            check,
        };
        for (args, want) in [
            ("all tests pass", wish(10, "all tests pass", false)),
            (" 20  all pass ", wish(20, "all pass", false)),
            ("check: make test", wish(10, "make test", true)),
            ("3 Check:make", wish(3, "make", true)),
            ("20x faster", wish(10, "20x faster", false)),
            ("überall é", wish(10, "überall é", false)),
        ] {
            assert_eq!(read(args).unwrap(), want, "{args}");
        }
        for bad in ["", "7", "0 x", "101 x", "check:", "5 check: "] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_same_failure_is_recognised() {
        let same = |a: &str, b: &str| assert_eq!(steady(a), steady(b), "{a} | {b}");
        same("FAILED in 0.31s", "FAILED in 0.29s");
        same("Ran 9 tests in 0.002 seconds", "Ran 9 tests in 1.4 seconds");
        same("at 0x7f01 [12:03:59] x", "at 0x7e44 [12:04:07] x");
        same("\u{1b}[31mbad\u{1b}[0m (12ms)", "bad (9ms)");
        for (a, b) in [
            ("3 failed", "2 failed"),
            ("a.rs:12:5 bad", "a.rs:14:5 bad"),
            ("assert 1 == 2", "assert 1 == 3"),
        ] {
            assert_ne!(steady(a), steady(b));
        }
    }
}
