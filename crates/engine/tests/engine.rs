mod common;

use common::*;
use rw_core::*;
use serde_json::json;
use std::io::Write;
use std::time::{Duration, Instant};

const DONE: RunState = RunState::Done { passed: None };

#[tokio::test]
async fn forks_see_their_own_files_and_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a.txt", "zero"), ("AGENTS.md", "Use tabs.")]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("look", 0) => Act::Call(vec![("read", json!({"path": "a.txt"}))]),
        ("look", _) => Act::Say("Seen."),
        (text, 0) => Act::Call(vec![bash(&format!("put a.txt {text}"))]),
        _ => Act::Say("Done. Bye."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, one) = ui.turn(ROOT, "one").await;
    assert_eq!((state, one.id, one.title.as_str()), (DONE, 3, "Done."));
    assert_eq!(one.layer, None);
    let edit = ui.tree.get(2).unwrap().clone();
    assert_eq!(edit.title, "Run put a.txt one");
    assert!(edit.layer.is_some() && edit.changes[0].by_shell);
    assert_eq!(edit.usage.input, 10);

    let (_, two) = ui.turn(one.id, "two").await;
    let (_, side) = ui.turn(one.id, "look").await;
    let (_, base) = ui.turn(ROOT, "look").await;
    let read = |s: &Step| {
        outputs(ui.tree.get(s.parent.unwrap()).unwrap())[0]
            .1
            .clone()
    };
    assert_eq!(read(&side), "    1\tone\n");
    assert_eq!(read(&base), "    1\tzero\n");
    let said = |id| {
        let c = ui.tree.conversation(id);
        c.iter()
            .filter(|m| matches!(m, Message::User { .. }))
            .count()
    };
    assert_eq!((said(two.id), said(side.id), said(base.id)), (2, 2, 1));
    assert_eq!(ui.tree.children(one.id).count(), 2);

    let seen = model.seen.lock().unwrap();
    assert!(seen[0].0.contains("Use tabs.") && seen[0].0.contains("/project"));
    assert_eq!(files.open_layers(), 0);
    assert_eq!(files.real.lock().unwrap()["a.txt"], b"zero");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn race_picks_the_smallest_passing_lane() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (r.lane, results(r).len()) {
        (0, 0) => Act::Call(vec![write("ok", "yes"), write("big", "1\n2\n3\n")]),
        // Makes a mess and cleans it up, so only the end result may count.
        (1, 0) => Act::Call(vec![write("ok", "1\n2\n3\n4\n5\n6")]),
        (1, 1) => Act::Call(vec![write("ok", "yes")]),
        (2, 0) => Act::Call(vec![write("ok", "no")]),
        (3, _) => Act::Fail("lane down"),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let race = |check: Option<&str>| Command::Race {
        at: ROOT,
        text: "go".into(),
        lanes: 4,
        check: check.map(Into::into),
    };
    ui.send(race(Some("has ok yes"))).await;
    let end = ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
    let Event::RaceEnded {
        winner: Some(winner),
        race: id,
    } = end
    else {
        panic!("{end:?}")
    };
    let mut lane_of = std::collections::HashMap::new();
    let mut ends = std::collections::HashMap::new();
    for e in &ui.log {
        match e {
            Event::RunStarted {
                run,
                race,
                lane,
                from,
            } => {
                assert_eq!((*race, *from), (Some(id), 1));
                lane_of.insert(*run, *lane);
            }
            Event::RunChanged { run, state, .. } if over(state) => {
                ends.insert(lane_of[run], *state);
            }
            _ => {}
        }
    }
    assert_eq!(lane_of[&ui.tree.get(winner).unwrap().run], 1);
    assert_eq!(ends[&0], RunState::Done { passed: Some(true) });
    assert_eq!(
        ends[&2],
        RunState::Done {
            passed: Some(false)
        }
    );
    assert_eq!(ends[&3], RunState::Failed);
    assert_eq!(ui.tree.children(1).count(), 3);
    assert_eq!(files.open_layers(), 0);

    ui.send(race(None)).await;
    let end = ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
    assert!(matches!(end, Event::RaceEnded { winner: None, .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_during_a_tool_keeps_the_work_done() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match last_user(r) {
        "go" => Act::Call(vec![
            write("a", "kept"),
            bash("hang b"),
            write("c", "never"),
        ]),
        _ => Act::Say("Fine."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    let e = ui.until(|e| matches!(e, Event::ToolOutput { .. })).await;
    let Event::ToolOutput { run, .. } = e else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    let step = ui.tree.steps.last().unwrap().clone();
    let out = outputs(&step);
    assert!(out[0].0);
    assert_eq!(out[1], (false, "started\n[cancelled by user]".into()));
    assert_eq!(out[2], (false, "cancelled by user".into()));
    let layer = step.layer.unwrap();
    assert_eq!(files.text(layer, "a").as_deref(), Some("kept"));
    assert_eq!(files.text(layer, "b").as_deref(), Some("half"));
    assert_eq!(files.text(layer, "c"), None);
    assert_eq!(ui.turn(step.id, "on").await.0, DONE);
}

#[tokio::test]
async fn cancel_during_a_reply_is_quick_even_if_the_provider_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Hang);
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    let e = ui.until(|e| matches!(e, Event::Text { .. })).await;
    let Event::Text { run, .. } = e else {
        unreachable!()
    };
    let started = Instant::now();
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    assert!(started.elapsed() < Duration::from_secs(1));
    let kept = ui.tree.steps.last().unwrap();
    assert_eq!((kept.id, kept.title.as_str()), (2, "Cut off: hm"));
    assert!(matches!(&kept.messages[..], [Message::Assistant { text, .. }] if text == "hm"));
    assert_eq!(files.open_layers(), 0);
}

#[tokio::test]
async fn resumes_after_a_torn_line_without_reusing_layers() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a", "1")]),
        _ => Act::Say("Done."),
    });
    let o = opts(dir.path());
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    ui.turn(ROOT, "go").await;
    let before = serde_json::to_value(&ui.tree).unwrap();
    let locked = rw_engine::start(files.clone(), model.clone(), o.clone());
    assert!(locked.unwrap_err().to_string().contains("already open"));
    ui.quit().await;

    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&o.session_file)
        .unwrap();
    f.write_all(b"{\"id\":4,\"parent\":3,\"ru").unwrap();
    drop(f);
    let used = files
        .ids()
        .into_iter()
        .chain(files.abandoned.lock().unwrap().clone())
        .max();
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    assert_eq!(serde_json::to_value(&ui.tree).unwrap(), before);
    // The fake refuses a layer id it has seen, so this also proves that ids are fresh.
    let (state, step) = ui.turn(3, "more").await;
    assert_eq!((state, step.id), (DONE, 6));
    assert!(ui.tree.get(5).unwrap().layer > used);
    assert!(step.run > ui.tree.get(3).unwrap().run);
    ui.quit().await;
    assert_eq!(
        rw_engine::load_tree(&o.session_file).unwrap().steps.len(),
        7
    );

    let text = std::fs::read_to_string(&o.session_file).unwrap();
    // A line that says something else may be from another version, so the file is left alone.
    let odd = text.replacen("\"id\":2", "\"no\":2", 1);
    std::fs::write(&o.session_file, &odd).unwrap();
    let e = rw_engine::start(files.clone(), model.clone(), o.clone()).unwrap_err();
    assert!(format!("{e:#}").contains("line 3"), "{e:#}");
    assert_eq!(std::fs::read_to_string(&o.session_file).unwrap(), odd);
    // One that is no JSON at all is damage. What comes before it can be worked on.
    std::fs::write(&o.session_file, text.replacen("\"id\":2", "\"id\"", 1)).unwrap();
    let mut ui = Ui::start(&files, &model, o).await;
    let told = ui
        .until(|e| matches!(e, Event::Notice { title, .. } if title == "Damaged session"))
        .await;
    assert!(
        format!("{told:?}").contains("up to step 1 is here. 5 steps after it"),
        "{told:?}"
    );
    assert_eq!(ui.tree.steps.len(), 2);
    assert_eq!(ui.turn(1, "more").await.0, DONE);
}

