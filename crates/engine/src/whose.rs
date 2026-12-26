//! Who did the work of the agents and lanes of a session, kept beside it. What the user says to one of them later goes to
//! the same one again. Its words and files never go to another model, and so to another company, without a question.

use crate::guests::{PREFIX, Seat, Worker};
use crate::run::Run;
use crate::{Engine, Later, lock};
use anyhow::ensure;
use rw_core::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio::task::JoinSet;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Whose {
    /// As in `SetModel`. None: the model the program started with.
    name: Option<String>,
    effort: Option<String>,
    /// What people know it by, and what has to be the same later.
    shown: String,
}

#[derive(Default)]
pub struct Book {
    all: Mutex<HashMap<RunId, Whose>>,
    file: PathBuf,
}

impl Book {
    pub fn open(session: &Path, tree: &Tree) -> Self {
        let mut file = session.as_os_str().to_owned();
        file.push(".whose");
        let file = PathBuf::from(file);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        let lines = text.lines().filter_map(|l| serde_json::from_str(l).ok());
        // A run that left no step has a number that is given again.
        let most = tree.steps.iter().map(|s| s.run).max().unwrap_or(0);
        let all = lines.filter(|(run, _): &(RunId, Whose)| *run <= most);
        Self {
            all: Mutex::new(all.collect()),
            file,
        }
    }

    fn get(&self, run: RunId) -> Option<Whose> {
        lock(&self.all).get(&run).cloned()
    }

    fn note(&self, run: RunId, whose: Whose) {
        let mut all = lock(&self.all);
        // A line of its own, also after one that a crash cut off.
        let line = serde_json::to_string(&(run, &whose)).map(|l| format!("\n{l}\n"));
        let append = |line: String| {
            let mut options = std::fs::File::options();
            let mut file = options.create(true).append(true).open(&self.file)?;
            file.write_all(line.as_bytes())
        };
        // Losing it costs a question later on.
        let _ = line.map(append);
        all.insert(run, whose);
    }
}

impl Run {
    /// Remembers who does this one, unless it is the conversation itself. That goes on with whatever is chosen then.
    pub fn sign(&self) {
        if self.agent.is_none() && !self.shared && !self.follows {
            return;
        }
        let whose = match &self.guest {
            Some(seat) => Whose {
                name: Some(seat.asked()),
                effort: seat.effort.clone(),
                shown: seat.shown(),
            },
            None => Whose {
                name: self.wish.0.clone(),
                effort: self.wish.1.clone(),
                shown: self.model.name(),
            },
        };
        self.engine.book.note(self.id, whose);
    }
}

impl Engine {
    /// The last step of a run that is over, also from an earlier time.
    pub fn end_of(&self, run: RunId) -> Option<StepId> {
        let known = lock(&self.ended).get(&run).copied();
        known.or_else(|| {
            let session = lock(&self.session);
            let mut steps = session.tree.steps.iter().rev();
            steps.find(|s| s.run == run && s.id != ROOT).map(|s| s.id)
        })
    }

    async fn the_same(&self, whose: &Whose) -> anyhow::Result<Worker> {
        let (name, effort) = (whose.name.as_deref(), whose.effort.as_deref());
        if let Some(name) = name.filter(|n| n.starts_with(PREFIX)) {
            let mut seat = Seat::of(name, self.opts.guests.as_ref())?;
            seat.effort = whose.effort.clone();
            self.find_guest(&seat).await?;
            return Ok(Worker::Guest(Box::new(seat)));
        }
        let (model, context_tokens, sees) = match &self.opts.models {
            Some(m) => (
                m.connect(name, effort)?,
                m.context_tokens(name),
                m.sees(name),
            ),
            None => {
                let now = lock(&self.model);
                (now.model.clone(), Some(now.context_tokens), now.sees)
            }
        };
        let shown = model.name();
        ensure!(
            shown == whose.shown,
            "{} is not the model here any more.",
            whose.shown
        );
        Ok(Worker::Model {
            model,
            context_tokens,
            sees,
            wish: (whose.name.clone(), whose.effort.clone()),
        })
    }

    /// Goes on from `at`, where `run` ended, with what the user said to it.
    pub async fn go_on(
        self: &Arc<Self>,
        jobs: &mut JoinSet<()>,
        run: RunId,
        at: StepId,
        mut texts: VecDeque<String>,
    ) {
        let Some(whose) = self.book.get(run) else {
            return self.prompts(jobs, at, texts).await;
        };
        while let Some(text) = texts.pop_front() {
            let worker = match self.the_same(&whose).await {
                Ok(worker) => worker,
                Err(why) => {
                    texts.push_front(text);
                    let engine = self.clone();
                    // Not here, where the answer would never be heard.
                    jobs.spawn(async move { engine.offer(run, at, texts, whose, why).await });
                    return;
                }
            };
            let next = self.begin_with(
                jobs,
                at,
                text.into(),
                None,
                texts.clone(),
                vec![Some(worker)],
            );
            if next.await {
                return;
            }
        }
    }

    async fn offer(
        &self,
        run: RunId,
        at: StepId,
        texts: VecDeque<String>,
        whose: Whose,
        why: anyhow::Error,
    ) {
        let now = lock(&self.model).name();
        let question = format!(
            "{} did this and cannot go on. Let {now} do it?",
            whose.shown
        );
        let detail =
            format!("{why:#}\n{now} gets this conversation and the files it needs to see.");
        let id = self.id();
        let (tx, rx) = oneshot::channel();
        lock(&self.asks).insert(id, tx);
        self.emit(Event::Ask {
            id,
            run,
            question,
            detail,
            more: String::new(),
        });
        let yes = tokio::select! {
            _ = self.stop.cancelled() => return,
            yes = rx => yes.unwrap_or(false),
        };
        self.emit(Event::Answered { id });
        // The yes was for that one.
        if yes && lock(&self.model).name() == now {
            let _ = self.later.send(Later::Prompts {
                run: None,
                at,
                texts,
            });
        } else {
            for text in texts {
                self.error(None, format!("Not sent: {text}"));
            }
        }
    }
}
