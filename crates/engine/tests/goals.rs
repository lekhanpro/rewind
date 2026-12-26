//! `/goal`: rounds of work until something holds, and why they stop.

mod common;

use common::*;
use rw_core::*;
use rw_engine::Options;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const DONE: RunState = RunState::Done { passed: None };

fn watched(dir: &Path) -> Options {
    let mut o = opts(dir);
    o.interactive = true;
    o
}

async fn goal(ui: &Ui, args: &str) {
    ui.send(Command::Action {
        at: ROOT,
        name: "goal".into(),
        args: args.into(),
    })
    .await;
}

fn note(ui: &Ui) -> String {
    let notes = ui.log.iter().rev().find_map(|e| match e {
        Event::RunChanged { state, note, .. } if over(state) => Some(note.clone()),
        _ => None,
    });
    notes.unwrap()
}

/// What the interface was told about the goal: the round, or None when it was over.
fn told(ui: &Ui) -> Vec<Option<u32>> {
    let goals = ui.log.iter().filter_map(|e| match e {
        Event::Goal { goal } => Some(goal.as_ref().map(|g| g.round)),
        _ => None,
    });
    goals.collect()
}

async fn notice(ui: &mut Ui, title: &str) -> String {
    let event = ui.until(|e| matches!(e, Event::Notice { title: t, .. } if t == title));
    let Event::Notice { text, .. } = event.await else {
        unreachable!()
    };
    text
}

fn says(reached: bool, evidence: &str) -> (&'static str, Value) {
    ("goal", json!({"reached": reached, "evidence": evidence}))
}

fn sent(model: &FakeModel, n: usize) -> String {
    let seen = model.seen.lock().unwrap();
    match seen[n].1.last().unwrap() {
        Message::User { text } => text.clone(),
        m => panic!("{m:?}"),
    }
}

#[tokio::test]
async fn the_exit_code_of_a_command_decides() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        assert!(!r.tools.iter().any(|t| t.name == "goal"));
        let last = last_user(r);
        match results(r).is_empty() {
            true if last.contains("round 2") => Act::Call(vec![write("a", "1")]),
            true if last.contains("round 3") => Act::Call(vec![write("a", "2")]),
            _ => Act::Say("I am done."),
        }
    });
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    goal(&ui, "check: has a 2").await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert_eq!(
        note(&ui),
        "Goal reached in 3 rounds: `has a 2` succeeds. 1 file changed: a."
    );
    assert_eq!(told(&ui), [Some(1), Some(2), Some(3), None]);
    // The user's own line is kept, and the model gets what it means.
    let typed = ui.tree.steps[1].messages.first();
    assert!(matches!(typed, Some(Message::User { text }) if text == "/goal check: has a 2"));
    assert!(sent(&model, 0).starts_with("Work until this command succeeds: `has a 2`"));
    let second = sent(&model, 1);
    assert!(
        second.starts_with("[Rewind: goal, round 2 of 10]\n`has a 2` does not succeed yet:")
            && second.contains("wrong content\n[exit code 1]"),
        "{second}"
    );
    // All of it is one run.
    assert!(
        ui.tree.steps[1..]
            .iter()
            .all(|s| s.run == ui.tree.steps[1].run)
    );
}

#[tokio::test]
async fn it_stops_after_its_rounds_and_when_nothing_changes() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("I am done."));
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    goal(&ui, "2 check: shout tests failed").await;
    assert_eq!(ui.ended().await, RunState::Failed);
    assert_eq!(
        ui.errors(),
        "The goal was not reached in 2 rounds. Check failed, exit code 3. tests failed. What was done is kept. Say \"go \
         on\" to continue from here."
    );
    assert_eq!(told(&ui), [Some(1), Some(2), None]);
    assert_eq!(model.seen.lock().unwrap().len(), 2);

    ui.log.clear();
    goal(&ui, "check: shout tests failed").await;
    assert_eq!(ui.ended().await, RunState::Failed);
    let why = ui.errors();
    assert!(
        why.starts_with(
            "Stopped in round 3 of 10, because the same went wrong 3 times in a row. Check failed"
        ),
        "{why}"
    );
    // The next one starts from the beginning.
    ui.log.clear();
    goal(&ui, "1 check: false").await;
    assert_eq!(ui.ended().await, RunState::Failed);
    assert!(
        ui.errors()
            .starts_with("The goal was not reached in 1 round.")
    );
}

#[tokio::test]
async fn a_failure_that_changes_goes_on_to_the_last_round() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let n = AtomicUsize::new(0);
    // The model says each time that something else is missing.
    let model = FakeModel::new(move |r| match results(r).is_empty() {
        true => {
            let missing = format!("part {}", n.fetch_add(1, Ordering::SeqCst));
            Act::Call(vec![says(false, &missing)])
        }
        false => Act::Say("Not yet."),
    });
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    goal(&ui, "all of it works").await;
    assert_eq!(ui.ended().await, RunState::Failed);
    assert!(
        ui.errors().starts_with(
            "The goal was not reached in 10 rounds. The agent says what is missing: part 9"
        ),
        "{}",
        ui.errors()
    );
    assert!(sent(&model, 2).contains("You said that the goal is not reached yet: part 0"));
}