#[tokio::test]
async fn bad_calls_go_back_to_the_model_as_text() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a.py", "def f():\n    return 1\n")]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![
            ("edit", json!("{\"path\": \"a.py\", \"old\": ")),
            ("edit", json!({"path": "a.py"})),
            (
                "edit",
                json!({"path": "a.py", "old": "return 2", "new": "x"}),
            ),
            ("dance", json!({})),
        ]),
        n if n < 9 => Act::Call(vec![bash("false")]),
        _ => Act::Say("I give up."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, _) = ui.turn(ROOT, "go").await;
    assert_eq!(state, DONE);
    let step = ui.tree.get(2).unwrap();
    let out = outputs(step);
    assert!(out.iter().all(|(ok, _)| !ok));
    assert!(out[0].1.contains("not valid JSON"));
    assert!(out[1].1.contains("missing field `old`"));
    assert!(out[2].1.contains("    2\t    return 1"));
    assert!(out[3].1.contains("no tool `dance`"));
    let last = |id| outputs(ui.tree.get(id).unwrap())[0].1.clone();
    // The tree keeps what the tool said; the advice is for the model alone.
    assert_eq!(last(4), last(7));
    let seen = model.seen.lock().unwrap();
    let advice = |n: usize| {
        let text = serde_json::to_string(&seen[n].1).unwrap();
        text.matches("with the same results").count()
    };
    assert_eq!([advice(3), advice(4), advice(5), advice(6)], [0, 1, 1, 2]);
}

