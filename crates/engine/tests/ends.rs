//! How runs wait, stop and end: with a reason, the next step, and what is on record.

mod common;

use common::*;
use rw_core::*;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const DONE: RunState = RunState::Done { passed: None };

fn note(ui: &Ui) -> String {
    let notes = ui.log.iter().rev().find_map(|e| match e {
        Event::RunChanged { state, note, .. } if over(state) => Some(note.clone()),
        _ => None,
    });
    notes.unwrap()
}

#[tokio::test]
async fn a_wait_can_be_cut_short_in_the_run_that_waits() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Wait("There."));
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let before = now_ms();
    ui.prompt(ROOT, "go").await;
    let waits = |e: &Event| matches!(e, Event::Waiting { .. });
    let Event::Waiting { run, until, reason } = ui.until(waits).await else {
        unreachable!()
    };
    assert!(until >= before + 3_600_000 && reason == "too many requests");
    // One for a run that does not exist changes nothing.
    ui.send(Command::RetryNow { run: 99 }).await;
    ui.send(Command::RetryNow { run }).await;
    ui.until(|e| matches!(e, Event::RunChanged { state: RunState::Thinking, note, .. } if note == "Trying again"))
        .await;
    assert_eq!(ui.ended().await, DONE);

    // And cancelled.
    ui.prompt(ROOT, "go").await;
    let Event::Waiting { run, .. } = ui.until(waits).await else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
}

#[tokio::test]
async fn whatever_ends_a_run_early_says_why_and_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match last_user(r) {
        "fail" => Act::Fail("the server is down"),
        "later" if results(r).is_empty() => Act::Call(vec![bash("say x")]),
        "later" => Act::Fail("the server is down"),
        "cut" => Act::Truncate("And so"),
        "empty" => Act::Say(""),
        "many" => Act::Call(vec![bash(&format!("say {}", "x".repeat(results(r).len())))]),
        "same" => Act::Call(vec![bash("say x")]),
        "chant" => Act::Chant("Let me check that again.\n"),
        "crash" => panic!("on purpose"),
        _ => Act::Say("Fine."),
    });
    let mut o = opts(dir.path());
    o.max_turns = 10;
    let mut ui = Ui::start(&files, &model, o).await;
    for (prompt, why, next) in [
        // Nothing was done, so there is nothing to keep.
        ("fail", "the server is down", "the server is down"),
        (
            "later",
            "the server is down. What was done is kept.",
            "Say \"go on\"",
        ),
        ("cut", "not complete", "Ask it to go on"),
        ("empty", "an empty reply, twice", "to go on"),
        ("many", "after 10 turns", "Say \"go on\""),
        (
            "same",
            "went round in circles",
            "Tell it what to do differently",
        ),
        (
            "chant",
            "repeated the same words",
            "Tell it what to do differently",
        ),
        ("crash", "the run crashed", "the run crashed"),
    ] {
        ui.log.clear();
        let (state, end) = ui.turn(ROOT, prompt).await;
        assert_eq!(state, RunState::Failed, "{prompt}");
        let said = ui.errors();
        assert!(
            said.contains(why) && said.contains(next),
            "{prompt}: {said}"
        );
        assert_eq!(said.matches("go on").count().max(1), 1, "{said}");
        assert!(note(&ui).contains(&why[..8]), "{prompt}: {}", note(&ui));
        // And that works.
        ui.turn(end.id, "go on").await;
        assert_eq!(ui.tree.steps.last().unwrap().title, "Fine.");
    }
    // What it repeated is not fed back to it.
    let seen = model.seen.lock().unwrap();
    let after = seen.iter().rev().find(|(_, m)| {
        matches!(m.first(), Some(Message::User { text }) if text == "chant") && m.len() > 1
    });
    let Message::Assistant { text, .. } = &after.unwrap().1[1] else {
        panic!()
    };
    assert_eq!(text.matches("Let me check").count(), 1, "{text}");
}

#[tokio::test]
async fn circles_are_told_to_the_model_first() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        let warned = results(r)
            .iter()
            .any(|o| o.contains("with the same results"));
        match results(r).len() {
            _ if warned => Act::Say("I am stuck: the file is missing."),
            n => Act::Call(vec![bash(["say a", "say b"][n % 2])]),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, end) = ui.turn(ROOT, "go").await;
    assert_eq!(state, DONE);
    // Two new turns, two that repeat them, and the answer.
    assert_eq!(end.id, 6);
    assert!(
        !serde_json::to_string(&ui.tree)
            .unwrap()
            .contains("with the same results")
    );
}

