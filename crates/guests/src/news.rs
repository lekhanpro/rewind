//! What a guest says while it works, in Rewind's words.

use rw_core::{CancellationToken, Change, Event, LayerId, Message, RunId, Todo, ToolCall, Usage};
use std::fmt;
use tokio::sync::mpsc;

#[derive(Debug)]
pub enum News {
    Text(String),
    Thinking(String),
    ToolStarted(ToolCall),
    ToolOutput {
        call_id: String,
        text: String,
    },
    ToolEnded {
        call_id: String,
        ok: bool,
        output: String,
    },
    /// All that was said and done since the last one belongs together now, with the files it changed.
    Step(Draft),
    Todos(Vec<Todo>),
    /// It cannot go on without an answer.
    Ask(Ask),
    /// How full its model's context is.
    Context {
        used: u64,
        limit: u64,
    },
    /// Its model's server asked for patience.
    Wait {
        seconds: u64,
        reason: String,
    },
    /// Something the user should know that the guest did not say itself.
    Note(String),
    /// It has said nothing for so long. It may think, or be stuck: the user decides.
    Quiet {
        seconds: u64,
    },
    /// This was meant to reach it while it works, but it cannot be told anything now. Send it as the next prompt.
    Unheard(String),
}

impl News {
    /// Those that need nothing but the number of the run.
    pub fn event(&self, run: RunId) -> Option<Event> {
        Some(match self {
            News::Text(text) => Event::Text {
                run,
                text: text.clone(),
            },
            News::Thinking(text) => Event::Thinking {
                run,
                text: text.clone(),
            },
            News::ToolStarted(call) => Event::ToolStarted {
                run,
                call: call.clone(),
            },
            News::ToolOutput { call_id, text } => Event::ToolOutput {
                run,
                call_id: call_id.clone(),
                text: text.clone(),
            },
            News::ToolEnded {
                call_id,
                ok,
                output,
            } => Event::ToolEnded {
                run,
                call_id: call_id.clone(),
                ok: *ok,
                output: output.clone(),
            },
            News::Todos(items) => Event::Todos {
                run,
                items: items.clone(),
            },
            News::Context { used, limit } => Event::Context {
                run,
                used: *used,
                limit: *limit,
            },
            News::Wait { seconds, reason } => Event::Waiting {
                run,
                until: rw_core::now_ms() + seconds * 1000,
                reason: reason.clone(),
            },
            News::Step(_)
            | News::Ask(_)
            | News::Note(_)
            | News::Quiet { .. }
            | News::Unheard(_) => {
                return None;
            }
        })
    }
}

/// A step of the tree without its number and title, which whoever keeps the tree gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    /// One reply, and the results of all tools it called.
    pub messages: Vec<Message>,
    /// Already committed. None when it changed nothing.
    pub layer: Option<LayerId>,
    pub changes: Vec<Change>,
    pub usage: Usage,
    pub took_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Read,
    Edit,
    Command,
    Network,
    /// The guest wants to know something, rather than to be allowed something.
    Question,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub about: String,
}

/// A question of the guest. Dropping it without an answer says no.
#[derive(Debug)]
pub struct Ask {
    pub kind: Kind,
    /// One line, with the name of the guest.
    pub question: String,
    /// The whole command, or the whole paths.
    pub detail: String,
    /// The call it is about, as in `ToolStarted`.
    pub call_id: Option<String>,
    /// For a permission: how the guest describes "yes, and do not ask again". None when it has no such answer.
    pub always: Option<String>,
    /// For a question.
    pub choices: Vec<Choice>,
    /// More than one of them can be chosen.
    pub several: bool,
    /// Something else can be typed as well.
    pub typed: bool,
    pub(crate) reply: Reply,
    pub(crate) withdrawn: CancellationToken,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Yes,
    /// Only where `always` offers it. Otherwise the same as yes.
    Always,
    No,
    /// To a question: labels of the choices, or what was typed.
    Said(Vec<String>),
}

impl Ask {
    pub fn answer(mut self, answer: Answer) {
        self.reply.send(answer);
    }

