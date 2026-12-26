//! The commands beside prompts and races: passing words into a run, the user's own commands, summaries, checks and
//! searches, waiting, models, actions and repairs. One behaviour per test, through commands and events only.

use rw_accept_engine::*;
use rw_core::*;
use serde_json::json;
use std::sync::{Arc, Mutex};

fn bash(c: &str) -> Act {
    Act::Call("bash", json!({"command": c}))
}

/// Runs what the user types as a shell command, then stops.
fn typist() -> Model {
    Model::new(|s| match s.turn() {
        0 => vec![bash(s.said())],
        _ => vec![Act::text("ok")],
    })
}

fn view(r: &Rig, step: StepId) -> FileMap {
    match r.check.tree.layers(step).last() {
        Some(l) => r.files.committed_view(*l).unwrap(),
        None => r.files.base(),
    }
}

async fn solo(r: &mut Rig, c: Command) -> (RunId, RunState) {
    r.send(c).await;
    let started = |e: &Event, _: &Checker| matches!(e, Event::RunStarted { .. });
    let Event::RunStarted { run, .. } = r.until(started).await else {
        unreachable!()
    };
    let state = r.finish(run).await;
    (run, state)
}

const DONE: RunState = RunState::Done { passed: None };

#[tokio::test]
async fn a_steer_reaches_the_model_and_a_queued_message_waits_for_the_end() {
    let mut r = Rig::new(Model::new(|s| match (s.said(), s.turn()) {
        ("go", 0) => vec![bash("sleep 60")],
        ("go", _) => vec![Act::text("never")],
        _ => vec![Act::text(format!("heard: {}", s.said()))],
    }))
    .await;
    let run = r.start(ROOT, "go").await;
    let working = |e: &Event, _: &Checker| matches!(e, Event::ToolStarted { .. });
    r.until(working).await;
    let queue = |text: &str| Command::Queue {
        run,
        text: text.into(),
    };
    r.send(queue("after")).await;
    r.send(queue("and then")).await;
    let steer = Command::Steer {
        run,
        text: "meanwhile".into(),
    };
    r.send(steer).await;
    r.until(|_, c| c.idle() && c.runs.len() == 3).await;
    let said: Vec<_> = r
        .model
        .seen()
        .iter()
        .map(|s| s.said().to_string())
        .collect();
    // Two that wait at the same moment reach the model one after the other.
    assert_eq!(said, ["go", "meanwhile", "after", "and then"]);
    let last = r.check.tree.steps.last().unwrap().id;
    assert_eq!(
        r.check.tree.path(last).len(),
        r.check.tree.steps.len(),
        "one line"
    );
    assert_eq!(
        r.check.queued.len(),
        2 + 1,
        "what still waits is announced to the next run"
    );

    // For a run that is over they go on top of its end, and for none at all they come back.
    r.send(queue("late")).await;
    r.until(|_, c| c.idle() && c.runs.len() == 4).await;
    let lost = Command::Steer {
        run: 77,
        text: "to nobody".into(),
    };
    assert!(r.error(lost).await.contains("to nobody"));
    r.quit().await;
}

#[tokio::test]
async fn the_users_own_command_is_a_step_that_can_be_undone() {
    let mut r = Rig::new(typist()).await;
    let shell = |at, line: &str| Command::Shell {
        at,
        line: line.into(),
    };
    let (_, state) = solo(&mut r, shell(ROOT, "echo mine > mine.txt; cat mine.txt")).await;
    assert_eq!(state, DONE);
    let step = r.check.tree.steps.last().unwrap().clone();
    assert_eq!((step.kind, step.changes.len()), (StepKind::User, 1));
    assert!(view(&r, step.id).contains_key("mine.txt"));
    // The model knows, and a fork from before does not.
    r.ask(step.id, "cat mine.txt").await;
    let seen = r.model.seen();
    let first = serde_json::to_string(&seen[0].messages).unwrap();
    assert!(first.contains("echo mine > mine.txt"));
    r.ask(ROOT, "cat mine.txt").await;
    let results = r.model.seen().last().unwrap().results();
    assert!(!results[0].0, "{results:?}");

    r.send(shell(ROOT, "echo half > half.txt; hang")).await;
    let shown = |e: &Event, _: &Checker| matches!(e, Event::ToolStarted { .. });
    let Event::ToolStarted { run, .. } = r.until(shown).await else {
        unreachable!()
    };
    r.send(Command::Cancel { run }).await;
    assert_eq!(r.finish(run).await, RunState::Cancelled);
    assert!(r.error(shell(ROOT, "  ")).await.contains("empty"));
    assert!(r.error(shell(99, "echo")).await.contains("99"));
    r.quit().await;
}

