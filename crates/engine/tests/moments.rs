//! Hooks at the moments of a session, and skills and commands that have lines for the shell or name tools they may use.

mod common;

use async_trait::async_trait;
use common::*;
use rw_core::*;
use rw_engine::{Approval, ExtraTools};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

const DONE: RunState = RunState::Done { passed: None };

/// Lines of `log` in the home, where the hooks of these tests write.
fn log(home: &Home) -> Vec<String> {
    let text = std::fs::read_to_string(home.dir.path().join("log")).unwrap_or_default();
    text.lines().map(String::from).collect()
}

/// A command that writes these fields of its input there, and then does `then`.
fn note(home: &Home, fields: &str, then: &str) -> String {
    let log = home.dir.path().join("log");
    let pick =
        "import json, sys; j = json.load(sys.stdin); print(*[j.get(k) for k in sys.argv[1:]])";
    format!(
        "python3 -c '{pick}' {fields} >> '{}'; {then}",
        log.display()
    )
}

async fn wait_for(home: &Home, lines: usize) -> Vec<String> {
    for _ in 0..200 {
        if log(home).len() >= lines {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    log(home)
}

fn prompts(ui: &Ui) -> Vec<String> {
    let users = ui.tree.steps.iter().filter(|s| s.kind == StepKind::User);
    let text = |s: &Step| match &s.messages[0] {
        Message::User { text } => text.clone(),
        m => panic!("{m:?}"),
    };
    users.map(text).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_starts_and_ends_once() {
    let home = Home::new(&[]);
    let start = note(&home, "hook_event_name source", "echo BRANCH main");
    let end = note(&home, "hook_event_name reason", "");
    home.write(
        "config/hooks.json",
        &hooks(&[
            ("SessionStart", "", &start),
            ("SessionStart", "clear", "echo NEVER"),
            ("SessionEnd", "", &end),
        ]),
    );
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("Done."));
    let mut ui = Ui::start(&files, &model, home.opts()).await;
    // Trusted ones do not wait for a prompt.
    assert_eq!(wait_for(&home, 1).await, ["SessionStart startup"]);
    for at in [ROOT, ROOT] {
        assert_eq!(ui.turn(at, "hi").await.0, DONE, "{}", ui.errors());
    }
    ui.quit().await;
    assert_eq!(
        log(&home),
        ["SessionStart startup", "SessionEnd prompt_input_exit"]
    );
    // Every line of work hears what it said.
    {
        let seen = model.seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        let hears = |s: &(String, _)| s.0.contains("BRANCH main") && !s.0.contains("NEVER");
        assert!(seen.iter().all(hears));
    }
    let ui = Ui::start(&files, &model, home.opts()).await;
    assert_eq!(wait_for(&home, 3).await[2], "SessionStart resume");
    drop(ui.tx);
    assert_eq!(wait_for(&home, 4).await[3], "SessionEnd other");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projects_start_waits_for_the_first_prompt_and_a_yes() {
    let home = Home::new(&[]);
    let start = note(
        &home,
        "source",
        "echo '{\"continue\": false, \"stopReason\": \"no work today\"}'",
    );
    let end = note(&home, "reason", "");
    home.write(
        "project/.rewind/hooks.json",
        &hooks(&[("SessionStart", "", &start), ("SessionEnd", "", &end)]),
    );
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("Done."));
    Ui::start(&files, &model, home.opts()).await.quit().await;
    assert_eq!(
        log(&home),
        [""; 0],
        "nobody was asked, and what never began does not end"
    );

    let mut ui = Ui::start(&files, &model, home.opts()).await;
    ui.prompt(ROOT, "hi").await;
    for title in [
        "Run a hook when a session ends?",
        "Run a hook when a session starts?",
    ] {
        let e = ui.until(|e| matches!(e, Event::Ask { .. })).await;
        let Event::Ask { id, question, .. } = e else {
            unreachable!()
        };
        assert!(
            [
                "Run a hook when a session ends?",
                "Run a hook when a session starts?"
            ]
            .contains(&&*question),
            "{title}"
        );
        ui.send(Command::Answer { id, yes: true }).await;
    }
    assert_eq!(ui.ended().await, RunState::Failed);
    assert!(ui.errors().contains("no work today"), "{}", ui.errors());
    // It ends one run, not all.
    assert_eq!(ui.turn(ROOT, "hi").await.0, DONE);
    ui.quit().await;
    assert_eq!(log(&home), ["startup", "prompt_input_exit"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_hear_that_the_user_is_needed() {
    let home = Home::new(&[]);
    let tell = note(
        &home,
        "notification_type message",
        "echo ignored >&2; exit 2",
    );
    home.write("config/hooks.json", &hooks(&[("Notification", "", &tell)]));
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match results(r).is_empty() && last_user(r) == "go" {
        true => Act::Call(vec![("bash", json!({"command": "say x", "network": true}))]),
        false => Act::Say("Done."),
    });
    let mut o = home.opts();
    (o.notify_after, o.idle_after) = (Duration::from_millis(300), Duration::from_millis(900));
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert_eq!(
        wait_for(&home, 1).await,
        ["permission_prompt Allow network access for this command?"]
    );
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(
        wait_for(&home, 2).await[1],
        "idle_prompt The agent is done and waits for you"
    );
    // An answer in time, and a prompt in time: nobody has to be told.
    ui.prompt(ROOT, "go").await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
    ui.send(Command::Action {
        at: ROOT,
        name: "cost".into(),
        args: String::new(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(log(&home).len(), 2);
    let notices = ui
        .log
        .iter()
        .filter(|e| matches!(e, Event::Notice { title, .. } if title == "Hook"));
    assert_eq!(notices.count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_helper_is_sent_back_to_its_work() {
    let home = Home::new(&[]);
    let stop = note(
        &home,
        "agent_type agent_id stop_hook_active last_assistant_message",
        "tail -n1 \"$LOG\" | grep -q False && { echo name the file >&2; exit 2; }; exit 0",
    );
    let stop = format!("LOG='{}'; {stop}", home.dir.path().join("log").display());
    home.write(
        "config/hooks.json",
        &hooks(&[("SubagentStop", "Explore", &stop), ("Stop", "", "exit 0")]),
    );
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match last_user(r) {
        "go" if results(r).is_empty() => {
            Act::Call(vec![("task", json!({"title": "t", "prompt": "look"}))])
        }
        "look" => Act::Say("Found it."),
        t if t.contains("name the file") => Act::Say("It is a.rs."),
        _ => Act::Say("Done."),
    });
    let mut ui = Ui::start(&files, &model, home.opts()).await;
    ui.prompt(ROOT, "go").await;
    ui.until(|e| matches!(e, Event::RunChanged { run: 1, state, .. } if over(state)))
        .await;
    assert_eq!(
        log(&home),
        ["Explore 2 False Found it.", "Explore 2 True It is a.rs."]
    );
    let main = ui
        .tree
        .steps
        .iter()
        .find(|s| s.run == 1 && s.kind == StepKind::Model);
    assert_eq!(outputs(main.unwrap()), [(true, "It is a.rs.".to_string())]);
}

/// A model that writes files of 3000 bytes until ten are done, and says what it was told to cover in summaries.
fn writer() -> Arc<FakeModel> {
    let n = std::sync::atomic::AtomicUsize::new(0);
    FakeModel::new(move |r| {
        if r.system.contains("handover notes") {
            return Act::Say("SUMMARY of the work.");
        }
        match n.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
            n if n % 11 == 10 => Act::Say("Done."),
            n => Act::Call(vec![write(&format!("f{n}"), &"w".repeat(3000))]),
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn hooks_have_a_say_in_summaries() {
    let home = Home::new(&[]);
    let config = |then: &str| {
        let line = note(&home, "trigger custom_instructions", then);
        home.write("config/hooks.json", &hooks(&[("PreCompact", "", &line)]));
    };
    config("echo KEEP THE PORT");
    let files = FakeFiles::new(&[]);
    let model = writer();
    let mut o = home.opts();
    o.context_tokens = 12_000;
    let mut ui = Ui::start(&files, &model, o).await;
    let compacted = |ui: &Ui| {
        ui.log
            .iter()
            .filter(|e| matches!(e, Event::Compacted { .. }))
            .count()
    };
    let (state, end) = ui.turn(ROOT, "go").await;
    assert_eq!(state, DONE, "{}", ui.errors());
    assert!(compacted(&ui) >= 1);
    assert_eq!(log(&home), vec!["auto None"; compacted(&ui)]);
    let covered = |model: &FakeModel| {
        let seen = model.seen.lock().unwrap();
        let notes = seen.iter().filter(|s| s.0.contains("handover notes"));
        notes
            .map(|s| s.0.contains("KEEP THE PORT"))
            .collect::<Vec<_>>()
    };
    assert!(covered(&model).iter().all(|c| *c));

    // By hand, with a wish.
    let compact = |args: &str| Command::Action {
        at: end.id,
        name: "compact".into(),
        args: args.into(),
    };
    ui.send(compact("the names")).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert_eq!(log(&home).last().unwrap(), "manual the names");
    assert_eq!(covered(&model).last(), Some(&true));

    // A refusal: by hand it is an error, and by itself the older steps stay as they are.
    config("echo not now >&2; exit 2");
    let before = (covered(&model).len(), compacted(&ui), log(&home).len());
    ui.send(compact("")).await;
    assert_eq!(ui.ended().await, RunState::Failed);
    assert!(
        ui.errors().contains("A hook stopped the summary: not now"),
        "{}",
        ui.errors()
    );
    assert_eq!(log(&home).last().unwrap(), "manual None");
    assert_eq!(ui.turn(ROOT, "again").await.0, DONE, "{}", ui.errors());
    assert_eq!(
        (covered(&model).len(), compacted(&ui)),
        (before.0, before.1)
    );
    // Asked once in a run.
    assert_eq!(log(&home).len(), before.2 + 2);
    let told = ui
        .log
        .iter()
        .filter(|e| matches!(e, Event::Notice { text, .. } if text.contains("not now")));
    assert_eq!(told.count(), 1);
}

const LOOK: &str = "---\ndescription: d\n---\nOn !`say main $1` with !`false`.";

#[tokio::test(flavor = "multi_thread")]
async fn lines_of_a_projects_command_run_after_a_yes() {
    let home = Home::new(&[("project/.rewind/commands/look.md", LOOK)]);
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|_| Act::Say("Done."));
    let look = || Command::Action {
        at: ROOT,
        name: "look".into(),
        args: "it".into(),
    };
    // Without anyone to ask the model is told to run them.
    let mut o = home.opts();
    o.interactive = false;
    let mut ui = Ui::start(&files, &model, o).await;
    ui.send(look()).await;
    assert_eq!(ui.ended().await, DONE);
    let plain = "On (run `say main it` and use its output) with (run `false` and use its output).";
    assert_eq!(prompts(&ui), [plain]);
    ui.quit().await;

    let mut ui = Ui::start(&files, &model, home.opts()).await;
    ui.send(look()).await;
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
        question,
        "Let the command `look` run these lines whenever it is used?"
    );
    assert!(
        detail.starts_with("$ say main $1\n$ false\nfrom .rewind/commands/look.md"),
        "{detail}"
    );
    // Nothing is in the conversation yet.
    assert_eq!(prompts(&ui).len(), 1);
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE, "{}", ui.errors());
    assert_eq!(prompts(&ui)[1], "On main it with failed\n[exit code 1].");
    let step = ui
        .tree
        .steps
        .iter()
        .rfind(|s| s.kind == StepKind::User)
        .unwrap();
    assert_eq!((step.title.as_str(), step.parent), ("/look it", Some(ROOT)));
    // The answer is kept until the lines are others, and a no leaves it to the model.
    ui.send(look()).await;
    assert_eq!(ui.ended().await, DONE);
    home.write(
        "project/.rewind/commands/look.md",
        &LOOK.replace("main", "other"),
    );
    ui.send(look()).await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, DONE);
    assert_eq!(prompts(&ui)[3], plain.replace("main", "other"));
    // Cancelled while it is asked: nothing was said.
    home.write(
        "project/.rewind/commands/look.md",
        &LOOK.replace("main", "third"),
    );
    ui.send(look()).await;
    let Event::Ask { run, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Cancel { run }).await;
    assert_eq!(ui.ended().await, RunState::Cancelled);
    assert_eq!(prompts(&ui).len(), 4);
    assert_eq!(files.open_layers(), 0);
}

struct Net;

#[async_trait]
impl ExtraTools for Net {
    fn specs(&self) -> Vec<ToolSpec> {
        ["mcp__net__get", "mcp__net__put"]
            .map(|name| ToolSpec {
                name: name.into(),
                description: "Extra.".into(),
                schema: json!({"type": "object"}),
            })
            .into()
    }
    async fn call(
        &self,
        tool: &str,
        _: &Value,
        _: CancellationToken,
    ) -> anyhow::Result<(String, bool)> {
        Ok((format!("{tool} ran"), true))
    }
    fn approval(&self, _: &str) -> Option<Approval> {
        Some(Approval {
            key: "net".into(),
            question: "Use the server net?".into(),
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_uses_what_it_names_for_one_turn() {
    // The user's own Rewind file, so nobody is asked about the skill itself.
    let skill = "---\ndescription: d\nallowed-tools: Read mcp__net__get\n---\nNow: !`say $1 fresh`";
    let home = Home::new(&[("config/skills/get/SKILL.md", skill)]);
    let files = FakeFiles::new(&[]);
    let model = FakeModel::new(|r| match (last_user(r), results(r).len()) {
        ("go", 0) => Act::Call(vec![
            ("skill", json!({"name": "get", "args": "x"})),
            ("mcp__net__get", json!({})),
            ("mcp__net__put", json!({})),
        ]),
        ("get", 0) => Act::Call(vec![("mcp__net__get", json!({}))]),
        _ => Act::Say("Done."),
    });
    let mut o = home.opts();
    o.extra_tools = Some(Arc::new(Net));
    let mut ui = Ui::start(&files, &model, o).await;
    ui.prompt(ROOT, "go").await;
    // Only for the one it does not name.
    let Event::Ask { id, detail, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    assert!(detail.starts_with("mcp__net__put"), "{detail}");
    ui.send(Command::Answer { id, yes: false }).await;
    assert_eq!(ui.ended().await, DONE);
    let out = outputs(&ui.tree.steps[2]);
    assert_eq!(
        out[0],
        (true, "Now: x fresh".to_string()),
        "with what it printed"
    );
    assert_eq!(
        (&out[1], out[2].0),
        (&(true, "mcp__net__get ran".to_string()), false)
    );
    // With the next prompt the user is asked again.
    ui.prompt(ROOT, "get").await;
    let Event::Ask { id, .. } = ui.until(|e| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    ui.send(Command::Answer { id, yes: true }).await;
    assert_eq!(ui.ended().await, DONE);
}
