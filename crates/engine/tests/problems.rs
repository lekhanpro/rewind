//! What is found in changed files: when it is asked for, and who hears of it.

mod common;

use async_trait::async_trait;
use common::*;
use rw_core::*;
use rw_engine::{Diagnose, Findings, Models, Options};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Answer = Box<dyn Fn(&[PathBuf], Duration) -> Findings + Send + Sync>;

struct Fake {
    answer: Answer,
    /// Layer, paths and whether there was much time.
    asked: Mutex<Vec<(LayerId, Vec<String>, u64)>>,
    prepared: Mutex<Vec<String>>,
    stuck: bool,
    ended: AtomicBool,
}

impl Fake {
    fn new(answer: impl Fn(&[PathBuf], Duration) -> Findings + Send + Sync + 'static) -> Fake {
        Fake {
            answer: Box::new(answer),
            asked: Mutex::default(),
            prepared: Mutex::default(),
            stuck: false,
            ended: AtomicBool::new(false),
        }
    }

    fn paths(&self) -> Vec<String> {
        let asked = self.asked.lock().unwrap();
        asked.iter().map(|a| a.1.join(" ")).collect()
    }
}

fn names(paths: &[PathBuf]) -> Vec<String> {
    paths.iter().map(|p| p.display().to_string()).collect()
}

#[async_trait]
impl Diagnose for Fake {
    fn prepare(&self, _: LayerId, paths: &[PathBuf]) {
        self.prepared.lock().unwrap().extend(names(paths));
    }
    async fn after(&self, layer: LayerId, paths: &[PathBuf], budget: Duration) -> Findings {
        let asked = (layer, names(paths), budget.as_millis() as u64);
        self.asked.lock().unwrap().push(asked);
        if self.stuck {
            std::future::pending::<()>().await;
        }
        (self.answer)(paths, budget)
    }
    fn status(&self) -> String {
        "rust  fake  ready".into()
    }
    async fn shutdown(&self) {
        self.ended.store(true, Ordering::Relaxed);
    }
}

fn found(severity: Severity, message: &str) -> Findings {
    Findings {
        items: vec![Diagnostic {
            path: "a.rs".into(),
            line: 1,
            column: 2,
            severity,
            message: message.into(),
            source: "fake".into(),
        }],
        complete: true,
        checked: vec!["fake".into()],
        text: format!("a.rs:1:2: {message}\n"),
        note: String::new(),
    }
}

fn clean() -> Findings {
    Findings {
        complete: true,
        checked: vec!["fake".into()],
        ..Findings::default()
    }
}

fn working() -> Findings {
    Findings {
        note: "fake is still working".into(),
        ..Findings::default()
    }
}

async fn start(fake: &Arc<Fake>, model: &Arc<FakeModel>) -> (Ui, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a.rs", "old\n")]);
    let opts = Options {
        diagnose: Some(fake.clone()),
        ..opts(dir.path())
    };
    (Ui::start(&files, model, opts).await, dir)
}

/// Each event with the step it is about.
fn told(ui: &Ui) -> Vec<(StepId, Vec<String>)> {
    let all = ui.log.iter().filter_map(|e| match e {
        Event::Diagnostics { step, items } => {
            Some((*step, items.iter().map(|i| i.message.clone()).collect()))
        }
        _ => None,
    });
    all.collect()
}

