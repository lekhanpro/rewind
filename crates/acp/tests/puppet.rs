//! Things that a real engine only does on a bad day, played by hand.

mod common;

use anyhow::Result;
use common::client::{Client, all, text};
use rw_acp::{Ask, Host, Known, Opened};
use rw_core::*;
use serde_json::{Value, json};
use std::path::Path;
use tokio::sync::mpsc;

type Ends = (mpsc::Receiver<Command>, mpsc::Sender<Event>);

/// Hands the other ends of its one session to the test.
struct Puppet(mpsc::UnboundedSender<Ends>);

#[async_trait::async_trait]
impl Host for Puppet {
    async fn open(&self, ask: Ask) -> Result<Option<Opened>> {
        anyhow::ensure!(
            ask.project.join("key").exists(),
            "There is no key. Set one with: rewind setup"
        );
        let (commands, theirs) = mpsc::channel(8);
        let (ours, events) = mpsc::channel(64);
        ours.send(Event::Ready {
            project: ask.project,
            model: "m".into(),
            tree: Tree {
                steps: vec![step(0, None, StepKind::Root)],
            },
        })
        .await?;
        let _ = self.0.send((theirs, ours));
        Ok(Some(Opened {
            id: "s".into(),
            commands,
            events,
            model: "m".into(),
            effort: None,
            after: Box::pin(async {}),
        }))
    }
    async fn sessions(&self, _: Option<&Path>) -> Result<Vec<Known>> {
        let one = |n: u64| Known {
            id: n.to_string(),
            project: "/p".into(),
            title: String::new(),
            at: n,
        };
        Ok((0..120).map(one).collect())
    }
}

fn step(id: StepId, parent: Option<StepId>, kind: StepKind) -> Step {
    Step {
        id,
        parent,
        run: 1,
        kind,
        title: format!("Step {id}"),
        messages: vec![],
        layer: None,
        changes: vec![],
        usage: Usage::default(),
        at: 0,
        took_ms: 0,
        typed: None,
    }
}

async fn begin(caps: Value) -> (Client, Ends, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("key"), "").unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut c = Client::new(Puppet(tx), caps).await;
    c.open(dir.path()).await;
    let ends = rx.recv().await.unwrap();
    (c, ends, dir)
}

fn ask(text: &str) -> Value {
    json!({"sessionId": "s", "prompt": [{"type": "text", "text": text}]})
}

async fn start(events: &mpsc::Sender<Event>, commands: &mut mpsc::Receiver<Command>, at: StepId) {
    let sent = commands.recv().await.unwrap();
    assert!(
        matches!(sent, Command::Prompt { at: a, .. } if a == at),
        "{sent:?}"
    );
    events
        .send(Event::StepAdded {
            step: step(at + 1, Some(at), StepKind::User),
        })
        .await
        .unwrap();
    let started = Event::RunStarted {
        run: 1,
        from: at + 1,
        race: None,
        lane: 0,
    };
    events.send(started).await.unwrap();
}

async fn finish(events: &mpsc::Sender<Event>, state: RunState) {
    let done = Event::RunChanged {
        run: 1,
        state,
        note: String::new(),
    };
    events.send(done).await.unwrap();
}

async fn troubles(caps: Value) -> Client {
    let (mut c, (mut commands, events), _dir) = begin(caps).await;
    let id = c.ask("session/prompt", ask("Go")).await;
    start(&events, &mut commands, 0).await;
    let problem = |line, severity| Diagnostic {
        path: "a.rs".into(),
        line,
        column: 1,
        severity,
        message: "no such name".into(),
        source: "rustc".into(),
    };
    for e in [
        Event::Waiting {
            run: 1,
            until: now_ms() + 30_000,
            reason: "Too many requests".into(),
        },
        Event::Compacted {
            run: 1,
            before: 9000,
            after: 1000,
        },
        Event::Diagnostics {
            step: 1,
            items: vec![problem(3, Severity::Error), problem(0, Severity::Hint)],
        },
        // Found later, and told with what came before.
        Event::Diagnostics {
            step: 1,
            items: vec![
                problem(3, Severity::Error),
                problem(0, Severity::Hint),
                problem(9, Severity::Warning),
            ],
        },
        Event::Diagnostics {
            step: 1,
            items: vec![],
        },
        Event::Error {
            run: None,
            text: "The disk is full".into(),
        },
        Event::Text {
            run: 1,
            text: "Fine.".into(),
        },
        // A call that never ends.
        Event::ToolStarted {
            run: 1,
            call: ToolCall {
                id: "x".into(),
                name: "ls".into(),
                args: json!({}),
            },
        },
    ] {
        events.send(e).await.unwrap();
    }
    finish(&events, RunState::Done { passed: None }).await;
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "end_turn");
    let found = c.tool("New problems after step 1: 1 of 2 are errors");
    assert_eq!(found["locations"][0]["line"], 3);
    assert!(
        text(found).contains("a.rs:3:1 error: no such name (rustc)"),
        "{found:#}"
    );
    let late = c.tool("New problems after step 1: 0 of 1 are errors");
    assert_eq!(late["locations"][0]["line"], 9);
    c
}

