//! The engine on real layers in the real sandbox, where it matters what a command or a merge truly leaves behind.

use rw_core::*;
use rw_layers::Layers;
use rw_llm::scripted::{Scripted, Turn};
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::mpsc;

struct Rig {
    _tmp: tempfile::TempDir,
    project: PathBuf,
    cmds: mpsc::Sender<Command>,
    events: mpsc::Receiver<Event>,
    tree: Tree,
}

impl Rig {
    async fn new(
        files: &[(&str, &str)],
        script: impl Fn(&Request) -> Turn + Send + Sync + 'static,
    ) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project");
        fs::create_dir(&project).unwrap();
        for (name, text) in files {
            fs::write(project.join(name), text).unwrap();
        }
        let layers = Layers::open(&project, &tmp.path().join("data"), Default::default()).unwrap();
        let opts = rw_engine::Options::new(&project, tmp.path().join("steps.jsonl"));
        let model = Arc::new(Scripted::new(script));
        let (cmds, events) = rw_engine::start(Arc::new(layers), model, opts).unwrap();
        let mut me = Self {
            _tmp: tmp,
            project,
            cmds,
            events,
            tree: Tree::default(),
        };
        let Event::Ready { tree, .. } = me.next().await else {
            panic!()
        };
        me.tree = tree;
        me
    }

    async fn next(&mut self) -> Event {
        let e = tokio::time::timeout(Duration::from_secs(60), self.events.recv()).await;
        let e = e.expect("nothing happens").expect("the engine stopped");
        if let Event::StepAdded { step } = &e {
            self.tree.steps.push(step.clone());
        }
        if let Event::Error { text, .. } = &e {
            println!("error: {text}");
        }
        e
    }

    async fn until(&mut self, want: impl Fn(&Event) -> bool) -> Event {
        loop {
            let e = self.next().await;
            if want(&e) {
                return e;
            }
        }
    }

    async fn run(&mut self, command: Command) -> RunState {
        self.cmds.send(command).await.unwrap();
        let Event::RunStarted { run, .. } =
            self.until(|e| matches!(e, Event::RunStarted { .. })).await
        else {
            unreachable!()
        };
        let over = |s: &RunState| {
            matches!(
                s,
                RunState::Done { .. } | RunState::Failed | RunState::Cancelled
            )
        };
        let e = self.until(
            |e| matches!(e, Event::RunChanged { run: r, state, .. } if *r == run && over(state)),
        );
        let Event::RunChanged { state, .. } = e.await else {
            unreachable!()
        };
        state
    }

    async fn apply(&mut self) {
        let step = self.tree.steps.last().unwrap().id;
        self.cmds.send(Command::Apply { step }).await.unwrap();
        self.until(|e| matches!(e, Event::Applied { .. })).await;
    }
}

fn turn(calls: &[(&str, Value)]) -> Turn {
    calls.iter().fold(Turn::default(), |t, (name, args)| {
        t.call(name, args.clone())
    })
}

fn asked(r: &Request) -> (&str, usize) {
    let at = r
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }))
        .unwrap();
    let Message::User { text } = &r.messages[at] else {
        unreachable!()
    };
    (
        text,
        r.messages[at..]
            .iter()
            .filter(|m| matches!(m, Message::Tool { .. }))
            .count(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_hands_over_all_it_changed() {
    let bash = |c: &str| ("bash", json!({"command": c}));
    let task = |p: &str| ("task", json!({"title": p, "prompt": p, "agent": "worker"}));
    let mut r = Rig::new(&[("old name.txt", "gone soon\n"), ("a.txt", "one\n"), ("both.txt", "0\n")], move |r| {
        match asked(r) {
            ("go", 0) => turn(&[task("first"), task("second")]),
            ("first", 0) => turn(&[bash(
                "mkdir -p sub/deep && printf '#!/bin/sh\necho hi\n' > \"sub/deep/it's.sh\" && chmod +x sub/deep/*.sh && \
                 rm 'old name.txt' && printf 'a\\0b' > data.bin && echo 1 > both.txt && ln -s a.txt link && echo two >> a.txt",
            )]),
            ("second", 0) => turn(&[bash("echo 2 > both.txt; echo x > ./-dash")]),
            _ => Turn::say("Report."),
        }
    })
    .await;
    let prompt = Command::Prompt {
        at: ROOT,
        text: "go".into(),
    };
    assert_eq!(r.run(prompt).await, RunState::Done { passed: None });
    let step = r
        .tree
        .steps
        .iter()
        .find(|s| s.run == 1 && s.layer.is_some())
        .unwrap();
    let results: Vec<_> = step
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::Tool { output, ok, .. } => Some((*ok, output.as_str())),
            _ => None,
        })
        .collect();
    assert!(
        results[0].0 && results[0].1.contains("- link: the agent made it a link"),
        "{results:?}"
    );
    assert!(
        results[1].0
            && results[1]
                .1
                .contains("- both.txt: both changed. The agent's version:\n2"),
        "{results:?}"
    );
    r.apply().await;
    let read = |f: &str| fs::read(r.project.join(f)).ok();
    assert_eq!(read("data.bin").unwrap(), b"a\0b");
    assert_eq!(read("a.txt").unwrap(), b"one\ntwo\n");
    assert_eq!(read("both.txt").unwrap(), b"1\n");
    assert_eq!(read("-dash").unwrap(), b"x\n");
    assert_eq!((read("old name.txt"), read("link")), (None, None));
    let program = r.project.join("sub/deep/it's.sh");
    assert_eq!(
        fs::metadata(program).unwrap().permissions().mode() & 0o111,
        0o111
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn own_commands_checks_and_bisect_in_the_sandbox() {
    let mut r = Rig::new(&[("n", "0\n")], |_| Turn::say("Fine.")).await;
    for n in 1..=6 {
        let at = r.tree.steps.last().unwrap().id;
        let line = format!("echo {n} > n");
        assert_eq!(
            r.run(Command::Shell { at, line }).await,
            RunState::Done { passed: None }
        );
    }
    assert_eq!(fs::read_to_string(r.project.join("n")).unwrap(), "0\n");
    let at = r.tree.steps.last().unwrap().id;
    let line = "test $(cat n) -lt 4 || { echo too much; exit 1; }; echo 9 > n".to_string();
    r.cmds.send(Command::Bisect { at, line }).await.unwrap();
    let e = r.until(|e| matches!(e, Event::BisectEnded { .. })).await;
    let Event::BisectEnded { step, note, .. } = e else {
        unreachable!()
    };
    assert_eq!(step, Some(4), "{note}");
    assert!(note.contains("exit code 1. too much"), "{note}");
    // What a check writes is gone.
    r.cmds
        .send(Command::Check {
            step: at,
            line: "grep -q 6 n".into(),
        })
        .await
        .unwrap();
    let e = r.until(|e| matches!(e, Event::Checked { .. })).await;
    assert!(matches!(e, Event::Checked { passed: true, .. }), "{e:?}");
}