#[tokio::test]
async fn a_summary_on_request_replaces_what_came_before_but_not_what_the_user_said() {
    let mut r = Rig::new(Model::new(|s| match (s.tools.is_empty(), s.turn()) {
        (true, _) => vec![Act::text("SHORT NOTE")],
        (_, 0) if s.said().starts_with("work") => vec![bash("flood 100")],
        _ => vec![Act::text("ok")],
    }))
    .await;
    let end = r.ask(ROOT, "work with TABS").await;
    let (run, state) = solo(&mut r, Command::Compact { at: end }).await;
    assert_eq!(state, DONE);
    assert_eq!(r.check.runs[&run].last, end, "it adds no step");
    let sent = |r: &Rig| serde_json::to_string(&r.model.seen().last().unwrap().messages).unwrap();
    r.ask(end, "next").await;
    let after = sent(&r);
    assert!(
        after.contains("SHORT NOTE")
            && after.contains("work with TABS")
            && !after.contains("line 5 of")
    );
    // The branch before it has everything as it was.
    r.ask(end - 1, "next").await;
    assert!(sent(&r).contains("line 5 of"));
    assert!(r.error(Command::Compact { at: 99 }).await.contains("99"));
    r.quit().await;
}

#[tokio::test]
async fn retry_now_ends_the_wait_of_that_run() {
    let mut r = Rig::new(Model::new(|_| vec![Act::Wait, Act::text("back")])).await;
    let run = r.start(ROOT, "go").await;
    r.until(|e, _| matches!(e, Event::Waiting { .. })).await;
    r.send(Command::RetryNow { run: run + 5 }).await;
    assert!(
        r.for_ms(80).await.is_empty(),
        "another run is none of its business"
    );
    r.send(Command::RetryNow { run }).await;
    assert_eq!(r.finish(run).await, DONE);
    // Nothing to hurry any more.
    r.send(Command::RetryNow { run }).await;
    assert!(r.for_ms(50).await.is_empty());
    r.quit().await;
}

#[tokio::test]
async fn checks_look_and_do_not_touch() {
    let mut r = Rig::new(typist()).await;
    let end = r.ask(ROOT, "echo x > b.txt").await;
    let steps = r.check.tree.steps.len();
    let check = |step, line: &str| Command::Check {
        step,
        line: line.into(),
    };
    let checked = |e: &Event, _: &Checker| matches!(e, Event::Checked { .. });
    for (step, line, want) in [
        (end, "test -f b.txt; echo junk > c.txt", true),
        (ROOT, "test -f b.txt", false),
        (end, "test -f c.txt", false),
    ] {
        r.send(check(step, line)).await;
        r.until(checked).await;
        assert_eq!(
            r.check.checked.last().unwrap(),
            &(step, line.to_string(), want)
        );
    }
    assert!(r.error(check(99, "true")).await.contains("99"));
    assert!(r.error(check(end, " ")).await.contains("empty"));
    assert_eq!(r.check.tree.steps.len(), steps);

    // After every step that changes files, until it is turned off.
    let auto = |line: Option<&str>| Command::AutoCheck {
        line: line.map(Into::into),
    };
    r.check.checked.clear();
    r.send(auto(Some("test -f b.txt"))).await;
    r.ask(end, "rm b.txt").await;
    r.until(|_, c| !c.checked.is_empty()).await;
    r.ask(end, "cat b.txt").await;
    r.send(auto(None)).await;
    r.ask(end, "echo y > y.txt").await;
    r.for_ms(80).await;
    let steps: Vec<_> = r.check.checked.iter().map(|c| (c.0 > end, c.2)).collect();
    assert_eq!(steps, [(true, false)]);
    r.quit().await;
}

#[tokio::test]
async fn bisect_finds_the_step_that_broke_it() {
    let mut r = Rig::new(typist()).await;
    let mut at = ROOT;
    let mut path = vec![];
    for n in 0..9 {
        let line = match n {
            6 => "rm a.txt".to_string(),
            n => format!("echo {n} > n.txt"),
        };
        at = r.ask(at, &line).await;
        path.push(at);
    }
    let bisect = |at, line: &str| Command::Bisect {
        at,
        line: line.into(),
    };
    assert_eq!(solo(&mut r, bisect(at, "test -f a.txt")).await.1, DONE);
    let found = r.check.bisects.pop().unwrap().unwrap();
    // The step with the command, which is the one before the last word of that run.
    assert_eq!(found, path[6] - 1);
    assert!(!view(&r, found).contains_key("a.txt") && view(&r, found - 1).contains_key("a.txt"));
    // One that passes, and one that never did.
    for line in ["true", "test -f never.txt"] {
        solo(&mut r, bisect(at, line)).await;
        assert_eq!(r.check.bisects.pop(), Some(None), "{line}");
    }
    r.quit().await;
}

struct Second(Mutex<Vec<(Option<String>, Option<String>)>>);

