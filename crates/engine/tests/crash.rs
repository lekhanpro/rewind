//! The process dies without warning at any moment, again and again in the same session, with real layers on disk. What
//! was shown must be there afterwards, and the work must go on.

mod common;

use common::*;
use rw_core::*;
use rw_layers::Layers;
use serde_json::json;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command as Process, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

const PLACE: &str = "RW_CRASH_TEST_DIR";

/// Writes files, attaches a picture, and sums up now and then, without end.
fn busy() -> Arc<FakeModel> {
    let turns = AtomicUsize::new(0);
    FakeModel::new(move |r| {
        if r.system.contains("handover notes") {
            return Act::Say("SUMMARY");
        }
        let n = turns.fetch_add(1, Ordering::Relaxed) % 9;
        let text = format!("{}-{}", now_ms(), "x".repeat(1500));
        match n {
            0 => Act::Call(vec![("read", json!({"path": "a.png"}))]),
            4 => Act::Call(vec![bash(&format!("echo {n} > by_shell.txt"))]),
            n if n < 8 => Act::Call(vec![write(&format!("{}.txt", n % 3), &text)]),
            _ => Act::Say("Done."),
        }
    })
}

fn open(
    dir: &Path,
) -> (
    Arc<Layers>,
    tokio::sync::mpsc::Sender<Command>,
    tokio::sync::mpsc::Receiver<Event>,
) {
    let project = dir.join("project");
    let layers = Arc::new(Layers::open(&project, &dir.join("data"), Default::default()).unwrap());
    let mut opts = rw_engine::Options::new(&project, dir.join("steps.jsonl"));
    opts.context_tokens = 6_000;
    let (tx, rx) = rw_engine::start(layers.clone(), busy(), opts).expect("the session opens");
    (layers, tx, rx)
}

/// Prompts until the end of time, and says which steps were shown.
#[test]
#[ignore = "started by the test below, which kills it"]
fn victim() {
    let Ok(dir) = std::env::var(PLACE) else {
        return;
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (_layers, tx, mut rx) = open(Path::new(&dir));
        let mut last = ROOT;
        while let Some(e) = rx.recv().await {
            let next = match e {
                Event::Ready { tree, .. } => {
                    last = tree.steps.last().unwrap().id;
                    true
                }
                Event::StepAdded { step } => {
                    last = step.id;
                    println!("\nshown {last}");
                    false
                }
                Event::RunChanged { state, .. } => over(&state),
                _ => false,
            };
            if next {
                let text = "go on with @a.png".into();
                tx.send(Command::Prompt { at: last, text }).await.unwrap();
            }
        }
    });
}

/// What the write calls up to `at` left behind.
fn expected(tree: &Tree, at: StepId) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for id in tree.path(at) {
        for m in &tree.get(id).unwrap().messages {
            let Message::Assistant { calls, .. } = m else {
                continue;
            };
            for c in calls.iter().filter(|c| c.name == "write") {
                let arg = |k: &str| c.args[k].as_str().unwrap().to_string();
                out.insert(arg("path"), arg("content"));
            }
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_survives_being_killed_again_and_again() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("project")).unwrap();
    std::fs::write(
        dir.path().join("project/a.png"),
        b"\x89PNG\r\n\x1a\n IEND\xae\x42\x60\x82",
    )
    .unwrap();
    let mut before = 1;
    for round in 0..14u64 {
        let mut child = Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "victim", "--ignored", "--nocapture"])
            .env(PLACE, dir.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        // Uneven, so that it dies in different places.
        tokio::time::sleep(Duration::from_millis(60 + round * 137 % 700)).await;
        child.kill().unwrap();
        child.wait().unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let shown = lines
            .map_while(Result::ok)
            .filter_map(|l| l.strip_prefix("shown ")?.parse().ok());
        let shown: usize = shown.last().unwrap_or(0);

        let tree = rw_engine::load_tree(&dir.path().join("steps.jsonl"));
        let tree = match (tree, shown) {
            (Ok(tree), _) => tree,
            // Killed before the first line was complete.
            (Err(_), 0) => continue,
            (Err(e), _) => panic!("{e:#}"),
        };
        assert!(
            tree.steps.len() > shown && tree.steps.len() >= before,
            "steps are missing"
        );
        before = tree.steps.len();

        // It opens with all of it, the files of the last step are what was written, and work goes on from there.
        let (layers, tx, mut rx) = open(dir.path());
        let end = tree.steps.last().unwrap().id;
        if let Some(layer) = tree.layers(end).last() {
            for (path, text) in expected(&tree, end) {
                let is = layers.read(*layer, &path).await.unwrap().unwrap();
                assert_eq!(
                    String::from_utf8(is).unwrap(),
                    text,
                    "{path} in round {round}"
                );
            }
        }
        tx.send(Command::Prompt {
            at: end,
            text: "go".into(),
        })
        .await
        .unwrap();
        let mut errors = vec![];
        loop {
            match rx.recv().await.unwrap() {
                Event::Error { text, .. } => errors.push(text),
                Event::RunChanged { state, .. } if over(&state) => {
                    assert_eq!(state, RunState::Done { passed: None }, "{errors:?}");
                    break;
                }
                _ => {}
            }
        }
        tx.send(Command::Quit).await.unwrap();
        while rx.recv().await.is_some() {}
    }
    assert!(before > 60, "{before} steps are too few to mean anything");
}
