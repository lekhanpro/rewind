//! Checks of a race, extra tools, making room, unfinished replies, plan mode and skipped files.

mod common;

use anyhow::bail;
use common::*;
use rw_core::*;
use rw_engine::{Approval, ExtraTools};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const DONE: RunState = RunState::Done { passed: None };

/// What every provider asks of a request.
fn assert_valid(messages: &[Message]) {
    let mut waiting = vec![];
    let mut user = false;
    for (i, m) in messages.iter().enumerate() {
        match m {
            Message::Tool { call_id, .. } => {
                let at = waiting.iter().position(|w| w == call_id);
                waiting.remove(at.expect("a result nobody waits for"));
                user = false;
            }
            Message::Files { .. } => {}
            Message::User { text } => {
                assert!(waiting.is_empty() && !user && !text.trim().is_empty());
                user = true;
            }
            Message::Assistant { text, calls, .. } => {
                assert!(i > 0 && waiting.is_empty());
                assert!(!text.trim().is_empty() || !calls.is_empty());
                waiting.extend(calls.iter().map(|c| c.id.clone()));
                user = false;
            }
        }
    }
    assert!(waiting.is_empty());
    assert!(!matches!(
        messages.last(),
        None | Some(Message::Assistant { .. })
    ));
}

#[tokio::test]
async fn a_failed_check_is_shown_live_and_ends_in_a_useful_note() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("Done."));
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let long = "x".repeat(400);
    let command = format!("shout {long}\n\nassert 1 == 2\n\u{1b}[31mFAILED\u{1b}[0m (1 of 9)\n\n");
    ui.send(Command::Race {
        at: ROOT,
        text: "go".into(),
        lanes: 1,
        check: Some(command.clone()),
    })
    .await;
    ui.until(|e| matches!(e, Event::RaceEnded { winner: None, .. }))
        .await;
    let (mut live, mut id, mut ended) = (String::new(), String::new(), None);
    let mut note = String::new();
    for e in &ui.log {
        match e {
            Event::ToolStarted { call, .. } => {
                assert_eq!(
                    (call.name.as_str(), &call.args["command"]),
                    ("check", &json!(command))
                );
                id = call.id.clone();
            }
            Event::ToolOutput { call_id, text, .. } => {
                assert_eq!(*call_id, id);
                live.push_str(text);
            }
            Event::ToolEnded {
                call_id,
                ok,
                output,
                ..
            } => {
                assert_eq!(*call_id, id);
                ended = Some((*ok, output.clone()));
            }
            Event::RunChanged {
                note: n,
                state: RunState::Done { .. },
                ..
            } => note = n.clone(),
            _ => {}
        }
    }
    assert_eq!(
        note,
        "Check failed, exit code 3. assert 1 == 2 | FAILED (1 of 9)"
    );
    assert_eq!(live, command["shout ".len()..]);
    let (ok, output) = ended.unwrap();
    assert!(
        !ok && output.starts_with("xxx") && output.ends_with("(1 of 9)\n[exit code 3]"),
        "{output}"
    );
    // It is no part of the conversation.
    assert_eq!(ui.tree.steps.len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_or_crashed_check_still_ends_its_call() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("Done."));
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    for (check, want) in [
        ("hang", RunState::Cancelled),
        (
            "panic",
            RunState::Done {
                passed: Some(false),
            },
        ),
    ] {
        ui.send(Command::Race {
            at: ROOT,
            text: "go".into(),
            lanes: 1,
            check: Some(check.into()),
        })
        .await;
        let e = ui.until(|e| matches!(e, Event::ToolStarted { .. })).await;
        let Event::ToolStarted { run, .. } = e else {
            unreachable!()
        };
        if check == "hang" {
            ui.until(|e| matches!(e, Event::ToolOutput { .. })).await;
            ui.send(Command::Cancel { run }).await;
        }
        ui.until(|e| matches!(e, Event::ToolEnded { ok: false, .. }))
            .await;
        assert_eq!(ui.ended().await, want);
    }
}

// ---------------------------------------------------------------- extra tools

