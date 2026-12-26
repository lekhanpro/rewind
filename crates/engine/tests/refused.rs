//! A server says that the conversation is too long for its model.

mod common;

use common::*;
use rw_core::*;
use rw_llm::fake::{Fake, Options};
use rw_llm::scripted::{Scripted, Turn};
use rw_llm::{Config, Kind};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const DONE: RunState = RunState::Done { passed: None };

fn is_summary(system: &str) -> bool {
    system.contains("handover notes")
}

fn size(messages: &[Message]) -> usize {
    serde_json::to_string(messages).unwrap().len()
}

fn made_room(ui: &Ui) -> usize {
    let notices = ui.log.iter();
    notices
        .filter(|e| matches!(e, Event::Notice { title, .. } if title == "Made room"))
        .count()
}

/// Writes eight files for each prompt, and refuses whatever has more than `most` bytes.
fn writer(most: usize, limit: Option<usize>) -> Arc<FakeModel> {
    let n = AtomicUsize::new(0);
    FakeModel::new(move |r| {
        if is_summary(&r.system) {
            return Act::Say("SUMMARY");
        }
        if size(&r.messages) > most {
            return Act::TooLong(limit);
        }
        match n.fetch_add(1, Ordering::SeqCst) {
            n if n % 9 == 8 => Act::Say("Done."),
            n => Act::Call(vec![write(&format!("f{n}"), &"w".repeat(2000))]),
        }
    })
}

#[tokio::test]
async fn it_is_made_shorter_and_sent_again() {
    for limit in [None, Some(5_000)] {
        let dir = tempfile::tempdir().unwrap();
        let files = FakeFiles::new(&[]);
        let model = writer(15_000, limit);
        let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
        let (state, end) = ui.turn(ROOT, "work").await;
        assert_eq!(state, DONE, "{}", ui.errors());
        assert_eq!(ui.errors(), "");
        // What had been done is not done again.
        assert_eq!(files.ids().len(), 8, "{limit:?}");
        assert_eq!(made_room(&ui), 1, "{limit:?}");
        assert!(ui.log.iter().any(|e| matches!(e, Event::Compacted { .. })));
        let sizes: Vec<usize> = {
            let seen = model.seen.lock().unwrap();
            let own = seen.iter().filter(|s| !is_summary(&s.0));
            own.map(|s| size(&s.1)).collect()
        };
        assert_eq!(sizes.iter().filter(|s| **s > 15_000).count(), 1);
        // From now on it is known how much fits, also in the next run.
        let (state, _) = ui.turn(end.id, "more work").await;
        assert_eq!(state, DONE, "{}", ui.errors());
        assert_eq!(made_room(&ui), 1, "{limit:?}");
    }
}

#[tokio::test]
async fn it_is_tried_once_and_only_when_it_can_help() {
    // Refused however short it is; one long prompt, of which nothing can be left out; and not wanted by the user.
    for (n, (prompt, auto, asked)) in [
        ("work".to_string(), true, 2),
        ("x".repeat(30_000), true, 1),
        ("work".to_string(), false, 1),
    ]
    .into_iter()
    .enumerate()
    {
        let dir = tempfile::tempdir().unwrap();
        let files = FakeFiles::new(&[]);
        let model = FakeModel::new(move |r| match results(r).len() {
            _ if is_summary(&r.system) => Act::Say("SUMMARY"),
            done if n != 1 && done < 8 && !size_is_known(r) => {
                Act::Call(vec![write(&format!("f{done}"), &"w".repeat(2000))])
            }
            _ => Act::TooLong(None),
        });
        let mut o = opts(dir.path());
        o.compaction.auto = auto;
        let mut ui = Ui::start(&files, &model, o).await;
        assert_eq!(ui.turn(ROOT, &prompt).await.0, RunState::Failed);
        assert!(
            ui.errors().starts_with("400: prompt is too long"),
            "{}",
            ui.errors()
        );
        let seen = model.seen.lock().unwrap();
        let own = seen.iter().filter(|s| !is_summary(&s.0)).count();
        assert_eq!(own, asked + if n == 1 { 0 } else { 8 }, "case {n}");
        assert_eq!(made_room(&ui), asked - 1);
    }
}

/// The older steps have given way to a summary.
fn size_is_known(r: &Request) -> bool {
    matches!(r.messages.first(), Some(Message::User { text }) if text.contains("SUMMARY"))
}

#[tokio::test]
async fn a_real_server_gets_a_shorter_request() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let n = AtomicUsize::new(0);
    let script = move |r: &Request| {
        if is_summary(&r.system) {
            return Turn::say("SUMMARY of it.");
        }
        match n.fetch_add(1, Ordering::SeqCst) {
            n if n < 12 => {
                let args = json!({"path": format!("f{n}"), "content": "w ".repeat(2000)});
                Turn::default().call("write", args)
            }
            _ => Turn::say("All written."),
        }
    };
    let options = Options {
        context: Some(10_000),
        ..Options::default()
    };
    let server = Fake::start(Arc::new(Scripted::new(script)), options)
        .await
        .unwrap();
    let model = rw_llm::connect(Config {
        kind: Kind::OpenAi,
        base_url: server.url(),
        model: "m".into(),
        api_key: None,
        max_output: 0,
        headers: vec![],
    })
    .unwrap();
    let (tx, rx) = rw_engine::start(files.clone(), model, opts(dir.path())).unwrap();
    let mut ui = Ui {
        tx,
        rx,
        tree: Tree::default(),
        log: vec![],
    };
    let Event::Ready { tree, .. } = ui.next().await else {
        panic!()
    };
    ui.tree = tree;
    let (state, end) = ui.turn(ROOT, "go").await;
    assert_eq!(state, DONE, "{}", ui.errors());
    assert_eq!((end.title.as_str(), made_room(&ui)), ("All written.", 1));
    let tokens: Vec<usize> = server
        .seen()
        .iter()
        .map(|s| s.body.to_string().len() / 4)
        .collect();
    let refused = tokens.iter().filter(|t| **t > 10_000).count();
    assert_eq!(refused, 1, "{tokens:?}");
}
