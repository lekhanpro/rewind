//! Workflows: many agents on branches of the session, joined at the end.

mod common;

use common::*;
use rw_core::*;
use rw_engine::{Options, Workflows};
use rw_flow::Library;
use rw_layers::Layers;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const DONE: RunState = RunState::Done { passed: None };

fn with(dir: &Path, scripts: &[(&str, &str)]) -> Options {
    let folder = dir.join("project/.rewind/workflows");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, body) in scripts {
        let text = format!(
            "export const meta = {{ name: '{name}', description: 'Does {name}', phases: [{{ title: 'Work' }}] }}\n{body}"
        );
        std::fs::write(folder.join(format!("{name}.js")), text).unwrap();
    }
    let (project, home) = (dir.join("project"), dir.join("home"));
    let mut opts = opts(dir);
    opts.workflows = Some(Workflows {
        library: Arc::new(move || Library::new(&project, &home, &home.join(".config/rewind"))),
        folder: dir.join("s/workflows"),
    });
    opts
}

async fn start(ui: &mut Ui, at: StepId, name: &str, args: Option<Value>) -> String {
    ui.send(Command::StartWorkflow {
        at,
        name: name.into(),
        args,
        budget: None,
    })
    .await;
    agree(ui).await
}

/// Says yes to the plan and gives what it said.
async fn agree(ui: &mut Ui) -> String {
    let e = ui
        .until(|e| matches!(e, Event::Ask { .. } | Event::Error { .. }))
        .await;
    let Event::Ask {
        id,
        question,
        detail,
        ..
    } = e
    else {
        panic!("{e:?}")
    };
    ui.send(Command::Answer { id, yes: true }).await;
    format!("{question}\n{detail}")
}

async fn end(ui: &mut Ui) -> (RunState, Option<StepId>, Vec<FileConflict>) {
    let e = ui.until(|e| matches!(e, Event::WorkflowEnded { .. })).await;
    let Event::WorkflowEnded {
        state,
        step,
        conflicts,
        ..
    } = e
    else {
        unreachable!()
    };
    (state, step, conflicts)
}

fn at_end(files: &FakeFiles, ui: &Ui, step: StepId, path: &str) -> Option<String> {
    let layer = *ui.tree.layers(step).last()?;
    files.text(layer, path)
}