struct Kit {
    calls: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl ExtraTools for Kit {
    fn specs(&self) -> Vec<ToolSpec> {
        // The last one must not replace the built-in tool.
        let names = ["net_get", "net_put", "free", "stuck", "bash"];
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            description: "Extra.".into(),
            schema: json!({"type": "object"}),
        };
        names.map(spec).into()
    }
    fn about(&self) -> String {
        "Mind the gap.".into()
    }
    fn approval(&self, tool: &str) -> Option<Approval> {
        tool.starts_with("net_").then(|| Approval {
            key: "net".into(),
            question: "Use the server net?".into(),
        })
    }
    async fn call(
        &self,
        tool: &str,
        args: &Value,
        _cancel: CancellationToken,
    ) -> anyhow::Result<(String, bool)> {
        self.calls.lock().unwrap().push(format!("{tool} {args}"));
        match tool {
            "stuck" => std::future::pending().await,
            "net_put" => Ok(("no room".into(), false)),
            "bash" => bail!("the built-in tool must win"),
            _ => Ok((format!("{tool} is fine"), true)),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn extra_tools_ask_once_per_key_and_session() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let kit = Arc::new(Kit {
        calls: Mutex::default(),
    });
    let model = FakeModel::new(|r| {
        assert!(r.system.contains("Mind the gap."));
        assert_eq!(r.tools.iter().filter(|t| t.name == "bash").count(), 1);
        match (last_user(r), results(r).len()) {
            ("stuck", 0) => Act::Call(vec![("stuck", json!({}))]),
            (_, 0) => Act::Call(vec![
                ("free", json!("{\"a\": 1}")),
                ("net_get", json!({})),
                ("net_put", json!({})),
                ("free", json!("{bro")),
                ("free", json!([1])),
                ("nothing", json!({})),
                bash("say hi"),
            ]),
            _ => Act::Say("Done."),
        }
    });
    let mut o = opts(dir.path());
    o.extra_tools = Some(kit.clone());
    let mut ui = Ui::start(&files, &model, o).await;

    for (answer, ok) in [(Some(false), false), (Some(true), true), (None, true)] {
        kit.calls.lock().unwrap().clear();
        ui.prompt(ROOT, "go").await;
        if let Some(yes) = answer {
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
            assert_eq!(
                (question.as_str(), detail.as_str()),
                ("Use the server net?", "net_get {}")
            );
            ui.send(Command::Answer { id, yes }).await;
        }
        assert_eq!(ui.ended().await, DONE);
        let end = ui.tree.steps.last().unwrap();
        let out = outputs(ui.tree.get(end.parent.unwrap()).unwrap());
        assert_eq!(out[0], (true, "free is fine".into()));
        assert_eq!(out[1].0, ok);
        // Refused without a second question, or allowed and failing by itself.
        let why = if ok { "no room" } else { "did not allow" };
        assert!(!out[2].0 && out[2].1.contains(why), "{}", out[2].1);
        assert!(out[3].1.contains("not valid JSON") && out[4].1.contains("JSON object"));
        assert!(out[5].1.contains("no tool `nothing`") && out[5].1.contains("net_get"));
        assert_eq!(out[6], (true, "hi\n[exit code 0]".into()));
        assert_eq!(kit.calls.lock().unwrap().len(), if ok { 3 } else { 1 });
        assert_eq!(kit.calls.lock().unwrap()[0], "free {\"a\":1}");
    }

    // A tool that does not listen to a cancel cannot hold up the run.
    ui.prompt(ROOT, "stuck").await;
    let e = ui.until(|e| matches!(e, Event::ToolStarted { .. })).await;
    let Event::ToolStarted { run, .. } = e else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    assert_eq!(ui.tree.steps.last().unwrap().layer, None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_lanes_of_a_race_share_one_question() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![("net_get", json!({}))]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    o.extra_tools = Some(Arc::new(Kit {
        calls: Mutex::default(),
    }));
    let mut ui = Ui::start(&files, &model, o).await;
    ui.send(Command::Race {
        at: ROOT,
        text: "go".into(),
        lanes: 4,
        check: None,
    })
    .await;
    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
    let Event::Ask { id, .. } = e else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: true }).await;
    ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
    let asks = ui.log.iter().filter(|e| matches!(e, Event::Ask { .. }));
    assert_eq!(asks.count(), 1);
    let ends = ui
        .log
        .iter()
        .filter(|e| matches!(e, Event::ToolEnded { ok: true, .. }));
    assert_eq!(ends.count(), 4);
}

/// How the command line is meant to plug in MCP servers.
struct Mcp(rw_mcp::Hub);

#[async_trait::async_trait]
impl ExtraTools for Mcp {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0.tools()
    }
    fn about(&self) -> String {
        self.0.prompt()
    }
    fn approval(&self, tool: &str) -> Option<Approval> {
        let info = self.0.tool(tool)?;
        Some(Approval {
            question: format!("Use the MCP server {} in this session?", info.server),
            key: info.server,
        })
    }
    async fn call(
        &self,
        tool: &str,
        args: &Value,
        cancel: CancellationToken,
    ) -> anyhow::Result<(String, bool)> {
        self.0.call(tool, args, cancel).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_real_mcp_server_fits_the_hook() {
    let dir = tempfile::tempdir().unwrap();
    let server = concat!(env!("CARGO_MANIFEST_DIR"), "/../mcp/tests/fake_server.py");
    let config = rw_mcp::ServerConfig {
        name: "f".into(),
        command: Some("python3".into()),
        args: vec![
            server.into(),
            "old".into(),
            dir.path().to_str().unwrap().into(),
        ],
        ..Default::default()
    };
    let mcp = Arc::new(Mcp(rw_mcp::Hub::start(vec![config])));
    mcp.0.settled().await;
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![
            ("mcp__f__echo", json!({"text": "one"})),
            ("mcp__f__fail", json!({})),
        ]),
        _ => Act::Say("Done."),
    });
    let mut o = opts(dir.path());
    o.extra_tools = Some(mcp.clone());
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
    let Event::Ask { id, question, .. } = e else {
        unreachable!()
    };
    assert_eq!(question, "Use the MCP server f in this session?");
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
    let step = ui.tree.get(2).unwrap();
    assert_eq!(step.layer, None);
    assert_eq!(
        outputs(step),
        [(true, "one".into()), (false, "no such file".into())]
    );
    ui.quit().await;
    mcp.0.shutdown().await;
}

