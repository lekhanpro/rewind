//! Agents that only pretend, for tests here and in other crates. They answer from a function and change made-up files.

use crate::join::{Touched, Work};
use crate::run::{Act, Agents, Done, Failed, Say, Task};
use async_trait::async_trait;
use rw_core::{CancellationToken, Usage};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How a pretended agent does its task.
#[derive(Clone, Debug, Default)]
pub struct Play {
    pub text: String,
    /// Fails with this instead.
    pub fails: Option<String>,
    pub takes: Duration,
    /// Path and contents, None to delete it.
    pub writes: Vec<(String, Option<String>)>,
    /// Output tokens. 10 when not said.
    pub output: Option<u64>,
}

impl Play {
    pub fn says(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    pub fn fails(why: impl Into<String>) -> Self {
        Self {
            fails: Some(why.into()),
            ..Self::default()
        }
    }

    pub fn takes(self, ms: u64) -> Self {
        let takes = Duration::from_millis(ms);
        Self { takes, ..self }
    }

    pub fn writes(mut self, path: &str, contents: &str) -> Self {
        self.writes.push((path.into(), Some(contents.into())));
        self
    }

    pub fn deletes(mut self, path: &str) -> Self {
        self.writes.push((path.into(), None));
        self
    }

    pub fn uses(self, output: u64) -> Self {
        Self {
            output: Some(output),
            ..self
        }
    }
}

type Files = BTreeMap<PathBuf, String>;
type Plan = Box<dyn Fn(&Task, &Files) -> Play + Send + Sync>;

pub struct Fake {
    plan: Plan,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// All tasks in the order they started.
    seen: Vec<Task>,
    now: usize,
    most: usize,
    works: HashMap<Work, Files>,
}

impl Fake {
    /// `plan` gets the task and the files as the agent finds them.
    pub fn new(plan: impl Fn(&Task, &Files) -> Play + Send + Sync + 'static) -> Self {
        Self {
            plan: Box::new(plan),
            state: Mutex::default(),
        }
    }

    /// The files of the project, which is what `Start::base` names.
    pub fn with_files(self, base: &str, files: &[(&str, &str)]) -> Self {
        let files = files
            .iter()
            .map(|(p, c)| (p.into(), c.to_string()))
            .collect();
        self.state().works.insert(base.into(), files);
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn seen(&self) -> Vec<Task> {
        self.state().seen.clone()
    }

    /// How many worked at the same time at most.
    pub fn most(&self) -> usize {
        self.state().most
    }

    /// The files with these picks laid over them.
    pub fn files(&self, base: &str, picks: &[crate::Pick]) -> Files {
        let state = self.state();
        let mut files = state.works.get(base).cloned().unwrap_or_default();
        for p in picks {
            let from = p.from.as_ref().map(|w| state.works[w][&p.path].clone());
            match from {
                Some(contents) => drop(files.insert(p.path.clone(), contents)),
                None => drop(files.remove(&p.path)),
            }
        }
        files
    }
}

#[async_trait]
impl Agents for Fake {
    async fn run(&self, task: Task, say: Say, cancel: CancellationToken) -> Result<Done, Failed> {
        let before = match &task.continues {
            Some(work) => self.files(work, &[]),
            None => self.files(&task.base, &task.files),
        };
        let act = (self.plan)(&task, &before);
        let work = {
            let mut state = self.state();
            state.seen.push(task);
            state.now += 1;
            state.most = state.most.max(state.now);
            format!("w{}", state.seen.len())
        };
        let usage = Usage {
            input: 100,
            output: act.output.unwrap_or(10),
            cached: 0,
        };
        let stopped = tokio::select! {
            _ = cancel.cancelled() => true,
            _ = async {
                // Half of it goes by before the model begins to answer.
                tokio::time::sleep(act.takes / 2).await;
                say.act(Act::Began);
                say.act(Act::Usage { usage });
                tokio::time::sleep(act.takes / 2).await;
            } => false,
        };
        let mut state = self.state();
        state.now -= 1;
        if stopped {
            let why = "stopped".into();
            return Err(Failed { why, usage });
        }
        if let Some(why) = act.fails {
            return Err(Failed { why, usage });
        }
        let mut after = before.clone();
        for (path, contents) in act.writes {
            match contents {
                Some(contents) => drop(after.insert(path.into(), contents)),
                None => drop(after.remove(&PathBuf::from(path))),
            }
        }
        let paths: std::collections::BTreeSet<_> =
            before.keys().chain(after.keys()).cloned().collect();
        let touched = paths.into_iter().map(|p| {
            let side = |files: &Files| files.get(&p).map(|c| c.as_bytes().to_vec());
            let (b, a) = (side(&before), side(&after));
            Touched::new(
                p,
                b.as_deref().map(|d| (d, "")),
                a.as_deref().map(|d| (d, "")),
            )
        });
        let touched = touched.filter(|t| t.before != t.after).collect();
        state.works.insert(work.clone(), after);
        Ok(Done {
            text: act.text,
            work,
            touched,
            usage,
        })
    }
}
