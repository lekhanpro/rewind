//! Questions that take more than a yes or no. Several of one run can be open at the same time.

use crate::{Engine, lock};
use rw_core::*;
use std::sync::Arc;
use tokio::sync::oneshot;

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