    /// For an interface that only knows yes and no. Yes to a question takes its first choice.
    pub fn decide(self, yes: bool) {
        let first = self.choices.first().map(|c| c.label.clone());
        let answer = match (yes, self.kind, first) {
            (false, ..) => Answer::No,
            (true, Kind::Question, Some(label)) => Answer::Said(vec![label]),
            (true, Kind::Question, None) => Answer::No,
            (true, ..) => Answer::Yes,
        };
        self.answer(answer);
    }

    /// Comes back when nobody waits for the answer any more, so that the question can go from the screen.
    pub async fn withdrawn(&self) {
        self.withdrawn.cancelled().await
    }

    /// The same as `withdrawn`, to keep apart from the question.
    pub fn until_withdrawn(&self) -> CancellationToken {
        self.withdrawn.clone()
    }
}

#[derive(Debug)]
pub(crate) struct Reply {
    pub to: Option<mpsc::UnboundedSender<(String, Answer)>>,
    pub key: String,
}

impl Reply {
    fn send(&mut self, answer: Answer) {
        if let Some(to) = self.to.take() {
            let _ = to.send((std::mem::take(&mut self.key), answer));
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.send(Answer::No);
    }
}

/// How a turn ended that did not fail.
#[derive(Clone, Debug, PartialEq)]
pub struct End {
    pub stop: Stop,
    /// What was used after the last step.
    pub usage: Usage,
    /// The guest's own estimate for its whole conversation so far. Not a bill.
    pub cost: Option<Cost>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    Done,
    Cancelled,
    /// It stopped before it was done, for this reason.
    Unfinished(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cost {
    pub amount: f64,
    /// "USD", or another unit such as "credits".
    pub unit: String,
}

/// Why a guest could not work. The text is for the user. All that was done before is in the steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The user has to sign in, in the program itself.
    SignIn(String),
    /// It did not start, or has ended.
    Gone(String),
    /// It runs but does not answer as it should.
    Silent(String),
    /// It, or its model's server, said that it cannot go on.
    Failed(String),
    /// The sandbox, or the files, failed on our side.
    Ours(String),
    Cancelled,
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Trouble::SignIn(t)
            | Trouble::Gone(t)
            | Trouble::Silent(t)
            | Trouble::Failed(t)
            | Trouble::Ours(t) => f.write_str(t),
            Trouble::Cancelled => f.write_str("Stopped."),
        }
    }
}

impl std::error::Error for Trouble {}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(kind: Kind, choices: &[&str]) -> (Ask, mpsc::UnboundedReceiver<(String, Answer)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let choices = choices.iter().map(|c| Choice {
            label: c.to_string(),
            about: String::new(),
        });
        let ask = Ask {
            kind,
            question: String::new(),
            detail: String::new(),
            call_id: None,
            always: None,
            choices: choices.collect(),
            several: false,
            typed: false,
            reply: Reply {
                to: Some(tx),
                key: "k".into(),
            },
            withdrawn: CancellationToken::new(),
        };
        (ask, rx)
    }

    #[test]
    fn every_question_gets_exactly_one_answer() {
        let answer = |f: &dyn Fn(Ask), kind, choices: &[&str]| {
            let (ask, mut rx) = ask(kind, choices);
            f(ask);
            let got = rx.try_recv().unwrap();
            assert_eq!(got.0, "k");
            assert!(rx.try_recv().is_err());
            got.1
        };
        assert_eq!(answer(&drop, Kind::Command, &[]), Answer::No);
        assert_eq!(answer(&|a| a.decide(true), Kind::Edit, &[]), Answer::Yes);
        assert_eq!(answer(&|a| a.decide(false), Kind::Edit, &[]), Answer::No);
        assert_eq!(
            answer(&|a| a.decide(true), Kind::Question, &["a", "b"]),
            Answer::Said(vec!["a".into()])
        );
        assert_eq!(answer(&|a| a.decide(true), Kind::Question, &[]), Answer::No);
        assert_eq!(
            answer(&|a| a.answer(Answer::Always), Kind::Edit, &[]),
            Answer::Always
        );
    }
}
