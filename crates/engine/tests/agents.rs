//! Runs that other runs start with the `task` tool, and reading web pages.

mod common;

use common::*;
use rw_core::*;
use serde_json::json;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const DONE: RunState = RunState::Done { passed: None };

fn task(agent: &str, prompt: &str) -> (&'static str, serde_json::Value) {
    (
        "task",
        json!({"title": prompt, "prompt": prompt, "agent": agent}),
    )
}

/// The last state of run 1, whatever its agents do.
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
async fn explorers_work_at_the_same_time_in_the_files_of_the_parent() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "old")]);
    // Both have to be asking at once, or this never opens.
    let gate = Arc::new(tokio::sync::Barrier::new(2));
    let g = gate.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let c = count.clone();
    let model = FakeModel::new(move |r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![
            write("a", "new"),
            task("explorer", "look one"),
            task("", "look two"),
            bash("say after"),
        ]),
        ("go", _) => Act::Say("Done."),
        (_, 0) => {
            assert_eq!(r.messages.len(), 1, "it knows only its task");
            let names: Vec<_> = r.tools.iter().map(|t| t.name.as_str()).collect();
            assert!(
                !names.contains(&"bash") && !names.contains(&"task") && names.contains(&"read")
            );
            assert!(r.system.contains("# Your part"));
            c.fetch_add(1, Ordering::SeqCst);
            tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(g.wait()));
            Act::Call(vec![("read", json!({"path": "a"})), write("a", "mine")])
        }
        _ => {
            let out = results(r);
            assert!(
                out[0].contains("new") && out[1].contains("no tool `write`"),
                "{out:?}"
            );
            Act::Say("Report.")
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    assert_eq!(main_ended(&mut ui).await, DONE);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let end = ui.tree.steps.last().unwrap();
    let step = ui.tree.get(end.parent.unwrap()).unwrap();
    let out = outputs(step);
    assert_eq!(
        out[1..3],
        [(true, "Report.".into()), (true, "Report.".into())]
    );
    assert_eq!(out[3].1, "after\n[exit code 0]");
    // Each is announced before it starts, and stands beside the parent's step in the tree.
    let mut told = vec![];
    for e in &ui.log {
        match e {
            Event::Delegated { parent, child, .. } => told.push((*parent, *child)),
            Event::RunStarted { run, from, .. } if *run != 1 => {
                assert!(told.contains(&(1, *run)));
                assert_eq!(ui.tree.get(*from).unwrap().parent, step.parent);
            }
            _ => {}
        }
    }
    assert_eq!(told, [(1, 2), (1, 3)]);
    assert_eq!(files.open_layers(), 0);
    // Their steps are no part of the conversation, but one can go on from there.
    assert_eq!(ui.tree.conversation(end.id).len(), 7);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workers_are_merged_and_conflicts_are_told() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "a0"), ("b", "b0"), ("c", "c0"), ("d", "d0")]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![write("b", "b1")]),
        ("go", 1) => Act::Call(vec![
            task("worker", "one"),
            task("worker", "two"),
            task("worker", "none"),
            task("worker", "fail"),
        ]),
        ("one", 0) => Act::Call(vec![
            write("a", "a1"),
            write("run.sh", "#!/bin/sh"),
            bash("rm -f -- './d'"),
        ]),
        ("one", 3) => Act::Call(vec![("read", json!({"path": "b"})), write("ln", "link x")]),
        ("two", 0) => Act::Call(vec![
            write("a", "a2"),
            write("c", "c2"),
            write("run.sh", "#!/bin/sh"),
        ]),
        ("fail", 0) => Act::Call(vec![write("c", "broken")]),
        ("fail", _) => Act::Fail("overloaded"),
        _ => Act::Say("Report."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.prompt(ROOT, "go").await;
    assert_eq!(main_ended(&mut ui).await, DONE);
    let end = ui.tree.steps.last().unwrap();
    let step = ui.tree.get(end.parent.unwrap()).unwrap();
    let out = outputs(step);
    assert!(out[0].0 && out[0].1.starts_with("Report."), "{}", out[0].1);
    assert!(
        out[0]
            .1
            .contains("in yours: a, run.sh. Deleted, as it did: d."),
        "{}",
        out[0].1
    );
    assert!(
        out[0].1.contains("- ln: the agent made it a link"),
        "{}",
        out[0].1
    );
    assert!(
        out[1].0 && out[1].1.contains("in yours: c. CONFLICTS"),
        "{}",
        out[1].1
    );
    assert!(
        out[1]
            .1
            .contains("- a: both changed. The agent's version:\na2"),
        "{}",
        out[1].1
    );
    assert!(
        !out[1].1.contains("run.sh"),
        "the same change twice is no conflict"
    );
    assert_eq!(out[2], (true, "Report.\n\n[It changed no files.]".into()));
    assert!(
        !out[3].0 && out[3].1.contains("overloaded") && out[3].1.contains("None of its changes")
    );
    let now = |f: &str| files.text(step.layer.unwrap(), f);
    assert_eq!(
        ["a", "b", "c", "d", "ln"].map(now),
        [
            Some("a1".into()),
            Some("b1".into()),
            Some("c2".into()),
            None,
            None
        ]
    );
    // It found the files as they were at the last step of the parent.
    let saw = ui
        .tree
        .steps
        .iter()
        .flat_map(outputs)
        .any(|o| o.1.contains("b1"));
    assert!(saw);
    assert_eq!(files.open_layers(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agents_have_limits_and_stop_with_their_parent() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![
            write("a", "1"),
            task("worker", "late"),
            task("ghost", "x"),
            task("explorer", " "),
        ]),
        ("go", _) => Act::Call((0..34).map(|_| task("worker", "hang")).collect()),
        ("hang", 0) => Act::Call(vec![bash("hang half")]),
        (t, 0) if t.contains("without changing") => {
            Act::Call(vec![task("worker", "x"), task("explorer", "fine")])
        }
        _ => Act::Say("Report."),
    });
    let mut o = opts(dir.path());
    o.limits.helpers = 3;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let mut started = std::collections::HashSet::new();
    let mut waits = 0;
    while started.len() < 3 || waits < 29 {
        match ui.next().await {
            Event::ToolOutput { run, .. } => drop(started.insert(run)),
            Event::RunChanged { note, .. } => waits += note.starts_with("Waits until") as usize,
            _ => {}
        }
    }
    // Nobody else begins while these are at work.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(files.open_layers(), 4);
    ui.send(Command::Cancel { run: 1 }).await;
    assert_eq!(main_ended(&mut ui).await, RunState::Cancelled);
    let own: Vec<_> = ui.tree.steps.iter().filter(|s| s.run == 1).collect();
    let out = outputs(own[1]);
    assert!(out[1].1.contains("already changed files") && out[2].1.contains("no agent `ghost`"));
    assert!(out[3].1.contains("`prompt` is empty"));
    let out = outputs(own[2]);
    assert_eq!(out.len(), 34);
    assert!(
        out[..32]
            .iter()
            .all(|o| !o.0 && o.1.contains("stopped the agent")),
        "{out:?}"
    );
    assert!(out[32..].iter().all(|o| o.1.contains("32 agents at most")));
    assert_eq!(own[2].layer, None);
    assert_eq!(files.open_layers(), 0);

    ui.prompt(ROOT, "/plan it").await;
    let e = ui.until(|e| matches!(e, Event::RunStarted { .. })).await;
    let Event::RunStarted { run: main, .. } = e else {
        unreachable!()
    };
    ui.until(|e| matches!(e, Event::RunChanged { run, state, .. } if *run == main && over(state)))
        .await;
    let step = ui
        .tree
        .steps
        .iter()
        .find(|s| s.run == main && s.kind == StepKind::Model);
    let out = outputs(step.unwrap());
    assert!(
        out[0].1.contains("plan mode") && out[1] == (true, "Report.".into()),
        "{out:?}"
    );
}

