//! A running engine with its fakes. Every event it hands out has passed the checker.

use crate::{Checker, MemFiles, Model};
use rw_core::*;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};

/// Far more than anything here needs, so reaching it means stuck even on a loaded machine.
pub const PATIENCE: Duration = Duration::from_secs(30);

pub struct Rig {
    pub files: Arc<MemFiles>,
    pub model: Arc<Model>,
    pub cmds: mpsc::Sender<Command>,
    pub events: mpsc::Receiver<Event>,
    pub check: Checker,
    pub opts: rw_engine::Options,
    pub dir: Arc<TempDir>,
}

pub fn base_files() -> MemFiles {
    MemFiles::new(&[("a.txt", "one\ntwo\n"), ("dir/c.txt", "see\n")])
}

impl Rig {
    pub async fn new(model: Model) -> Self {
        Self::with(base_files(), model, |_| {}).await
    }

    pub async fn with(
        files: MemFiles,
        model: Model,
        tweak: impl FnOnce(&mut rw_engine::Options),
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let mut opts = rw_engine::Options::new(project, dir.path().join("session.jsonl"));
        tweak(&mut opts);
        Self::open(Arc::new(files), Arc::new(model), opts, Arc::new(dir)).await
    }

    /// Starts an engine, perhaps on a session that exists, and waits for Ready.
    pub async fn open(
        files: Arc<MemFiles>,
        model: Arc<Model>,
        opts: rw_engine::Options,
        dir: Arc<TempDir>,
    ) -> Self {
        let (cmds, events) = rw_engine::start(files.clone(), model.clone(), opts.clone())
            .expect("the engine starts");
        let mut me = Self {
            check: Checker::new(files.clone()),
            files,
            model,
            cmds,
            events,
            opts,
            dir,
        };
        me.next().await;
        me
    }

    pub fn session(&self) -> PathBuf {
        self.opts.session_file.clone()
    }

    fn violations(&self) {
        self.check.fakes();
        if let [first, ..] = &self.model.violations.take()[..] {
            self.check.fail(first);
        }
    }

    /// Without looking at events, so a full command queue shows up as a deadlock.
    pub async fn send(&mut self, c: Command) {
        self.check.note(format!("-> {c:?}"));
        match timeout(PATIENCE, self.cmds.send(c)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => self.check.fail("the engine stopped listening"),
            Err(_) => self
                .check
                .fail("the engine does not take commands while nobody reads events"),
        }
    }

    pub fn take(&mut self, e: Option<Event>) -> Event {
        let Some(e) = e else {
            self.check.fail("the engine stopped by itself")
        };
        self.check.on(&e);
        self.violations();
        e
    }

    pub async fn next(&mut self) -> Event {
        match timeout(PATIENCE, self.events.recv()).await {
            Ok(e) => self.take(e),
            Err(_) => self.check.fail("no event for a long time: stuck"),
        }
    }

    /// Events until `stop` says so. Returns that one.
    pub async fn until(&mut self, mut stop: impl FnMut(&Event, &Checker) -> bool) -> Event {
        let end = Instant::now() + PATIENCE;
        loop {
            match timeout_at(end, self.events.recv()).await {
                Ok(e) => {
                    let e = self.take(e);
                    if stop(&e, &self.check) {
                        return e;
                    }
                }
                Err(_) => self.check.fail("what the test waits for never comes"),
            }
        }
    }

    /// All events that arrive within `ms`.
    pub async fn for_ms(&mut self, ms: u64) -> Vec<Event> {
        let end = Instant::now() + Duration::from_millis(ms);
        let mut out = vec![];
        while let Ok(e) = timeout_at(end, self.events.recv()).await {
            out.push(self.take(e));
        }
        out
    }

    pub async fn start(&mut self, at: StepId, text: &str) -> RunId {
        self.send(Command::Prompt {
            at,
            text: text.into(),
        })
        .await;
        match self.until(|e, c| matches!(e, Event::RunStarted { from, race: None, .. } if c.tree.steps[*from as usize].parent == Some(at))).await {
            Event::RunStarted { run, .. } => run,
            _ => unreachable!(),
        }
    }

    pub async fn finish(&mut self, run: RunId) -> RunState {
        while !crate::checker::is_final(self.check.runs[&run].state) {
            self.next().await;
        }
        self.check.runs[&run].state
    }

    /// Prompt and wait for the end. Returns the last step.
    pub async fn ask(&mut self, at: StepId, text: &str) -> StepId {
        let run = self.start(at, text).await;
        let state = self.finish(run).await;
        if state != (RunState::Done { passed: None }) {
            self.check
                .fail(&format!("run {run} should be done, but is {state:?}"));
        }
        self.check.runs[&run].last
    }

    /// Race and wait for the end. Returns the winner.
    pub async fn race(
        &mut self,
        at: StepId,
        text: &str,
        lanes: u32,
        check: Option<&str>,
    ) -> Option<StepId> {
        self.send(Command::Race {
            at,
            text: text.into(),
            lanes,
            check: check.map(Into::into),
        })
        .await;
        match self
            .until(|e, _| matches!(e, Event::RaceEnded { .. }))
            .await
        {
            Event::RaceEnded { winner, .. } => winner,
            _ => unreachable!(),
        }
    }

    /// The error that answers a bad command.
    pub async fn error(&mut self, c: Command) -> String {
        self.send(c).await;
        match self.until(|e, _| matches!(e, Event::Error { .. })).await {
            Event::Error { text, .. } => text,
            _ => unreachable!(),
        }
    }

    /// Quit and read to the end: every run is over, the events stop, and disk agrees with what was shown.
    pub async fn quit(mut self) -> Checker {
        self.send(Command::Quit).await;
        self.drain().await
    }

    pub async fn drain(mut self) -> Checker {
        let end = Instant::now() + PATIENCE;
        loop {
            match timeout_at(end, self.events.recv()).await {
                Ok(Some(e)) => drop(self.take(Some(e))),
                Ok(None) => break,
                Err(_) => self.check.fail("Quit does not end the engine"),
            }
        }
        self.violations();
        for (id, r) in &self.check.runs {
            if !crate::checker::is_final(r.state) {
                self.check.fail(&format!(
                    "the engine stopped but run {id} never ended: {:?}",
                    r.state
                ));
            }
        }
        if let Some(r) = self
            .check
            .runs
            .values()
            .find(|r| r.race.is_some_and(|n| !self.check.races.contains_key(&n)))
        {
            self.check.fail(&format!(
                "the engine stopped but race {:?} never ended",
                r.race
            ));
        }
        if let Some(p) = self.check.prompts.iter().find(|p| !p.1) {
            self.check.fail(&format!(
                "the engine stopped but the prompt at step {} never ran",
                p.0
            ));
        }
        let saved = rw_engine::load_tree(&self.session()).expect("the session loads");
        same_tree(&saved, &self.check.tree);
        self.check
    }
}

#[track_caller]
pub fn same_tree(a: &Tree, b: &Tree) {
    let json = |t: &Tree| {
        t.steps
            .iter()
            .map(|s| serde_json::to_string(s).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(json(a), json(b), "the trees differ");
}
