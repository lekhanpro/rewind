//! What people met when they used it for real work: broken connections, their own edits, a part of the changes.

mod common;

use common::*;
use rw_core::*;
use rw_layers::Layers;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const DONE: RunState = RunState::Done { passed: None };

#[tokio::test]
async fn a_reply_that_breaks_off_is_asked_for_again() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        let cut =
            |m: &Message| matches!(m, Message::Assistant { text, .. } if text.contains("cut off"));
        match (
            results(r).len(),
            r.messages.iter().filter(|m| cut(m)).count(),
        ) {
            (0, 0) => Act::Call(vec![bash("put a.txt 1")]),
            (_, 0) => Act::Cut("Half of what I wan"),
            (_, 1) => Act::Cut("And a bit mo"),
            _ => Act::Say("All of it."),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    let start = Instant::now();
    let waits = |e: &Event| matches!(e, Event::Waiting { .. });
    let Event::Waiting { reason, until, .. } = ui.until(waits).await else {
        unreachable!()
    };
    assert!(reason.contains("broke off") && until > now_ms(), "{reason}");
    // The second time the user is in a hurry.
    let Event::Waiting { run, .. } = ui.until(waits).await else {
        unreachable!()
    };
    assert!(start.elapsed() >= Duration::from_millis(1900));
    let start = Instant::now();
    ui.send(Command::RetryNow { run }).await;
    assert_eq!(ui.ended().await, DONE);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "it did not wait for four seconds"
    );
    assert_eq!(ui.errors(), "");
    let titles: Vec<_> = ui.tree.steps.iter().map(|s| s.title.as_str()).collect();
    assert_eq!(
        titles[3..],
        [
            "Cut off: Half of what I wan",
            "Cut off: And a bit mo",
            "All of it."
        ]
    );
    // What it had said is there for the model, and the last word is not its own.
    let seen = model.seen.lock().unwrap();
    let last = &seen.last().unwrap().1;
    assert!(matches!(&last[last.len() - 1], Message::User { text } if text.contains("broke off")));
}

#[tokio::test]
async fn what_was_queued_is_not_sent_on_top_of_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let failing = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![("bash", json!({"command": "say x", "network": true}))]),
        _ => Act::Fail("gone"),
    });
    let mut ui = Ui::start(&files, &failing, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, run, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    let text = "then update the changelog".to_string();
    ui.send(Command::Queue { run, text }).await;
    ui.until(|e| matches!(e, Event::Queued { .. })).await;
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, RunState::Failed);
    let back = |e: &Event| matches!(e, Event::Error { text, .. } if text.contains("Not sent") && text.contains("then update the changelog"));
    ui.until(back).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(ui.tree.steps.len(), 3, "nothing began after it");
}

#[tokio::test]
async fn the_network_can_be_allowed_for_good() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let net = || ("bash", json!({"command": "say x", "network": true}));
    let model = FakeModel::new(move |r| match results(r).len() {
        0..2 => Act::Call(vec![net()]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.until(|e| matches!(e, Event::MayAlways { id: same, .. } if *same == id))
        .await;
    ui.send(Command::AnswerAlways { id }).await;
    assert_eq!(ui.ended().await, DONE);
    ui.turn(ROOT, "again").await;
    let asked = ui
        .log
        .iter()
        .filter(|e| matches!(e, Event::Ask { .. }))
        .count();
    assert_eq!((asked, files.networked.lock().unwrap().len()), (1, 4));
}

#[tokio::test]
async fn a_reply_without_end_is_ended() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Flood(usize::MAX));
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, step) = ui.turn(ROOT, "go").await;
    assert_eq!(state, RunState::Failed);
    assert!(ui.errors().contains("had no end"), "{}", ui.errors());
    // Not all of it is kept.
    let Message::Assistant { text, .. } = &step.messages[0] else {
        panic!()
    };
    assert!(text.len() < 210_000);
}

/// Names itself after what was asked for.
struct Catalog;

struct Named(String);

#[async_trait::async_trait]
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
        let text = format!("I am {}.", self.0);
        Ok(Reply {
            text,
            ..Reply::default()
        })
    }
}