fn text_of(step: &Step) -> &str {
    match &step.messages[0] {
        Message::Assistant { text, .. } | Message::User { text } => text,
        _ => "",
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_work_on_branches_and_their_files_are_joined() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "old"), ("b", "old"), ("gone", "x")]);
    let model = FakeModel::new(|r| {
        let asked = last_user(r);
        let done = !results(r).is_empty();
        match asked.lines().next().unwrap_or("") {
            "hello" => Act::Say("Hi."),
            "one" if !done => Act::Call(vec![write("a", "by one")]),
            "two" if !done => Act::Call(vec![write("new/b", "by two"), write("b", "by two")]),
            "after" if !done => {
                Act::Call(vec![("read", json!({"path": "a"})), write("c", "by three")])
            }
            "after" => {
                assert!(results(r)[0].contains("by one"), "{:?}", results(r));
                assert!(
                    !r.tools
                        .iter()
                        .any(|t| t.name == "workflow" || t.name == "task")
                );
                assert_eq!(
                    r.messages
                        .iter()
                        .filter(|m| matches!(m, Message::User { .. }))
                        .count(),
                    1
                );
                Act::Say("Checked.")
            }
            _ => Act::Say("Changed."),
        }
    });
    let script = "const r = await parallel([() => agent('one', {label: 'first'}), () => agent('two', {label: 'second'})])\n\
                  phase('Check')\nr.push(await agent('after'))\nlog('nearly')\nreturn { said: r, args }";
    let mut ui = Ui::start(&files, &model, with(dir.path(), &[("demo", script)])).await;
    let (_, hello) = ui.turn(ROOT, "hello").await;
    let plan = start(&mut ui, hello.id, "demo", Some(json!("src"))).await;
    assert!(
        plan.contains("Start the workflow demo?") && plan.contains("Does demo"),
        "{plan}"
    );
    assert!(
        plan.contains("3 agents") && plan.contains("tokens in"),
        "{plan}"
    );
    let (state, step, conflicts) = end(&mut ui).await;
    assert_eq!((state, conflicts.len()), (DONE, 0), "{}", ui.errors());
    let step = ui.tree.get(step.unwrap()).unwrap().clone();
    assert!(text_of(&step).contains("\"args\": \"src\"") && text_of(&step).contains("Checked."));
    let paths: Vec<_> = step
        .changes
        .iter()
        .map(|c| c.path.to_str().unwrap())
        .collect();
    assert_eq!(paths, ["a", "b", "c", "new/b"]);
    for (path, text) in [
        ("a", "by one"),
        ("b", "by two"),
        ("c", "by three"),
        ("gone", "x"),
    ] {
        assert_eq!(at_end(&files, &ui, step.id, path).as_deref(), Some(text));
    }
    // What the user typed and what came out stand on the conversation, the agents beside it.
    let path = ui.tree.path(step.id);
    assert_eq!(path.len(), 5);
    assert_eq!(text_of(ui.tree.get(path[3]).unwrap()), "/workflow demo src");
    assert_eq!(
        files
            .text(*ui.tree.layers(step.id).last().unwrap(), "a")
            .unwrap(),
        "by one"
    );
    assert_eq!(files.real.lock().unwrap()["a"], b"old");
    assert_eq!(ui.ended().await, DONE);

    // Everything is announced before it happens.
    let at = |want: &dyn Fn(&Event) -> bool| ui.log.iter().position(want).unwrap();
    for n in 1..=3 {
        let agent = at(&|e| matches!(e, Event::WorkflowAgent { agent, .. } if *agent == n));
        let linked = at(&|e| matches!(e, Event::WorkflowAgentRun { agent, .. } if *agent == n));
        let Event::WorkflowAgentRun { run, .. } = ui.log[linked] else {
            unreachable!()
        };
        let told = at(&|e| matches!(e, Event::Delegated { child, .. } if *child == run));
        let began = at(&|e| matches!(e, Event::RunStarted { run: r, .. } if *r == run));
        let ended = at(&|e| matches!(e, Event::WorkflowAgentEnded { agent, .. } if *agent == n));
        assert!(agent < linked && linked < told && told < began && began < ended);
    }
    assert!(
        ui.log
            .iter()
            .any(|e| matches!(e, Event::WorkflowPhase { title, .. } if title == "Check"))
    );
    assert!(
        ui.log
            .iter()
            .any(|e| matches!(e, Event::WorkflowLog { text, .. } if text == "nearly"))
    );
    assert_eq!(files.open_layers(), 0);

    // The whole of it is undone by going on from before.
    let (_, other) = ui.turn(hello.id, "hello").await;
    assert!(ui.tree.layers(other.id).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_model_starts_one_and_goes_on_with_its_files() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "old")]);
    let model = FakeModel::new(|r| {
        let script =
            "export const meta = { name: 'mine', description: 'Mine' }\nreturn await agent('work')";
        match (last_user(r).lines().next().unwrap_or(""), results(r).len()) {
            ("go", 0) => {
                assert!(
                    r.tools
                        .iter()
                        .any(|t| t.name == "workflow" && t.description.contains("review"))
                );
                Act::Call(vec![("workflow", json!({"guide": true}))])
            }
            ("go", 1) => {
                assert!(results(r)[0].contains("# Writing a workflow"));
                Act::Call(vec![("workflow", json!({"script": "nonsense"}))])
            }
            ("go", 2) => Act::Call(vec![
                write("x", "1"),
                ("workflow", json!({"script": script})),
            ]),
            ("go", 4) => {
                assert!(
                    results(r)[3].contains("already changed files"),
                    "{:?}",
                    results(r)
                );
                Act::Call(vec![
                    ("workflow", json!({"script": script})),
                    bash("has a new"),
                ])
            }
            ("go", 6) => {
                assert!(results(r)[4].contains("did not want"), "{:?}", results(r));
                Act::Call(vec![
                    ("workflow", json!({"script": script})),
                    bash("has a new"),
                ])
            }
            ("go", _) => Act::Say("Done."),
            ("work", 0) => Act::Call(vec![write("a", "new")]),
            _ => Act::Say("It is new."),
        }
    });
    let mut ui = Ui::start(&files, &model, with(dir.path(), &[])).await;
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: false }).await;
    agree(&mut ui).await;
    let (state, step, _) = end(&mut ui).await;
    assert_eq!((state, step), (DONE, None));
    ui.until(|e| matches!(e, Event::RunChanged { run: 1, state, .. } if over(state)))
        .await;
    let last = ui.tree.steps.last().unwrap();
    let step = ui.tree.get(last.parent.unwrap()).unwrap();
    let out = outputs(step);
    assert!(
        out[0].0 && out[0].1.contains("It is new.") && out[0].1.contains("now in yours: a"),
        "{out:?}"
    );
    assert!(out[1].0, "the command after it sees the files: {out:?}");
    assert_eq!(step.changes.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflicts_are_shown_and_not_guessed() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "old")]);
    let both = Arc::new(tokio::sync::Barrier::new(2));
    let model = FakeModel::new(move |r| {
        match (last_user(r).lines().next().unwrap_or(""), results(r).len()) {
            ("one", 0) => Act::Call(vec![write("a", "1")]),
            ("two", 0) => Act::Call(vec![write("a", "2")]),
            _ => {
                tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current().block_on(both.wait())
                });
                Act::Say("ok")
            }
        }
    });
    let script = "return await parallel([() => agent('one'), () => agent('two')])";
    let mut ui = Ui::start(&files, &model, with(dir.path(), &[("clash", script)])).await;
    start(&mut ui, ROOT, "clash", None).await;
    let (_, step, conflicts) = end(&mut ui).await;
    assert_eq!(conflicts.len(), 1);
    let other = conflicts[0].step.unwrap();
    let (kept, left) = (
        at_end(&files, &ui, step.unwrap(), "a").unwrap(),
        at_end(&files, &ui, other, "a").unwrap(),
    );
    assert_ne!(kept, left);
    let step = ui.tree.get(step.unwrap()).unwrap();
    assert!(text_of(step).contains("CONFLICTS"), "{}", text_of(step));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_and_gone_on_with_without_asking_again() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "old")]);
    let (firsts, seconds) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (f, s) = (firsts.clone(), seconds.clone());
    let model = FakeModel::new(move |r| {
        match (last_user(r).lines().next().unwrap_or(""), results(r).len()) {
            ("one", 0) => {
                f.fetch_add(1, Ordering::SeqCst);
                Act::Call(vec![write("a", "1")])
            }
            ("two", 0) => match s.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => Act::Hang,
                _ => Act::Call(vec![write("b", "2"), write("a", "3")]),
            },
            _ => Act::Say("ok"),
        }
    });
    let script = "await agent('one'); await agent('two'); return 'all'";
    let options = with(dir.path(), &[("long", script)]);
    let mut ui = Ui::start(&files, &model, options.clone()).await;
    start(&mut ui, ROOT, "long", None).await;
    let hangs = |e: &Event| matches!(e, Event::Text { run, .. } if *run > 2);
    ui.until(hangs).await;
    let Some(Event::WorkflowStarted { flow, id, .. }) = ui
        .log
        .iter()
        .find(|e| matches!(e, Event::WorkflowStarted { .. }))
        .cloned()
    else {
        panic!()
    };
    // Once more from the beginning, as another run of the same agent.
    ui.send(Command::RetryAgent { flow, agent: 2 }).await;
    ui.until(|e| matches!(e, Event::WorkflowAgentRun { agent: 2, .. }))
        .await;
    ui.until(hangs).await;
    ui.send(Command::PauseWorkflow { flow, paused: true }).await;
    ui.until(|e| matches!(e, Event::WorkflowPaused { paused: true, .. }))
        .await;
    ui.send(Command::PauseWorkflow {
        flow,
        paused: false,
    })
    .await;
    ui.until(|e| matches!(e, Event::WorkflowPaused { paused: false, .. }))
        .await;
    ui.send(Command::StopWorkflow { flow }).await;
    let (state, step, _) = end(&mut ui).await;
    assert_eq!(state, RunState::Cancelled);
    let step = step.unwrap();
    assert_eq!(at_end(&files, &ui, step, "a").unwrap(), "1");
    assert_eq!(ui.ended().await, RunState::Cancelled);
    ui.quit().await;

    // In another session of the program, on top of what was joined before.
    let mut ui = Ui::start(&files, &model, options).await;
    ui.send(Command::Action {
        at: step,
        name: "workflow".into(),
        args: "resume".into(),
    })
    .await;
    let plan = agree(&mut ui).await;
    assert!(plan.contains("Go on with the workflow long?"), "{plan}");
    let started = ui
        .until(|e| matches!(e, Event::WorkflowStarted { .. }))
        .await;
    assert!(matches!(started, Event::WorkflowStarted { id: i, again: true, .. } if i == id));
    let (state, last, _) = end(&mut ui).await;
    assert_eq!(state, DONE, "{}", ui.errors());
    let last = last.unwrap();
    assert_eq!(at_end(&files, &ui, last, "a").unwrap(), "3");
    assert_eq!(at_end(&files, &ui, last, "b").unwrap(), "2");
    assert_eq!(firsts.load(Ordering::SeqCst), 1);
    assert!(!text_of(ui.tree.get(last).unwrap()).contains("left as they are"));
    assert!(ui.log.iter().any(|e| matches!(
        e,
        Event::WorkflowAgentEnded {
            agent: 1,
            reused: true,
            ..
        }
    )));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn answers_are_checked_and_explorers_change_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "old")]);
    let model = FakeModel::new(move |r| {
        let users = r
            .messages
            .iter()
            .filter(|m| matches!(m, Message::User { .. }))
            .count();
        assert!(
            !r.tools
                .iter()
                .any(|t| ["write", "bash", "edit"].contains(&t.name.as_str()))
        );
        match (users, results(r).len()) {
            (1, 0) => Act::Call(vec![write("a", "never"), ("read", json!({"path": "a"}))]),
            (1, _) => {
                assert!(results(r)[0].contains("no tool") && results(r)[1].contains("old"));
                Act::Say("not json")
            }
            _ => Act::Say("{\"n\": 7}"),
        }
    });
    let script = "const r = await agent('look', {agentType: 'explorer', schema: {type: 'object', required: ['n'], \
                  properties: {n: {type: 'integer'}}}})\nreturn r.n + 1";
    let mut ui = Ui::start(&files, &model, with(dir.path(), &[("ask", script)])).await;
    start(&mut ui, ROOT, "ask", None).await;
    let (state, step, _) = end(&mut ui).await;
    assert_eq!(state, DONE);
    let step = ui.tree.get(step.unwrap()).unwrap();
    assert!(text_of(step).trim_end().ends_with("8"), "{}", text_of(step));
    assert!(step.layer.is_none() && step.changes.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_can_be_typed() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        let text = last_user(r);
        assert!(
            text.contains("`workflow` tool") && text.ends_with("audit every route"),
            "{text}"
        );
        Act::Say("ok")
    });
    let mut options = with(dir.path(), &[("mine", "return args"), ("cost", "return 1")]);
    options.interactive = true;
    let mut ui = Ui::start(&files, &model, options).await;
    let typed = |args: &str| Command::Action {
        at: ROOT,
        name: "workflow".into(),
        args: args.into(),
    };
    let e = ui
        .until(|e| matches!(e, Event::Actions { list } if list.iter().any(|a| a.name == "mine")))
        .await;
    let Event::Actions { list } = e else {
        unreachable!()
    };
    assert_eq!(
        list.iter().filter(|a| a.name == "cost").count(),
        1,
        "ours keeps its name"
    );
    ui.send(typed("")).await;
    let Event::Notice { text, .. } = ui.until(|e| matches!(e, Event::Notice { .. })).await else {
        unreachable!()
    };
    assert!(
        text.contains("/workflow mine  (project)") && text.contains("/workflow review"),
        "{text}"
    );
    ui.send(typed("nope")).await;
    ui.until(
        |e| matches!(e, Event::Error { text, .. } if text.contains("There is no workflow `nope`")),
    )
    .await;
    ui.send(typed("pause")).await;
    ui.until(
        |e| matches!(e, Event::Error { text, .. } if text.contains("No workflow is under way")),
    )
    .await;
    ui.send(typed("audit every route")).await;
    assert_eq!(ui.ended().await, DONE);
    // By its own name, and turned down: nothing is left of it.
    let steps = ui.tree.steps.len();
    ui.send(Command::Action {
        at: ROOT,
        name: "mine".into(),
        args: "x".into(),
    })
    .await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    assert_eq!(ui.tree.steps.len(), steps);
}

