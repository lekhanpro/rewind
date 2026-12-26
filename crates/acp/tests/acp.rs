//! Whole sessions of a strict client with the real engine and layers. Only the model is made up.

mod common;

use common::client::{Client, all, diffs, text};
use common::host::TestHost;
use rw_llm::scripted::Pace;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct World {
    dir: TempDir,
    project: PathBuf,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().canonicalize().unwrap().join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(project.join("b.txt"), "bee\n").unwrap();
        Self { dir, project }
    }
    fn host(&self) -> TestHost {
        TestHost::new(self.dir.path(), Pace::Instant)
    }
    async fn client(&self) -> Client {
        Client::new(self.host(), all()).await
    }
    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.project.join(path)).unwrap()
    }
    fn path(&self, path: &str) -> String {
        self.project.join(path).to_str().unwrap().into()
    }
}

fn turns(turns: Value) -> String {
    format!("do {turns}")
}

fn edit(path: &str, old: &str, new: &str) -> Value {
    json!(["edit", {"path": path, "old": old, "new": new}])
}

fn option<'a>(holder: &'a Value, id: &str) -> &'a Value {
    holder["configOptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["id"] == id)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_edit_is_shown_and_applied_when_the_user_agrees() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    c.choices.push_back("apply");
    let work = turns(json!([
        {"think": "Hm. ", "say": "I will change it.", "call": [["read", {"path": "a.txt"}], edit("a.txt", "two", "2")]},
        {"say": "All done."},
    ]));
    assert_eq!(c.prompt(&s, &work).await, "end_turn");

    assert_eq!(c.text_of("agent_thought_chunk"), "Hm. ");
    let said = c.said();
    assert!(
        said.starts_with("I will change it.") && said.contains("All done."),
        "{said}"
    );
    let ids: Vec<_> = c
        .of("agent_message_chunk")
        .iter()
        .map(|u| u["messageId"].clone())
        .collect();
    assert_ne!(
        ids.first(),
        ids.last(),
        "each reply is a message of its own"
    );

    let read = c.tool("Read a.txt");
    assert_eq!(
        (&read["kind"], &read["status"]),
        (&json!("read"), &json!("completed"))
    );
    assert!(text(read).contains("two"));
    let change = c.tool("Edit a.txt");
    let want = (
        "a.txt".to_string(),
        Some("one\ntwo\nthree\n".to_string()),
        "one\n2\nthree\n".to_string(),
    );
    assert_eq!(diffs(change, &w.project), std::slice::from_ref(&want));
    assert_eq!(
        change["locations"],
        json!([{"path": w.path("a.txt"), "line": 2}])
    );

    let card = c.tool("Applied 1 file to your folder");
    assert_eq!(
        (&card["kind"], &card["status"]),
        (&json!("edit"), &json!("completed"))
    );
    assert_eq!(diffs(card, &w.project), [want]);
    assert!(text(card).contains("`/undo`"));
    assert_eq!(
        c.questions[0]["toolCall"]["title"],
        "Apply 1 file to your folder"
    );
    assert_eq!(w.read("a.txt"), "one\n2\nthree\n");
    let title = c.of("session_info_update");
    assert!(title[0]["title"].is_string() && title.last().unwrap()["updatedAt"].is_string());

    assert_eq!(c.prompt(&s, "/undo").await, "end_turn");
    assert!(
        c.said().contains("1 file in your folder is as before"),
        "{}",
        c.said()
    );
    assert_eq!(w.read("a.txt"), "one\ntwo\nthree\n");
    c.prompt(&s, "/undo").await;
    assert!(c.said().contains("nothing to put back"));
    assert_eq!(c.prompt(&s, "/apply").await, "end_turn");
    assert_eq!(w.read("a.txt"), "one\n2\nthree\n");
    c.prompt(&s, "/apply").await;
    assert!(c.said().contains("nothing to apply"), "{}", c.said());
    assert_eq!(c.questions.len(), 1, "/apply does not ask again");
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_applied_without_a_clear_yes() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    for (n, choice) in ["no", "cancel"].into_iter().enumerate() {
        c.choices.push_back(choice);
        let work = turns(
            json!([{"call": [["write", {"path": format!("new{n}"), "content": "x\n"}]]}, {"say": "ok"}]),
        );
        assert_eq!(c.prompt(&s, &work).await, "end_turn");
        let card = c.tool("Not applied");
        assert!(
            card["status"] == "failed" && card["title"].as_str().unwrap().contains("/apply"),
            "{card:#}"
        );
        assert!(!w.project.join("new0").exists() && !w.project.join("new1").exists());
    }
    // A turn that changes nothing does not ask, although changes are waiting.
    assert_eq!(c.prompt(&s, "How are you?").await, "end_turn");
    assert_eq!(c.questions.len(), 2);
    c.prompt(&s, "/changes").await;
    let card = c.tool("2 files not in your folder yet");
    assert_eq!(
        diffs(card, &w.project)[0],
        ("new0".into(), None, "x\n".into())
    );
    assert!(!w.project.join("new0").exists());
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn applying_after_every_turn_is_a_choice() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let work =
        |n: u32| turns(json!([{"call": [["write", {"path": "n", "content": format!("{n}\n")}]]}]));

    // From the question.
    c.choices.push_back("always");
    c.prompt(&s, &work(1)).await;
    let options = c
        .of("config_option_update")
        .last()
        .copied()
        .cloned()
        .unwrap();
    assert_eq!(option(&options, "apply")["currentValue"], "always");
    c.prompt(&s, &work(2)).await;
    assert_eq!((w.read("n").as_str(), c.questions.len()), ("2\n", 1));

    // What the user changes while the agent works on the same line is never written over.
    let slow = turns(json!([
        {"call": [["write", {"path": "n", "content": "3\n"}], ["write", {"path": "other", "content": "o\n"}]]},
        {"call": [["bash", {"command": "sleep 1"}]]},
    ]));
    let ask = json!({"sessionId": s, "prompt": [{"type": "text", "text": slow}]});
    let id = c.ask("session/prompt", ask).await;
    c.until(|c| {
        c.tools
            .values()
            .any(|t| t["title"].as_str().unwrap().starts_with("sleep 1"))
    })
    .await;
    std::fs::write(w.project.join("n"), "mine\n").unwrap();
    c.answer(id).await.unwrap();
    let card = c.tool("because of your own changes");
    assert!(
        card["status"] == "failed" && text(card).contains("changed the same lines of these: `n`"),
        "{card:#}"
    );
    assert_eq!(w.read("n"), "mine\n");
    // The others do not have to wait for that, and can be put back.
    c.prompt(&s, "/apply-only").await;
    assert!(
        c.said().contains("1 file is in your folder now"),
        "{}",
        c.said()
    );
    assert_eq!(
        (w.read("n").as_str(), w.read("other").as_str()),
        ("mine\n", "o\n")
    );
    c.prompt(&s, "/undo").await;
    assert!(!w.project.join("other").exists());
    c.prompt(&s, "/apply-only nowhere").await;
    assert!(
        c.said().contains("nowhere has no changes to copy"),
        "{}",
        c.said()
    );
    std::fs::write(w.project.join("n"), "2\n").unwrap();

    // What runs by itself needs a look.
    c.choices.push_back("no");
    let risky =
        turns(json!([{"call": [["write", {"path": ".vscode/tasks.json", "content": "{}"}]]}]));
    c.prompt(&s, &risky).await;
    assert!(text(&c.questions[1]["toolCall"]).contains("Look at these first"));
    assert!(!w.project.join(".vscode").exists());

    // By the setting.
    let set = |v: &str| json!({"sessionId": s, "configId": "apply", "value": v});
    let r = c
        .call("session/set_config_option", set("manual"))
        .await
        .unwrap();
    assert_eq!(option(&r, "apply")["currentValue"], "manual");
    c.prompt(&s, &work(4)).await;
    assert!(
        c.said().contains("not in your folder yet. `/changes`"),
        "{}",
        c.said()
    );
    assert_eq!((w.read("n").as_str(), c.questions.len()), ("2\n", 2));
    assert_eq!(
        c.call("session/set_config_option", set("sometimes"))
            .await
            .unwrap_err()["code"],
        -32602
    );
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unsaved_text_is_read_and_never_lost() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let a = w.path("a.txt");
    c.buffers
        .insert(a.clone(), "one\ntwo\nthree\nfour, not saved\n".into());
    c.choices.push_back("apply");
    let work = turns(
        json!([{"call": [["read", {"path": "a.txt"}]]}, {"call": [edit("a.txt", "two", "2")]}]),
    );
    c.prompt(&s, &work).await;
    assert!(text(c.tool("Read a.txt")).contains("four, not saved"));
    assert_eq!(
        c.of("notice")[0]["title"],
        "a.txt has changes that are not saved"
    );
    let both = "one\n2\nthree\nfour, not saved\n";
    assert_eq!(diffs(c.tool("Edit a.txt"), &w.project)[0].2, both);
    assert_eq!(w.read("a.txt"), both);
    assert_eq!(
        c.writes,
        [(a.clone(), both.to_string())],
        "the editor gets the new text, too"
    );

    // Typed after the agent has read the file.
    c.choices.push_back("wait");
    let work = turns(
        json!([{"call": [edit("a.txt", "2", "zwei"), ["bash", {"command": "echo x >> b.txt"}]]}]),
    );
    let id = c
        .ask(
            "session/prompt",
            json!({"sessionId": s, "prompt": [{"type": "text", "text": work}]}),
        )
        .await;
    c.until(|c| c.questions.len() == 2).await;
    c.buffers
        .insert(a.clone(), "one\n2\nthree\nmuch more\n".into());
    // A new prompt while the question is open stands for "not now".
    c.choices.clear();
    assert_eq!(c.prompt(&s, "/apply").await, "end_turn");
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "end_turn");
    assert_eq!(c.taken_back.len(), 1);
    let card = c.tool("because of your own changes");
    assert!(
        text(card).contains("not saved and that the agent has not read"),
        "{card:#}"
    );
    assert_eq!(
        (w.read("a.txt").as_str(), w.read("b.txt").as_str()),
        (both, "bee\n")
    );

    // Without it everything goes through.
    c.buffers.clear();
    c.prompt(&s, "/apply").await;
    assert_eq!(
        (w.read("a.txt"), w.read("b.txt")),
        (both.replace('2', "zwei"), "bee\nx\n".into())
    );

    // Saving a file that the agent is changing counts as a change of the user.
    c.buffers.insert(a.clone(), "mine\n".into());
    c.choices.push_back("no");
    c.prompt(
        &s,
        &turns(json!([{"call": [edit("a.txt", "mine", "ours")]}])),
    )
    .await;
    c.buffers.clear();
    std::fs::write(&a, "mine\n").unwrap();
    c.prompt(&s, "/apply").await;
    assert!(text(c.tool("because of your own changes")).contains("changed the same lines"));
    assert_eq!(w.read("a.txt"), "mine\n");
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_client_gets_only_what_it_knows() {
    let w = World::new();
    let mut c = Client::new(w.host(), json!({})).await;
    let s = c.open(&w.project).await;
    c.buffers.insert(w.path("a.txt"), "other".into());
    c.choices.push_back("no");
    let items = json!({"items": [{"text": "first", "state": "done"}, {"text": "second", "state": "active"}]});
    let work = turns(
        json!([{"call": [["todo", items], ["read", {"path": "a.txt"}], ["write", {"path": "c", "content": "c"}]]}]),
    );
    c.prompt(&s, &work).await;
    assert!(c.reads.is_empty() && !text(c.tool("Read a.txt")).contains("other"));
    let plan = c.of("plan")[0];
    assert_eq!(
        plan["entries"][1],
        json!({"content": "second", "priority": "medium", "status": "in_progress"})
    );
    assert!(c.tools.values().all(|t| t["name"] != "todo"));
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_show_their_output_and_what_they_changed() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    c.choices.push_back("no");
    let line = "printf '\\033[31mred\\033[0m\\n'; sed -i s/two/2/ a.txt; rm b.txt; sleep 0.4; echo end; exit 3";
    let work = turns(json!([{"call": [["bash", {"command": line}], edit("a.txt", "three", "3")]}]));
    c.prompt(&s, &work).await;
    let tool = c.tool("printf");
    assert_eq!(
        (&tool["kind"], &tool["name"]),
        (&json!("execute"), &json!("bash"))
    );
    let shown = text(tool);
    assert!(
        shown.contains(line) && shown.contains("\nred\nend") && !shown.contains('\x1b'),
        "{shown}"
    );
    // The edit has shown its own file, so only the other one is left for the command.
    assert_eq!(
        diffs(tool, &w.project),
        [("b.txt".into(), Some("bee\n".into()), String::new())]
    );
    let live = c
        .of("tool_call_update")
        .into_iter()
        .filter(|u| u["status"].is_null() && text(u).contains("red"));
    assert!(live.count() >= 1, "output is shown while the command runs");
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn network_access_is_asked_for() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let work = turns(json!([{"call": [["bash", {"command": "echo hi", "network": true}]]}]));
    for (choice, status) in [("yes", "completed"), ("no", "failed"), ("cancel", "failed")] {
        c.choices.push_back(choice);
        assert_eq!(c.prompt(&s, &work).await, "end_turn");
        let tool = c.tool("echo hi");
        assert_eq!(tool["status"], status);
        let asked = &c.questions.last().unwrap()["toolCall"];
        assert_eq!(
            asked["toolCallId"], tool["toolCallId"],
            "the question belongs to the call"
        );
        assert!(text(asked).contains("network access"));
    }
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_can_be_cancelled_at_any_point() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let start =
        |text: Value| json!({"sessionId": s, "prompt": [{"type": "text", "text": turns(text)}]});
    let cancel = json!({"sessionId": s});

    // In a command. What came before stays, and the user is told so.
    let work = json!([{"call": [["write", {"path": "kept", "content": "x"}]]}, {"call": [["bash", {"command": "sleep 60"}]]}]);
    let id = c.ask("session/prompt", start(work)).await;
    c.until(|c| c.tools.values().any(|t| t["title"] == "sleep 60"))
        .await;
    c.note("session/cancel", cancel.clone()).await;
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "cancelled");
    assert_eq!(c.tool("sleep 60")["status"], "failed");
    assert!(c.said().contains("not in your folder"), "{}", c.said());

    // While a question is open.
    c.choices.push_back("wait");
    let id = c
        .ask(
            "session/prompt",
            start(json!([{"call": [["bash", {"command": "ls", "network": true}]]}])),
        )
        .await;
    c.until(|c| c.questions.len() == 1).await;
    c.note("session/cancel", cancel.clone()).await;
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "cancelled");

    // While it asks whether to apply, by the request itself.
    c.choices.push_back("wait");
    let id = c
        .ask(
            "session/prompt",
            start(json!([{"call": [["write", {"path": "x", "content": "x"}]]}])),
        )
        .await;
    c.until(|c| c.questions.len() == 2).await;
    c.note("$/cancel_request", json!({"requestId": id})).await;
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "cancelled");

    // Together with one that waits, right after they were sent.
    let one = c
        .ask(
            "session/prompt",
            start(json!([{"call": [["bash", {"command": "sleep 60"}]]}])),
        )
        .await;
    let two = c
        .ask("session/prompt", start(json!([{"say": "never"}])))
        .await;
    c.note("session/cancel", cancel.clone()).await;
    for id in [one, two] {
        assert_eq!(c.answer(id).await.unwrap()["stopReason"], "cancelled");
    }

    // Without anything to cancel. Then everything still works.
    c.note("session/cancel", cancel).await;
    assert_eq!(c.prompt(&s, "Hello").await, "end_turn");
    assert!(c.said().contains("You said: Hello"));
    assert!(!w.project.join("kept").exists());
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn prompts_wait_for_each_other() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let ask = |text: String| json!({"sessionId": s, "prompt": [{"type": "text", "text": text}]});
    let one = c
        .ask(
            "session/prompt",
            ask(turns(
                json!([{"call": [["bash", {"command": "sleep 0.3"}]]}, {"say": "first"}]),
            )),
        )
        .await;
    let two = c.ask("session/prompt", ask("second".into())).await;
    assert_eq!(c.answer(one).await.unwrap()["stopReason"], "end_turn");
    assert!(c.said().contains("first") && !c.said().contains("second"));
    assert_eq!(c.answer(two).await.unwrap()["stopReason"], "end_turn");
    assert!(c.said().contains("You said: second"));
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn errors_and_limits_end_the_turn_in_words() {
    let w = World::new();
    let mut c = Client::new(w.host().max_turns(2), all()).await;
    let s = c.open(&w.project).await;
    let e = c
        .try_prompt(
            &s,
            &turns(json!([{"say": "Well", "fail": "The key is not valid."}])),
        )
        .await
        .unwrap_err();
    assert!(e.contains("The key is not valid."), "{e}");
    let again = turns(json!([{"call": [["ls", {}]]}, {"call": [["ls", {}]]}, {"say": "x"}]));
    assert_eq!(c.prompt(&s, &again).await, "max_turn_requests");
    assert!(c.said().contains("Stopped after 2 turns"));
    assert_eq!(c.prompt(&s, "And now?").await, "end_turn");
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_can_be_loaded_with_everything_in_it() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    c.choices.push_back("apply");
    let todo = json!({"items": [{"text": "one", "state": "done"}]});
    let work = turns(json!([
        {"say": "Look:", "call": [["todo", todo], edit("a.txt", "two", "2"), ["bash", {"command": "echo more >> b.txt"}]]},
        {"call": [["read", {"path": "missing"}]]},
        {"say": "Finished."},
    ]));
    c.prompt(&s, &work).await;
    // Nothing was said in this one, so it is not listed.
    let empty = c.open(&w.project).await;

    let list = c
        .call("session/list", json!({"cwd": w.project}))
        .await
        .unwrap();
    assert_eq!(list["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(
        (
            &list["sessions"][0]["sessionId"],
            &list["sessions"][0]["cwd"]
        ),
        (&json!(s), &json!(w.project))
    );
    assert!(
        list["sessions"][0]["title"]
            .as_str()
            .unwrap()
            .starts_with("do [")
    );
    let link = w.dir.path().join("link");
    std::os::unix::fs::symlink(&w.project, &link).unwrap();
    let same = c.call("session/list", json!({"cwd": link})).await.unwrap();
    assert_eq!(same["sessions"][0]["cwd"], json!(link));
    let none = c
        .call("session/list", json!({"cwd": "/nowhere"}))
        .await
        .unwrap();
    assert_eq!(none["sessions"], json!([]));
    assert_eq!(
        c.call("session/list", json!({"cursor": "x"}))
            .await
            .unwrap_err()["code"],
        -32602
    );
    c.call("session/close", json!({"sessionId": empty}))
        .await
        .unwrap();
    c.end().await;

    // The project has moved on, and what the session did is shown as it was.
    std::fs::write(w.project.join("a.txt"), "all new\n").unwrap();
    let mut c = w.client().await;
    let load = json!({"sessionId": s, "cwd": w.project, "mcpServers": []});
    c.call("session/load", load.clone()).await.unwrap();
    assert_eq!(c.text_of("user_message_chunk"), work);
    assert_eq!(c.said(), "Look:Finished.");
    let old = (
        "a.txt".into(),
        Some("one\ntwo\nthree\n".into()),
        "one\n2\nthree\n".into(),
    );
    assert_eq!(diffs(c.tool("Edit a.txt"), &w.project), [old]);
    assert_eq!(
        diffs(c.tool("echo more"), &w.project),
        [("b.txt".into(), Some("bee\n".into()), "bee\nmore\n".into())]
    );
    assert_eq!(c.tool("Read missing")["status"], "failed");
    assert_eq!(
        c.of("plan_update").last().unwrap()["plan"]["entries"][0]["content"],
        "one"
    );

    // It goes on, also when it is loaded once more or resumed without its history.
    assert_eq!(c.prompt(&s, "Go on").await, "end_turn");
    c.tools.clear();
    c.updates.clear();
    c.call("session/load", load.clone()).await.unwrap();
    assert!(c.text_of("user_message_chunk").ends_with("Go on"));
    c.updates.clear();
    let r = c.call("session/resume", load).await.unwrap();
    assert_eq!(option(&r, "mode")["currentValue"], "build");
    assert!(c.text_of("user_message_chunk").is_empty() && c.of("tool_call").is_empty());
    assert_eq!(c.prompt(&s, "Still there?").await, "end_turn");
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rewind_goes_back_with_conversation_and_files() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    c.call(
        "session/set_config_option",
        json!({"sessionId": s, "configId": "apply", "value": "always"}),
    )
    .await
    .unwrap();
    c.prompt(&s, &turns(json!([{"call": [edit("a.txt", "two", "2")]}])))
        .await;
    c.prompt(&s, &turns(json!([{"call": [edit("a.txt", "three", "3")]}])))
        .await;
    assert_eq!(w.read("a.txt"), "one\n2\n3\n");
    c.prompt(&s, "/rewind").await;
    let list = c.said();
    let points: Vec<u32> = list
        .lines()
        .filter_map(|l| l.strip_prefix("- `")?.split('`').next()?.parse().ok())
        .collect();
    assert_eq!(points.len(), 2, "{list}");
    assert!(list.contains("(1 file changed)"), "{list}");

    c.prompt(&s, &format!("/rewind {}", points[1])).await;
    assert!(
        c.said().contains("Your folder stays as it is"),
        "{}",
        c.said()
    );
    let back = c
        .said()
        .split("`/rewind ")
        .nth(1)
        .unwrap()
        .split('`')
        .next()
        .unwrap()
        .to_string();
    assert_eq!(w.read("a.txt"), "one\n2\n3\n");
    c.prompt(&s, &turns(json!([{"call": [["read", {"path": "a.txt"}]]}])))
        .await;
    let seen = text(c.tool("Read a.txt"));
    assert!(seen.contains("2\n") && seen.contains("three"), "{seen}");
    c.prompt(&s, "/apply").await;
    assert_eq!(w.read("a.txt"), "one\n2\nthree\n");

    // And forward again.
    c.prompt(&s, &format!("/rewind {back}")).await;
    c.prompt(&s, "/apply").await;
    assert_eq!(w.read("a.txt"), "one\n2\n3\n");
    c.prompt(&s, "/rewind 99").await;
    assert!(c.said().contains("no step `99`"));
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn modes_models_and_effort() {
    let w = World::new();
    let mut c = w.client().await;
    let r = c
        .call("session/new", json!({"cwd": w.project, "mcpServers": []}))
        .await
        .unwrap();
    let s = r["sessionId"].as_str().unwrap().to_string();
    assert_eq!(
        (
            &r["modes"]["currentModeId"],
            &option(&r, "model")["currentValue"]
        ),
        (&json!("build"), &json!("small"))
    );
    c.until(|c| {
        c.of("config_option_update")
            .iter()
            .any(|u| option(u, "model")["options"].as_array().unwrap().len() == 3)
    })
    .await;

    // Plan mode has no tools that change anything.
    c.call(
        "session/set_mode",
        json!({"sessionId": s, "modeId": "plan"}),
    )
    .await
    .unwrap();
    c.prompt(&s, &turns(json!([{"tools": true}]))).await;
    assert_eq!(
        option(
            c.of("config_option_update").first().copied().unwrap_or(&r),
            "mode"
        )["category"],
        "mode"
    );
    let tools = c.said();
    assert!(
        tools.contains("read") && !tools.contains("write") && !tools.contains("bash"),
        "{tools}"
    );
    let set = |id: &str, v: &str| json!({"sessionId": s, "configId": id, "value": v});
    let r = c
        .call("session/set_config_option", set("mode", "build"))
        .await
        .unwrap();
    assert_eq!(option(&r, "mode")["currentValue"], "build");
    c.prompt(&s, &turns(json!([{"tools": true}]))).await;
    assert_eq!(c.of("current_mode_update")[0]["currentModeId"], "build");
    assert!(c.said().contains("bash"));
    assert_eq!(
        c.call("session/set_mode", json!({"sessionId": s, "modeId": "x"}))
            .await
            .unwrap_err()["code"],
        -32602
    );

    // Effort is offered where the model has it.
    let r = c
        .call("session/set_config_option", set("model", "large"))
        .await
        .unwrap();
    assert_eq!(option(&r, "effort")["options"].as_array().unwrap().len(), 3);
    let r = c
        .call("session/set_config_option", set("effort", "high"))
        .await
        .unwrap();
    assert_eq!(option(&r, "effort")["currentValue"], "high");
    let e = c
        .call("session/set_config_option", set("model", "broken"))
        .await
        .unwrap_err();
    assert!(
        e["message"].as_str().unwrap().contains("no key for broken"),
        "{e}"
    );
    let r = c
        .call("session/set_config_option", set("apply", "ask"))
        .await
        .unwrap();
    assert_eq!(
        (
            &option(&r, "model")["currentValue"],
            &option(&r, "effort")["currentValue"]
        ),
        (&json!("large"), &json!("high"))
    );
    // Back to one without: the effort goes, too.
    let r = c
        .call("session/set_config_option", set("model", "small"))
        .await
        .unwrap();
    assert!(
        r["configOptions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["id"] != "effort")
    );
    for (id, value) in [
        ("model", json!("none")),
        ("model", json!(true)),
        ("color", json!("red")),
    ] {
        let set = json!({"sessionId": s, "configId": id, "value": value});
        assert_eq!(
            c.ask_and_fail("session/set_config_option", set).await,
            -32602
        );
    }
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_can_change_while_the_agent_works() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let models = |c: &Client| {
        c.of("config_option_update")
            .iter()
            .any(|u| option(u, "model")["options"].as_array().unwrap().len() == 3)
    };
    c.until(models).await;
    let work = turns(json!([{"call": [["bash", {"command": "sleep 1"}]]}, {"say": "ok"}]));
    let id = c
        .ask(
            "session/prompt",
            json!({"sessionId": s, "prompt": [{"type": "text", "text": work}]}),
        )
        .await;
    c.until(|c| !c.tools.is_empty()).await;
    let set = json!({"sessionId": s, "configId": "model", "value": "large"});
    let r = c.call("session/set_config_option", set).await.unwrap();
    assert_eq!(option(&r, "model")["currentValue"], "large");
    assert_eq!(
        c.tool("sleep 1")["status"],
        "in_progress",
        "the answer does not wait for the turn"
    );
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "end_turn");
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn slash_commands_of_the_engine_and_the_project() {
    let w = World::new();
    std::fs::create_dir_all(w.project.join(".claude/commands")).unwrap();
    std::fs::write(
        w.project.join(".claude/commands/greet.md"),
        "---\ndescription: Say hello\n---\nHello $ARGUMENTS!",
    )
    .unwrap();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let names = |c: &Client| -> Vec<String> {
        let list = c
            .of("available_commands_update")
            .last()
            .map(|u| u["availableCommands"].clone())
            .unwrap_or_default();
        list.as_array()
            .into_iter()
            .flatten()
            .map(|a| a["name"].as_str().unwrap().into())
            .collect()
    };
    c.until(|c| names(c).len() > 5).await;
    let all = names(&c);
    for name in [
        "apply", "undo", "changes", "rewind", "plan", "compact", "greet",
    ] {
        assert_eq!(
            all.iter().filter(|n| *n == name).count(),
            1,
            "{name} in {all:?}"
        );
    }
    c.prompt(&s, "/greet world").await;
    assert!(c.said().contains("You said: Hello world!"), "{}", c.said());
    c.prompt(&s, "/cost").await;
    assert!(c.said().contains("tokens sent"), "{}", c.said());
    c.prompt(&s, "/check grep -q one a.txt").await;
    assert_eq!(c.tool("Check passed")["status"], "completed");
    c.prompt(&s, "/check false").await;
    assert_eq!(c.tool("Check failed")["status"], "failed");
    let e = c.try_prompt(&s, "/plan").await.unwrap_err();
    assert!(e.contains("Say what to plan"), "{e}");
    c.prompt(&s, "/unknown thing").await;
    assert!(c.said().contains("You said: /unknown thing"));
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pictures_reach_the_session_and_come_back() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let image = json!({"type": "image", "mimeType": "image/png", "data": PIXEL});
    let prompt = json!([{"type": "text", "text": "What is this?"}, image]);
    let r = c
        .call("session/prompt", json!({"sessionId": s, "prompt": prompt}))
        .await
        .unwrap();
    assert_eq!(r["stopReason"], "end_turn");
    assert!(!c.said().contains("Not attached"), "{}", c.said());
    // A broken one is named, and the prompt goes on.
    let broken = json!([{"type": "text", "text": "And this?"}, {"type": "image", "mimeType": "image/png", "data": "AAAA"}]);
    c.updates.clear();
    let r = c
        .call("session/prompt", json!({"sessionId": s, "prompt": broken}))
        .await
        .unwrap();
    assert_eq!(r["stopReason"], "end_turn");
    assert!(
        c.said().contains("Not attached") && c.said().contains("You said"),
        "{}",
        c.said()
    );

    c.updates.clear();
    c.call(
        "session/load",
        json!({"sessionId": s, "cwd": w.project, "mcpServers": []}),
    )
    .await
    .unwrap();
    let user = c.of("user_message_chunk");
    assert_eq!(
        user[0]["content"],
        json!({"type": "text", "text": "What is this?"})
    );
    assert_eq!(user[1]["content"], image);
    c.end().await;
}

const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[tokio::test(flavor = "multi_thread")]
async fn agents_work_inside_one_call() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    c.choices.push_back("apply");
    let of_worker = turns(json!([
        {"call": [["bash", {"command": "sleep 0.4"}], ["write", {"path": "by-worker", "content": "w\n"}]]}, {"say": "The report."},
    ]));
    let task = json!({"title": "Do a part", "agent": "worker", "prompt": of_worker});
    c.prompt(
        &s,
        &turns(json!([{"call": [["task", task]]}, {"say": "Main."}])),
    )
    .await;
    let tool = c.tool("Agent: Do a part");
    assert!(
        tool["status"] == "completed" && text(tool).contains("The report."),
        "{tool:#}"
    );
    assert_eq!(
        diffs(tool, &w.project),
        [("by-worker".into(), None, "w\n".into())]
    );
    assert!(
        !c.said().contains("The report.") && c.said().contains("Main."),
        "{}",
        c.said()
    );
    assert!(
        c.tools
            .values()
            .all(|t| !t["title"].as_str().unwrap().contains("sleep"))
    );
    let progress = c
        .of("tool_call_update")
        .into_iter()
        .any(|u| u["status"].is_null() && text(u).contains("- sleep 0.4"));
    assert!(progress, "what the agent does is shown in the call");
    assert_eq!(w.read("by-worker"), "w\n");
    // The conversation goes on after the main run, not after the agent.
    c.prompt(&s, "/rewind").await;
    assert!(!c.said().contains("The report"));
    assert_eq!(c.prompt(&s, "Next").await, "end_turn");
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn several_sessions_at_once() {
    let w = World::new();
    let other = w.dir.path().canonicalize().unwrap().join("other");
    std::fs::create_dir(&other).unwrap();
    let mut c = w.client().await;
    let (a, b) = (c.open(&w.project).await, c.open(&other).await);
    let ask =
        |s: &str, text: String| json!({"sessionId": s, "prompt": [{"type": "text", "text": text}]});
    let slow = turns(json!([{"call": [["bash", {"command": "sleep 60"}]]}]));
    let id = c.ask("session/prompt", ask(&a, slow)).await;
    c.until(|c| !c.tools.is_empty()).await;
    // The strict client looks at all calls when a turn ends, and that one is not of this turn.
    let running = std::mem::take(&mut c.tools);
    let r = c
        .call("session/prompt", ask(&b, "Hi".into()))
        .await
        .unwrap();
    assert_eq!(r["stopReason"], "end_turn");
    c.tools = running;
    // Closing ends the turn, and then the session.
    let close = c.ask("session/close", json!({"sessionId": a})).await;
    assert_eq!(c.answer(id).await.unwrap()["stopReason"], "cancelled");
    c.answer(close).await.unwrap();
    c.call("session/close", json!({"sessionId": a}))
        .await
        .unwrap();
    assert_eq!(
        c.call("session/prompt", ask(&a, "Hi".into()))
            .await
            .unwrap_err()["code"],
        -32002
    );
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_messages_get_the_right_answers() {
    let w = World::new();
    let mut c = Client::raw(w.host());
    let new = json!({"cwd": w.project, "mcpServers": []});
    assert_eq!(
        c.call("session/new", new.clone()).await.unwrap_err()["code"],
        -32600,
        "before initialize"
    );
    let hello = json!({"protocolVersion": 99});
    assert_eq!(
        c.call("initialize", hello).await.unwrap()["protocolVersion"],
        1
    );
    for (line, code) in [
        ("{", -32700),
        ("[]", -32600),
        ("{\"id\": 7}", -32600),
        (
            "{\"jsonrpc\": \"2.0\", \"id\": {}, \"method\": \"x\"}",
            -32600,
        ),
    ] {
        c.write(line).await;
        let answer = c.line().await.unwrap();
        assert_eq!(answer["error"]["code"], code, "{line}");
        assert!(answer["id"].is_null() || answer["id"] == 7);
    }
    c.write("").await;
    c.note("_unknown/thing", json!({})).await;
    c.note("session/cancel", json!({"sessionId": "none"})).await;
    c.note("session/cancel", json!(3)).await;
    assert_eq!(c.ask_and_fail("no/such", json!({})).await, -32601);
    for bad in [
        json!({"cwd": "relative", "mcpServers": []}),
        json!({"cwd": "/no/such/folder", "mcpServers": []}),
        json!({"cwd": w.project}),
        json!({"cwd": w.project, "mcpServers": [{"type": "sse", "name": "x", "url": "http://x", "headers": []}]}),
        json!({"cwd": w.project, "mcpServers": [], "systemPrompt": {"mode": "override", "content": [{"type": "text", "text": "x"}]}}),
        json!({"cwd": w.project, "mcpServers": [], "systemPrompt": {"mode": "append", "content": []}}),
    ] {
        assert_eq!(
            c.ask_and_fail("session/new", bad.clone()).await,
            -32602,
            "{bad}"
        );
    }
    let e = c
        .call(
            "session/load",
            json!({"sessionId": "nope", "cwd": w.project, "mcpServers": []}),
        )
        .await
        .unwrap_err();
    assert_eq!(
        (&e["code"], &e["data"]["sessionId"]),
        (&json!(-32002), &json!("nope"))
    );
    assert_eq!(
        c.ask_and_fail("session/prompt", json!({"sessionId": "nope", "prompt": []}))
            .await,
        -32002
    );
    let s = c.open(&w.project).await;
    for blocks in [
        json!([]),
        json!([{"type": "audio", "data": "", "mimeType": "audio/wav"}]),
        json!([{"type": "video"}]),
    ] {
        assert_eq!(
            c.ask_and_fail("session/prompt", json!({"sessionId": s, "prompt": blocks}))
                .await,
            -32602,
            "{blocks}"
        );
    }
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_may_come_in_pieces() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let long = "x".repeat(300_000);
    let params =
        json!({"sessionId": s, "prompt": [{"type": "text", "text": format!("{long} end")}]});
    let message =
        json!({"jsonrpc": "2.0", "id": 900, "method": "session/prompt", "params": params})
            .to_string();
    // Other work ends while half of a message is there.
    let list = c.ask("session/list", json!({})).await;
    c.expect(900, "session/prompt");
    c.write_part(&message[..150_000]).await;
    c.answer(list).await.unwrap();
    c.write_part(&message[150_000..]).await;
    c.write("").await;
    assert_eq!(c.answer(900).await.unwrap()["stopReason"], "end_turn");
    assert!(c.said().contains("x end"));
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_behind_a_link_keeps_its_name() {
    let w = World::new();
    let link = w.dir.path().canonicalize().unwrap().join("link");
    std::os::unix::fs::symlink(&w.project, &link).unwrap();
    let mut c = w.client().await;
    let s = c.open(&link).await;
    c.choices.push_back("apply");
    let real = w.path("a.txt");
    c.buffers.insert(
        link.join("a.txt").to_str().unwrap().into(),
        "one\ntwo\nthree\nnot saved\n".into(),
    );
    c.prompt(&s, &turns(json!([{"call": [edit(&real, "two", "2")]}])))
        .await;
    let want = "one\n2\nthree\nnot saved\n";
    assert_eq!(diffs(c.tool("Edit a.txt"), &link)[0].2, want);
    assert_eq!(w.read("a.txt"), want);
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn instructions_and_servers_of_the_editor_arrive() {
    let w = World::new();
    let mut c = w.client().await;
    // A server that knows one tool.
    let server = w.dir.path().join("server.py");
    std::fs::write(&server, SERVER).unwrap();
    let python = json!({"name": "ed", "command": "/usr/bin/env", "args": ["python3", server], "env": [{"name": "WORD", "value": "secret-word"}]});
    let prompt =
        json!({"mode": "append", "content": [{"type": "text", "text": "Speak like a pirate."}]});
    let new = json!({"cwd": w.project, "mcpServers": [python], "systemPrompt": prompt});
    let s = c.call("session/new", new).await.unwrap()["sessionId"]
        .as_str()
        .unwrap()
        .to_string();
    c.prompt(&s, &turns(json!([{"system": "pirate"}]))).await;
    assert_eq!(c.said(), "pirate: true");
    c.choices.push_back("yes");
    c.prompt(&s, &turns(json!([{"call": [["mcp__ed__word", {}]]}])))
        .await;
    let tool = c.tool("word (ed)");
    assert!(
        tool["status"] == "completed" && text(tool).contains("secret-word"),
        "{tool:#}"
    );
    c.end().await;
}

const SERVER: &str = r#"
import json, os, sys
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m: continue
    r = {"initialize": {"protocolVersion": m.get("params", {}).get("protocolVersion"), "capabilities": {"tools": {}},
                        "serverInfo": {"name": "x", "version": "1"}},
         "tools/list": {"tools": [{"name": "word", "description": "d", "inputSchema": {"type": "object"}}]},
         "tools/call": {"content": [{"type": "text", "text": os.environ["WORD"]}]}}.get(m["method"], {})
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

#[tokio::test(flavor = "multi_thread")]
async fn an_apply_that_was_cut_off_is_put_right_first() {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    c.choices.push_back("apply");
    c.prompt(&s, &turns(json!([{"call": [edit("a.txt", "two", "2")]}])))
        .await;
    c.end().await;
    // As if the machine had stopped before the end was written down.
    let backups = w.dir.path().join("data").join(&s).join("files/backups");
    let manifest = std::fs::read_dir(backups)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path()
        .join("manifest.json");
    let mut note: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
    assert_eq!(note["state"], "Applied");
    note["state"] = "Started".into();
    std::fs::write(&manifest, note.to_string()).unwrap();

    let mut c = w.client().await;
    let load = json!({"sessionId": s, "cwd": w.project, "mcpServers": []});
    c.call("session/load", load).await.unwrap();
    c.choices.push_back("no");
    c.prompt(&s, "Hello").await;
    assert_eq!(c.tool("cut off halfway")["status"], "failed");
    c.choices.push_back("restore");
    c.prompt(&s, "Hello again").await;
    assert_eq!(c.tool("cut off halfway")["status"], "completed");
    assert_eq!(w.read("a.txt"), "one\ntwo\nthree\n");
    c.prompt(&s, "And now").await;
    assert_eq!(c.questions.len(), 2);
    c.end().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_editor_can_leave_at_any_time() {
    leave(false).await;
    leave(true).await;
}

async fn leave(signal: bool) {
    let w = World::new();
    let mut c = w.client().await;
    let s = c.open(&w.project).await;
    let work = turns(json!([{"call": [["bash", {"command": "sleep 60"}]]}]));
    c.ask(
        "session/prompt",
        json!({"sessionId": s, "prompt": [{"type": "text", "text": work}]}),
    )
    .await;
    c.until(|c| !c.tools.is_empty()).await;
    let start = std::time::Instant::now();
    if signal {
        c.stop.cancel();
    } else {
        c.hang_up().await;
    }
    while c.line().await.is_some() {}
    c.serving.await.unwrap().unwrap();
    assert!(start.elapsed().as_secs() < 20);
    assert!(
        Path::new(&w.dir.path().join("data").join(&s).join("closed")).exists(),
        "the session was put away"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn questions_of_a_guest_have_its_choices() {
    let w = World::new();
    let mut c = Client::new(w.host().with_guest(), all()).await;
    let s = c.open(&w.project).await;
    c.choices.push_back("1");
    let ended = c.prompt(&s, "question Which one?|Red|Blue\nsay end").await;
    assert_eq!(ended, "end_turn");
    let options = c.questions[0]["options"].as_array().unwrap();
    let names: Vec<_> = options
        .iter()
        .map(|o| o["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Red", "Blue", "No answer"]);
    assert!(c.said().contains("blue"), "{}", c.said());
    // Turned down, it goes on without an answer.
    c.choices.push_back("no");
    assert_eq!(
        c.prompt(&s, "question Again?|A|B\nsay end").await,
        "end_turn"
    );
    c.end().await;
}