/// Answers every request with what `page` makes of its path. Returns the port.
fn serve(page: impl Fn(&str) -> String + Send + 'static) -> u16 {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for client in server.incoming() {
            let mut client = client.unwrap();
            let mut data = [0; 4096];
            let n = client.read(&mut data).unwrap();
            let text = String::from_utf8_lossy(&data[..n]).into_owned();
            let path = text.split(' ').nth(1).unwrap_or("");
            client.write_all(page(path).as_bytes()).unwrap();
        }
    });
    port
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pages_are_read_after_a_yes_for_each_host() {
    let answer = |head: &str, body: &str| {
        format!(
            "HTTP/1.1 {head}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let other = serve(move |_| answer("200 OK\r\nContent-Type: text/plain", "elsewhere"));
    let port = serve(move |path| match path {
        "/page" => answer(
            "200 OK\r\nContent-Type: text/html",
            "<title>Hi</title><p>there",
        ),
        "/here" => answer("302 Found\r\nLocation: /page", ""),
        "/away" => answer(
            &format!("302 Found\r\nLocation: http://127.0.0.1:{other}/"),
            "",
        ),
        "/file" => answer("302 Found\r\nLocation: file:///etc/passwd", ""),
        "/loop" => answer("302 Found\r\nLocation: /loop", ""),
        "/image" => answer("200 OK\r\nContent-Type: image/png", "x"),
        _ => answer("404 Not Found\r\nContent-Type: text/plain", "nothing"),
    });
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(move |r| match results(r).len() {
        0 => {
            let paths = ["page", "here", "away", "file", "loop", "image", "none"];
            let one = |p| {
                (
                    "fetch",
                    json!({"url": format!("http://127.0.0.1:{port}/{p}")}),
                )
            };
            Act::Call(paths.map(one).into())
        }
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    // Not even this lets it look at the local network unasked.
    o.auto_network = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    for (host, yes) in [(port, true), (other, false)] {
        let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
        let Event::Ask { id, question, .. } = e else {
            unreachable!()
        };
        assert!(
            question.contains(&format!("127.0.0.1:{host}")),
            "{question}"
        );
        ui.send(Command::Answer { id, yes }).await;
    }
    assert_eq!(ui.ended().await, DONE);
    let step = ui.tree.get(2).unwrap();
    let out = outputs(step);
    assert!(
        out[0].0 && out[0].1.ends_with("Hi\n\nthere"),
        "{}",
        out[0].1
    );
    assert!(out[1].0 && out[1].1.contains("/page"), "{}", out[1].1);
    for (n, why) in [
        (2, "did not allow"),
        (3, "must begin with"),
        (4, "Too many"),
        (5, "image/png"),
        (6, "404"),
    ] {
        assert!(!out[n].0 && out[n].1.contains(why), "{}", out[n].1);
    }
    assert_eq!(step.layer, None);
}

/// A model for helpers, and which ones were asked for.
struct Cheaper {
    small: Arc<FakeModel>,
    helper: &'static str,
    asked: std::sync::Mutex<Vec<String>>,
}

impl rw_engine::Models for Cheaper {
    fn connect(&self, name: Option<&str>, _: Option<&str>) -> anyhow::Result<Arc<dyn Provider>> {
        let name = name.unwrap_or("the usual");
        anyhow::ensure!(name != "x/gone", "there is no key for x");
        self.asked.lock().unwrap().push(name.into());
        Ok(self.small.clone())
    }
    fn helper(&self) -> Option<String> {
        Some(self.helper.to_string()).filter(|h| !h.is_empty())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn helpers_use_the_model_that_was_chosen_for_them() {
    // The model for helpers, who does the work of three of them, and how many notices there are.
    for (helper, small, notices) in [("x/small", true, 0), ("", false, 0), ("x/gone", false, 1)] {
        let dir = tempfile::tempdir().unwrap();
        let mine = dir.path().join("config/agents");
        std::fs::create_dir_all(&mine).unwrap();
        let file = |name: &str, model: &str| {
            let text = format!("---\ndescription: Looks.\n{model}tools: Read\n---\nLook.\n");
            std::fs::write(mine.join(format!("{name}.md")), text).unwrap();
        };
        file("plain", "");
        file("picky", "model: y/own-one\n");
        let answers = |r: &Request| match (last_user(r), results(r).len()) {
            ("go", 0) => Act::Call(vec![
                task("explorer", "one"),
                task("worker", "two"),
                task("plain", "three"),
                task("picky", "four"),
            ]),
            _ => Act::Say("Done."),
        };
        let (files, model) = (FakeFiles::new(&[]), FakeModel::new(answers));
        let models = Arc::new(Cheaper {
            small: FakeModel::new(answers),
            helper,
            asked: Default::default(),
        });
        let mut o = opts(dir.path());
        o.models = Some(models.clone());
        let at = |name: &str| dir.path().join(name);
        std::fs::create_dir_all(at("project")).unwrap();
        let places = rw_engine::Places::new(at("project"), at("home"), at("config"), at("data"));
        o.places = Some(places.unwrap());
        let mut ui = Ui::start(&files, &model, o).await;
        ui.prompt(ROOT, "go").await;
        assert_eq!(main_ended(&mut ui).await, DONE, "{}", ui.errors());
        let of_helpers = |m: &FakeModel| {
            let seen = m.seen.lock().unwrap();
            seen.iter().filter(|s| s.0.contains("# Your part")).count()
        };
        // The one whose file names a model never changes.
        let want = if small { (0, 4) } else { (3, 1) };
        assert_eq!(
            (of_helpers(&model), of_helpers(&models.small)),
            want,
            "{helper}"
        );
        assert!(models.asked.lock().unwrap().contains(&"y/own-one".into()));
        let by = ui.log.iter().filter(|e| match e {
            Event::RunBy { name, .. } => name.as_deref() == Some("x/small"),
            _ => false,
        });
        assert_eq!(by.count(), if small { 3 } else { 0 });
        let told = ui
            .log
            .iter()
            .filter(|e| matches!(e, Event::Notice { title, .. } if title == "Helpers"));
        assert_eq!(told.count(), notices, "{helper}");
    }
}