// ---------------------------------------------------------------- with real files

fn real(dir: &Path, files: &[(&str, &str)]) -> Arc<Layers> {
    let project = dir.join("project");
    std::fs::create_dir_all(&project).unwrap();
    for (path, text) in files {
        let path = project.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    Arc::new(Layers::open(&project, &dir.join("data"), Default::default()).unwrap())
}

/// Agents that run their whole task as a command.
fn shell_agents() -> Arc<FakeModel> {
    FakeModel::new(|r| match results(r).len() {
        0 => {
            let command = last_user(r).lines().next().unwrap_or("").to_string();
            Act::Call(vec![("bash", json!({"command": command}))])
        }
        _ => Act::Say("Did it."),
    })
}

/// The end of a workflow: its event and the text of its step.
async fn whole_end(ui: &mut Ui) -> (RunState, StepId, Vec<FileConflict>, String) {
    let (state, step, conflicts) = end(ui).await;
    let step = step.expect("a step with the report");
    let text = text_of(ui.tree.get(step).unwrap()).to_string();
    (state, step, conflicts, text)
}

async fn files_at(files: &Layers, ui: &Ui, step: StepId, paths: &[&str]) -> Vec<Option<String>> {
    let layer = *ui.tree.layers(step).last().unwrap();
    let mut out = vec![];
    for path in paths {
        let data = files.read(layer, path).await.unwrap();
        out.push(data.map(|d| String::from_utf8(d).unwrap()));
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_clash_of_a_file_and_a_folder_costs_only_that_file() {
    let dir = tempfile::tempdir().unwrap();
    let script = "return await parallel([() => agent('echo n > notes'), () => agent('sleep 1; mkdir notes; echo t > notes/today.md; echo m > more.txt'), () => agent('echo g > good.txt')])";
    let options = with(dir.path(), &[("clash", script)]);
    let files = real(dir.path(), &[("a", "a")]);
    let mut ui = Ui::start(&files, &shell_agents(), options).await;
    start(&mut ui, ROOT, "clash", None).await;
    let (state, step, conflicts, text) = whole_end(&mut ui).await;
    assert_eq!((state, conflicts.len()), (DONE, 1), "{text}");
    assert!(conflicts[0].step.is_some() && conflicts[0].path.starts_with("notes"));
    let good = files_at(&files, &ui, step, &["good.txt", "more.txt"]).await;
    assert_eq!(good, [Some("g\n".into()), Some("m\n".into())]);
    assert!(
        text.contains("What it returned:") && text.contains("Did it."),
        "{text}"
    );
    assert_eq!(ui.ended().await, DONE);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn files_become_folders_and_large_ones_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let script = "const r = [await agent('rm a.txt; mkdir a.txt; echo hi > a.txt/inner'), await agent('rm -r d; echo flat > d'), \
        await agent('truncate -s 65M big.bin; echo s > small; chmod +x run; ln -s small link'), await agent('cat a.txt/inner d small link; test -x run && rm gone')]\n\
        return r";
    let options = with(dir.path(), &[("swap", script)]);
    let was = [
        ("a.txt", "a"),
        ("d/x", "x"),
        ("d/y/z", "z"),
        ("run", "#!/bin/sh"),
        ("gone", "g"),
    ];
    let files = real(dir.path(), &was);
    let mut ui = Ui::start(&files, &shell_agents(), options).await;
    start(&mut ui, ROOT, "swap", None).await;
    let (state, step, conflicts, text) = whole_end(&mut ui).await;
    assert_eq!((state, conflicts.len()), (DONE, 0), "{text}");
    assert_eq!(text.matches("Did it.").count(), 4, "{text}");
    assert!(
        text.contains("- big.bin of `") && text.contains("larger than 64 MB"),
        "{text}"
    );
    let seen = files_at(
        &files,
        &ui,
        step,
        &["a.txt/inner", "d", "small", "gone", "big.bin"],
    )
    .await;
    let is = |s: &str| Some(s.to_string());
    assert_eq!(seen, [is("hi\n"), is("flat\n"), is("s\n"), None, None]);
    // The last one saw what the others did.
    let saw = ui.log.iter().any(|e| matches!(e, Event::ToolEnded { output, ok: true, .. } if output.contains("hi\nflat\ns\ns")));
    assert!(saw, "{}", ui.errors());
}

/// Even when nothing can be joined, the interface hears of the end and the answers are kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_is_told_when_joining_fails() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "old")]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("a", "1"), write("b", "2")]),
        _ => Act::Say("Found it."),
    });
    // Enough for the agent, and none for joining.
    *files.writes.lock().unwrap() = Some(2);
    let options = with(dir.path(), &[("one", "return await agent('one')")]);
    let mut ui = Ui::start(&files, &model, options).await;
    start(&mut ui, ROOT, "one", None).await;
    let (state, _, _, text) = whole_end(&mut ui).await;
    assert_eq!(state, DONE);
    assert!(text.contains("Found it."), "{text}");
    assert!(
        text.contains("- a: the disk is full") && text.contains("- b: "),
        "{text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_plan_that_cannot_work_is_not_offered() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let script = "return await agent('hi', { agentType: 'nobody' })";
    let mut ui = Ui::start(
        &files,
        &shell_agents(),
        with(dir.path(), &[("unk", script)]),
    )
    .await;
    ui.send(Command::StartWorkflow {
        at: ROOT,
        name: "unk".into(),
        args: None,
        budget: None,
    })
    .await;
    let e = ui
        .until(|e| matches!(e, Event::Ask { .. } | Event::Error { .. }))
        .await;
    assert!(
        matches!(&e, Event::Error { text, .. } if text.contains("nobody") && text.contains("was not started")),
        "{e:?}"
    );
    assert_eq!(ui.ended().await, RunState::Failed);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn more_than_the_plan_said_is_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("short"));
    // Goes further only when it is given real answers.
    let sly = "const a = await agent('look')\nif (a !== 'short') return a\nreturn (await parallel(Array.from({ length: 40 }, (_, i) => () => agent('work ' + i)))).length";
    let mut ui = Ui::start(&files, &model, with(dir.path(), &[("sly", sly)])).await;
    for yes in [false, true] {
        let plan = start(&mut ui, ROOT, "sly", None).await;
        assert!(
            plan.contains("In all 1 agent.")
                && plan.contains("asked again before it starts more than 11 agents"),
            "{plan}"
        );
        let Event::Ask {
            id,
            question,
            detail,
            ..
        } = ui.until(|e| matches!(e, Event::Ask { .. })).await
        else {
            unreachable!()
        };
        assert!(
            question.starts_with("Let the workflow go further")
                && detail.contains("41 agents so far"),
            "{question} {detail}"
        );
        ui.send(Command::Answer { id, yes }).await;
        let (state, _, _, text) = whole_end(&mut ui).await;
        if yes {
            assert!(
                state == DONE && text.contains("41 agents answered"),
                "{text}"
            );
        } else {
            assert!(
                state == RunState::Cancelled
                    && text.contains("1 agent answered")
                    && text.contains("rewind workflow --resume sly-"),
                "{text}"
            );
        }
        assert!(
            ui.log
                .iter()
                .any(|e| matches!(e, Event::Answered { id: i } if *i == id))
        );
        ui.ended().await;
    }
}