// ---------------------------------------------------------------- making room

fn is_summary(r: &Request) -> bool {
    r.system.contains("handover notes")
}

fn first(messages: &[Message]) -> &str {
    let Some(Message::User { text }) = messages.first() else {
        panic!("must start with the user")
    };
    text
}

/// A session whose replies carry long arguments, which only a summary can shorten.
async fn long_session(
    summary: impl Fn() -> Act + Send + Sync + 'static,
) -> (tempfile::TempDir, Arc<FakeModel>, Ui) {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(move |r| match (last_user(r), results(r).len()) {
        _ if is_summary(r) => summary(),
        _ if results(r).last() == Some(&"Wrote end.txt (1 lines).") => Act::Say("Done."),
        ("quick", _) => Act::Say("Quick."),
        _ => {
            // Known from the calls that are left, since older ones may be gone.
            let last = r.messages.iter().rev().find_map(|m| match m {
                Message::Assistant { calls, .. } => calls.first()?.args["path"]
                    .as_str()?
                    .strip_prefix('f')?
                    .parse()
                    .ok(),
                _ => None,
            });
            match last.map_or(0, |n: u32| n + 1) {
                12 => Act::Call(vec![write("end.txt", "1")]),
                n => Act::Call(vec![write(&format!("f{n}"), &"w".repeat(3000))]),
            }
        }
    });
    let mut o = opts(dir.path());
    o.context_tokens = 10_000;
    let mut ui = Ui::start(&files, &model, o).await;
    assert_eq!(ui.turn(ROOT, "REMEMBER THIS").await.0, DONE);
    (dir, model, ui)
}

