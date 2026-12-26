//! What the user says about finished work goes to the one that did it, and to nobody else without a question.

mod common;

use async_trait::async_trait;
use common::*;
use rw_core::*;
use rw_engine::{Models, Options, Workflows};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

const DONE: RunState = RunState::Done { passed: None };

/// Says its own name.
struct Named(String);

#[async_trait]
impl Provider for Named {
    fn name(&self) -> String {
        self.0.clone()
    }
    async fn reply(
        &self,
        _: Request,
        _: mpsc::Sender<Delta>,
        _: CancellationToken,
    ) -> anyhow::Result<Reply> {
        Ok(Reply {
            text: format!("I am {}.", self.0),
            ..Default::default()
        })
    }
}

/// All models there are. `None` is the first of them.
struct Shelf(Mutex<Vec<&'static str>>);

impl Models for Shelf {
    fn connect(&self, name: Option<&str>, _: Option<&str>) -> anyhow::Result<Arc<dyn Provider>> {
        let all = self.0.lock().unwrap();
        let name = name.unwrap_or(all[0]);
        anyhow::ensure!(all.contains(&name), "{name} is not to be had.");
        Ok(Arc::new(Named(name.into())))
    }
}

struct Rig {
    dir: tempfile::TempDir,
    files: Arc<FakeFiles>,
    shelf: Arc<Shelf>,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let flows = dir.path().join("p/.rewind/workflows");
        std::fs::create_dir_all(&flows).unwrap();
        let script = "export const meta = { name: 'two', description: 'Two' }\n\
                      await agent('one', {label: 'first', model: 'b/two'})\n\
                      return await agent('two', {label: 'second'})";
        std::fs::write(flows.join("two.js"), script).unwrap();
        Rig {
            dir,
            files: FakeFiles::new(&[]),
            shelf: Arc::new(Shelf(Mutex::new(vec!["a/one", "b/two", "c/three"]))),
        }
    }
    async fn start(&self) -> Ui {
        let mut o = Options::new(
            self.dir.path().join("p"),
            self.dir.path().join("s/steps.jsonl"),
        );
        o.models = Some(self.shelf.clone());
        let project = self.dir.path().join("p");
        o.workflows = Some(Workflows {
            library: Arc::new(move || {
                rw_flow::Library::new(&project, Path::new("/nowhere"), Path::new("/nowhere/c"))
            }),
            folder: self.dir.path().join("s/workflows"),
        });
        let first = self.shelf.0.lock().unwrap()[0];
        let model: Arc<dyn Provider> = Arc::new(Named(first.into()));
        let (tx, rx) = rw_engine::start(self.files.clone(), model, o).unwrap();
        let mut ui = Ui {
            tx,
            rx,
            tree: Tree::default(),
            log: vec![],
        };
        let Event::Ready { tree, .. } = ui.next().await else {
            panic!()
        };
        ui.tree = tree;
        ui
    }
}

async fn race(ui: &mut Ui) {
    let lanes = vec![None, Some("b/two".into())];
    let (text, check) = ("who are you".into(), None);
    ui.send(Command::RaceWith {
        at: ROOT,
        text,
        lanes,
        check,
    })
    .await;
    ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
}

