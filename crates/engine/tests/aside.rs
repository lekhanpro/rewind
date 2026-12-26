//! Side questions: answered from the conversation, beside it, and without leaving anything in it.

mod common;

use common::*;
use rw_core::*;

const DONE: RunState = RunState::Done { passed: None };

fn aside(id: u32, at: StepId, text: &str) -> Command {
    let text = text.into();
    Command::Aside { id, at, text }
}

/// The answer to a side question, and why it ended early.
async fn answer(ui: &mut Ui, id: u32) -> (String, Option<String>) {
    let mut said = String::new();
    loop {
        match ui.next().await {
            Event::AsideText { id: i, text } if i == id => said += &text,
            Event::AsideEnded { id: i, error } if i == id => return (said, error),
            _ => {}
        }
    }
}

fn on_the_side(r: &Request) -> bool {
    r.system.contains("side question")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_side_question_is_answered_while_a_run_goes_on_and_is_not_kept() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| {
        if on_the_side(r) {
            assert!(r.tools.is_empty() && r.messages.len() == 1);
            let text = last_user(r);
            assert!(text.contains("port 8123") && text.contains("say hidden words"));
            assert!(text.ends_with("My side question: which port?"), "{text}");
            return Act::Say("8123.");
        }
        assert!(!format!("{:?}", r.messages).contains("which port"));
        match (last_user(r), results(r).len()) {
            ("use port 8123", 0) => Act::Call(vec![bash("say hidden words")]),
            ("wait", 0) => Act::Call(vec![bash("hang")]),
            _ => Act::Say("Done."),
        }
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let (state, last) = ui.turn(ROOT, "use port 8123").await;
    assert_eq!(state, DONE);
    ui.prompt(last.id, "wait").await;
    ui.until(|e| matches!(e, Event::ToolOutput { .. })).await;
    let steps = ui.tree.steps.len();
    ui.send(aside(1, last.id, "which port?")).await;
    assert_eq!(answer(&mut ui, 1).await, ("8123.".into(), None));
    // The run is still at work, and nothing was added.
    let over =
        |e: &Event| matches!(e, Event::RunChanged { run: 2, state, .. } if common::over(state));
    assert!(!ui.log.iter().any(over));
    ui.send(Command::Cancel { run: 2 }).await;
    ui.until(over).await;
    let kept = std::fs::read_to_string(dir.path().join("s/session.jsonl")).unwrap();
    assert!(!kept.contains("which port"));
    assert!(
        ui.tree.steps[steps..]
            .iter()
            .all(|s| s.kind == StepKind::Model)
    );

    // What it used counts, now and after a restart.
    let spent = |log: &[Event]| -> Vec<Usage> {
        let all = log.iter().filter_map(|e| match e {
            Event::AsideSpent { usage, .. } => Some(*usage),
            _ => None,
        });
        all.collect()
    };
    let one = Usage {
        input: 10,
        output: 1,
        cached: 0,
    };
    assert_eq!(spent(&ui.log), [one]);
    let in_steps: u64 = ui.tree.steps.iter().map(|s| s.usage.output).sum();
    ui.quit().await;
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    ui.send(Command::Action {
        at: ROOT,
        name: "cost".into(),
        args: String::new(),
    })
    .await;
    let e = ui.until(|e| matches!(e, Event::Notice { title, .. } if title == "Tokens"));
    let Event::Notice { text, .. } = e.await else {
        unreachable!()
    };
    assert_eq!(spent(&ui.log), [one]);
    assert!(
        text.contains(&format!("{:>10}  tokens received", in_steps + 1)),
        "{in_steps}: {text}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn side_questions_that_cannot_be_answered_say_why() {
    let dir = tempfile::tempdir().unwrap();
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match on_the_side(r) {
        true if last_user(r).ends_with("for ever") => Act::Hang,
        true if last_user(r).ends_with("break") => Act::Break("Half", "the server fell over"),
        true if last_user(r).ends_with("tools") => Act::Call(vec![bash("put a b")]),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, opts(dir.path())).await;
    let ask = async |ui: &mut Ui, id, at, text: &str| {
        ui.send(aside(id, at, text)).await;
        let (said, error) = answer(ui, id).await;
        (said, error.unwrap_or_default())
    };
    let (_, why) = ask(&mut ui, 1, ROOT, "what?").await;
    assert!(why.contains("no conversation"), "{why}");
    let (_, last) = ui.turn(ROOT, "hi there").await;
    let (_, why) = ask(&mut ui, 2, last.id, " ").await;
    assert!(why.contains("what you want to know"), "{why}");
    let (_, why) = ask(&mut ui, 3, 99, "what?").await;
    assert!(why.contains("no step 99"), "{why}");
    let (said, why) = ask(&mut ui, 4, last.id, "break").await;
    assert!(said == "Half" && why.contains("fell over"), "{said} {why}");
    // A call of a tool does nothing at all.
    let (_, why) = ask(&mut ui, 5, last.id, "tools").await;
    assert!(why.contains("empty answer"), "{why}");
    assert_eq!(files.open_layers(), 0);

    ui.send(aside(6, last.id, "for ever")).await;
    ui.until(|e| matches!(e, Event::AsideText { .. })).await;
    ui.send(Command::StopAside { id: 6 }).await;
    assert_eq!(answer(&mut ui, 6).await.1, Some("Stopped.".into()));
    assert_eq!(ui.tree.steps.len(), 3);
    let runs = ui.log.iter();
    let runs = runs.filter(|e| matches!(e, Event::RunStarted { .. } | Event::Error { .. }));
    assert_eq!(runs.count(), 1);
    // One that is still open does not hold up the end.
    ui.send(aside(7, last.id, "for ever")).await;
    ui.until(|e| matches!(e, Event::AsideText { id: 7, .. }))
        .await;
    let began = std::time::Instant::now();
    ui.quit().await;
    assert!(began.elapsed().as_secs() < 5);
}
