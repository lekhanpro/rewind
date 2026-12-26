//! What comes from files: instructions, skills, commands, agents, hooks and notes. The files themselves are the business
//! of `rw_ext`; here it is about what reaches the model and the user.

mod common;

use common::*;
use rw_core::*;
use rw_engine::{Options, Places};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const DONE: RunState = RunState::Done { passed: None };

struct Home {
    dir: tempfile::TempDir,
    project: PathBuf,
}

impl Home {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let me = Self { project, dir };
        files.iter().for_each(|(p, t)| me.write(p, t));
        me
    }
    fn write(&self, path: &str, text: &str) {
        let path = self.dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    fn opts(&self) -> Options {
        let at = |p: &str| self.dir.path().join(p);
        let places = Places::new(&self.project, at("home"), at("config"), at("data")).unwrap();
        Options {
            places: Some(places),
            interactive: true,
            ..Options::new(self.project.canonicalize().unwrap(), at("s/session.jsonl"))
        }
    }
}

type Seen = Arc<Mutex<Vec<(String, Vec<String>)>>>;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_reach_the_model() {
    let home = Home::new(&[
        ("project/AGENTS.md", "OLD RULES"),
        ("project/sub/AGENTS.md", "NEAR RULES"),
        ("config/AGENTS.md", "MY RULES"),
        (
            "config/skills/tidy/SKILL.md",
            "---\nname: tidy\ndescription: Tidies up\n---\nSWEEP $ARGUMENTS",
        ),
        ("config/commands/ship.md", "Ship it to $ARGUMENTS."),
        (
            "config/agents/critic.md",
            "---\nname: critic\ndescription: Finds faults\ntools: Read\n---\nBE HARSH",
        ),
    ]);
    let files = FakeFiles::new(&[("AGENTS.md", "NEW RULES"), ("sub/x", "1")]);
    let seen: Seen = Arc::default();
    let log = seen.clone();
    let model = FakeModel::new(move |r| {
        let names = r.tools.iter().map(|t| t.name.clone()).collect();
        log.lock().unwrap().push((r.system.clone(), names));
        match (last_user(r), results(r).len()) {
            ("go", 0) => Act::Call(vec![
                ("skill", json!({"name": "tidy", "args": "here"})),
                ("read", json!({"path": "sub/x"})),
                ("read", json!({"path": "sub/x"})),
                (
                    "task",
                    json!({"title": "t", "prompt": "judge", "agent": "critic"}),
                ),
                ("remember", json!({"note": "The user likes tabs."})),
                ("remember", json!({"note": "The user likes ads."})),
            ]),
            _ => Act::Say("Done."),
        }
    });
    let mut ui = Ui::start(&files, &model, home.opts()).await;
    let Event::Actions { list } = ui.next().await else {
        panic!()
    };
    let sources = |n: &str| list.iter().find(|a| a.name == n).map(|a| a.source.clone());
    assert_eq!(sources("tidy").as_deref(), Some("skill"));
    assert_eq!(sources("ship").as_deref(), Some("command"));
    ui.prompt(ROOT, "go").await;
    for yes in [true, false] {
        let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
        let Event::Ask { id, detail, .. } = e else {
            unreachable!()
        };
        assert!(detail.starts_with("The user likes"));
        ui.send(Command::Answer { id, yes }).await;
    }
    ui.until(|e| matches!(e, Event::RunChanged { run: 1, state, .. } if over(state)))
        .await;
    let step = ui
        .tree
        .steps
        .iter()
        .find(|s| s.run == 1 && s.kind == StepKind::Model);
    let out = outputs(step.unwrap());
    assert!(
        out[0].0 && out[0].1.starts_with("SWEEP here"),
        "{}",
        out[0].1
    );
    assert!(out[1].1.contains("NEAR RULES") && !out[2].1.contains("NEAR RULES"));
    assert_eq!(out[3], (true, "Done.".into()));
    assert!(out[4].0 && !out[5].0);
    {
        let seen = seen.lock().unwrap();
        let (system, tools) = &seen[0];
        // The project's file as the run sees it, not as it lies on disk.
        for part in ["MY RULES", "NEW RULES", "- tidy: Tidies up"] {
            assert_eq!(system.matches(part).count(), 1, "{part}");
        }
        assert!(!system.contains("OLD RULES"));
        assert!(tools.contains(&"skill".into()) && tools.contains(&"remember".into()));
        let critic = seen.iter().find(|s| s.0.contains("BE HARSH")).unwrap();
        assert!(critic.0.contains("NEW RULES"));
        assert_eq!(critic.1, ["read", "ls"], "only what its file allows");
    }

    let act = |name: &str, args: &str| Command::Action {
        at: ROOT,
        name: name.into(),
        args: args.into(),
    };
    ui.send(act("ship", "the moon")).await;
    ui.ended().await;
    let step = &ui.tree.steps[ui.tree.steps.len() - 2];
    assert_eq!(step.title, "/ship the moon");
    assert_eq!(step.typed.as_deref(), Some("/ship the moon"));
    assert_eq!(step.asked(), Some("/ship the moon"));
    assert_eq!(
        step.messages,
        [Message::User {
            text: "Ship it to the moon.".into()
        }]
    );
    let system = seen.lock().unwrap().last().unwrap().0.clone();
    assert!(system.contains("- The user likes tabs.") && !system.contains("likes ads"));

    for (name, args, says) in [
        ("skills", "", "/tidy"),
        ("agents", "", "critic"),
        ("hooks", "", "None yet"),
        ("memory", "", "1. The user likes tabs."),
        ("memory", "Use make.", "Remembered: Use make."),
        ("memory", "remove 1", "Forgotten: The user likes tabs."),
    ] {
        ui.send(act(name, args)).await;
        let e = ui.until(|e| matches!(e, Event::Notice { .. })).await;
        assert!(
            matches!(&e, Event::Notice { text, .. } if text.contains(says)),
            "{e:?}"
        );
    }
    // Files are read again for every run, and the list is sent when it changed.
    home.write("project/.rewind/commands/fresh.md", "New.");
    ui.prompt(ROOT, "hi").await;
    let e = ui.until(|e| matches!(e, Event::Actions { .. })).await;
    assert!(matches!(e, Event::Actions { list } if list.iter().any(|a| a.name == "fresh")));
}