/// Says something to a run that is over. Returns the last words of what comes of it.
async fn tell(ui: &mut Ui, run: RunId) -> String {
    let before = ui.tree.steps.len();
    let text = "go on".into();
    ui.send(Command::Steer { run, text }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    let new = &ui.tree.steps[before..];
    let last = ui.tree.steps[..before].iter().rfind(|s| s.run == run);
    assert_eq!(new[0].parent, last.map(|s| s.id));
    match &new.last().unwrap().messages[0] {
        Message::Assistant { text, .. } => text.clone(),
        m => panic!("{m:?}"),
    }
}

#[tokio::test]
async fn each_lane_of_a_race_goes_on_with_its_own_model() {
    let rig = Rig::new();
    let mut ui = rig.start().await;
    race(&mut ui).await;
    // What is chosen for new work since does not matter.
    let model = Some("c/three".into());
    ui.send(Command::SetModel {
        model,
        effort: None,
    })
    .await;
    assert_eq!(tell(&mut ui, 1).await, "I am a/one.");
    assert_eq!(tell(&mut ui, 2).await, "I am b/two.");
    let last = ui.tree.steps.last().unwrap().run;
    let who = ui
        .log
        .iter()
        .rev()
        .find(|e| matches!(e, Event::RunBy { .. }));
    assert!(matches!(who, Some(Event::RunBy { run, who, .. }) if *run == last && who == "b/two"));
    // A comment on the answer to a comment, too, and after a restart.
    assert_eq!(tell(&mut ui, last).await, "I am b/two.");
    ui.quit().await;
    let mut ui = rig.start().await;
    assert_eq!(tell(&mut ui, 1).await, "I am a/one.");
    assert_eq!(tell(&mut ui, 2).await, "I am b/two.");
    ui.quit().await;
}

#[tokio::test]
async fn the_agents_of_a_workflow_go_on_with_their_own_model() {
    let rig = Rig::new();
    let mut ui = rig.start().await;
    two(&mut ui).await;
    ui.until(|e| matches!(e, Event::RunChanged { run: 1, state, .. } if over(state)))
        .await;
    let runs: Vec<RunId> = ui
        .log
        .iter()
        .filter_map(|e| match e {
            Event::WorkflowAgentRun { run, .. } => Some(*run),
            _ => None,
        })
        .collect();
    assert_eq!(tell(&mut ui, runs[0]).await, "I am b/two.");
    assert_eq!(tell(&mut ui, runs[1]).await, "I am a/one.");
    ui.quit().await;
}

#[tokio::test]
async fn another_model_gets_the_work_only_after_a_yes() {
    let rig = Rig::new();
    let mut ui = rig.start().await;
    race(&mut ui).await;
    ui.quit().await;
    rig.shelf.0.lock().unwrap().retain(|m| *m != "b/two");
    let mut ui = rig.start().await;
    for yes in [false, true] {
        let steps = ui.tree.steps.len();
        let text = "go on".into();
        ui.send(Command::Steer { run: 2, text }).await;
        let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
        let Event::Ask {
            id,
            run,
            question,
            detail,
            ..
        } = e
        else {
            unreachable!()
        };
        assert_eq!(
            (run, question.as_str()),
            (2, "b/two did this and cannot go on. Let a/one do it?")
        );
        assert!(detail.contains("not to be had") && detail.contains("a/one gets this"));
        assert_eq!(ui.tree.steps.len(), steps);
        ui.send(Command::Answer { id, yes }).await;
        if yes {
            assert_eq!(ui.ended().await, DONE);
            assert!(
                matches!(&ui.tree.steps.last().unwrap().messages[0], Message::Assistant { text, .. } if text == "I am a/one.")
            );
        } else {
            ui.until(
                |e| matches!(e, Event::Error { run: None, text } if text == "Not sent: go on"),
            )
            .await;
        }
    }
    ui.quit().await;
}

#[tokio::test]
async fn the_conversation_itself_goes_on_with_what_is_chosen_now() {
    let rig = Rig::new();
    let mut ui = rig.start().await;
    ui.turn(ROOT, "hello").await;
    let model = Some("c/three".into());
    ui.send(Command::SetModel {
        model,
        effort: None,
    })
    .await;
    assert_eq!(tell(&mut ui, 1).await, "I am c/three.");
    ui.quit().await;
}

/// Going back asks only for what came later again.
#[tokio::test]
async fn a_workflow_is_put_back_and_goes_on_from_there() {
    let rig = Rig::new();
    let mut ui = rig.start().await;
    let (flow, id) = two(&mut ui).await;
    ui.send(Command::RewindWorkflow {
        flow,
        keep: vec![1],
    })
    .await;
    ui.until(|e| matches!(e, Event::WorkflowRewound { .. }))
        .await;
    let steps = ui.tree.steps.len();
    let before = ui.log.len();
    ui.send(Command::ResumeWorkflow { at: ROOT, id }).await;
    yes(&mut ui).await;
    ui.until(|e| matches!(e, Event::WorkflowEnded { .. })).await;
    let reused = |e: &Event| match e {
        Event::WorkflowAgentEnded { agent, reused, .. } => Some((*agent, *reused)),
        _ => None,
    };
    let ends: Vec<_> = ui.log[before..].iter().filter_map(reused).collect();
    assert_eq!(ends, [(1, true), (2, false)]);
    assert!(ui.tree.steps.len() > steps);
    // One that nobody knows here.
    ui.send(Command::RewindWorkflow {
        flow: 99,
        keep: vec![],
    })
    .await;
    ui.until(|e| matches!(e, Event::Error { text, .. } if text.contains("not of this session")))
        .await;
    ui.quit().await;
}

async fn yes(ui: &mut Ui) {
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: true }).await;
}

/// The workflow with two agents, to its end. Returns its number and name.
async fn two(ui: &mut Ui) -> (u32, String) {
    let name = "two".into();
    ui.send(Command::StartWorkflow {
        at: ROOT,
        name,
        args: None,
        budget: None,
    })
    .await;
    yes(ui).await;
    let e = ui
        .until(|e| matches!(e, Event::WorkflowStarted { .. }))
        .await;
    let Event::WorkflowStarted { flow, id, .. } = e else {
        unreachable!()
    };
    ui.until(|e| matches!(e, Event::WorkflowEnded { .. })).await;
    (flow, id)
}
