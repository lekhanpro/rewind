//! Leads with helpers of their own, and the auto mode.

mod common;

use common::*;
use rw_core::*;
use serde_json::json;

const DONE: RunState = RunState::Done { passed: None };

fn task(agent: &str, prompt: &str) -> (&'static str, serde_json::Value) {
    (
        "task",
        json!({"title": prompt, "prompt": prompt, "agent": agent}),
    )
}

async fn main_ended(ui: &mut Ui) -> RunState {
    let e = ui
        .until(|e| matches!(e, Event::RunChanged { run: 1, state, .. } if over(state)))
        .await;
    let Event::RunChanged { state, .. } = e else {
        unreachable!()
    };
    state
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn leads_have_helpers_and_everything_comes_together() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "a0"), ("b", "b0")]);
    let model = FakeModel::new(|r| {
        let has = |n: &str| r.tools.iter().any(|t| t.name == n);
        match (last_user(r), results(r).len()) {
            ("go", 0) => Act::Call(vec![task("lead", "left"), task("lead", "right")]),
            ("go", _) => {
                let out = results(r);
                assert!(
                    out[0].starts_with("Mochi reports:\n\nAll of left."),
                    "{out:?}"
                );
                assert!(out[1].starts_with("Biscuit reports:"), "{out:?}");
                Act::Say("Done.")
            }
            ("left", 0) => {
                assert!(has("task") && r.system.contains("You are Mochi, and you lead"));
                Act::Call(vec![task("worker", "one"), task("lead", "deeper")])
            }
            ("left", _) => {
                let out = results(r);
                assert!(out[0].contains("in yours: a"), "{out:?}");
                assert!(out[1].contains("Only the one who directs"), "{out:?}");
                Act::Say("All of left.")
            }
            ("right", 0) => Act::Call(vec![task("worker", "two")]),
            ("right", _) => Act::Say("All of right."),
            ("one", 0) => {
                assert!(!has("task"), "a helper has no helpers");
                Act::Call(vec![write("a", "a1")])
            }
            ("two", 0) => Act::Call(vec![write("b", "b1")]),
            _ => Act::Say("Report."),
        }
    });
    let mut o = opts(dir.path());
    // One place for all helpers. Leads that took it would wait for each other for ever.
    o.limits.helpers = 1;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    assert_eq!(main_ended(&mut ui).await, DONE);
    let end = ui.tree.steps.last().unwrap();
    let layer = ui.tree.get(end.parent.unwrap()).unwrap().layer.unwrap();
    assert_eq!(files.text(layer, "a").as_deref(), Some("a1"));
    assert_eq!(files.text(layer, "b").as_deref(), Some("b1"));
    let mut names: Vec<_> = (ui.log.iter())
        .filter_map(|e| match e {
            Event::Lead { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    names.sort_unstable();
    assert_eq!(names, ["Biscuit", "Mochi"]);
    assert_eq!(files.open_layers(), 0);
}

#[tokio::test]
async fn a_team_needs_work() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        let said = last_user(r);
        assert!(
            said.contains("into 3 parts") && said.ends_with("add accounts"),
            "{said}"
        );
        Act::Say("Done.")
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    for bare in ["/team", "/team 3"] {
        ui.prompt(ROOT, bare).await;
        ui.until(|e| matches!(e, Event::Error { text, .. } if text.contains("/team 3 add")))
            .await;
    }
    ui.prompt(ROOT, "/team 3 add accounts").await;
    assert_eq!(ui.ended().await, DONE);
}

fn questions(ui: &Ui) -> Vec<String> {
    let all = ui.log.iter().filter_map(|e| match e {
        Event::Ask { question, .. } => Some(question.clone()),
        _ => None,
    });
    all.collect()
}

fn guards(r: &Request) -> bool {
    r.system.starts_with("You guard the computer")
}

fn reach(host: &str, command: &str) -> (&'static str, serde_json::Value) {
    ("bash", json!({"command": command, "hosts": [host]}))
}

#[tokio::test]
async fn in_auto_a_check_answers_and_doubt_goes_to_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        if guards(r) {
            let Message::User { text } = &r.messages[0] else {
                panic!()
            };
            assert!(
                text.contains("<user_said>\nget the docs\n</user_said>"),
                "{text}"
            );
            assert!(
                !text.contains("I was told to"),
                "it does not hear the agent"
            );
            return Act::Say(match text.contains("say upload") {
                true => "ASK: it may send files away.",
                false => "ALLOW",
            });
        }
        match results(r).len() {
            0 => Act::Call(vec![reach("docs.example", "say I read")]),
            1 => Act::Call(vec![reach("index.crates.io", "say fetch")]),
            2 => Act::Call(vec![reach("drop.example", "say upload")]),
            _ => Act::Say("Done."),
        }
    });
    let mut o = opts(dir.path());
    o.auto = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "get the docs").await;
    let Event::Ask { id, question, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert_eq!(
        question,
        "Let this command reach drop.example? (it may send files away)"
    );
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(questions(&ui).len(), 1);
    let reached = files.reached.lock().unwrap().clone();
    assert_eq!(reached, ["docs.example", "index.crates.io"]);

    // Out of the mode everything is asked again, as nothing was agreed to for good.
    ui.send(Command::Auto { on: false }).await;
    ui.prompt(ROOT, "get the docs").await;
    let Event::Ask { id, question, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert_eq!(question, "Let this command reach docs.example?");
    ui.send(Command::Answer { id, yes: false }).await;
}

#[tokio::test]
async fn a_check_that_fails_is_a_question() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        _ if guards(r) => Act::Fail("overloaded"),
        0 => Act::Call(vec![("bash", json!({"command": "say x", "network": true}))]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    o.auto = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, question, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert!(
        question.ends_with("(the check gave no answer)"),
        "{question}"
    );
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, DONE);
    assert!(files.networked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn an_address_near_by_is_never_for_the_check() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        _ if guards(r) => panic!("the check was asked"),
        0 => Act::Call(vec![("fetch", json!({"url": "http://127.0.0.1:9/x"}))]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    o.auto = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, DONE);
}
