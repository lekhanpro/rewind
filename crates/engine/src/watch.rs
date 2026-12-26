//! Noticing that a model goes round in circles: turns that bring nothing new, turns where everything fails, and text
//! that repeats itself without end. The model is told first; if that does not help, the run ends.

use crate::text::one_line;
use crate::title;
use rw_core::{Message, ToolCall};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

/// Turns in a row whose calls and results have all been there before.
const STALE_TELL: u32 = 2;
const STALE_STOP: u32 = 7;
/// Turns in a row in which every call failed.
const FAILED_TELL: u32 = 5;
const FAILED_STOP: u32 = 15;

/// This much of the same is no longer a table or a ruler.
const CHANT: usize = 4_000;
const LONGEST_VERSE: usize = 400;

#[derive(Default)]
pub struct Watch {
    seen: HashSet<u64>,
    stale: u32,
    failed: u32,
}

#[derive(Debug, PartialEq)]
pub enum Found {
    Nothing,
    /// For the model, after the results of this turn.
    Tell(String),
    /// Why the run ends, for the user.
    Stop(String),
}

impl Watch {
    /// Looks at one turn: a reply with the results of its calls.
    ///
    /// A turn is stale when each call has given just this result before in the run. That covers a call made over and over
    /// as well as longer patterns, and work that moves on never looks like it, because an edit or an error is new.
    pub fn turn(&mut self, messages: &[Message]) -> Found {
        let Some(Message::Assistant { calls, .. }) = messages.first() else {
            return Found::Nothing;
        };
        let result = |c: &ToolCall| {
            messages.iter().find_map(|m| match m {
                Message::Tool {
                    call_id,
                    output,
                    ok,
                } if *call_id == c.id => Some((*ok, output.as_str())),
                _ => None,
            })
        };
        // A list of things to do says nothing about what gets done.
        let work = calls
            .iter()
            .filter(|c| c.name != "todo" || calls.len() == 1);
        let done: Vec<_> = work.filter_map(|c| Some((c, result(c)?))).collect();
        let Some((last, _)) = done.last() else {
            return Found::Nothing;
        };
        let mut news = false;
        for (call, (ok, output)) in &done {
            news |= self.seen.insert(mark(call, *ok, output));
        }
        self.stale = if news { 0 } else { self.stale + 1 };
        let all_failed = done.iter().all(|(_, r)| !r.0);
        self.failed = if all_failed { self.failed + 1 } else { 0 };
        let what = one_line(&title::of_reply("", std::slice::from_ref(last)), 60);
        if self.stale >= STALE_STOP {
            return Found::Stop(format!(
                "Stopped because the model went round in circles: its last {} turns only repeated calls that gave the same \
                 results as before (such as: {what}). Tell it what to do differently, or go back to an earlier step.",
                self.stale
            ));
        }
        if self.failed >= FAILED_STOP {
            return Found::Stop(format!(
                "Stopped because nothing worked in the last {} turns; every call failed (the last one: {what}). Tell it \
                 what to do differently, or go back to an earlier step.",
                self.failed
            ));
        }
        if self.stale >= STALE_TELL && self.stale.is_multiple_of(STALE_TELL) {
            return Found::Tell(format!(
                "[Your last {} turns repeated calls that you had made before, with the same results. Doing it again will not \
                 change them. Use what you know, try another way, or tell the user what is blocking you. The run is \
                 stopped if this goes on.]",
                self.stale
            ));
        }
        if self.failed >= FAILED_TELL && self.failed.is_multiple_of(FAILED_TELL) {
            return Found::Tell(format!(
                "[Every call of your last {} turns has failed. Stop and find out why before you try again, take another way, \
                 or tell the user what is blocking you. The run is stopped if this goes on.]",
                self.failed
            ));
        }
        Found::Nothing
    }

