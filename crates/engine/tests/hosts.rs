//! Commands that reach single hosts instead of the whole network.

mod common;

use common::*;
use rw_core::*;
use serde_json::json;

const DONE: RunState = RunState::Done { passed: None };

/// The questions so far.
fn asked(ui: &Ui) -> Vec<String> {
    let all = ui.log.iter().filter_map(|e| match e {
        Event::Ask { question, .. } => Some(question.clone()),
        _ => None,
    });
    all.collect()
}

#[tokio::test]
async fn each_host_is_asked_for_by_name_once_or_until_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() % 2 {
        0 => Act::Call(vec![(
            "bash",
            json!({"command": "say hi", "hosts": ["A.example", "b.example:81", "a.example"]}),
        )]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    o.hosts = vec![Site::parse("*.always.example").unwrap()];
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
        ("Let this command reach a.example?", "say hi")
    );
    let Event::MayAlways { about, .. } = ui.until(|e| matches!(e, Event::MayAlways { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(about, "commands may reach a.example until I quit");
    ui.send(Command::AnswerAlways { id }).await;
    let Event::Ask { id, question, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert_eq!(question, "Let this command reach b.example:81?");
    assert!(files.reached.lock().unwrap().is_empty());
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
    let reached = || files.reached.lock().unwrap().clone();
    assert_eq!(reached(), ["b.example:81 *.always.example a.example"]);

    // One is asked for again, the other not. After a no the command does not run, and the run does not ask again.
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, question, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert_eq!(question, "Let this command reach b.example:81?");
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(reached().len(), 1);
    let step = ui
        .tree
        .get(ui.tree.steps.last().unwrap().parent.unwrap())
        .unwrap();
    let (ok, said) = &outputs(step)[0];
    assert!(
        !ok && said.starts_with("The user refused network access to b.example:81, so"),
        "{said}"
    );
    assert!(files.networked.lock().unwrap().is_empty());
    assert_eq!(asked(&ui).len(), 3);
}

#[tokio::test]
async fn what_is_no_name_on_the_internet_is_not_even_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let bad = [
        "127.0.0.1",
        "localhost",
        "*.example.com",
        "https://x.example/",
    ];
    let model = FakeModel::new(move |r| match results(r).len() {
        n if n < bad.len() => Act::Call(vec![(
            "bash",
            json!({"command": "say hi", "hosts": [bad[n]]}),
        )]),
        n if n == bad.len() => Act::Call(vec![("bash", json!({"command": "say hi"}))]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.turn(ROOT, "go").await;
    assert!(asked(&ui).is_empty() && files.reached.lock().unwrap().is_empty());
    let calls: Vec<_> = ui.tree.steps.iter().flat_map(outputs).collect();
    assert_eq!(calls.len(), bad.len() + 1);
    for (ok, said) in &calls[..bad.len()] {
        assert!(!ok && said.starts_with("The command did not run"), "{said}");
    }
    assert!(calls[bad.len()].0, "{calls:?}");
}

#[tokio::test]
async fn a_command_of_the_user_and_the_whole_network() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![(
            "bash",
            json!({"command": "say hi", "hosts": ["a.example"]}),
        )]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    o.hosts = vec![Site::parse("always.example").unwrap()];
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    let line = "say hi".to_string();
    ui.send(Command::Shell { at: ROOT, line }).await;
    ui.ended().await;
    assert_eq!(*files.reached.lock().unwrap(), ["always.example"]);
    ui.quit().await;
    // Whoever allows everything is not asked about a part of it.
    o.auto_network = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.turn(ROOT, "go").await;
    assert!(asked(&ui).is_empty());
    assert_eq!(files.networked.lock().unwrap().len(), 1);
}