#[tokio::test]
async fn new_problems_come_with_the_results_of_the_step() {
    let fake = Arc::new(Fake::new(|paths, _| match names(paths)[0].as_str() {
        "a.rs" => found(Severity::Error, "no such name"),
        _ => clean(),
    }));
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![
            ("read", json!({"path": "a.rs"})),
            write("a.rs", "new\n"),
            bash("say hello"),
        ]),
        3 => Act::Call(vec![bash("put b.rs made-by-the-shell")]),
        4 => Act::Call(vec![bash("say nothing changed")]),
        _ => Act::Say("Done."),
    });
    let (mut ui, _dir) = start(&fake, &model).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, RunState::Done { passed: None });

    let first = outputs(&ui.tree.steps[2]);
    assert!(!first[1].1.contains("no such name"), "{first:?}");
    let end = "\n\n[New problems after these changes, found by fake]\na.rs:1:2: no such name";
    assert!(first[2].1.ends_with(end), "{first:?}");
    // The model got the same.
    let seen = model.seen.lock().unwrap()[1].1.clone();
    assert!(
        matches!(&seen[4], Message::Tool { output, .. } if output.ends_with(end)),
        "{seen:?}"
    );
    // Also what commands change is looked at, and a clean step is said to be clean. One without changes is not.
    assert_eq!(fake.paths(), ["a.rs", "b.rs"]);
    let want = [(2, vec!["no such name".to_string()]), (3, vec![])];
    assert_eq!(told(&ui), want);
    assert_eq!(*fake.prepared.lock().unwrap(), ["a.rs"]);
    ui.quit().await;
    assert!(fake.ended.load(Ordering::Relaxed));
}

#[tokio::test]
async fn what_is_found_late_still_arrives() {
    let calls = Arc::new(Mutex::new(0));
    let fake = Arc::new(Fake::new(move |_, _| {
        let mut n = calls.lock().unwrap();
        *n += 1;
        match *n {
            1 => working(),
            2 => found(Severity::Warning, "one"),
            _ => clean(),
        }
    }));
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a.rs", "new\n")]),
        1 => Act::Call(vec![bash("say x")]),
        2 => Act::Call(vec![bash("say y")]),
        _ => Act::Say("Done."),
    });
    let (mut ui, _dir) = start(&fake, &model).await;
    ui.turn(ROOT, "go").await;
    let second = outputs(&ui.tree.steps[3]);
    assert!(second[0].1.contains("a.rs:1:2: one"), "{second:?}");
    // It is about the step that changed the file.
    assert_eq!(told(&ui), [(2, vec!["one".to_string()])]);
    let asked = fake.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0].1, asked[1].1);
    assert!(asked[0].2 > asked[1].2, "only the first may take long");
}

#[tokio::test]
async fn a_run_does_not_end_with_errors_nobody_knows_of() {
    // There is only an answer when there is much time, which is at the end.
    let fake = Arc::new(Fake::new(|_, budget| match budget.as_secs() {
        10.. => found(Severity::Error, "broken"),
        _ => working(),
    }));
    let model = FakeModel::new(|r| match (results(r).len(), last_user(r)) {
        (0, _) => Act::Call(vec![write("a.rs", "new\n")]),
        _ => Act::Say("All good."),
    });
    let (mut ui, _dir) = start(&fake, &model).await;
    let (state, last) = ui.turn(ROOT, "go").await;
    assert_eq!(state, RunState::Done { passed: None });
    let said: Vec<_> = ui
        .tree
        .steps
        .iter()
        .filter_map(|s| match s.messages.first() {
            Some(Message::User { text }) if s.parent != Some(ROOT) => Some(text.clone()),
            _ => None,
        })
        .collect();
    // Twice, and then the user has to decide.
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(
        said[0].starts_with("[Not from the user: New problems") && said[0].contains("broken"),
        "{}",
        said[0]
    );
    assert_eq!(last.kind, StepKind::Model);
    assert_eq!(told(&ui).len(), 3);
}

#[tokio::test]
async fn the_user_hears_when_nobody_could_look() {
    let fake = Arc::new(Fake::new(|_, _| working()));
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a.rs", "new\n")]),
        _ => Act::Say("Done."),
    });
    let (mut ui, _dir) = start(&fake, &model).await;
    let notes = |ui: &Ui| match ui.log.last() {
        Some(Event::RunChanged { note, .. }) => note.clone(),
        other => panic!("{other:?}"),
    };
    ui.turn(ROOT, "go").await;
    let note = notes(&ui);
    assert!(
        note.ends_with("Not all changes were checked for problems: fake is still working."),
        "{note}"
    );
    assert_eq!(told(&ui), []);
    // Said once, as it tends to stay that way.
    ui.turn(ROOT, "go").await;
    assert!(!notes(&ui).contains("checked"), "{}", notes(&ui));
}

