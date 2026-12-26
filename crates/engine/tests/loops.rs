//! `/loop`: rounds that never overlap, when they come and why they stop.

mod common;

use common::*;
use rw_core::*;
use rw_engine::Options;
use std::path::Path;
use std::time::{Duration, Instant};

const DONE: RunState = RunState::Done { passed: None };

fn watched(dir: &Path) -> Options {
    let mut o = opts(dir);
    (o.interactive, o.by_itself) = (true, true);
    o
}

async fn repeat(ui: &Ui, at: StepId, args: &str) {
    ui.send(Command::Action {
        at,
        name: "loop".into(),
        args: args.into(),
    })
    .await;
}

async fn notice(ui: &mut Ui, title: &str) -> String {
    let event = ui.until(|e| matches!(e, Event::Notice { title: t, .. } if t == title));
    let Event::Notice { text, .. } = event.await else {
        unreachable!()
    };
    text
}

fn note(ui: &Ui) -> String {
    let notes = ui.log.iter().rev().find_map(|e| match e {
        Event::RunChanged { state, note, .. } if over(state) => Some(note.clone()),
        _ => None,
    });
    notes.unwrap()
}

/// The round, and whether it is at work, or None when it was over.
fn told(ui: &Ui) -> Vec<Option<(u32, bool)>> {
    let all = ui.log.iter().filter_map(|e| match e {
        Event::Loop { info } => Some(info.as_ref().map(|l| (l.round, l.next.is_none()))),
        _ => None,
    });
    all.collect()
}

fn users(ui: &Ui) -> Vec<(StepId, String)> {
    let steps = ui.tree.steps.iter().filter(|s| s.kind == StepKind::User);
    steps
        .map(|s| (s.parent.unwrap(), s.title.clone()))
        .collect()
}