#[tokio::test]
async fn without_a_command_the_model_has_to_show_it() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        assert!(r.tools.iter().any(|t| t.name == "goal"));
        let last = last_user(r);
        let done = results(r).len();
        match done {
            // Says nothing about it.
            _ if last.starts_with("Work until this goal") => Act::Say("Done!"),
            // Nothing to show for it, and then changes files after it has said so.
            0 if last.contains("round 2") => Act::Call(vec![says(true, " ")]),
            1 if last.contains("round 2") => Act::Call(vec![says(true, "I looked at it")]),
            2 if last.contains("round 2") => Act::Call(vec![write("a", "1")]),
            // Said together with a change it has not looked at.
            0 if last.contains("round 3") => {
                Act::Call(vec![says(true, "I looked at it"), write("a", "2")])
            }
            0 => Act::Call(vec![says(true, "`has a 2` passed.")]),
            _ => Act::Say("Done."),
        }
    });
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    goal(&ui, "a is 2").await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert!(
        note(&ui).starts_with("Goal reached in 4 rounds: `has a 2` passed. 1 file changed"),
        "{}",
        note(&ui)
    );
    assert!(
        sent(&model, 1)
            .contains("You stopped without saying whether the goal is reached.\nThe goal: a is 2")
    );
    let titles: Vec<_> = ui.tree.steps.iter().map(|s| s.title.as_str()).collect();
    assert!(titles.contains(&"Goal, round 4 of 10"), "{titles:?}");
    let all: Vec<_> = ui.tree.steps.iter().flat_map(outputs).collect();
    assert!(
        all.iter()
            .any(|(ok, o)| !ok && o.starts_with("`evidence` is empty"))
    );
    let stale = |s: &&Step| matches!(s.messages.first(), Some(Message::User { text }) if text.contains("Files changed after you had looked"));
    assert_eq!(ui.tree.steps.iter().filter(stale).count(), 2);

    // Afterwards a prompt is a prompt again.
    let at = ui.tree.steps.last().unwrap().id;
    ui.quit().await;
    let model = FakeModel::new(|r| {
        assert!(!r.tools.iter().any(|t| t.name == "goal"));
        Act::Say("Hello.")
    });
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    assert_eq!(ui.turn(at, "hello").await.0, DONE, "{}", ui.errors());
}

#[tokio::test]
async fn it_can_be_looked_at_taken_back_and_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Wait("Done."));
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    goal(&ui, "").await;
    assert!(notice(&mut ui, "Goal").await.starts_with("No goal is set."));
    goal(&ui, "off").await;
    assert_eq!(notice(&mut ui, "Goal").await, "No goal is set.");

    let waits = |e: &Event| matches!(e, Event::Waiting { .. });
    let run = |e: Event| match e {
        Event::Waiting { run, .. } => run,
        _ => unreachable!(),
    };
    goal(&ui, "it is fast").await;
    let first = run(ui.until(waits).await);
    goal(&ui, "").await;
    assert_eq!(
        notice(&mut ui, "Goal").await,
        "it is fast\nRound 1 of 10.\n/goal off ends it, and esc stops the agent as well."
    );
    goal(&ui, "it is small").await;
    ui.until(|e| matches!(e, Event::Error { run: None, text } if text.contains("works on a goal already")))
        .await;
    // After a round that did not reach it, it says what is wrong.
    ui.send(Command::RetryNow { run: first }).await;
    ui.until(waits).await;
    goal(&ui, "").await;
    let state = notice(&mut ui, "Goal").await;
    assert!(
        state.contains("Round 2 of 10. The last one: The agent did not say whether it is reached."),
        "{state}"
    );
    goal(&ui, "off").await;
    assert!(
        notice(&mut ui, "Goal")
            .await
            .contains("It is off, in round 2.")
    );
    ui.send(Command::RetryNow { run: first }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert_eq!(told(&ui).last(), Some(&None));

    goal(&ui, "it is fast").await;
    let second = run(ui.until(waits).await);
    ui.send(Command::Cancel { run: second }).await;
    assert_eq!(
        notice(&mut ui, "The goal is off").await,
        "It ended in round 1 of 10, because you stopped the agent: it is fast"
    );
    assert_eq!(ui.ended().await, RunState::Cancelled);
    assert_eq!(told(&ui).last(), Some(&None));
}

#[tokio::test]
async fn an_error_ends_it_and_what_cannot_be_one_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Fail("the server is down"));
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    goal(&ui, "it works").await;
    assert_eq!(
        notice(&mut ui, "The goal is off").await,
        "It ended in round 1 of 10, because the agent could not go on: it works"
    );
    assert_eq!(ui.ended().await, RunState::Failed);
    for (args, why) in [
        ("20", "Say what is to be reached"),
        ("check:", "Name the command that decides"),
        ("0 it works", "1 to 100 rounds"),
    ] {
        goal(&ui, args).await;
        ui.until(|e| matches!(e, Event::Error { run: None, text } if text.contains(why)))
            .await;
    }
    ui.send(Command::Race {
        at: ROOT,
        text: "/goal it works".into(),
        lanes: 2,
        check: None,
    })
    .await;
    ui.until(
        |e| matches!(e, Event::Error { run: None, text } if text.contains("A race has no goal")),
    )
    .await;
}

#[tokio::test]
async fn what_the_user_says_meanwhile_is_no_round() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match last_user(r) {
        t if t.starts_with("Work until") => Act::Wait("Done."),
        "and b" if results(r).is_empty() => Act::Call(vec![write("b", "1")]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, watched(dir.path())).await;
    goal(&ui, "check: has b 1").await;
    let Event::Waiting { run, .. } = ui.until(|e| matches!(e, Event::Waiting { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Steer {
        run,
        text: "and b".into(),
    })
    .await;
    ui.send(Command::RetryNow { run }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert!(
        note(&ui).starts_with("Goal reached in 1 round:"),
        "{}",
        note(&ui)
    );
}