#[tokio::test]
async fn it_can_be_turned_off_and_does_not_hold_up_a_cancel() {
    let fake = Arc::new(Fake {
        stuck: true,
        ..Fake::new(|_, _| clean())
    });
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a.rs", "new\n")]),
        _ => Act::Say("Done."),
    });
    let (mut ui, _dir) = start(&fake, &model).await;
    let act = |args: &str| Command::Action {
        at: ROOT,
        name: "diagnostics".into(),
        args: args.into(),
    };
    ui.send(act("off")).await;
    ui.until(|e| matches!(e, Event::Notice { text, .. } if text.starts_with("Off")))
        .await;
    assert_eq!(ui.turn(ROOT, "go").await.0, RunState::Done { passed: None });
    assert_eq!(fake.paths(), [""; 0]);

    ui.send(act("on")).await;
    ui.until(|e| matches!(e, Event::Notice { text, .. } if text.contains("fake  ready")))
        .await;
    ui.prompt(ROOT, "go").await;
    let looks = |e: &Event| matches!(e, Event::RunChanged { note, .. } if note.contains("Looking"));
    let Event::RunChanged { run, .. } = ui.until(looks).await else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    // What was done is kept.
    assert!(
        ui.tree
            .steps
            .last()
            .is_some_and(|s| s.changes.len() == 1 && s.run == run)
    );
}

#[tokio::test]
async fn planning_and_looking_around_start_nothing() {
    let fake = Arc::new(Fake::new(|_, _| clean()));
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![("read", json!({"path": "a.rs"}))]),
        _ => Act::Say("Done."),
    });
    let (mut ui, _dir) = start(&fake, &model).await;
    ui.turn(ROOT, "/plan something").await;
    assert_eq!(*fake.prepared.lock().unwrap(), [""; 0]);
    ui.turn(ROOT, "something").await;
    assert_eq!(*fake.prepared.lock().unwrap(), ["a.rs"]);
}

struct Asks(tokio::sync::Semaphore, AtomicBool);

#[async_trait]
impl Models for Asks {
    fn connect(&self, _: Option<&str>, _: Option<&str>) -> anyhow::Result<Arc<dyn Provider>> {
        Ok(FakeModel::new(|_| Act::Say("Other.")))
    }
    fn context_tokens(&self, _: Option<&str>) -> Option<usize> {
        self.1.load(Ordering::Relaxed).then_some(4096)
    }
    async fn inspect(&self, _: Option<&str>) -> Vec<String> {
        self.0.acquire().await.unwrap().forget();
        self.1.store(true, Ordering::Relaxed);
        vec!["This one is small.".into()]
    }
}

#[tokio::test]
async fn the_first_request_waits_for_the_size_of_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let models = Arc::new(Asks(tokio::sync::Semaphore::new(0), AtomicBool::new(false)));
    let opts = Options {
        models: Some(models.clone()),
        ..opts(dir.path())
    };
    let model = FakeModel::new(|_| Act::Say("Hi."));
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, opts).await;
    ui.prompt(ROOT, "hello").await;
    ui.until(|e| matches!(e, Event::RunChanged { .. } | Event::RunStarted { .. }))
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(model.seen.lock().unwrap().is_empty());
    models.0.add_permits(1);
    let limits = |e: &Event| matches!(e, Event::Context { limit: 4096, .. });
    ui.until(limits).await;
    ui.ended().await;
    let small = |e: &Event| matches!(e, Event::Notice { title, text } if title == "fake" && text == "This one is small.");
    assert_eq!(ui.log.iter().filter(|e| small(e)).count(), 1);
    // Another model is asked about, too.
    models.0.add_permits(1);
    ui.send(Command::SetModel {
        model: Some("other".into()),
        effort: None,
    })
    .await;
    ui.until(|e| matches!(e, Event::ModelChanged { .. })).await;
    ui.until(small).await;
}