#[tokio::test]
async fn news_goes_where_the_client_can_show_it() {
    let c = troubles(all()).await;
    let titles: Vec<_> = c
        .of("notice")
        .iter()
        .map(|n| n["title"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        titles,
        ["Waiting for the model's server", "Something went wrong"]
    );
    assert_eq!(c.of("compaction_update")[0]["status"], "completed");
    assert_eq!(c.said(), "Fine.");

    let c = troubles(json!({"session": null})).await;
    for part in [
        "Trying again by itself in 30 seconds",
        "summary of the older turns",
        "The disk is full",
    ] {
        assert!(c.said().contains(part), "{part} in {}", c.said());
    }
}

#[tokio::test]
async fn a_run_nobody_waits_for_is_stopped() {
    let (mut c, (mut commands, events), _dir) = begin(all()).await;
    // Cancelled before the engine has begun: the turn ends when the run does.
    let id = c.ask("session/prompt", ask("Go")).await;
    let sent = commands.recv().await.unwrap();
    assert!(matches!(sent, Command::Prompt { .. }));
    c.note("session/cancel", json!({"sessionId": "s"})).await;
    let list = c.ask("session/list", json!({})).await;
    c.answer(list).await.unwrap();
    events
        .send(Event::RunStarted {
            run: 1,
            from: 0,
            race: None,
            lane: 0,
        })
        .await
        .unwrap();
    let sent = commands.recv().await.unwrap();
    assert!(matches!(sent, Command::Cancel { run: 1 }), "{sent:?}");
    finish(&events, RunState::Cancelled).await;
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "cancelled");

    // One that starts by itself.
    events
        .send(Event::RunStarted {
            run: 2,
            from: 0,
            race: None,
            lane: 0,
        })
        .await
        .unwrap();
    assert!(matches!(
        commands.recv().await.unwrap(),
        Command::Cancel { run: 2 }
    ));
    let close = c.ask("session/close", json!({"sessionId": "s"})).await;
    assert!(matches!(commands.recv().await, Some(Command::Quit)));
    drop((commands, events));
    c.answer(close).await.unwrap();
    c.end().await;
}

#[tokio::test]
async fn an_engine_that_dies_ends_the_turn_and_the_session() {
    let (mut c, (mut commands, events), _dir) = begin(all()).await;
    let id = c.ask("session/prompt", ask("Go")).await;
    start(&events, &mut commands, 0).await;
    drop((commands, events));
    let e = c.answer(id).await.unwrap_err();
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("ended unexpectedly"),
        "{e}"
    );
    let e = c
        .call("session/prompt", ask("Still there?"))
        .await
        .unwrap_err();
    assert_eq!(e["code"], -32002);
    c.end().await;
}

#[tokio::test]
async fn a_session_that_cannot_open_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut c = Client::new(Puppet(tx), all()).await;
    let e = c
        .call("session/new", json!({"cwd": dir.path(), "mcpServers": []}))
        .await
        .unwrap_err();
    assert_eq!(e["message"], "There is no key. Set one with: rewind setup");

    // Long lists come in pages.
    let mut seen = vec![];
    let mut cursor = Value::Null;
    loop {
        let page = c
            .call("session/list", json!({ "cursor": cursor }))
            .await
            .unwrap();
        seen.extend(
            page["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["sessionId"].to_string()),
        );
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            break;
        }
    }
    seen.dedup();
    assert_eq!(seen.len(), 120);
    c.end().await;
}
