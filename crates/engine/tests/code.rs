//! The `code` tool, with a stand-in for the language servers. The real ones are the business of `rw_lsp`.

mod common;

use async_trait::async_trait;
use common::*;
use rw_core::*;
use rw_engine::{Code, Options};
use serde_json::json;
use std::path::Path;
use std::sync::{Arc, Mutex};

const DONE: RunState = RunState::Done { passed: None };

#[derive(Default)]
struct Known {
    languages: Option<Vec<String>>,
    asked: Mutex<Vec<(LayerId, CodeAsk)>>,
}

#[async_trait]
impl Code for Known {
    async fn languages(&self, _: LayerId) -> Option<Vec<String>> {
        self.languages.clone()
    }

    async fn ask(&self, layer: LayerId, ask: CodeAsk) -> anyhow::Result<String> {
        let symbol = ask.symbol.clone().unwrap_or_default();
        self.asked.lock().unwrap().push((layer, ask));
        match symbol.as_str() {
            "gone" => anyhow::bail!("Nothing here is called `gone`."),
            "slow" => std::future::pending().await,
            _ => Ok("src/a.rs:3: fn go()\n".into()),
        }
    }
}

fn with(dir: &Path, languages: Option<&[&str]>) -> (Options, Arc<Known>) {
    let known = Arc::new(Known {
        languages: languages.map(|l| l.iter().map(|l| l.to_string()).collect()),
        ..Known::default()
    });
    let mut o = opts(dir);
    o.code = Some(known.clone());
    (o, known)
}

#[tokio::test]
async fn the_model_asks_about_the_files_as_it_has_them() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![
            write("src/a.rs", "x"),
            (
                "code",
                json!({"action": "definition", "symbol": "go", "path": "/project/src/a.rs", "line": 3}),
            ),
            ("code", json!({"action": "references", "symbol": "gone"})),
            ("code", json!({"action": "map", "path": "."})),
            ("code", json!({"action": "map", "path": "../.."})),
            ("code", json!({"action": "guess"})),
        ]),
        _ => Act::Say("Done."),
    });
    let (o, known) = with(dir.path(), Some(&["Rust", "Python"]));
    let mut ui = Ui::start(&files, &model, o).await;
    assert_eq!(ui.turn(ROOT, "go").await.0, DONE, "{}", ui.errors());
    let step = &ui.tree.steps[2];
    let out = outputs(step);
    assert_eq!(out[1], (true, "src/a.rs:3: fn go()".into()));
    assert_eq!(out[2], (false, "Nothing here is called `gone`.".into()));
    assert!(out[3].0);
    assert!(!out[4].0 && out[4].1.contains("outside the project"));
    assert!(
        !out[5].0 && out[5].1.contains("Wrong arguments for `code`"),
        "{}",
        out[5].1
    );
    let asked = known.asked.lock().unwrap();
    // The layer that the reply writes into, not the one before.
    assert!(asked.iter().all(|a| Some(a.0) == step.layer), "{asked:?}");
    let first = CodeAsk {
        want: CodeWant::Definition,
        symbol: Some("go".into()),
        path: Some("src/a.rs".into()),
        line: Some(3),
        tokens: None,
    };
    assert_eq!(asked[0].1, first);
    assert_eq!(
        (asked[1].1.want, &asked[2].1),
        (CodeWant::Uses, &CodeAsk::default())
    );
}

#[tokio::test]
async fn it_offers_what_can_be_answered() {
    for (languages, there, words) in [
        (None, false, ""),
        (Some(&[][..]), true, "map"),
        (Some(&["Rust", "Go"][..]), true, "For Rust, Go it knows"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let model = FakeModel::new(move |r| {
            let tool = r.tools.iter().find(|t| t.name == "code");
            assert_eq!(tool.is_some(), there);
            if let Some(tool) = tool {
                assert!(tool.description.contains(words), "{}", tool.description);
                let actions = tool.schema["properties"]["action"]["enum"]
                    .as_array()
                    .unwrap();
                assert_eq!(actions.len(), if words == "map" { 1 } else { 5 });
            }
            match results(r).is_empty() && last_user(r) != "look" {
                // Also when it must not change anything, and for one that looks around.
                true => Act::Call(vec![
                    ("code", json!({"action": "map"})),
                    ("task", json!({"title": "t", "prompt": "look"})),
                ]),
                false => Act::Say("Done."),
            }
        });
        let (o, _) = with(dir.path(), languages);
        let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
        ui.prompt(ROOT, "/plan it").await;
        ui.until(|e| matches!(e, Event::RunChanged { run: 1, state, .. } if over(state)))
            .await;
        assert_eq!(ui.errors(), "");
        let step = ui
            .tree
            .steps
            .iter()
            .find(|s| s.run == 1 && s.kind == StepKind::Model);
        assert_eq!(outputs(step.unwrap())[0].0, there);
    }
}

#[tokio::test]
async fn a_question_that_takes_long_can_be_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let model =
        FakeModel::new(|_| Act::Call(vec![("code", json!({"action": "uses", "symbol": "slow"}))]));
    let (o, _) = with(dir.path(), Some(&["Rust"]));
    let mut ui = Ui::start(&FakeFiles::new(&[]), &model, o).await;
    ui.prompt(ROOT, "go").await;
    ui.until(|e| matches!(e, Event::ToolStarted { .. })).await;
    ui.send(Command::Cancel { run: 1 }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
}