struct Named(Model, &'static str);

#[async_trait::async_trait]
impl Provider for Named {
    fn name(&self) -> String {
        self.1.into()
    }
    async fn reply(
        &self,
        req: Request,
        out: tokio::sync::mpsc::Sender<Delta>,
        cancel: CancellationToken,
    ) -> anyhow::Result<Reply> {
        self.0.reply(req, out, cancel).await
    }
}

impl rw_engine::Models for Second {
    fn connect(
        &self,
        model: Option<&str>,
        effort: Option<&str>,
    ) -> anyhow::Result<Arc<dyn Provider>> {
        anyhow::ensure!(model != Some("nope"), "no model nope");
        self.0
            .lock()
            .unwrap()
            .push((model.map(Into::into), effort.map(Into::into)));
        Ok(Arc::new(Named(
            Model::new(|_| vec![Act::text("I am the second")]),
            "second",
        )))
    }
}

#[tokio::test]
async fn another_model_answers_from_the_next_prompt_on() {
    let first = Model::new(|_| vec![Act::Sleep(80), Act::text("I am the first")]);
    let mut r = Rig::with(rig::base_files(), first, |o| {
        o.models = Some(Arc::new(Second(Mutex::default())));
    })
    .await;
    let run = r.start(ROOT, "who?").await;
    let set = |model: &str| Command::SetModel {
        model: Some(model.into()),
        effort: Some("high".into()),
    };
    r.send(set("second")).await;
    let changed = r
        .until(|e, _| matches!(e, Event::ModelChanged { .. }))
        .await;
    assert!(
        matches!(changed, Event::ModelChanged { model, effort } if model == "second" && effort.as_deref() == Some("high"))
    );
    assert_eq!(r.finish(run).await, DONE);
    let said = |r: &Rig, step: StepId| {
        serde_json::to_string(&r.check.tree.get(step).unwrap().messages).unwrap()
    };
    let end = r.check.runs[&run].last;
    assert!(
        said(&r, end).contains("the first"),
        "a run keeps the model it began with"
    );
    assert!(r.error(set("nope")).await.contains("nope"));
    let end = r.ask(end, "and now?").await;
    assert!(said(&r, end).contains("the second"));
    r.quit().await;
}

#[tokio::test]
async fn every_listed_action_is_answered() {
    let files = rig::base_files();
    let model = Model::new(|s| match s.tools.is_empty() {
        true => vec![Act::text("note")],
        false => vec![Act::text("a reply")],
    });
    let mut r = Rig::with(files, model, |o| o.interactive = true).await;
    let listed = r.until(|e, _| matches!(e, Event::Actions { .. })).await;
    let Event::Actions { list } = listed else {
        unreachable!()
    };
    assert!(list.len() > 8 && list.iter().all(|a| !a.about.is_empty()));
    let end = r.ask(ROOT, "hello").await;
    for action in list {
        for args in ["", "something"] {
            let (replies, runs) = (r.check.replies, r.check.runs.len());
            r.send(Command::Action {
                at: end,
                name: action.name.clone(),
                args: args.into(),
            })
            .await;
            // A notice, an error, or a run that comes to its end.
            r.until(|_, c| c.idle() && (c.replies > replies || c.runs.len() > runs))
                .await;
        }
    }
    r.quit().await;
}

struct Broken(Mutex<Vec<String>>);

#[async_trait::async_trait]
impl rw_engine::Repair for Broken {
    async fn interrupted(&self) -> anyhow::Result<Vec<(String, u32)>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|id| (id.clone(), 3))
            .collect())
    }
    async fn restore(&self, id: &str) -> anyhow::Result<()> {
        self.0.lock().unwrap().retain(|i| i != id);
        Ok(())
    }
}

#[tokio::test]
async fn an_apply_that_was_cut_off_comes_first() {
    let repair = Arc::new(Broken(Mutex::new(vec!["old".into()])));
    let mut r = Rig::with(rig::base_files(), typist(), |o| {
        o.repair = Some(repair.clone())
    })
    .await;
    r.until(|e, _| matches!(e, Event::Interrupted { id, files: 3 } if id == "old"))
        .await;
    let end = r.ask(ROOT, "echo x > x.txt").await;
    assert!(r.error(Command::Apply { step: end }).await.contains("old"));
    let restore = |id: &str| Command::Restore { id: id.into() };
    assert!(r.error(restore("other")).await.contains("other"));
    r.send(restore("old")).await;
    r.until(|e, _| matches!(e, Event::Unapplied { .. })).await;
    r.send(Command::Apply { step: end }).await;
    r.until(|e, _| matches!(e, Event::Applied { .. })).await;
    assert!(repair.0.lock().unwrap().is_empty());
    r.quit().await;
}

#[tokio::test]
async fn pictures_stay_with_what_they_belong_to() {
    let files = MemFiles::new(&[
        ("a.txt", "one\n"),
        ("doc.pdf", "%PDF-1.4 but nothing in it"),
    ]);
    let model = Model::new(|s| match s.turn() {
        0 => vec![
            Act::Call("read", json!({"path": "doc.pdf"})),
            bash("echo x > x.txt"),
        ],
        _ => vec![Act::text("seen")],
    });
    let mut r = Rig::with(files, model, |_| {}).await;
    let end = r.ask(ROOT, "read @doc.pdf").await;
    // Forks and every later request stay valid, which the checker and the model watch.
    for at in r.check.tree.path(end) {
        r.ask(at, "again").await;
    }
    let kinds: Vec<_> = r.check.tree.steps[1..3]
        .iter()
        .map(|s| s.messages.last().cloned())
        .collect();
    assert!(
        kinds
            .iter()
            .all(|m| matches!(m, Some(Message::Files { files }) if files.len() == 1)),
        "{kinds:?}"
    );
    r.quit().await;
}
