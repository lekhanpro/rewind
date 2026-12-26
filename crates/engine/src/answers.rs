//! Questions that take more than a yes or no. Several of one run can be open at the same time.

use crate::run::Run;
use crate::text::one_line;
use crate::tools::{self, CANCELLED};
use crate::{Engine, lock};
use anyhow::{Context, bail, ensure};
use rw_core::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::oneshot;

/// The tool with which the model asks the user.
pub const TOOL: &str = "ask";
const MAX_QUESTION: usize = 2_000;
const MAX_LABEL: usize = 100;
const MAX_ABOUT: usize = 300;
const NO_ANSWER: &str =
    "The user gave no answer. Do what seems best to you, and say in the end what you assumed.";

#[derive(Deserialize)]
struct Args {
    question: String,
    #[serde(alias = "options")]
    choices: Vec<Offer>,
    #[serde(default, alias = "multiSelect")]
    several: bool,
}

/// Models also send the bare names.
#[derive(Deserialize)]
#[serde(untagged)]
enum Offer {
    Label(String),
    Whole {
        label: String,
        #[serde(default, alias = "description")]
        about: String,
    },
}

fn spec() -> ToolSpec {
    ToolSpec {
        name: TOOL.into(),
        description: "Ask the user something that only they can decide and that changes what you do, and go on with the \
                      answer. They choose from the list or write something else. Not for what you can find out \
                      yourself, and not to ask whether you may go on."
            .into(),
        schema: json!({
            "type": "object",
            "properties": {
                "question": {"type": "string", "description": "One clear question."},
                "choices": {
                    "type": "array",
                    "minItems": 2,
                    "maxItems": 5,
                    "description": "2 to 5 answers, the one you advise first.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "label": {"type": "string", "description": "A few words."},
                            "about": {"type": "string", "description": "What it means, in one sentence."},
                        },
                        "required": ["label"],
                        "additionalProperties": false,
                    },
                },
                "several": {"type": "boolean", "description": "More than one can be chosen."},
            },
            "required": ["question", "choices"],
            "additionalProperties": false,
        }),
    }
}

/// What the user answered.
#[derive(Clone, Debug, PartialEq)]
pub enum Said {
    Yes,
    No,
    Always,
    Words(Vec<String>),
}

impl Said {
    pub fn of(yes: bool) -> Self {
        if yes { Said::Yes } else { Said::No }
    }
}

impl Engine {
    pub fn said(&self, id: u32, said: Said) {
        if let Some(waits) = lock(&self.questions).remove(&id) {
            let _ = waits.send(said);
        } else if let Some(ask) = lock(&self.asks).remove(&id) {
            // Words are no yes to something dangerous.
            let _ = ask.send(matches!(said, Said::Yes | Said::Always));
        }
    }

    /// Puts what a guest wants to know to the user and gives it the answer. Ends early when nobody waits for one.
    pub async fn pass_on(
        self: Arc<Self>,
        run: RunId,
        ask: rw_guests::Ask,
        cancel: CancellationToken,
    ) {
        use rw_guests::{Answer, Kind};
        let id = self.id();
        let (tx, rx) = oneshot::channel();
        lock(&self.questions).insert(id, tx);
        let (question, detail) = (ask.question.clone(), ask.detail.clone());
        let is_question = ask.kind == Kind::Question || !ask.choices.is_empty();
        if is_question {
            let choices = ask.choices.iter().map(|c| Choice {
                label: c.label.clone(),
                about: c.about.clone(),
            });
            self.emit(Event::Question {
                id,
                run,
                question,
                detail,
                choices: choices.collect(),
                several: ask.several,
                typed: ask.typed,
            });
        } else {
            self.emit(Event::Ask {
                id,
                run,
                question,
                detail,
                more: String::new(),
            });
            if let Some(about) = ask.always.clone() {
                self.emit(Event::MayAlways { id, about });
            }
        }
        let gone = ask.until_withdrawn();
        let said = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            _ = gone.cancelled() => None,
            said = rx => said.ok(),
        };
        lock(&self.questions).remove(&id);
        self.emit(Event::Answered { id });
        match said {
            // Dropping it says no, if anyone still listens.
            None => drop(ask),
            Some(Said::Words(words)) if is_question && !words.is_empty() => {
                ask.answer(Answer::Said(words))
            }
            Some(Said::Always) if !is_question => ask.answer(Answer::Always),
            Some(Said::Yes | Said::Always) => ask.decide(true),
            Some(Said::No | Said::Words(_)) => ask.decide(false),
        }
    }
}