#[tokio::test]
async fn rounds_follow_each_other_and_stop_by_themselves() {
    let dir = tempfile::tempdir().unwrap();
    let model = FakeModel::new(|r| match last_user(r) {
        "check the build" => Act::Say("Green."),
        other => panic!("{other}"),
    });
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, watched(dir.path())).await;
    let begun = Instant::now();
    repeat(&ui, ROOT, "3 1s check the build").await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert!(
        begun.elapsed() < Duration::from_millis(900),
        "the first begins at once"
    );
    assert_eq!(note(&ui), "Round 2 of 3 is in 1 s.");
    let Some(Event::Loop { info: Some(info) }) = ui
        .log
        .iter()
        .rev()
        .find(|e| matches!(e, Event::Loop { .. }))
    else {
        panic!()
    };
    assert!(info.next.unwrap().abs_diff(now_ms()) <= 1_000, "{info:?}");
    assert_eq!(
        (info.every, info.rounds, info.text.as_str()),
        (1, 3, "check the build")
    );
    ui.ended().await;
    ui.ended().await;
    assert!(begun.elapsed() >= Duration::from_secs(2));
    assert_eq!(note(&ui), "Round 3 of 3 was the last.");
    let working = |n| Some((n, true));
    let waits = |n| Some((n, false));
    assert_eq!(
        told(&ui),
        [
            waits(0),
            working(1),
            waits(1),
            working(2),
            waits(2),
            working(3),
            None
        ]
    );
    // One line of work.
    let want = [
        (0, "Round 1: check the build"),
        (2, "Round 2: check the build"),
        (4, "Round 3: check the build"),
    ];
    assert_eq!(users(&ui), want.map(|(p, t)| (p, t.to_string())));
    repeat(&ui, ROOT, "").await;
    assert!(
        notice(&mut ui, "Loop")
            .await
            .starts_with("Nothing is repeated. `/loop 10m")
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(1300), ui.rx.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn it_waits_for_the_user_and_goes_on_from_there() {
    let dir = tempfile::tempdir().unwrap();
    let model = FakeModel::new(|r| match last_user(r) {
        "mine" => Act::Wait("Done."),
        _ => Act::Say("Green."),
    });
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, watched(dir.path())).await;
    ui.prompt(ROOT, "mine").await;
    let waits = |e: &Event| matches!(e, Event::Waiting { .. });
    ui.until(waits).await;
    // Set while something is at work.
    repeat(&ui, ROOT, "1s look").await;
    assert!(
        notice(&mut ui, "Loop")
            .await
            .contains("when what is at work now is done")
    );
    repeat(&ui, ROOT, "").await;
    assert_eq!(
        notice(&mut ui, "Loop").await,
        "look\nEvery 1 s. Round 1 of 24 begins when what is at work now is done.\n/loop off ends it, and so does esc."
    );
    repeat(&ui, ROOT, "5m something else").await;
    ui.until(
        |e| matches!(e, Event::Error { run: None, text } if text.contains("repeated already")),
    )
    .await;
    // Its time is long over, and still nothing begins beside the user's work. What waits for that goes first.
    ui.send(Command::Queue {
        run: 1,
        text: "then this".into(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    ui.send(Command::RetryNow { run: 1 }).await;
    for _ in 0..3 {
        assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    }
    let titles: Vec<_> = users(&ui).into_iter().map(|u| u.1).collect();
    assert_eq!(titles, ["mine", "then this", "Round 1: look"]);
    let mut at = 0;
    for step in &ui.tree.steps[1..] {
        assert_eq!(step.parent, Some(at), "all in one line");
        at = step.id;
    }
    // The user went back: the next round goes on there.
    ui.prompt(ROOT, "another way").await;
    ui.ended().await;
    let tip = ui.tree.steps.last().unwrap().id;
    ui.ended().await;
    assert_eq!(
        users(&ui).last().unwrap(),
        &(tip, "Round 2: look".to_string())
    );
    repeat(&ui, ROOT, "off").await;
    assert_eq!(notice(&mut ui, "Loop").await, "It is off, after 2 rounds.");
    assert_eq!(told(&ui).last(), Some(&None));
}

#[tokio::test]
async fn stopping_the_agent_ends_it_and_so_do_failures() {
    let dir = tempfile::tempdir().unwrap();
    let model = FakeModel::new(|r| match last_user(r) {
        "hang" => Act::Wait("Done."),
        _ => Act::Fail("the server is down"),
    });
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, watched(dir.path())).await;
    repeat(&ui, ROOT, "10m hang").await;
    let Event::Waiting { run, .. } = ui.until(|e| matches!(e, Event::Waiting { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(
        notice(&mut ui, "The loop is off").await,
        "It ended in round 1 of 24, because you stopped the agent: hang"
    );
    assert_eq!(ui.ended().await, RunState::Cancelled);

    ui.log.clear();
    repeat(&ui, ROOT, "1s try").await;
    assert_eq!(
        notice(&mut ui, "Loop").await,
        "It goes on. Round 2 of 24 is in 1 s. /loop off ends it."
    );
    assert_eq!(
        notice(&mut ui, "The loop is off").await,
        "It ended in round 3 of 24, because 3 rounds in a row broke off: try"
    );
    assert_eq!(users(&ui).len(), 4);
}

#[tokio::test]
async fn off_leaves_the_round_at_work_alone() {
    let dir = tempfile::tempdir().unwrap();
    let model = FakeModel::new(|_| Act::Wait("Done."));
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, watched(dir.path())).await;
    repeat(&ui, ROOT, "1s hang").await;
    ui.until(|e| matches!(e, Event::Waiting { .. })).await;
    repeat(&ui, ROOT, "").await;
    assert!(
        notice(&mut ui, "Loop")
            .await
            .contains("Round 1 of 24 is at work.")
    );
    repeat(&ui, ROOT, "off").await;
    assert!(
        notice(&mut ui, "Loop")
            .await
            .starts_with("It is off. Round 1 is still finished")
    );
    ui.send(Command::RetryNow { run: 1 }).await;
    assert_eq!(ui.ended().await, DONE);
    assert!(!note(&ui).contains("Round"), "{}", note(&ui));
    repeat(&ui, ROOT, "off").await;
    assert_eq!(notice(&mut ui, "Loop").await, "Nothing is repeated.");
    for (args, why) in [
        ("10m", "Say how often and what"),
        ("0 10m x", "1 to 1000 rounds"),
        ("10m /compact", "/compact cannot be repeated"),
        ("10m /loop 1m x", "/loop cannot be repeated"),
    ] {
        repeat(&ui, ROOT, args).await;
        ui.until(|e| matches!(e, Event::Error { run: None, text } if text.contains(why)))
            .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_from_a_file_can_be_repeated() {
    let home = Home::new(&[("config/commands/ship.md", "Ship $1, now !`say $1`.")]);
    let model = FakeModel::new(|_| Act::Say("Done."));
    let mut o = home.opts();
    o.by_itself = true;
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
    repeat(&ui, ROOT, "2 1s /ship it").await;
    for _ in 0..2 {
        assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    }
    let said = ui.tree.steps.iter().filter(|s| s.kind == StepKind::User);
    let said: Vec<_> = said.map(|s| s.messages[0].clone()).collect();
    let text = "Ship it, now it.".to_string();
    assert_eq!(said, vec![Message::User { text }; 2]);
}

#[tokio::test]
async fn where_nobody_would_see_it_there_is_none() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = opts(dir.path());
    o.interactive = true;
    let model = FakeModel::new(|_| Act::Say("Done."));
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
    let Event::Actions { list } = ui.until(|e| matches!(e, Event::Actions { .. })).await else {
        unreachable!()
    };
    assert!(!list.iter().any(|a| a.name == "loop"));
    repeat(&ui, ROOT, "1s x").await;
    ui.until(
        |e| matches!(e, Event::Error { text, .. } if text.contains("Nothing can be repeated here")),
    )
    .await;
}