#[tokio::test]
async fn older_steps_give_way_to_a_summary_that_forks_reuse() {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let (_dir, model, mut ui) = long_session(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Act::Say("SUMMARY: wrote some files.")
    })
    .await;
    let written = asked.load(Ordering::SeqCst);
    assert!((1..5).contains(&written), "{written} summaries");
    {
        let seen = model.seen.lock().unwrap();
        let (notes, normal): (Vec<_>, Vec<_>) =
            seen.iter().partition(|s| s.0.contains("handover notes"));
        for (_, messages) in seen.iter() {
            assert_valid(messages);
        }
        assert!(first(&notes[0].1).contains("## User\nREMEMBER THIS"));
        let (_, last) = normal.last().unwrap();
        let start = first(last);
        assert!(start.contains("SUMMARY: wrote some files."), "{start}");
        assert!(start.contains("back:\n1. REMEMBER THIS\n"));
        assert!(serde_json::to_string(last).unwrap().len() < 30_000);
    }
    // The interface is told why it waits, and never sees the summary itself.
    assert!(
        ui.log.iter().any(
            |e| matches!(e, Event::RunChanged { note, .. } if note.starts_with("Summarising"))
        )
    );
    let sizes = ui.log.iter().filter_map(|e| match e {
        Event::Compacted { before, after, .. } => Some((*before, *after)),
        _ => None,
    });
    let sizes: Vec<_> = sizes.collect();
    assert_eq!(sizes.len(), written);
    assert!(
        sizes.iter().all(|(b, a)| *b > 10_000 && *a < 7_000),
        "{sizes:?}"
    );
    let live = ui.log.iter().filter_map(|e| match e {
        Event::Text { text, .. } => Some(text.as_str()),
        _ => None,
    });
    assert_eq!(live.collect::<String>(), "Done.");
    let gauge = Event::Context {
        run: 1,
        used: 11,
        limit: 10_000,
    };
    let gauge = serde_json::to_value(gauge).unwrap();
    let mut log = ui.log.iter().map(|e| serde_json::to_value(e).unwrap());
    assert!(log.any(|e| e == gauge));
    // The tree keeps the originals and counts what the summaries cost: ten tokens for every request.
    let end = ui.tree.steps.last().unwrap().id;
    let whole = serde_json::to_string(&ui.tree.conversation(end)).unwrap();
    assert!(whole.len() > 36_000 && !whole.contains("SUMMARY"));
    let used: u64 = ui.tree.steps.iter().map(|s| s.usage.input).sum();
    assert_eq!(used as usize, 10 * model.seen.lock().unwrap().len());

    for at in [end, end] {
        assert_eq!(ui.turn(at, "quick").await.0, DONE);
        assert_eq!(asked.load(Ordering::SeqCst), written, "not reused");
        let seen = model.seen.lock().unwrap();
        assert!(first(&seen.last().unwrap().1).contains("SUMMARY"));
        assert_valid(&seen.last().unwrap().1);
    }
    // From an early step everything still fits.
    assert_eq!(ui.turn(4, "quick").await.0, DONE);
    let seen = model.seen.lock().unwrap();
    assert_eq!(first(&seen.last().unwrap().1), "REMEMBER THIS");
}