impl rw_engine::Models for Catalog {
    fn connect(&self, model: Option<&str>, _: Option<&str>) -> anyhow::Result<Arc<dyn Provider>> {
        let name = model.unwrap_or("usual");
        anyhow::ensure!(name != "gone", "there is no such model");
        Ok(Arc::new(Named(name.into())))
    }
}

#[tokio::test]
async fn a_session_goes_on_with_its_model() {
    let dir = tempfile::tempdir().unwrap();
    let mut o = opts(dir.path());
    o.models = Some(Arc::new(Catalog));
    let files = FakeFiles::new(&[]);
    // What it says, and what the user is told, when it starts with this model.
    let ask = async |usual: &str, switch: Option<&str>| {
        let model = Arc::new(Named(usual.into()));
        let (tx, mut rx) = rw_engine::start(files.clone(), model, o.clone()).unwrap();
        if let Some(name) = switch {
            let model = Some(name.to_string());
            tx.send(Command::SetModel {
                model,
                effort: None,
            })
            .await
            .unwrap();
        }
        let text = "go".into();
        tx.send(Command::Prompt { at: ROOT, text }).await.unwrap();
        let (mut said, mut told) = (String::new(), String::new());
        while let Some(event) = rx.recv().await {
            match event {
                Event::StepAdded { step } if step.kind == StepKind::Model => said = step.title,
                Event::Notice { text, .. } => told += &text,
                Event::RunChanged { state, .. } if over(&state) => break,
                _ => {}
            }
        }
        tx.send(Command::Quit).await.unwrap();
        while rx.recv().await.is_some() {}
        (said, told)
    };
    assert_eq!(ask("usual", Some("mini")).await.0, "I am mini.");
    let (said, told) = ask("usual", None).await;
    assert!(
        said == "I am mini." && told.contains("goes on with mini"),
        "{said} {told}"
    );
    // Whoever starts it with another model wants that one.
    let (said, told) = ask("large", None).await;
    assert_eq!((said.as_str(), told.as_str()), ("I am large.", ""));
}

// ---------------------------------------------------------------- with real files

const LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\n";

struct Real {
    dir: tempfile::TempDir,
    tx: mpsc::Sender<Command>,
    rx: mpsc::Receiver<Event>,
    model: Arc<FakeModel>,
    tree: Tree,
    log: Vec<Event>,
}

impl Real {
    fn new(
        limits: rw_layers::Limits,
        script: impl Fn(&Request) -> Act + Send + Sync + 'static,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(project.join(name), LINES).unwrap();
        }
        let project = project.canonicalize().unwrap();
        let options = rw_layers::Options {
            limits,
            ..Default::default()
        };
        let files = Layers::open(&project, &dir.path().join("data"), options).unwrap();
        let model = FakeModel::new(script);
        let mut o = rw_engine::Options::new(&project, dir.path().join("s/session.jsonl"));
        o.interactive = true;
        let (tx, rx) = rw_engine::start(Arc::new(files), model.clone(), o).unwrap();
        Real {
            dir,
            tx,
            rx,
            model,
            tree: Tree::default(),
            log: vec![],
        }
    }

    async fn until(&mut self, want: impl Fn(&Event) -> bool) -> Event {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(30), self.rx.recv()).await;
            let event = event.expect("no event in time").expect("engine stopped");
            match &event {
                Event::Ready { tree, .. } => self.tree = tree.clone(),
                Event::StepAdded { step } => self.tree.steps.push(step.clone()),
                _ => {}
            }
            self.log.push(event.clone());
            if want(&event) {
                return event;
            }
        }
    }

    async fn turn(&mut self, at: StepId, text: &str) -> (RunState, StepId) {
        let text = text.into();
        self.tx.send(Command::Prompt { at, text }).await.unwrap();
        let ends = |e: &Event| matches!(e, Event::RunChanged { state, .. } if over(state));
        let Event::RunChanged { state, .. } = self.until(ends).await else {
            unreachable!()
        };
        (state, self.tree.steps.len() as StepId - 1)
    }

    /// The answer to a command about the folder: a plan, an apply or an error.
    async fn folder(&mut self, command: Command) -> Event {
        self.tx.send(command).await.unwrap();
        self.until(|e| {
            matches!(
                e,
                Event::ApplyPlanned { .. }
                    | Event::Applied { .. }
                    | Event::Unapplied { .. }
                    | Event::Error { .. }
            )
        })
        .await
    }

    async fn only(&mut self, at: StepId, files: &str) -> Event {
        let (name, args) = ("apply-only".into(), files.into());
        self.folder(Command::Action { at, name, args }).await
    }

    fn path(&self, name: &str) -> std::path::PathBuf {
        self.dir.path().join("project").join(name)
    }
    fn text(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap_or_default()
    }
    fn save(&self, name: &str, text: &str) {
        std::fs::write(self.path(name), text).unwrap();
    }
    fn notices(&self) -> String {
        let texts = self.log.iter().filter_map(|e| match e {
            Event::Notice { title, text } => Some(format!("{title}: {text}\n")),
            _ => None,
        });
        texts.collect()
    }
}

