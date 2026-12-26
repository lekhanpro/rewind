//! Questions of the model to the user, answered in the same run.

mod common;

use common::*;
use rw_core::*;
use serde_json::{Value, json};
use std::sync::Arc;

const DONE: RunState = RunState::Done { passed: None };

fn has_tool(r: &Request, name: &str) -> bool {
    r.tools.iter().any(|t| t.name == name)
}

fn question() -> Value {
    json!({"question": "Which database?", "choices": [
        {"label": "Postgres", "about": "What you have now."},
        "SQLite",
    ]})
}

/// Asks once and then is done.
fn asker(args: Value) -> Arc<FakeModel> {
    FakeModel::new(move |r| match results(r).len() {
        0 => Act::Call(vec![("ask", args.clone())]),
        _ => Act::Say("Done."),
    })
}

async fn asked(ui: &mut Ui) -> (u32, RunId) {
    let event = ui.until(|e| matches!(e, Event::Question { .. })).await;
    let Event::Question {
        id,
        run,
        question,
        choices,
        typed,
        several,
        ..
    } = event
    else {
        unreachable!()
    };
    assert_eq!(question, "Which database?");
    let labels: Vec<_> = choices.iter().map(|c| c.label.as_str()).collect();
    assert_eq!(labels, ["Postgres", "SQLite"]);
    assert_eq!(choices[0].about, "What you have now.");
    assert!(typed && !several);
    (id, run)
}

#[tokio::test]
async fn the_run_goes_on_with_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = asker(question());
    let mut o = opts(dir.path());
    o.interactive = true;
    let mut ui = Ui::start(&files, &model, o).await;
    let reply = |id, said: &[&str]| Command::Reply {
        id,
        said: said.iter().map(|s| s.to_string()).collect(),
    };
    let no =
        "The user gave no answer. Do what seems best to you, and say in the end what you assumed.";
    for (n, want) in [
        "The user chose: SQLite",
        "The user wrote: neither, use files",
        no,
        no,
    ]
    .into_iter()
    .enumerate()
    {
        ui.prompt(ROOT, "go").await;
        let (id, run) = asked(&mut ui).await;
        ui.send(match n {
            0 => reply(id, &["SQLite"]),
            1 => reply(id, &["neither, use files"]),
            2 => reply(id, &[" "]),
            _ => Command::Answer { id, yes: false },
        })
        .await;
        ui.until(|e| matches!(e, Event::Answered { id: i } if *i == id))
            .await;
        assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
        let steps: Vec<_> = ui.tree.steps.iter().filter(|s| s.run == run).collect();
        // The prompt, the question with its answer, and the rest of the same run.
        assert_eq!(steps.len(), 3);
        assert_eq!(outputs(steps[1]), [(true, want.to_string())]);
        assert_eq!(steps[1].title, "Ask you: Which database?");
    }
    let seen = model.seen.lock().unwrap();
    assert!(
        seen[0]
            .0
            .contains("ask with `ask` and go on with the answer")
    );
}

#[tokio::test]
async fn a_question_that_is_open_ends_with_its_run() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = asker(question());
    let mut o = opts(dir.path());
    o.interactive = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let (id, run) = asked(&mut ui).await;
    ui.send(Command::Cancel { run }).await;
    ui.until(|e| matches!(e, Event::Answered { id: i } if *i == id))
        .await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    // An answer that comes too late does no harm.
    ui.send(Command::Reply {
        id,
        said: vec!["SQLite".into()],
    })
    .await;
    let last = ui.tree.steps.last().unwrap();
    assert_eq!(outputs(last), [(false, "cancelled by user".to_string())]);
}

#[tokio::test]
async fn a_bad_question_reaches_the_model_and_not_the_user() {
    for (args, why) in [
        (
            json!({"question": "Which?", "choices": ["one", "one"]}),
            "needs 2 to 5 different answers, and these are 1",
        ),
        (
            json!({"question": "Which?", "choices": ["1", "2", "3", "4", "5", "6"]}),
            "and these are 6",
        ),
        (
            json!({"question": " ", "choices": ["1", "2"]}),
            "`question` is empty",
        ),
        (
            json!({"question": "Which?"}),
            "Wrong arguments for `ask`, so nothing was asked",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let files = FakeFiles::new(&[]);
        let model = asker(args);
        let mut o = opts(dir.path());
        o.interactive = true;
        let mut ui = Ui::start(&files, &model, o).await;
        ui.prompt(ROOT, "go").await;
        assert_eq!(ui.ended().await, DONE);
        let out = outputs(&ui.tree.steps[2]);
        assert!(!out[0].0 && out[0].1.contains(why), "{out:?}");
        assert!(!ui.log.iter().any(|e| matches!(e, Event::Question { .. })));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_run_that_somebody_watches_can_ask() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        let can = has_tool(r, "ask");
        match last_user(r) {
            "alone" | "race" | "helper" => {
                assert!(!can && r.system.contains("ask one clear question and stop"));
                Act::Say("Fine.")
            }
            "watched" if results(r).is_empty() => {
                assert!(can);
                let part = json!({"title": "part", "prompt": "helper"});
                Act::Call(vec![("task", part)])
            }
            // A plan depends on what the user wants, too.
            _ => {
                assert!(can);
                Act::Say("Done.")
            }
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    assert_eq!(ui.turn(ROOT, "alone").await.0, DONE, "{}", ui.errors());
    ui.quit().await;
    let mut o = opts(dir.path());
    o.interactive = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "watched").await;
    // The helper ends first.
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    ui.prompt(ROOT, "/plan a thing").await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    ui.send(Command::Race {
        at: ROOT,
        text: "race".into(),
        lanes: 2,
        check: None,
    })
    .await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
}

#[tokio::test]
async fn an_answer_survives_a_summary_word_for_word() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        if r.system.contains("handover notes") {
            return Act::Say("SUMMARY");
        }
        match last_user(r) {
            "go" if results(r).is_empty() => Act::Call(vec![
                ("ask", question()),
                bash(&format!("say {}", "x".repeat(9000))),
            ]),
            _ => Act::Say("Done."),
        }
    });
    let mut o = opts(dir.path());
    o.interactive = true;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let (id, _) = asked(&mut ui).await;
    ui.send(Command::Reply {
        id,
        said: vec![format!(
            "Something else. {}",
            "It must be small. ".repeat(120)
        )],
    })
    .await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    let at = ui.tree.steps.last().unwrap().id;
    ui.send(Command::Compact { at }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    ui.prompt(at, "next").await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    let seen = model.seen.lock().unwrap();
    let Some(Message::User { text }) = seen.last().unwrap().1.first() else {
        panic!("no summary")
    };
    assert!(
        text.contains("SUMMARY")
            && text.contains("(Asked: Which database?) The user wrote: Something else."),
        "{text}"
    );
}
