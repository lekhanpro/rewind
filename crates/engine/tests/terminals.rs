//! Programs in a terminal, with the real sandbox and a scripted model.

mod common;
#[path = "../../cli/src/programs.rs"]
mod programs;

use async_trait::async_trait;
use common::*;
use rw_core::*;
use rw_engine::{Place, Programs, Terminal};
use rw_layers::Layers;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

const DONE: RunState = RunState::Done { passed: None };
const ASKS: &str = "read -p 'Name? ' n; echo \"$n\" > name; echo thanks";

fn call(args: Value) -> (&'static str, Value) {
    ("terminal", args)
}

fn start(name: &str, command: &str) -> (&'static str, Value) {
    call(json!({"action": "start", "name": name, "command": command}))
}

fn real(dir: &std::path::Path) -> (Arc<Layers>, rw_engine::Options) {
    let project = dir.join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("name"), "nobody\n").unwrap();
    std::fs::write(project.join("old"), "old\n").unwrap();
    let layers = Layers::open(&project, &dir.join("data"), Default::default()).unwrap();
    let mut o = rw_engine::Options::new(&project, dir.join("s/session.jsonl"));
    o.programs = Some(Arc::new(programs::Kept {
        layers: layers.clone(),
        browser: |_| Ok(()),
    }));
    (Arc::new(layers), o)
}