fn sed(from: &str, to: &str, name: &str) -> (&'static str, serde_json::Value) {
    bash(&format!("sed -i s/{from}/{to}/ {name}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_agent_hears_of_edits_and_brings_conflicts_together() {
    let mut r = Real::new(Default::default(), |r| {
        // Before the note about the edits there is what the user said.
        let said = r.messages.iter().rev().find_map(|m| match m {
            Message::User { text } => Some(text.lines().next().unwrap_or("").to_string()),
            _ => None,
        });
        match (said.unwrap().as_str(), results(r).len()) {
            ("one", 0) => Act::Call(vec![
                sed("five", "5", "a.txt"),
                sed("three", "agent", "b.txt"),
            ]),
            ("solve", 0) => Act::Call(vec![
                ("read", json!({"path": "b.txt"})),
                write("b.txt", &LINES.replace("three", "mine\nagent")),
            ]),
            _ => Act::Say("Done."),
        }
    });
    let (_, one) = r.turn(ROOT, "one").await;
    r.save("a.txt", &LINES.replace("one\n", "one\nmine\n"));
    r.save("b.txt", &LINES.replace("three", "mine"));
    let Event::Error { text, .. } = r.folder(Command::Apply { step: one }).await else {
        panic!()
    };
    assert!(
        text.contains("b.txt") && !text.contains("a.txt") && text.contains("/apply-only"),
        "{text}"
    );

    let (_, two) = r.turn(one, "solve").await;
    let told = r.notices();
    assert!(
        told.contains("now has what you changed in a.txt") && told.contains("same lines of b.txt"),
        "{told}"
    );
    {
        let seen = r.model.seen.lock().unwrap();
        let Message::User { text } = seen[seen.len() - 2].1.last().unwrap() else {
            panic!()
        };
        assert!(
            text.starts_with("solve\n\n[Rewind: the user has edited"),
            "{text}"
        );
        assert!(text.contains("+mine") && text.contains("-agent"), "{text}");
    }
    // Said once.
    let steps = r.tree.steps.len();
    let (_, three) = r.turn(two, "more").await;
    assert_eq!(three as usize, steps + 1);

    let applied = r.folder(Command::Apply { step: three }).await;
    assert!(
        matches!(applied, Event::Applied { files: 2, .. }),
        "{applied:?}"
    );
    assert_eq!(
        r.text("a.txt"),
        LINES.replace("one\n", "one\nmine\n").replace("five", "5")
    );
    assert_eq!(r.text("b.txt"), LINES.replace("three", "mine\nagent"));
    // Our own writing is no edit of the user.
    let steps = r.tree.steps.len();
    r.turn(three, "more").await;
    assert_eq!(r.tree.steps.len(), steps + 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_of_the_changes_can_be_applied() {
    let mut r = Real::new(Default::default(), |r| match results(r).len() {
        0 => Act::Call(vec![
            sed("five", "5", "a.txt"),
            sed("three", "agent", "b.txt"),
            bash("mkdir -p new/deep; echo 1 > new/deep/x; echo 2 > 'new/a b'; chmod +x a.txt"),
        ]),
        _ => Act::Say("Done."),
    });
    let (_, step) = r.turn(ROOT, "go").await;
    let error = r.only(step, "nothing.txt").await;
    assert!(
        matches!(&error, Event::Error { text, .. } if text.contains("nothing.txt has no changes")),
        "{error:?}"
    );

    let applied = r.only(step, "'new/a b'").await;
    let Event::Applied {
        step: at,
        id,
        files: 1,
    } = applied
    else {
        panic!("{applied:?}")
    };
    assert_eq!(
        (at, r.text("new/a b").as_str(), r.text("a.txt").as_str()),
        (step, "2\n", LINES)
    );
    assert!(
        !r.path("new/deep").exists(),
        "nor the folder of a file that stays behind"
    );
    r.folder(Command::Unapply { id }).await;
    assert!(!r.path("new").exists());

    // Without names, all but the one that both changed.
    r.save("b.txt", &LINES.replace("three", "mine"));
    let applied = r.only(step, "").await;
    assert!(
        matches!(applied, Event::Applied { files: 3, .. }),
        "{applied:?}"
    );
    assert_eq!(r.text("a.txt"), LINES.replace("five", "5"));
    assert_eq!(
        (r.text("new/deep/x").as_str(), r.text("b.txt")),
        ("1\n", LINES.replace("three", "mine"))
    );
    let error = r.only(step, "b.txt").await;
    assert!(
        matches!(&error, Event::Error { text, .. } if text.contains("same lines")),
        "{error:?}"
    );
    // What is left is still known.
    let Event::ApplyPlanned { plan, .. } = r.folder(Command::PlanApply { step }).await else {
        panic!()
    };
    assert_eq!(
        (plan.changes.len(), plan.conflicts.len()),
        (1, 1),
        "{plan:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn after_a_full_disk_the_work_goes_on() {
    let limits = rw_layers::Limits {
        disk: 20 << 20,
        ..Default::default()
    };
    let mut r = Real::new(limits, |r| {
        match (last_user(r).lines().next(), results(r).len()) {
            (Some("go"), 0) => Act::Call(vec![bash("echo good > good.txt")]),
            (Some("go"), _) => Act::Call(vec![bash("head -c 50M /dev/zero > big")]),
            _ => Act::Say("I will not do that again."),
        }
    });
    let (state, last) = r.turn(ROOT, "go").await;
    assert_eq!(state, RunState::Failed);
    let layers = std::fs::read_dir(r.dir.path().join("data/layers")).unwrap();
    assert_eq!(layers.count(), 1, "the files are gone at once");
    let (state, last) = r.turn(last, "go on").await;
    assert_eq!(state, DONE);
    {
        let seen = r.model.seen.lock().unwrap();
        let sent = format!("{:?}", seen.last().unwrap().1);
        assert!(
            sent.contains("After this you did: Run head") && sent.contains("filled the disk"),
            "{sent}"
        );
    }
    let applied = r.folder(Command::Apply { step: last }).await;
    assert!(
        matches!(applied, Event::Applied { files: 1, .. }),
        "{applied:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn exit_codes_and_dropped_files_are_taken_as_they_are() {
    let mut r = Real::new(Default::default(), |r| {
        match (last_user(r), results(r).len()) {
            ("go", 0) => Act::Call(vec![
                bash("make test 2>&1 | tail -3"),
                bash("true && echo fine"),
            ]),
            _ => Act::Say("Done."),
        }
    });
    r.turn(ROOT, "go").await;
    let step = r.tree.steps.iter().find(|s| s.messages.len() == 3).unwrap();
    let all = outputs(step);
    assert!(
        all[0]
            .1
            .contains("The exit code is not that of `make test 2>`")
            || all[0].1.contains("is not that of `make test"),
        "{all:?}"
    );
    assert_eq!(all[1].1, "fine\n[exit code 0]");

    let png = b"\x89PNG\r\n\x1a\n and so on \0\0\0\0IEND\xae\x42\x60\x82";
    let picture = r.dir.path().join("my shot.png");
    std::fs::write(&picture, png).unwrap();
    let typed = picture.display().to_string().replace(' ', "\\ ");
    r.turn(ROOT, &format!("look at {typed} and not at /no/such.png"))
        .await;
    let attached = r
        .tree
        .steps
        .iter()
        .flat_map(|s| &s.messages)
        .find_map(|m| match m {
            Message::Files { files } => Some(files.clone()),
            _ => None,
        });
    assert_eq!(attached.unwrap()[0].name, picture.display().to_string());
    assert!(!r.notices().contains("Not attached"), "{}", r.notices());
    assert!(Path::new(&picture).exists());
}