#[tokio::test]
async fn a_finished_run_ends_with_facts() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    files.ignored.lock().unwrap().push("out".into());
    let model = FakeModel::new(|r| {
        let list =
            json!({"items": [{"text": "a", "state": "done"}, {"text": "b", "state": "open"}]});
        match (last_user(r), results(r).len()) {
            ("build", 0) => Act::Call(vec![
                write("a.rs", "1"),
                write("out/x", "1"),
                ("todo", list),
            ]),
            ("build", 3) => Act::Call(vec![bash("say make test"), bash("false make test")]),
            ("build", 5) => Act::Call(vec![write("a.rs", "2")]),
            _ => Act::Say("Done."),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, end) = ui.turn(ROOT, "build").await;
    assert_eq!(state, DONE);
    assert_eq!(
        note(&ui),
        "1 file changed: a.rs. `false make test` failed the last time it ran, but files changed after that. 1 of 2 items \
         on its list are not done. Ignored by git, so not part of an apply: out/x."
    );
    // Only this run counts, and a question has nothing to report.
    ui.turn(end.id, "why?").await;
    assert_eq!(note(&ui), "");
}

#[tokio::test]
async fn without_helpers_there_is_no_task_tool() {
    let dir = tempfile::tempdir().unwrap();
    let tools = Arc::new(AtomicUsize::new(0));
    let count = tools.clone();
    let model = FakeModel::new(move |r| {
        let has = r.tools.iter().any(|t| t.name == "task");
        count.store(has as usize, Ordering::SeqCst);
        match results(r).len() {
            0 => Act::Call(vec![("task", json!({"title": "x", "prompt": "y"}))]),
            _ => Act::Say("Alone, then."),
        }
    });
    let mut o = opts(dir.path());
    o.limits.helpers = 0;
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
    ui.turn(ROOT, "go").await;
    assert_eq!(tools.load(Ordering::SeqCst), 0);
    assert!(
        outputs(ui.tree.get(2).unwrap())[0]
            .1
            .contains("no tool `task`")
    );
}

#[tokio::test]
async fn limits_for_tools_are_those_of_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("long", &"some text\n".repeat(1000))]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![
            ("read", json!({"path": "long"})),
            bash(&format!("say {}", "x".repeat(9000))),
        ]),
        _ => {
            let bash = r.tools.iter().find(|t| t.name == "bash").unwrap();
            let about = bash.schema["properties"]["timeout"]["description"].to_string();
            assert!(about.contains("7 by default, 9 at most"), "{about}");
            Act::Say("Done.")
        }
    });
    let mut o = opts(dir.path());
    o.limits.output_bytes = 3000;
    (o.limits.command_secs, o.limits.max_command_secs) = (7, 9);
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
    let out = outputs(ui.tree.get(2).unwrap());
    assert!((3000..4200).contains(&out[0].1.len()) && out[0].1.contains("Continue with offset"));
    assert!((3000..3200).contains(&out[1].1.len()) && out[1].1.contains("bytes cut"));
    ui.quit().await;
    // Nonsense is refused at the start instead of doing something else.
    o.limits.max_command_secs = 3;
    let e = rw_engine::start(files, model, o).unwrap_err().to_string();
    assert!(e.contains("max_command_secs"), "{e}");
}

#[tokio::test]
async fn a_session_that_broke_off_says_so_when_it_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("Please fix the login. Quickly!", 0) => Act::Call(vec![bash("say a")]),
        ("go on", _) => Act::Say("Done."),
        _ => Act::Hang,
    });
    let mut o = opts(dir.path());
    o.interactive = true;
    let name = |o: &rw_engine::Options| rw_engine::summary(&o.session_file).unwrap();
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    assert_eq!((name(&o).name, name(&o).steps), (None, 0));
    ui.prompt(ROOT, "Please fix the login. Quickly!").await;
    ui.until(|e| matches!(e, Event::Text { .. })).await;
    ui.quit().await;
    assert_eq!(name(&o).name.as_deref(), Some("Fix the login"));

    let mut ui = Ui::start(&files, &model, o.clone()).await;
    let said = ui.until(|e| matches!(e, Event::Notice { .. })).await;
    let Event::Notice { text, .. } = said else {
        unreachable!()
    };
    assert!(text.contains("\"go on\""), "{text}");
    let end = ui.tree.steps.last().unwrap().id;
    assert_eq!(ui.turn(end, "go on").await.0, DONE);
    let tree = ui.tree.clone();
    assert_eq!(
        rw_engine::session_name(&tree).as_deref(),
        Some("Fix the login")
    );
    ui.quit().await;

    // Nothing to say about one that was finished.
    let mut ui = Ui::start(&files, &model, o).await;
    ui.turn(end, "go on").await;
    assert!(!ui.log.iter().any(|e| matches!(e, Event::Notice { .. })));
}