    /// The user said something, so what was tried before may make sense again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Numbers do not count in results, as times and addresses differ on every run.
fn mark(call: &ToolCall, ok: bool, output: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    (call.name.as_str(), call.args.to_string(), ok).hash(&mut hash);
    for part in output.split(|c: char| c.is_ascii_digit()) {
        if !part.is_empty() {
            part.hash(&mut hash);
        }
    }
    hash.finish()
}

/// Reads a reply as it comes and tells when it only repeats itself.
#[derive(Default)]
pub struct Chant {
    tail: Vec<u8>,
    new: usize,
}

impl Chant {
    pub fn hears(&mut self, text: &str) -> bool {
        self.tail.extend_from_slice(text.as_bytes());
        self.new += text.len();
        if self.new < CHANT / 8 {
            return false;
        }
        self.new = 0;
        let extra = self.tail.len().saturating_sub(CHANT);
        self.tail.drain(..extra);
        self.tail.len() == CHANT && verse(&self.tail).is_some()
    }
}

/// The length of what is repeated.
fn verse(tail: &[u8]) -> Option<usize> {
    (1..=LONGEST_VERSE).find(|n| tail[*n..] == tail[..tail.len() - n])
}

/// The text without an endless repetition at its end, which would only invite the model to go on with it.
pub fn without_chant(text: &str) -> &str {
    let bytes = text.as_bytes();
    let Some(start) = bytes.len().checked_sub(CHANT) else {
        return text;
    };
    let Some(n) = verse(&bytes[start..]) else {
        return text;
    };
    let mut end = bytes.len();
    while end >= 2 * n && bytes[end - n..end] == bytes[end - 2 * n..end - n] {
        end -= n;
    }
    crate::text::head(text, end)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn turn(calls: &[(&str, bool, &str)]) -> Vec<Message> {
        let id = |n: usize| n.to_string();
        let call = |(n, c): (usize, &(&str, bool, &str))| ToolCall {
            id: id(n),
            name: "bash".into(),
            args: json!({"command": c.0}),
        };
        let mut out = vec![Message::Assistant {
            text: String::new(),
            calls: calls.iter().enumerate().map(call).collect(),
            opaque: None,
        }];
        out.extend(calls.iter().enumerate().map(|(n, c)| Message::Tool {
            call_id: id(n),
            output: c.2.into(),
            ok: c.1,
        }));
        out
    }

    /// Per turn: nothing, told or stopped.
    fn watch(turns: impl Iterator<Item = Vec<Message>>) -> String {
        let mut w = Watch::default();
        let mut out = String::new();
        for t in turns {
            out.push(match w.turn(&t) {
                Found::Nothing => '.',
                Found::Tell(_) => 't',
                Found::Stop(_) => 's',
            });
            if out.ends_with('s') {
                break;
            }
        }
        out
    }

    #[test]
    fn repeating_is_told_and_then_stopped() {
        let same = || turn(&[("make", false, "error in 0.53s")]);
        assert_eq!(watch((0..20).map(|_| same())), "..t.t.ts");
        // A pattern of three, and results that differ only in numbers.
        let names = ["a", "b", "c"];
        let pattern = (0..30).map(|n| turn(&[(names[n % 3], true, &format!("took {n} ms"))]));
        assert_eq!(watch(pattern), "....t.t.ts");
    }

    #[test]
    fn work_that_moves_on_is_left_alone() {
        // The same failing test again and again, with another edit before each.
        let fixing = (0..60).map(|n| match n % 2 {
            0 => turn(&[(&format!("edit {n}"), true, "ok")]),
            _ => turn(&[("make test", false, "1 failed")]),
        });
        assert_eq!(watch(fixing), ".".repeat(60));
        // Looking again at one thing beside something new.
        let both = (0..30).map(|n| turn(&[("cat a", true, "a"), (&format!("cat {n}"), true, "b")]));
        assert_eq!(watch(both), ".".repeat(30));
    }

    #[test]
    fn nothing_but_failures_ends_too() {
        let names: Vec<_> = (0..40).map(|n| format!("try {n}")).collect();
        let all = names.iter().map(|n| turn(&[(n, false, "no")]));
        assert_eq!(watch(all), "....t....t....s");
    }

    #[test]
    fn endless_text_is_noticed() {
        let mut c = Chant::default();
        let line = "I will now check the file again.\n";
        let heard = (0..500).position(|_| c.hears(line)).unwrap();
        assert!((120..150).contains(&heard), "{heard}");
        let mut c = Chant::default();
        assert!(!(0..2000).any(|n| c.hears(&format!("{n}: a line like the others\n"))));

        let text = format!("So.\n{}", line.repeat(300));
        assert_eq!(without_chant(&text), format!("So.\n{line}"));
        for fine in ["", "short", &format!("{line}{}", "x y z 1 2 3 ".repeat(20))] {
            assert_eq!(without_chant(fine), fine);
        }
        without_chant(&"é".repeat(9000));
    }
}