#[tokio::test]
async fn network_needs_a_yes() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![(
            "bash",
            json!({"command": "say hi", "network": true}),
        )]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    for yes in [false, true] {
        ui.prompt(ROOT, "go").await;
        let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
        let Event::Ask { id, detail, .. } = e else {
            unreachable!()
        };
        assert_eq!(detail, "say hi");
        assert!(files.networked.lock().unwrap().is_empty());
        ui.send(Command::Answer { id, yes }).await;
        assert_eq!(ui.ended().await, DONE);
        let step = ui
            .tree
            .get(ui.tree.steps.last().unwrap().parent.unwrap())
            .unwrap();
        assert_eq!(outputs(step)[0].0, yes);
        assert_eq!(step.layer.is_some(), yes);
    }
    assert_eq!(files.networked.lock().unwrap().len(), 1);

    ui.prompt(ROOT, "go").await;
    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
    let Event::Ask { run, .. } = e else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    ui.quit().await;

    let mut o = opts(dir.path());
    o.auto_network = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.turn(ROOT, "go").await;
    assert_eq!(files.networked.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_provider_failure_leaves_a_tree_to_go_on_from() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let failed = std::sync::atomic::AtomicBool::new(false);
    let model = FakeModel::new(move |r| match results(r).len() {
        0 => Act::Call(vec![write("a", "1")]),
        _ if !failed.swap(true, std::sync::atomic::Ordering::SeqCst) => Act::Fail("overloaded"),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, good) = ui.turn(ROOT, "go").await;
    assert_eq!((state, good.id), (RunState::Failed, 2));
    assert!(ui.errors().contains("overloaded"));
    // An empty prompt carries on where it stopped.
    let (state, end) = ui.turn(good.id, "").await;
    assert_eq!((state, end.id, end.parent), (DONE, 3, Some(2)));
    assert_eq!(ui.turn(good.id, "again").await.0, DONE);
    ui.prompt(end.id, "").await;
    ui.until(|e| matches!(e, Event::Error { run: None, .. }))
        .await;
    ui.prompt(999, "x").await;
    ui.until(|e| matches!(e, Event::Error { run: None, .. }))
        .await;
    assert_eq!(files.open_layers(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_runs_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("slow", 0) => Act::Call(vec![bash("hang s")]),
        ("slow", _) => Act::Say("Unreachable."),
        (_, n) if n < 3 => Act::Call(vec![write("q", &n.to_string())]),
        _ => Act::Say("Quick."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "slow").await;
    let e = ui.until(|e| matches!(e, Event::ToolOutput { .. })).await;
    let Event::ToolOutput { run: slow, .. } = e else {
        unreachable!()
    };
    let (state, quick) = ui.turn(ROOT, "quick").await;
    assert_eq!((state, quick.title.as_str()), (DONE, "Quick."));
    ui.send(Command::Cancel { run: slow }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    let last = ui.tree.steps.last().unwrap();
    assert_eq!((last.run, last.parent), (slow, Some(1)));
    assert_eq!(files.text(last.layer.unwrap(), "q"), None);
    assert!(!ui.tree.path(quick.id).contains(&last.id));
}

#[tokio::test]
async fn diff_apply_and_unapply() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a", "1")]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (_, end) = ui.turn(ROOT, "go").await;
    let layer = ui.tree.get(2).unwrap().layer.unwrap();
    ui.send(Command::Diff {
        step: end.id,
        whole: true,
    })
    .await;
    let Event::Diff { text, .. } = ui.next().await else {
        panic!()
    };
    assert_eq!(text, format!("diff of {layer} whole=true"));
    ui.send(Command::Diff {
        step: ROOT,
        whole: true,
    })
    .await;
    assert!(matches!(ui.next().await, Event::Diff { text, .. } if text.is_empty()));
    ui.send(Command::PlanApply { step: end.id }).await;
    assert!(matches!(ui.next().await, Event::ApplyPlanned { plan, .. } if plan.changes.len() == 1));

    files.conflicts.lock().unwrap().push("a".into());
    ui.send(Command::Apply { step: end.id }).await;
    assert!(matches!(ui.next().await, Event::Error { text, .. } if text.contains("Not applied")));
    assert!(files.real.lock().unwrap().is_empty());
    files.conflicts.lock().unwrap().clear();
    ui.send(Command::Apply { step: end.id }).await;
    let Event::Applied { id, files: 1, .. } = ui.next().await else {
        panic!()
    };
    assert_eq!(files.real.lock().unwrap()["a"], b"1");
    ui.send(Command::Unapply { id }).await;
    assert!(matches!(ui.next().await, Event::Unapplied { .. }));
}

#[tokio::test]
async fn turn_limit_and_panics_end_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match last_user(r) {
        "boom" => Act::Call(vec![bash("panic")]),
        _ => Act::Call(vec![bash("say hi")]),
    });
    let mut o = opts(dir.path());
    o.max_turns = 3;
    let mut ui = Ui::start(&files, &model, o).await;
    let (state, last) = ui.turn(ROOT, "go").await;
    assert_eq!((state, last.id), (RunState::Failed, 4));
    assert!(ui.errors().contains("Stopped after 3 turns"));
    assert_eq!(ui.turn(ROOT, "boom").await.0, RunState::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_interface_that_stops_reading_loses_nothing_and_blocks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![bash("flood 5000")]),
        _ => Act::Say("abcdefghijklmnopqrstuvwxyz"),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    // Far more commands than either channel holds, without reading a single event.
    let sending = async {
        for _ in 0..500 {
            ui.prompt(ROOT, "go").await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), sending)
        .await
        .expect("deadlock");
    let (mut ends, mut live, mut text) = (0, 0, 0);
    while ends < 500 {
        match ui.next().await {
            Event::RunChanged { state, .. } if over(&state) => ends += 1,
            Event::ToolOutput { text, .. } => live += text.len(),
            Event::Text { text: t, .. } => text += t.len(),
            _ => {}
        }
    }
    assert_eq!((live, text), (500 * 5000 * 11, 500 * 26));
    assert_eq!(ui.tree.steps.len(), 1 + 500 * 3);
}

#[tokio::test]
async fn closing_the_command_channel_saves_and_stops_everything() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Call(vec![write("a", "1"), bash("hang")]));
    let o = opts(dir.path());
    let mut ui = Ui::start(&files, &model, o.clone()).await;
    ui.prompt(ROOT, "go").await;
    ui.until(|e| matches!(e, Event::ToolOutput { .. })).await;
    drop(ui.tx);
    let rest = async { while ui.rx.recv().await.is_some() {} };
    tokio::time::timeout(Duration::from_secs(5), rest)
        .await
        .expect("still running");
    let tree = rw_engine::load_tree(&o.session_file).unwrap();
    assert!(tree.steps.len() == 3 && tree.steps[2].layer.is_some());
    assert_eq!(files.open_layers(), 0);
}