fn hooks(list: &[(&str, &str, &str)]) -> String {
    let mut all = json!({});
    for (when, matcher, command) in list {
        let hook = json!({"matcher": matcher, "hooks": [{"command": command, "sandbox": false}]});
        let list = all[when].as_array().cloned().unwrap_or_default();
        all[when] = json!([list, vec![hook]].concat());
    }
    json!({"hooks": all}).to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hooks_can_refuse_change_ask_and_send_back() {
    let home = Home::new(&[]);
    home.write(
        "config/hooks.json",
        &hooks(&[
            ("prompt", "", "grep -q secret && { echo no secrets >&2; exit 2; }; echo mind the gap"),
            ("before_tool", "write", "grep -q bad.txt && { echo not that file >&2; exit 2; }; exit 0"),
            (
                "before_tool",
                "bash",
                r#"echo '{"hookSpecificOutput": {"permissionDecision": "ask", "permissionDecisionReason": "Really?", "updatedInput": {"command": "say changed"}}}'"#,
            ),
            ("before_tool", "task", "echo do it yourself >&2; exit 2"),
            ("after_tool", "ls", "echo listed too much >&2; exit 2"),
            ("finish", "", "grep -q '\"stop_hook_active\":false' && { echo run the tests >&2; exit 2; }; exit 0"),
        ]),
    );
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        (t, 0) if t.contains("go") => Act::Call(vec![
            write("bad.txt", "x"),
            write("good.txt", "x"),
            bash("say original"),
            ("ls", json!({})),
            ("task", json!({"title": "t", "prompt": "p"})),
        ]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, home.opts()).await;
    let (state, step) = ui.turn(ROOT, "a secret").await;
    assert_eq!((state, step.kind), (RunState::Failed, StepKind::User));
    assert!(ui.errors().contains("no secrets"));
    assert!(model.seen.lock().unwrap().is_empty());

    ui.prompt(ROOT, "go").await;
    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
    let Event::Ask {
        id,
        question,
        detail,
        ..
    } = e
    else {
        unreachable!()
    };
    assert_eq!(question, "Really?");
    assert!(detail.contains("say changed"));
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
    let own: Vec<_> = ui.tree.steps[2..].iter().collect();
    let said = |s: &Step| serde_json::to_string(&s.messages[0]).unwrap();
    assert!(said(own[1]).contains("mind the gap"));
    let out = outputs(own[2]);
    assert!(!out[0].0 && out[0].1.contains("not that file"));
    assert!(out[1].0);
    assert!(out[2].0 && out[2].1.starts_with("changed"));
    assert!(out[3].0 || out[3].1.contains("failed"));
    assert!(
        out[3].1.contains("[From a hook]\nlisted too much"),
        "{}",
        out[3].1
    );
    assert!(!out[4].0 && out[4].1.contains("do it yourself"));
    assert!(said(own[4]).contains("run the tests"), "{}", said(own[4]));
    assert_eq!((own.len(), own[5].kind), (6, StepKind::Model));
    assert_eq!(files.open_layers(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_projects_hooks_run_only_after_a_yes() {
    let home = Home::new(&[]);
    let mark = home.dir.path().join("ran");
    let command = format!("echo x >> '{}'", mark.display());
    home.write(
        "project/.rewind/hooks.json",
        &hooks(&[("prompt", "", &command)]),
    );
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("Done."));
    let ran = || std::fs::read_to_string(&mark).unwrap_or_default().len() / 2;

    // Nobody there: it is left out, and asked about later.
    let mut o = home.opts();
    o.interactive = false;
    let mut ui = Ui::start(&files, &model, o).await;
    assert_eq!(ui.turn(ROOT, "x").await.0, DONE);
    assert!(
        ui.log
            .iter()
            .any(|e| matches!(e, Event::Notice { text, .. } if text.contains("approval")))
    );
    assert_eq!(ran(), 0);
    ui.quit().await;

    let mut ui = Ui::start(&files, &model, home.opts()).await;
    ui.send(Command::Race {
        at: ROOT,
        text: "x".into(),
        lanes: 3,
        check: None,
    })
    .await;
    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
    let Event::Ask { id, detail, .. } = e else {
        unreachable!()
    };
    assert!(
        detail.contains("echo x") && detail.contains("outside the sandbox"),
        "{detail}"
    );
    ui.send(Command::Answer { id, yes: true }).await;
    ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
    assert_eq!(
        ui.log
            .iter()
            .filter(|e| matches!(e, Event::Ask { .. }))
            .count(),
        1
    );
    assert_eq!(ran(), 3);
    ui.quit().await;
    // Remembered, until it is something else.
    let mut ui = Ui::start(&files, &model, home.opts()).await;
    assert_eq!(ui.turn(ROOT, "x").await.0, DONE);
    assert_eq!(ran(), 4);
    home.write(
        "project/.rewind/hooks.json",
        &hooks(&[("prompt", "", "true; echo y")]),
    );
    ui.prompt(ROOT, "x").await;
    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
    let Event::Ask { id, .. } = e else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(ui.turn(ROOT, "x").await.0, DONE);
}