#[tokio::test]
async fn a_failed_summary_becomes_an_outline() {
    for act in [|| Act::Fail("overloaded"), || Act::Say(" ")] {
        let (_dir, model, ui) = long_session(act).await;
        assert!(ui.errors().contains("could not be summarised"));
        let seen = model.seen.lock().unwrap();
        for (_, messages) in seen.iter() {
            assert_valid(messages);
        }
        let start = first(&seen.last().unwrap().1);
        assert!(
            start.contains("- Write f0") && start.contains("Files changed: f0"),
            "{start}"
        );
        assert!(start.contains("back:\n1. REMEMBER THIS\n"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lanes_wait_for_one_summary_and_a_cancel_ends_it() {
    let hang = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let asked = Arc::new(AtomicUsize::new(0));
    let (h, count) = (hang.clone(), asked.clone());
    let (dir, model, ui) = long_session(move || {
        count.fetch_add(1, Ordering::SeqCst);
        if h.load(Ordering::SeqCst) {
            Act::Hang
        } else {
            Act::Say("SUMMARY")
        }
    })
    .await;
    let end = ui.tree.steps.last().unwrap().id;
    ui.quit().await;
    // Without its notes a new engine knows no summaries.
    std::fs::remove_file(dir.path().join("s/session.jsonl.notes")).unwrap();
    let mut o = opts(dir.path());
    o.context_tokens = 10_000;
    let files = FakeFiles::new(&[]);
    // The layers of the session are gone with the first set of files, so continue on a copy without them.
    let text = std::fs::read_to_string(&o.session_file).unwrap();
    let steps = text.lines().map(|l| {
        let mut step: Value = serde_json::from_str(l).unwrap();
        step["layer"] = Value::Null;
        format!("{step}\n")
    });
    std::fs::write(&o.session_file, steps.collect::<String>()).unwrap();
    let mut ui = Ui::start(&files, &model, o).await;

    hang.store(true, Ordering::SeqCst);
    asked.store(0, Ordering::SeqCst);
    ui.prompt(end, "quick").await;
    let summarising =
        |e: &Event| matches!(e, Event::RunChanged { note, .. } if note.starts_with("Summ"));
    let Event::RunChanged { run, .. } = ui.until(summarising).await else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    assert_eq!(ui.errors(), "");

    hang.store(false, Ordering::SeqCst);
    asked.store(0, Ordering::SeqCst);
    ui.send(Command::Race {
        at: end,
        text: "quick".into(),
        lanes: 4,
        check: None,
    })
    .await;
    ui.until(|e| matches!(e, Event::RaceEnded { .. })).await;
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------- unfinished replies, plans, skipped files

#[tokio::test]
async fn a_broken_reply_is_kept_and_the_model_is_told() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match last_user(r) {
        "go" => Act::Break("Half a tho", "connection lost"),
        _ => Act::Say("Fine."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, kept) = ui.turn(ROOT, "go").await;
    assert_eq!(
        (state, kept.id, kept.kind),
        (RunState::Failed, 2, StepKind::Model)
    );
    assert!(ui.errors().contains("connection lost"));
    assert!(
        matches!(&kept.messages[..], [Message::Assistant { text, .. }] if text == "Half a tho")
    );
    assert_eq!(ui.turn(kept.id, "go on").await.0, DONE);
    let seen = model.seen.lock().unwrap();
    let (_, messages) = seen.last().unwrap();
    assert_valid(messages);
    let Message::Assistant { text, opaque, .. } = &messages[1] else {
        panic!()
    };
    assert!(text.starts_with("Half a tho\n\n[This reply was cut off") && opaque.is_none());
}

#[tokio::test]
async fn plan_mode_only_looks_and_init_is_spelled_out() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[("a", "1")]);
    let tools: Arc<Mutex<Vec<HashSet<String>>>> = Arc::default();
    let log = tools.clone();
    let model = FakeModel::new(move |r| {
        let names = r.tools.iter().map(|t| t.name.clone()).collect();
        log.lock().unwrap().push(names);
        let plan = r.system.contains("# Plan mode");
        match (plan, results(r).len()) {
            (true, 0) => Act::Call(vec![
                ("read", json!({"path": "a"})),
                write("a", "2"),
                bash("put a 2"),
                ("free", json!({})),
            ]),
            (false, 0) if last_user(r).starts_with("Write AGENTS.md") => {
                Act::Call(vec![write("AGENTS.md", "Run make.")])
            }
            _ => Act::Say("Done."),
        }
    });
    let mut o = opts(dir.path());
    o.extra_tools = Some(Arc::new(Kit {
        calls: Mutex::default(),
    }));
    let mut ui = Ui::start(&files, &model, o).await;
    let (state, end) = ui.turn(ROOT, "/plan rename a").await;
    assert_eq!(state, DONE);
    let step = ui.tree.get(2).unwrap();
    let out = outputs(step);
    assert_eq!(step.layer, None);
    assert!(out[0].0 && out[1..].iter().all(|o| !o.0 && o.1.contains("plan mode")));
    let looks = ["read", "ls", "grep", "glob", "fetch", "task"].map(String::from);
    assert_eq!(tools.lock().unwrap()[0], HashSet::from(looks));
    // The tree has what was typed, the model what was meant.
    assert_eq!(
        ui.tree.get(1).unwrap().messages,
        [Message::User {
            text: "/plan rename a".into()
        }]
    );
    assert!(first(&model.seen.lock().unwrap()[0].1).ends_with("\n\nrename a"));

    // The next prompt can act on the plan.
    ui.turn(end.id, "do it").await;
    assert!(tools.lock().unwrap().last().unwrap().contains("bash"));

    let (_, end) = ui.turn(ROOT, "/init").await;
    let layer = ui.tree.get(end.parent.unwrap()).unwrap().layer.unwrap();
    assert_eq!(files.text(layer, "AGENTS.md").as_deref(), Some("Run make."));

    let before = ui.tree.steps.len();
    ui.prompt(ROOT, "/plan ").await;
    ui.until(|e| matches!(e, Event::Error { run: None, text } if text.contains("what to plan")))
        .await;
    assert_eq!(ui.tree.steps.len(), before);
}

#[tokio::test]
async fn the_model_hears_once_about_ignored_files_it_wrote() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    files.ignored.lock().unwrap().push("out".into());
    let model = FakeModel::new(|r| match results(r).len() {
        0 => Act::Call(vec![write("src.c", "1")]),
        1 => Act::Call(vec![write("out/x.log", "1"), write("src.c", "2")]),
        3 => Act::Call(vec![write("out/x.log", "2")]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, DONE);
    // Looked up only for the one step where it could matter.
    assert_eq!(files.plans.load(Ordering::SeqCst), 1);
    let seen = model.seen.lock().unwrap();
    let notes = |i: usize| {
        let text = serde_json::to_string(&seen[i].1).unwrap();
        text.matches("out/x.log is ignored by .gitignore").count()
    };
    assert_eq!([notes(0), notes(1), notes(2), notes(3)], [0, 0, 1, 1]);
    let kept = serde_json::to_string(&ui.tree).unwrap();
    assert!(
        !kept.contains("ignored by"),
        "the tree holds what the tools said"
    );
}