/// The results of all calls after the first `from` steps.
fn said(ui: &Ui, from: usize) -> Vec<(bool, String)> {
    ui.tree.steps[from..].iter().flat_map(outputs).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_answers_a_program_and_gets_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let (layers, o) = real(dir.path());
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![start("setup", ASKS)]),
        1 => Act::Call(vec![call(
            json!({"action": "keys", "text": "Ada", "press": ["entre"]}),
        )]),
        2 => Act::Call(vec![call(
            json!({"action": "keys", "text": "Ada", "press": ["enter"]}),
        )]),
        3 => Act::Call(vec![("bash", json!({"command": "cat name"}))]),
        // It began before the agent changed the same file.
        4 => Act::Call(vec![start("again", &format!("{ASKS}; rm old"))]),
        5 => Act::Call(vec![(
            "write",
            json!({"path": "name", "content": "mine\n"}),
        )]),
        6 => Act::Call(vec![call(
            json!({"action": "keys", "text": "Bob", "press": ["enter"]}),
        )]),
        7 => Act::Call(vec![call(json!({"action": "screen"}))]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&layers, &model, o).await;
    ui.turn(ROOT, "go").await;
    let out = said(&ui, 0);
    assert_eq!(out[0], (true, "Name?\n[`setup` waits or works.]".into()));
    assert!(
        !out[1].0 && out[1].1.contains("nothing was typed"),
        "{out:?}"
    );
    let want = "Name? Ada\nthanks\n[`setup` has ended: it ended with exit code 0. Its changes to these files are now in \
                yours: name.]";
    assert_eq!(out[2], (true, want.into()));
    assert!(out[3].1.starts_with("Ada\n"), "{out:?}");
    assert!(out[6].1.contains("Deleted, as it did: old"), "{out:?}");
    assert!(
        out[6].1.contains("CONFLICTS") && out[6].1.contains("The program's version:\nBob"),
        "{out:?}"
    );
    assert!(
        !out[7].0 && out[7].1.contains("No terminal is open"),
        "{out:?}"
    );
    // They belong to the step in which it ended, so they can be undone.
    let step = ui
        .tree
        .steps
        .iter()
        .find(|s| outputs(s).first() == Some(&out[2]))
        .unwrap();
    assert_eq!(step.changes[0].path, PathBuf::from("name"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_takes_it_over_and_hands_it_back() {
    let dir = tempfile::tempdir().unwrap();
    let (layers, o) = real(dir.path());
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![start("setup", &format!("{ASKS}; sleep 60"))]),
        1 => Act::Call(vec![call(
            json!({"action": "keys", "text": "Ada", "press": ["enter"]}),
        )]),
        2 => Act::Call(vec![call(json!({"action": "stop"}))]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&layers, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let list = |e: &Event| match e {
        Event::Jobs { list } => list.first().cloned(),
        _ => None,
    };
    let job = list(&ui.until(|e| list(e).is_some()).await).unwrap();
    assert!(job.terminal && job.name == "setup" && job.ended.is_none());
    let id = job.id;
    // Not without taking it.
    ui.send(Command::TypeJob {
        id,
        keys: "x".into(),
    })
    .await;
    ui.until(
        |e| matches!(e, Event::Error { text, .. } if text.contains("Open the terminal first")),
    )
    .await;
    ui.send(Command::TakeJob {
        id,
        rows: 12,
        columns: 50,
    })
    .await;
    let shows = |e: &Event, words: &str| matches!(e, Event::Screen { screen, .. } if screen.text().contains(words));
    ui.until(|e| shows(e, "Name?")).await;
    let waits = |e: &Event| matches!(e, Event::RunChanged { state: RunState::Waiting, note, .. } if note.contains("hand it back"));
    if !ui.log.iter().any(waits) {
        ui.until(waits).await;
    }
    ui.send(Command::TypeJob {
        id,
        keys: "Eve\r".into(),
    })
    .await;
    let seen = ui.until(|e| shows(e, "thanks")).await;
    assert!(matches!(&seen, Event::Screen { screen, .. } if screen.rows.len() == 12));
    ui.send(Command::HandBackJob { id }).await;
    assert_eq!(ui.ended().await, DONE);
    let out = said(&ui, 0);
    let want = "[The user has worked it meanwhile. Your keys were not sent, as the screen is another one now. `setup` waits";
    assert!(
        out[1].0 && out[1].1.contains(want) && !out[1].1.contains("Ada"),
        "{out:?}"
    );
    assert!(
        out[2].1.contains("you stopped it") && out[2].1.contains("in yours: name"),
        "{out:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn there_are_only_a_few_and_none_is_left_behind() {
    let dir = tempfile::tempdir().unwrap();
    let (layers, o) = real(dir.path());
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![
            start("a", "echo a; sleep 60"),
            start("a", "echo a"),
            start("b", "echo b; sleep 60"),
            start("c", "echo c"),
            call(json!({"action": "screen"})),
            ("write", json!({"path": "x", "content": "x"})),
            start("d", "echo d"),
        ]),
        7 => Act::Call(vec![call(json!({"action": "screen", "name": "a"}))]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&layers, &model, o).await;
    ui.turn(ROOT, "go").await;
    let out = said(&ui, 0);
    let good: Vec<bool> = out.iter().map(|o| o.0).collect();
    assert_eq!(
        good,
        [true, false, true, false, false, true, false, true],
        "{out:?}"
    );
    for (n, words) in [
        (1, "already"),
        (3, "the limit"),
        (4, "`a`, `b`"),
        (6, "next reply"),
    ] {
        assert!(out[n].1.contains(words), "{out:?}");
    }
    // The next prompt still has them, another beginning does not.
    let services = dir.path().join("data/services");
    let open = || std::fs::read_dir(&services).unwrap().count();
    assert_eq!(open(), 2);
    let tip = ui.tree.steps.last().unwrap().id;
    ui.turn(tip, "more").await;
    assert_eq!(open(), 2);
    ui.turn(ROOT, "elsewhere").await;
    for _ in 0..100 {
        if open() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(open(), 2);
    ui.quit().await;
    for _ in 0..200 {
        if open() == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{} are left", open());
}

/// A terminal in which nothing ever happens.
struct Still {
    turn: watch::Sender<u64>,
    over: CancellationToken,
    sent: Mutex<Vec<String>>,
}

#[async_trait]
impl Terminal for Still {
    fn screen(&self) -> Screen {
        let text = "$".into();
        let piece = Piece {
            text,
            ..Default::default()
        };
        Screen {
            rows: vec![vec![piece]],
            cursor: None,
        }
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.turn.subscribe()
    }
    fn send(&self, keys: &str) -> anyhow::Result<()> {
        self.sent.lock().unwrap().push(keys.into());
        Ok(())
    }
    fn resize(&self, _: u16, _: u16) -> anyhow::Result<()> {
        Ok(())
    }
    fn refused(&self) -> Option<String> {
        None
    }
    fn why(&self) -> String {
        String::new()
    }
    async fn ended(&self) {
        self.over.cancelled().await;
    }
    async fn end(&self) {
        self.over.cancel();
    }
    async fn keep(&self, _: LayerId) -> anyhow::Result<Option<(Vec<Change>, Vec<PathBuf>)>> {
        Ok(None)
    }
}

struct Room(Arc<Still>, Arc<Mutex<Vec<Site>>>);

#[async_trait]
impl Programs for Room {
    async fn place(&self) -> anyhow::Result<Arc<dyn Place>> {
        Ok(Arc::new(Room(self.0.clone(), self.1.clone())))
    }
}

#[async_trait]
impl Place for Room {
    fn share(&self, _: LayerId) {}
    async fn start(
        &self,
        _: Option<LayerId>,
        _: Option<LayerId>,
        _: &str,
    ) -> anyhow::Result<Option<Arc<dyn rw_engine::Program>>> {
        unreachable!()
    }
    async fn terminal(
        &self,
        _: &[LayerId],
        _: &str,
        hosts: &[Site],
    ) -> anyhow::Result<Arc<dyn Terminal>> {
        self.1.lock().unwrap().extend(hosts.to_vec());
        Ok(self.0.clone())
    }
    async fn open(&self, _: u16) -> anyhow::Result<(u16, Box<dyn Send + Sync>)> {
        unreachable!()
    }
}

#[tokio::test(start_paused = true)]
async fn one_that_nobody_uses_ends_and_its_hosts_are_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let still = Arc::new(Still {
        turn: watch::channel(0).0,
        over: CancellationToken::new(),
        sent: Mutex::default(),
    });
    let hosts = Arc::new(Mutex::new(vec![]));
    let mut o = opts(dir.path());
    o.programs = Some(Arc::new(Room(still.clone(), hosts.clone())));
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![call(
            json!({"action": "start", "command": "ask", "hosts": ["a.example"]}),
        )]),
        1 => Act::Call(vec![call(
            json!({"action": "keys", "text": "a\u{1b}[31m\u{3}b\n", "press": ["ctrl+c", "up"]}),
        )]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let Event::Ask {
        id,
        question,
        detail,
        ..
    } = ui.until(|e| matches!(e, Event::Ask { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(
        (&*question, &*detail),
        ("Let this command reach a.example?", "ask")
    );
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(hosts.lock().unwrap()[0].to_string(), "a.example");
    // Control characters come only from named keys.
    assert_eq!(*still.sent.lock().unwrap(), ["a[31mb\r", "\u{3}\u{1b}[A"]);
    assert!(!still.over.is_cancelled());
    tokio::time::sleep(Duration::from_secs(29 * 60)).await;
    assert!(!still.over.is_cancelled());
    tokio::time::sleep(Duration::from_secs(2 * 60)).await;
    assert!(still.over.is_cancelled());
    let why = |e: &Event| matches!(e, Event::Jobs { list } if list.iter().any(|j| j.ended.as_deref().is_some_and(|w| w.contains("half an hour"))));
    if !ui.log.iter().any(why) {
        ui.until(why).await;
    }
}
