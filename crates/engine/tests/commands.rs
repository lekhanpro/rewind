//! Steering, queueing, the user's own commands, checks, bisect, summaries on request, other models, and the promises
//! about how runs end.

mod common;

use common::*;
use rw_core::*;
use rw_engine::{Models, Options, Repair};
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DONE: RunState = RunState::Done { passed: None };

async fn started(ui: &mut Ui) -> (RunId, StepId) {
    let e = ui.until(|e| matches!(e, Event::RunStarted { .. })).await;
    let Event::RunStarted { run, from, .. } = e else {
        unreachable!()
    };
    (run, from)
}

fn said(step: &Step) -> &str {
    match &step.messages[0] {
        Message::User { text } | Message::Assistant { text, .. } => text,
        _ => panic!(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steers_join_the_run_and_queued_prompts_follow_it() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![bash("hang")]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    let (run, _) = started(&mut ui).await;
    ui.until(|e| matches!(e, Event::ToolOutput { .. })).await;
    let steer = |text: &str| Command::Steer {
        run,
        text: text.into(),
    };
    let queue = |run, text: &str| Command::Queue {
        run,
        text: text.into(),
    };
    ui.send(queue(run, "first")).await;
    ui.send(queue(run, "second")).await;
    ui.send(steer("and mind the gap")).await;
    ui.until(|e| matches!(e, Event::Queued { text, .. } if text == "second"))
        .await;
    // Nothing got through before the end, so it all goes on top of it, in the order: steers, then the queue.
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    for _ in 0..3 {
        assert_eq!(ui.ended().await, DONE);
    }
    let texts: Vec<_> = ui.tree.steps[1..].iter().map(said).collect();
    assert_eq!(
        texts,
        [
            "go",
            "",
            "and mind the gap",
            "Done.",
            "first",
            "Done.",
            "second",
            "Done."
        ]
    );
    assert!(
        ui.tree.steps[1..]
            .iter()
            .all(|s| s.parent == Some(s.id - 1))
    );

    // After the end it goes on top of where that run ended.
    ui.send(queue(run, "late")).await;
    assert_eq!(ui.ended().await, DONE);
    let late = &ui.tree.steps[ui.tree.steps.len() - 2];
    assert_eq!((said(late), late.parent), ("late", Some(2)));
    ui.send(queue(77, "lost")).await;
    let e = ui.until(|e| matches!(e, Event::Error { .. })).await;
    assert!(matches!(e, Event::Error { run: None, text } if text.contains("lost")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_steer_reaches_the_model_at_its_next_turn_even_the_last_one() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    // Waits until the test has sent its message.
    let (tell, hear) = std::sync::mpsc::channel::<()>();
    let hear = Mutex::new(hear);
    let (began, mut asked) = tokio::sync::mpsc::unbounded_channel();
    let model = FakeModel::new(move |r| match last_user(r) {
        "go" => {
            began.send(()).unwrap();
            hear.lock().unwrap().recv().unwrap();
            Act::Say("Early end.")
        }
        text => {
            assert_eq!(text, "wait, also this");
            Act::Say("Both.")
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    let (run, _) = started(&mut ui).await;
    asked.recv().await.unwrap();
    let text = "wait, also this".to_string();
    ui.send(Command::Steer { run, text }).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    tell.send(()).unwrap();
    assert_eq!(ui.ended().await, DONE);
    let texts: Vec<_> = ui.tree.steps[1..].iter().map(said).collect();
    assert_eq!(texts, ["go", "Early end.", "wait, also this", "Both."]);
    assert!(ui.tree.steps[1..].iter().all(|s| s.run == run));
    let steered = |e: &Event| matches!(e, Event::Queued { steered: true, .. });
    assert_eq!(ui.log.iter().filter(|e| steered(e)).count(), 1);
}

#[tokio::test]
async fn the_users_own_command_is_a_step_the_model_sees() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("I see."));
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let shell = |at, line: &str| Command::Shell {
        at,
        line: line.into(),
    };
    ui.send(shell(ROOT, "put a.txt mine")).await;
    assert_eq!(ui.ended().await, DONE);
    let step = ui.tree.get(1).unwrap().clone();
    assert_eq!(
        (step.title.as_str(), step.kind),
        ("! put a.txt mine", StepKind::User)
    );
    assert!(step.changes.len() == 1 && step.changes[0].by_shell);
    assert_eq!(files.text(step.layer.unwrap(), "a.txt").unwrap(), "mine");
    // It can be answered as it is, or with a prompt on top.
    assert_eq!(ui.turn(1, "").await.0, DONE);
    assert_eq!(ui.turn(1, "what now?").await.0, DONE);
    {
        let seen = model.seen.lock().unwrap();
        let [Message::User { text }] = &seen[1].1[..] else {
            panic!()
        };
        assert!(
            text.contains("$ put a.txt mine") && text.ends_with("what now?"),
            "{text}"
        );
    }
    ui.send(shell(1, "nonsense")).await;
    assert_eq!(ui.ended().await, DONE);
    assert!(said(ui.tree.steps.last().unwrap()).contains("[exit code 1]"));
    ui.send(shell(1, "hang half")).await;
    let (run, from) = started(&mut ui).await;
    assert_eq!(from, 1);
    ui.until(|e| matches!(e, Event::ToolOutput { .. })).await;
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    assert_eq!(ui.tree.steps.last().unwrap().changes.len(), 1);
    ui.send(shell(99, "x")).await;
    ui.send(shell(1, " ")).await;
    for _ in 0..2 {
        ui.until(|e| matches!(e, Event::Error { run: None, .. }))
            .await;
    }
    assert_eq!(files.open_layers(), 0);
}

/// Writes 1, 2, ... to the file n, one step each, and three steps that change nothing.
async fn counting(dir: &tempfile::TempDir) -> (Arc<FakeFiles>, Ui, StepId) {
    let files = FakeFiles::new(&[("n", "0")]);
    let model = FakeModel::new(|r| match results(r).len() {
        n @ 0..8 => {
            let number = ["1", "2", "3", "4", "5", "6", "7", "8"][n];
            Act::Call(vec![if n % 3 == 2 {
                ("ls", json!({}))
            } else {
                write("n", number)
            }])
        }
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, end) = ui.turn(ROOT, "count").await;
    assert_eq!(state, DONE);
    (files, ui, end.id)
}

#[tokio::test]
async fn checks_and_bisect_leave_everything_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let (files, mut ui, end) = counting(&dir).await;
    let before = ui.tree.steps.len();
    let checked = |e: &Event| matches!(e, Event::Checked { .. });
    for (step, line, want, why) in [
        (2, "has n 1", true, ""),
        (
            3,
            "has n 1",
            false,
            "Check failed, exit code 1. wrong content",
        ),
        (ROOT, "has n 0", true, ""),
    ] {
        ui.send(Command::Check {
            step,
            line: line.into(),
        })
        .await;
        let Event::Checked {
            step: at,
            passed,
            note,
            command,
        } = ui.until(checked).await
        else {
            unreachable!()
        };
        assert_eq!(
            (at, passed, note.as_str(), command.as_str()),
            (step, want, why, line)
        );
    }

    // The contents are single digits, so "below N" is a good stand-in for a test that breaks.
    let bisect = |at, line: &str| Command::Bisect {
        at,
        line: line.into(),
    };
    let ended = |e: &Event| matches!(e, Event::BisectEnded { .. });
    for (line, want) in [
        ("below n 1", Some(2)),
        ("below n 2", Some(3)),
        // Step 4 changed nothing.
        ("below n 4", Some(5)),
        ("below n 8", Some(9)),
        ("below n 9", None),
        ("below n 0", None),
    ] {
        ui.log.clear();
        ui.send(bisect(end, line)).await;
        let Event::BisectEnded { from, step, note } = ui.until(ended).await else {
            unreachable!()
        };
        assert_eq!((from, step), (end, want), "{line}: {note}");
        assert!(!note.is_empty());
        assert_eq!(ui.ended().await, DONE);
        assert!(ui.log.iter().filter(|e| checked(e)).count() <= 5);
    }
    ui.send(bisect(ROOT, "false")).await;
    assert!(matches!(
        ui.until(ended).await,
        Event::BisectEnded { step: None, .. }
    ));
    ui.ended().await;
    ui.send(bisect(end, " ")).await;
    assert_eq!(ui.ended().await, RunState::Failed);
    ui.send(bisect(end, "hang")).await;
    let (run, _) = started(&mut ui).await;
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);

    assert_eq!((ui.tree.steps.len(), files.open_layers()), (before, 0));
    ui.quit().await;
}

#[tokio::test]
async fn auto_check_looks_at_every_step_that_changes_files() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("n", "1")]),
        1 => Act::Call(vec![("ls", json!({}))]),
        2 => Act::Call(vec![write("n", "2")]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let line = Some("has n 1".to_string());
    ui.send(Command::AutoCheck { line }).await;
    ui.prompt(ROOT, "go").await;
    let mut seen = vec![];
    while seen.len() < 2 {
        if let Event::Checked { step, passed, .. } = ui.next().await {
            seen.push((step, passed));
        }
    }
    seen.sort();
    assert_eq!(seen, [(2, true), (4, false)]);
    ui.send(Command::AutoCheck { line: None }).await;
    ui.turn(ROOT, "go").await;
    ui.send(Command::Diff {
        step: ROOT,
        whole: false,
    })
    .await;
    ui.until(|e| matches!(e, Event::Diff { .. })).await;
    let all = ui.log.iter().filter(|e| matches!(e, Event::Checked { .. }));
    assert_eq!(all.count(), 2);
}

fn summary(r: &Request) -> bool {
    r.system.contains("handover notes")
}

#[tokio::test]
async fn a_summary_on_request_is_used_from_there_on_and_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let model = FakeModel::new(move |r| match last_user(r) {
        _ if summary(r) => {
            count.fetch_add(1, Ordering::SeqCst);
            Act::Say("SUMMARY")
        }
        "a long story" if results(r).is_empty() => {
            Act::Call(vec![("ls", json!({"path": "x".repeat(6000)}))])
        }
        _ => Act::Say("Fine."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (_, end) = ui.turn(ROOT, "a long story").await;
    let before = ui.tree.steps.len();
    ui.send(Command::Compact { at: end.id }).await;
    let e = ui.until(|e| matches!(e, Event::Compacted { .. })).await;
    let Event::Compacted {
        before: b, after, ..
    } = e
    else {
        unreachable!()
    };
    assert!(after * 5 < b, "{b} {after}");
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(ui.tree.steps.len(), before);
    // Again costs nothing.
    ui.send(Command::Compact { at: end.id }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(asked.load(Ordering::SeqCst), 1);

    let first = |model: &FakeModel| {
        let seen = model.seen.lock().unwrap();
        let Message::User { text } = &seen.last().unwrap().1[0] else {
            panic!()
        };
        text.clone()
    };
    let used = ui.turn(end.id, "go on").await.1.usage.input;
    assert_eq!(used, 20, "what the summary cost counts");
    assert!(first(&model).contains("SUMMARY"));
    // Not where it was not asked for.
    ui.turn(ROOT, "other").await;
    assert_eq!(first(&model), "other");
    ui.send(Command::Compact { at: ROOT }).await;
    assert_eq!(ui.ended().await, RunState::Failed);
    ui.quit().await;

    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.turn(end.id, "back again").await;
    assert!(first(&model).contains("SUMMARY"));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

struct Catalog(Mutex<Vec<(Option<String>, Option<String>)>>);

impl Models for Catalog {
    fn connect(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> anyhow::Result<Arc<dyn Provider>> {
        anyhow::ensure!(model != Some("bad"), "no such model");
        let own = |s: Option<&str>| s.map(String::from);
        self.0.lock().unwrap().push((own(model), own(effort)));
        Ok(FakeModel::new(|_| Act::Say("Other.")))
    }
}

#[tokio::test]
async fn the_model_can_be_changed_for_new_runs() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("First."));
    let catalog = Arc::new(Catalog(Mutex::default()));
    let mut o = opts(dir.path());
    o.models = Some(catalog.clone());
    let mut ui = Ui::start(&files, &model, o).await;
    ui.turn(ROOT, "x").await;
    let set = |model: Option<&str>, effort: Option<&str>| Command::SetModel {
        model: model.map(Into::into),
        effort: effort.map(Into::into),
    };
    ui.send(set(Some("bad"), None)).await;
    ui.send(set(Some("a/b"), None)).await;
    ui.send(set(None, Some("high"))).await;
    ui.send(set(None, Some("default"))).await;
    let (_, step) = ui.turn(ROOT, "y").await;
    assert_eq!(said(&step), "Other.");
    assert!(ui.errors().contains("no such model"));
    let efforts = ui.log.iter().filter_map(|e| match e {
        Event::ModelChanged { effort, .. } => Some(effort.clone()),
        _ => None,
    });
    assert_eq!(
        efforts.collect::<Vec<_>>(),
        [None, Some("high".into()), None]
    );
    let b = || Some("a/b".to_string());
    assert_eq!(
        *catalog.0.lock().unwrap(),
        [(b(), None), (b(), Some("high".into())), (b(), None)]
    );
    ui.quit().await;
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.send(set(Some("a/b"), None)).await;
    ui.until(|e| matches!(e, Event::Error { run: None, .. }))
        .await;
}

struct Fixer(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl Repair for Fixer {
    async fn interrupted(&self) -> anyhow::Result<Vec<(String, u32)>> {
        Ok(vec![("old".into(), 3)])
    }
    async fn restore(&self, id: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().push(id.into());
        Ok(())
    }
}

#[tokio::test]
async fn an_unfinished_apply_must_be_restored_first() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a", "1")]),
        _ => Act::Say("Done."),
    });
    let fixer = Arc::new(Fixer(Mutex::default()));
    let mut o = opts(dir.path());
    o.repair = Some(fixer.clone());
    let mut ui = Ui::start(&files, &model, o).await;
    let e = ui.next().await;
    assert!(
        matches!(&e, Event::Interrupted { id, files: 3 } if id == "old"),
        "{e:?}"
    );
    let (_, end) = ui.turn(ROOT, "go").await;
    ui.send(Command::Apply { step: end.id }).await;
    let e = ui.until(|e| matches!(e, Event::Error { .. })).await;
    assert!(matches!(e, Event::Error { text, .. } if text.contains("restore")));
    assert!(files.real.lock().unwrap().is_empty());
    for id in ["wrong", "old", "old"] {
        ui.send(Command::Restore { id: id.into() }).await;
    }
    ui.send(Command::Apply { step: end.id }).await;
    ui.until(|e| matches!(e, Event::Applied { .. })).await;
    assert_eq!(*fixer.0.lock().unwrap(), ["old"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn applies_happen_in_the_order_they_were_sent() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a", "1")]),
        1 => Act::Call(vec![write("a", "2")]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.turn(ROOT, "go").await;
    let mut want = vec![];
    for n in 0..60 {
        let step = 2 + n % 2;
        ui.send(Command::Apply { step }).await;
        ui.send(Command::Unapply {
            id: format!("backup-{n}"),
        })
        .await;
        want.extend([format!("apply {step}"), format!("undo backup-{n}")]);
    }
    let mut got = vec![];
    while got.len() < want.len() {
        match ui.next().await {
            Event::Applied { step, .. } => got.push(format!("apply {step}")),
            Event::Unapplied { id } => got.push(format!("undo {id}")),
            e => panic!("{e:?}"),
        }
    }
    assert_eq!(got, want);
}

#[tokio::test]
async fn an_incomplete_answer_is_no_success() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let model = FakeModel::new(move |r| match last_user(r) {
        "cut" => Act::Truncate("Half an ans"),
        "once" if count.fetch_add(1, Ordering::SeqCst) > 0 => Act::Say("Here."),
        _ => Act::Say(""),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, step) = ui.turn(ROOT, "cut").await;
    assert_eq!((state, said(&step)), (RunState::Failed, "Half an ans"));
    assert!(ui.errors().contains("output limit"));
    // An empty reply gets a second chance.
    let (state, step) = ui.turn(ROOT, "once").await;
    assert_eq!((state, said(&step), step.usage.input), (DONE, "Here.", 20));
    let (state, step) = ui.turn(ROOT, "never").await;
    assert_eq!((state, step.kind), (RunState::Failed, StepKind::User));
    assert!(ui.errors().contains("empty reply"));
}

#[tokio::test]
async fn call_ids_and_deep_arguments_cannot_break_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let deep = (0..120).fold(json!(1), |v, _| json!([v]));
    let model = FakeModel::new(move |r| match results(r).len() {
        0 => Act::Named("same", vec![("ls", json!({}))]),
        1 => Act::Named(
            "same",
            vec![("ls", json!({})), ("ls", json!({"path": deep}))],
        ),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, end) = ui.turn(ROOT, "go").await;
    assert_eq!(state, DONE);
    let all = ui.tree.conversation(end.id);
    let ids: Vec<_> = all
        .iter()
        .flat_map(|m| match m {
            Message::Assistant { calls, .. } => calls.iter().map(|c| c.id.clone()).collect(),
            _ => vec![],
        })
        .collect();
    let unique: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!((ids.len(), unique.len()), (3, 3), "{ids:?}");
    ui.quit().await;
    let tree = rw_engine::load_tree(&opts(dir.path()).session_file).unwrap();
    assert_eq!(tree.conversation(end.id), all);
}

#[tokio::test]
async fn todos_actions_and_notices() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![(
            "todo",
            json!({"items": [{"text": "a\nb", "state": "done"}, {"content": "c", "status": "in_progress"}, {"text": "d", "state": "open"}]}),
        )]),
        _ => Act::Say("Done."),
    });
    let o = Options {
        interactive: true,
        ..opts(dir.path())
    };
    let mut ui = Ui::start(&files, &model, o).await;
    let Event::Actions { list } = ui.next().await else {
        panic!()
    };
    assert!(
        list.iter()
            .any(|a| a.name == "bisect" && a.args == "<command>")
    );
    let act = |name: &str, args: &str| Command::Action {
        at: ROOT,
        name: name.into(),
        args: args.into(),
    };
    ui.send(act("plan", "a thing")).await;
    ui.ended().await;
    assert_eq!(said(&ui.tree.steps[1]), "/plan a thing");
    ui.prompt(ROOT, "go").await;
    let e = ui.until(|e| matches!(e, Event::Todos { .. })).await;
    let Event::Todos { items, .. } = e else {
        unreachable!()
    };
    let items: Vec<_> = items.iter().map(|i| (i.text.as_str(), i.state)).collect();
    assert_eq!(
        items,
        [
            ("a b", TodoState::Done),
            ("c", TodoState::Active),
            ("d", TodoState::Open)
        ]
    );
    ui.ended().await;
    for (name, says) in [
        ("context", "% (estimated)"),
        ("cost", "replies"),
        ("mcp", "No MCP"),
        ("permissions", "Network"),
    ] {
        ui.send(act(name, "")).await;
        let e = ui.until(|e| matches!(e, Event::Notice { .. })).await;
        assert!(
            matches!(&e, Event::Notice { text, .. } if text.contains(says)),
            "{e:?}"
        );
    }
    ui.send(act("fly", "")).await;
    ui.until(|e| matches!(e, Event::Error { run: None, text } if text.contains("/fly")))
        .await;
}