impl Run {
    /// Whether somebody is there whom this run may ask. Helpers have nobody, and the lanes of a race would all ask the
    /// same.
    pub fn may_ask(&self) -> bool {
        self.engine.opts.interactive && self.agent.is_none() && !self.shared
    }

    pub fn offer_ask(&mut self) {
        if self.may_ask() {
            self.tools.push(spec());
        }
    }

    /// Puts a question of the model to the user and waits for as long as it takes.
    pub async fn ask_user(&mut self, call: &ToolCall, truncated: bool) -> anyhow::Result<String> {
        let args: Args = serde_json::from_value(tools::args(call, truncated)?).with_context(|| {
            format!("Wrong arguments for `{TOOL}`, so nothing was asked. It takes `question` and `choices`, 2 to 5 objects with a `label` and, if needed, `about`")
        })?;
        let question = args.question.trim();
        ensure!(!question.is_empty(), "`question` is empty.");
        ensure!(
            question.len() <= MAX_QUESTION,
            "`question` is too long. Say the rest in your reply before you ask."
        );
        let mut choices: Vec<Choice> = vec![];
        for offer in args.choices {
            let (label, about) = match offer {
                Offer::Label(label) => (label, String::new()),
                Offer::Whole { label, about } => (label, about),
            };
            let label = one_line(&label, MAX_LABEL);
            ensure!(!label.is_empty(), "One of the `choices` has no `label`.");
            if !choices.iter().any(|c| c.label == label) {
                let about = one_line(&about, MAX_ABOUT);
                choices.push(Choice { label, about });
            }
        }
        ensure!(
            (2..=5).contains(&choices.len()),
            "`choices` needs 2 to 5 different answers, and these are {}. The user can always write something else.",
            choices.len()
        );
        let engine = self.engine.clone();
        let id = engine.id();
        let (tx, rx) = oneshot::channel();
        lock(&engine.questions).insert(id, tx);
        self.state(RunState::Waiting, "");
        engine.emit(Event::Question {
            id,
            run: self.id,
            question: question.into(),
            detail: String::new(),
            choices: choices.clone(),
            several: args.several,
            typed: true,
        });
        let said = tokio::select! {
            biased;
            _ = self.cancel.cancelled() => None,
            said = rx => Some(said.unwrap_or(Said::No)),
        };
        lock(&engine.questions).remove(&id);
        engine.emit(Event::Answered { id });
        let Some(said) = said else { bail!(CANCELLED) };
        self.state(RunState::Working, "");
        let Said::Words(mut words) = said else {
            return Ok(NO_ANSWER.into());
        };
        words.retain(|w| !w.trim().is_empty());
        let (chosen, typed): (Vec<_>, Vec<_>) = words
            .into_iter()
            .partition(|w| choices.iter().any(|c| c.label == *w));
        let mut out = vec![];
        if !chosen.is_empty() {
            out.push(format!("The user chose: {}", chosen.join(", ")));
        }
        if !typed.is_empty() {
            out.push(format!("The user wrote: {}", typed.join("\n")));
        }
        Ok(match out.is_empty() {
            true => NO_ANSWER.into(),
            false => out.join("\n"),
        })
    }
}

/// Questions of the model that the user answered, with the answers. They count as what the user said.
pub fn answered(messages: &[Message]) -> Vec<String> {
    let Some(Message::Assistant { calls, .. }) = messages.first() else {
        return vec![];
    };
    let one = |call: &ToolCall| {
        let answer = messages.iter().find_map(|m| match m {
            Message::Tool {
                call_id,
                output,
                ok: true,
            } if *call_id == call.id => Some(output),
            _ => None,
        })?;
        let question = call.args.get("question").and_then(Value::as_str)?;
        let by_user =
            answer.starts_with("The user chose: ") || answer.starts_with("The user wrote: ");
        by_user.then(|| format!("(Asked: {}) {answer}", one_line(question, MAX_QUESTION)))
    };
    let asked = calls.iter().filter(|c| c.name == TOOL);
    asked.filter_map(one).collect()
}
