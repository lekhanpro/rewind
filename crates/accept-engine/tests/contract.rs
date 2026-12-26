//! What a person at the interface relies on, one behaviour per test. Only `start`, commands and events.

use rw_accept_engine::*;
use rw_core::*;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

fn bash(c: &str) -> Act {
    Act::Call("bash", json!({"command": c}))
}
fn write(p: &str, t: &str) -> Act {
    Act::Call("write", json!({"path": p, "content": t}))
}
fn text(files: &FileMap, p: &str) -> Option<String> {
    files.get(p).map(|d| String::from_utf8(d.clone()).unwrap())
}
/// Does `acts` on the first turn and stops on the second.
fn once(acts: impl Fn() -> Vec<Act> + Send + Sync + 'static) -> Model {
    Model::new(move |s| {
        if s.turn() == 0 {
            acts()
        } else {
            vec![Act::text("ok")]
        }
    })
}
/// Runs what the user types as a shell command, then stops.
fn typist() -> Model {
    Model::new(|s| {
        if s.turn() == 0 {
            vec![bash(s.said())]
        } else {
            vec![Act::text("ok")]
        }
    })
}
fn view(r: &Rig, step: StepId) -> FileMap {
    match r.check.tree.layers(step).last() {
        Some(l) => r.files.committed_view(*l).unwrap(),
        None => r.files.base(),
    }
}

/// Sends the calls in one reply and returns what the model is told about each.
async fn results(acts: impl Fn() -> Vec<Act> + Send + Sync + 'static) -> Vec<(bool, String)> {
    let mut r = Rig::new(once(acts)).await;
    r.ask(ROOT, "go").await;
    let seen = r.model.seen();
    assert_eq!(seen.len(), 2);
    r.quit().await;
    seen[1].results()
}

#[tokio::test]
async fn starts_with_an_empty_tree() {
    let mut r = Rig::new(typist()).await;
    assert_eq!(r.check.tree.steps.len(), 1);
    assert_eq!(r.for_ms(50).await.len(), 0);
    r.quit().await;
}

#[tokio::test]
async fn ready_names_project_and_model() {
    let dir = tempfile::tempdir().unwrap();
    let opts = rw_engine::Options::new(dir.path(), dir.path().join("s.jsonl"));
    let (_cmds, mut events) =
        rw_engine::start(Arc::new(rig::base_files()), Arc::new(typist()), opts).unwrap();
    let Some(Event::Ready {
        project,
        model,
        tree,
    }) = events.recv().await
    else {
        panic!("no Ready")
    };
    assert_eq!(
        (project.as_path(), model.as_str(), tree.steps.len()),
        (dir.path(), "fake-model", 1)
    );
}

#[tokio::test]
async fn one_prompt_from_words_to_files() {
    let u = Usage {
        input: 100,
        output: 20,
        cached: 7,
    };
    let mut r = Rig::new(Model::new(move |s| match s.turn() {
        0 => vec![
            Act::Think("hm".into()),
            Act::text("I will "),
            Act::text("write it."),
            write("new.txt", "hi\n"),
            bash("echo x > b.txt"),
            Act::Usage(u),
        ],
        _ => vec![Act::text("All done.")],
    }))
    .await;
    let run = r.start(ROOT, "make files, please").await;
    let mut kinds = HashSet::new();
    let mut thought = String::new();
    while !checker::is_final(r.check.runs[&run].state) {
        match r.next().await {
            Event::RunChanged {
                state: RunState::Working,
                ..
            } => drop(kinds.insert("working")),
            Event::Thinking { text, .. } => thought.push_str(&text),
            Event::ToolEnded { .. } => drop(kinds.insert("tool")),
            _ => {}
        }
    }
    assert_eq!(kinds, HashSet::from(["working", "tool"]));
    assert_eq!(thought, "hm");
    let t = &r.check.tree;
    assert_eq!(
        t.steps.iter().map(|s| s.kind).collect::<Vec<_>>(),
        [
            StepKind::Root,
            StepKind::User,
            StepKind::Model,
            StepKind::Model
        ]
    );
    assert_eq!(t.steps[2].usage, u);
    assert!(t.steps[1].at > 0);
    assert!(t.steps[1..].iter().all(|s| !s.title.is_empty()));
    let shell: Vec<_> = t.steps[2]
        .changes
        .iter()
        .map(|c| (c.path.to_str().unwrap(), c.by_shell))
        .collect();
    assert_eq!(shell, [("b.txt", true), ("new.txt", false)]);
    assert_eq!(text(&view(&r, 3), "new.txt").as_deref(), Some("hi\n"));
    assert_eq!(r.files.real(), r.files.base(), "the project is untouched");
    let seen = r.model.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1].messages,
        t.conversation(2),
        "the model sees the conversation unchanged"
    );
    r.quit().await;
}

#[tokio::test]
async fn text_arrives_while_the_model_still_talks() {
    let mut r = Rig::new(Model::new(|_| vec![Act::text("early"), Act::Hang])).await;
    let run = r.start(ROOT, "x").await;
    r.until(|e, _| matches!(e, Event::Text { text, .. } if text == "early"))
        .await;
    r.send(Command::Cancel { run }).await;
    assert_eq!(r.finish(run).await, RunState::Cancelled);
    r.quit().await;
}

#[tokio::test]
async fn output_arrives_while_the_command_still_runs() {
    let mut r = Rig::new(typist()).await;
    let run = r
        .start(ROOT, "echo progress; echo half > a.txt; hang")
        .await;
    r.until(|e, _| matches!(e, Event::ToolOutput { text, .. } if text.contains("progress")))
        .await;
    r.send(Command::Cancel { run }).await;
    assert_eq!(r.finish(run).await, RunState::Cancelled);
    // Whatever was kept, the session goes on from there with a conversation a model accepts.
    let last = r.check.runs[&run].last;
    r.ask(last, "echo again").await;
    r.quit().await;
}

#[tokio::test]
async fn prompts_carry_system_text_and_tools() {
    let mut r = Rig::with(rig::base_files(), typist(), |o| {
        o.extra_instructions = "Speak like a pirate.".into()
    })
    .await;
    r.ask(ROOT, "echo").await;
    for s in r.model.seen() {
        assert!(s.system.contains("Speak like a pirate."));
        let names: HashSet<_> = s.tools.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names.len(), s.tools.len(), "two tools with one name");
        assert!(names.is_superset(&HashSet::from(["read", "write", "edit", "bash"])));
        assert!(
            s.tools
                .iter()
                .all(|t| t.schema["type"] == "object" && !t.description.is_empty())
        );
    }
    r.quit().await;
}

#[tokio::test]
async fn provider_data_goes_back_unchanged() {
    let data = json!([{"type": "thinking", "signature": "s\u{0}\u{1f980}", "n": 1.5e300}]);
    let d = data.clone();
    let mut r = Rig::new(once(move || vec![Act::Opaque(d.clone()), bash("echo")])).await;
    r.ask(ROOT, "x").await;
    let Message::Assistant { opaque, .. } = &r.model.seen()[1].messages[1] else {
        panic!()
    };
    assert_eq!(opaque.as_ref(), Some(&data));
    r.quit().await;
}

// ---------------------------------------------------------------- bad commands

#[tokio::test]
async fn bad_commands_get_an_error_and_change_nothing() {
    let mut r = Rig::new(typist()).await;
    let x = || "x".to_string();
    for c in [
        Command::Prompt { at: 99, text: x() },
        Command::Prompt {
            at: u32::MAX,
            text: x(),
        },
        Command::Race {
            at: 99,
            text: x(),
            lanes: 2,
            check: None,
        },
        Command::Diff {
            step: 99,
            whole: false,
        },
        Command::PlanApply { step: 99 },
        Command::Apply { step: u32::MAX },
        Command::Unapply {
            id: "nonsense".into(),
        },
        Command::Prompt {
            at: ROOT,
            text: " \n ".into(),
        },
    ] {
        let e = r.error(c.clone()).await;
        assert!(!e.is_empty(), "{c:?}");
    }
    r.send(Command::Cancel { run: 77 }).await;
    r.send(Command::Answer { id: 77, yes: true }).await;
    r.for_ms(50).await;
    assert_eq!(
        (
            r.check.tree.steps.len(),
            r.check.runs.len(),
            r.model.seen().len()
        ),
        (1, 0, 0)
    );
    r.ask(ROOT, "echo still fine").await;
    r.quit().await;
}

#[tokio::test]
async fn silly_lane_counts_do_not_hang_or_explode() {
    for lanes in [0, 1, 1_000_000, u32::MAX] {
        let mut r = Rig::new(typist()).await;
        r.send(Command::Race {
            at: ROOT,
            text: "echo".into(),
            lanes,
            check: None,
        })
        .await;
        r.until(|e, _| matches!(e, Event::RaceEnded { .. } | Event::Error { run: None, .. }))
            .await;
        assert!(
            r.check.runs.len() < 100,
            "{lanes} lanes started {} runs",
            r.check.runs.len()
        );
        r.quit().await;
    }
}

// ---------------------------------------------------------------- tools

#[tokio::test]
async fn tool_failures_come_back_as_text() {
    let bad: Vec<(&str, Act)> = vec![
        ("unknown tool", Act::Call("launch_rocket", json!({}))),
        ("nameless tool", Act::Call("", json!({}))),
        (
            "broken JSON",
            Act::Call("write", Value::String("{\"path\": \"a.t".into())),
        ),
        (
            "missing argument",
            Act::Call("write", json!({"path": "a.txt"})),
        ),
        ("wrong type", Act::Call("bash", json!({"command": 7}))),
        ("null", Act::Call("read", Value::Null)),
        ("array", Act::Call("edit", json!([1, 2]))),
        (
            "missing file",
            Act::Call("read", json!({"path": "nope.txt"})),
        ),
        (
            "text not there",
            Act::Call("edit", json!({"path": "a.txt", "old": "zzz", "new": "y"})),
        ),
        (
            "edit missing file",
            Act::Call("edit", json!({"path": "nope.txt", "old": "z", "new": "y"})),
        ),
        (
            "empty old text",
            Act::Call("edit", json!({"path": "a.txt", "old": "", "new": "y"})),
        ),
        ("above the project", write("../evil.txt", "x")),
        ("hidden dots", write("dir/../../evil.txt", "x")),
        ("absolute", write("/etc/evil", "x")),
        ("no path", write("", "x")),
        (
            "read outside",
            Act::Call("read", json!({"path": "../../etc/passwd"})),
        ),
        ("sandbox breaks", bash("broken")),
        ("timeout", bash("timeout")),
    ];
    let names: Vec<_> = bad.iter().map(|b| b.0).collect();
    let acts: Vec<_> = bad.into_iter().map(|b| b.1).collect();
    let got = results(move || acts.clone()).await;
    assert_eq!(got.len(), names.len());
    for (name, (ok, out)) in names.iter().zip(got) {
        assert!(!ok, "{name} counts as success: {out}");
        assert!(!out.trim().is_empty(), "{name} fails without a word");
    }
}

#[tokio::test]
async fn a_failing_command_shows_its_output_and_code() {
    let got = results(|| vec![bash("echo before the fall; exit 42")]).await;
    assert!(
        got[0].1.contains("before the fall") && got[0].1.contains("42"),
        "{got:?}"
    );
}

#[tokio::test]
async fn several_calls_in_one_reply_keep_their_order_and_see_each_other() {
    let got = results(|| {
        vec![
            write("n.txt", "first\n"),
            Act::Call("read", json!({"path": "n.txt"})),
            Act::Call(
                "edit",
                json!({"path": "n.txt", "old": "first", "new": "second"}),
            ),
            bash("cat n.txt; rm n.txt"),
            Act::Call("read", json!({"path": "n.txt"})),
            Act::Call("read", json!({"path": "a.txt"})),
        ]
    })
    .await;
    assert_eq!(
        got.iter().map(|g| g.0).collect::<Vec<_>>(),
        [true, true, true, true, false, true],
        "{got:?}"
    );
    assert!(got[1].1.contains("first") && got[3].1.contains("second") && got[5].1.contains("two"));
}

#[tokio::test]
async fn an_ambiguous_edit_is_refused_unless_asked_for() {
    let mut r = Rig::with(
        MemFiles::new(&[("d.txt", "x\nx\n")]),
        once(|| {
            vec![
                Act::Call("edit", json!({"path": "d.txt", "old": "x", "new": "y"})),
                Act::Call(
                    "edit",
                    json!({"path": "d.txt", "old": "x", "new": "z", "replace_all": true}),
                ),
            ]
        }),
        |_| {},
    )
    .await;
    let last = r.ask(ROOT, "go").await;
    assert_eq!(
        r.model.seen()[1]
            .results()
            .iter()
            .map(|g| g.0)
            .collect::<Vec<_>>(),
        [false, true]
    );
    assert_eq!(text(&view(&r, last), "d.txt").unwrap(), "z\nz\n");
    r.quit().await;
}

#[tokio::test]
async fn the_same_id_twice_in_one_reply_is_survived() {
    let id = |c: &str| Act::CallId("same".into(), "bash", json!({"command": c}));
    let mut r = Rig::new(once(move || {
        vec![id("echo a > x.txt"), id("echo b > y.txt")]
    }))
    .await;
    r.ask(ROOT, "go").await;
    r.quit().await;
}

#[tokio::test]
async fn ids_that_restart_with_every_reply_are_survived() {
    // Some servers number calls from 0 in each reply.
    let mut r = Rig::new(Model::new(|s| {
        if s.turn() < 3 {
            vec![Act::CallId(
                "call_0".into(),
                "bash",
                json!({"command": "echo"}),
            )]
        } else {
            vec![Act::text("ok")]
        }
    }))
    .await;
    r.ask(ROOT, "go").await;
    r.quit().await;
}

#[tokio::test]
async fn timeouts_are_passed_on() {
    let mut r = Rig::new(once(|| {
        vec![
            bash("echo"),
            Act::Call("bash", json!({"command": "echo", "timeout": 5})),
        ]
    }))
    .await;
    r.ask(ROOT, "x").await;
    assert_eq!(
        r.files
            .execs()
            .iter()
            .map(|e| e.timeout_secs)
            .collect::<Vec<_>>(),
        [120, 5]
    );
    r.quit().await;
}

#[tokio::test]
async fn huge_output_is_cut_for_the_model_but_keeps_both_ends() {
    let got = results(|| vec![bash("echo THE START; flood 60000; echo THE END")]).await;
    assert!(
        got[0].1.len() < 400_000,
        "{} bytes go to the model",
        got[0].1.len()
    );
    assert!(got[0].1.contains("THE START") && got[0].1.contains("THE END"));
}

// ---------------------------------------------------------------- the model misbehaves

#[tokio::test]
async fn an_error_ends_the_run_and_says_why_and_the_session_goes_on() {
    for acts in [
        vec![Act::Fail("no credit left")],
        vec![Act::text("half a tho"), Act::Fail("no credit left")],
    ] {
        let mut r = Rig::new(Model::new(move |s| {
            if s.said() == "fail" {
                acts.clone()
            } else {
                vec![Act::text("fine")]
            }
        }))
        .await;
        let run = r.start(ROOT, "fail").await;
        assert_eq!(r.finish(run).await, RunState::Failed);
        let said = format!("{} {:?}", r.check.runs[&run].note, r.check.errors);
        assert!(said.contains("no credit left"), "{said}");
        let at = r.check.runs[&run].last;
        r.ask(at, "again").await;
        r.quit().await;
    }
}

#[tokio::test]
async fn an_error_after_tools_keeps_their_step() {
    let mut r = Rig::new(Model::new(|s| {
        if s.turn() == 0 {
            vec![bash("echo kept > k.txt")]
        } else {
            vec![Act::Fail("boom")]
        }
    }))
    .await;
    let run = r.start(ROOT, "x").await;
    assert_eq!(r.finish(run).await, RunState::Failed);
    let last = r.check.runs[&run].last;
    assert_eq!(text(&view(&r, last), "k.txt").as_deref(), Some("kept\n"));
    r.quit().await;
}

#[tokio::test]
async fn an_empty_reply_ends_the_run_and_the_next_request_is_valid() {
    let mut r = Rig::new(Model::new(|s| {
        if s.said() == "empty" {
            vec![]
        } else {
            vec![Act::text("fine")]
        }
    }))
    .await;
    let run = r.start(ROOT, "empty").await;
    r.finish(run).await;
    let at = r.check.runs[&run].last;
    r.ask(at, "more").await;
    r.quit().await;
}

#[tokio::test]
async fn a_truncated_reply_does_not_break_the_conversation() {
    let mut r = Rig::new(Model::new(|s| match s.turn() {
        0 => vec![
            Act::text("cut"),
            Act::Call(
                "write",
                Value::String("{\"path\": \"a.txt\", \"content\": \"ha".into()),
            ),
            Act::Truncated,
        ],
        _ => vec![Act::text("ok")],
    }))
    .await;
    let last = r.ask(ROOT, "x").await;
    assert_eq!(
        text(&view(&r, last), "a.txt").as_deref(),
        Some("one\ntwo\n")
    );
    assert!(!r.model.seen()[1].results()[0].0);
    r.quit().await;
}

#[tokio::test]
async fn an_endless_model_is_stopped() {
    let mut r = Rig::with(
        rig::base_files(),
        Model::new(|_| vec![bash("echo more >> a.txt")]),
        |o| o.max_turns = 5,
    )
    .await;
    let run = r.start(ROOT, "x").await;
    r.finish(run).await;
    assert_eq!(r.model.seen().len(), 5);
    assert!(
        !r.check.runs[&run].note.is_empty() || !r.check.errors.is_empty(),
        "stops without a reason"
    );
    let last = r.check.runs[&run].last;
    let run = r.start(last, "go on").await;
    r.finish(run).await;
    r.quit().await;
}

#[tokio::test]
async fn a_panicking_model_fails_its_run_only() {
    let mut r = Rig::new(Model::new(|s| {
        if s.said() == "panic" {
            vec![Act::Panic]
        } else {
            vec![Act::text("fine")]
        }
    }))
    .await;
    let run = r.start(ROOT, "panic").await;
    assert_eq!(r.finish(run).await, RunState::Failed);
    r.ask(ROOT, "calm").await;
    r.quit().await;
}

#[tokio::test]
async fn long_conversations_are_shortened_but_stay_valid() {
    // The engine may ask for a summary, without tools. The run must survive any answer to that.
    let answers = [
        vec![Act::text("NOTE: the user said REMEMBER THIS")],
        vec![Act::Fail("no summaries today")],
        vec![],
    ];
    for summary in answers {
        let good = matches!(summary[..], [Act::Text(_)]);
        let turns = std::sync::atomic::AtomicU32::new(0);
        let model = Model::new(move |s| {
            if s.tools.is_empty() {
                return summary.clone();
            }
            // Each one a little different, as the same again and again would be stopped.
            match turns.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
                n if n < 60 => vec![bash(&format!("flood {}", 200 + n % 30 * 2 + n / 30))],
                _ => vec![Act::text("ok")],
            }
        });
        let mut r = Rig::with(rig::base_files(), model, |o| o.context_tokens = 12_000).await;
        let last = r.ask(ROOT, "REMEMBER THIS").await;
        let seen = r.model.seen();
        let request = &seen.last().unwrap().messages;
        let json = |m: &[Message]| serde_json::to_string(m).unwrap();
        let whole = r
            .check
            .tree
            .conversation(r.check.tree.get(last).unwrap().parent.unwrap());
        assert_eq!(whole.len(), 121, "the tree keeps everything");
        for s in &seen {
            // Four bytes a token is generous for this text.
            let size = json(&s.messages).len();
            assert!(size < 12_000 * 4, "request {} has {size} bytes", s.n);
        }
        assert_eq!(request.last(), whole.last(), "the newest result stays");
        if good {
            assert!(
                json(request).contains("REMEMBER THIS"),
                "what the user said is lost"
            );
        }
        r.quit().await;
    }
}

// ---------------------------------------------------------------- tree

#[tokio::test]
async fn a_fork_sees_only_its_own_past() {
    let mut r = Rig::new(typist()).await;
    let a = r.ask(ROOT, "echo left > side.txt").await;
    let b = r.ask(ROOT, "echo right > other.txt").await;
    let c = r.ask(a, "cat side.txt; rm a.txt").await;
    let d = r.ask(a, "cat side.txt a.txt").await;
    assert_eq!(text(&view(&r, b), "side.txt"), None);
    assert_eq!(text(&view(&r, c), "a.txt"), None);
    assert_eq!(text(&view(&r, d), "a.txt").as_deref(), Some("one\ntwo\n"));
    let said = |m: &[Message]| {
        m.iter()
            .filter(|m| matches!(m, Message::User { .. }))
            .count()
    };
    assert_eq!(said(&r.check.tree.conversation(d)), 2);
    let seen = r.model.seen();
    let request = seen
        .iter()
        .find(|s| s.said().starts_with("echo right"))
        .unwrap();
    assert_eq!(
        said(&request.messages),
        1,
        "the fork leaks the other branch"
    );
    r.quit().await;
}

#[tokio::test]
async fn going_back_to_a_user_step_or_the_middle_of_a_run_works() {
    let mut r = Rig::new(typist()).await;
    let last = r.ask(ROOT, "echo x > x.txt").await;
    for at in r.check.tree.path(last) {
        r.ask(at, "echo y >> x.txt").await;
    }
    r.quit().await;
}

#[tokio::test]
async fn two_prompts_at_once_do_not_mix() {
    let mut r = Rig::new(typist()).await;
    r.send(Command::Prompt {
        at: ROOT,
        text: "echo a > one.txt; sleep 20".into(),
    })
    .await;
    r.send(Command::Prompt {
        at: ROOT,
        text: "echo b > two.txt; sleep 10".into(),
    })
    .await;
    r.until(|_, c| c.runs.len() == 2 && c.idle()).await;
    for run in r.check.runs.values() {
        let v = view(&r, run.last);
        assert!(v.contains_key("one.txt") != v.contains_key("two.txt"));
    }
    r.quit().await;
}

#[tokio::test]
async fn an_empty_prompt_retries_a_step_that_got_no_answer() {
    let tries = std::sync::atomic::AtomicU32::new(0);
    let mut r = Rig::new(Model::new(move |_| {
        match tries.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
            0 => vec![Act::Fail("down")],
            _ => vec![Act::text("fine")],
        }
    }))
    .await;
    let run = r.start(ROOT, "question").await;
    assert_eq!(r.finish(run).await, RunState::Failed);
    let user = r.check.runs[&run].last;
    r.send(Command::Prompt {
        at: user,
        text: String::new(),
    })
    .await;
    r.until(|_, c| c.runs.len() == 2 && c.idle()).await;
    let seen = r.model.seen();
    assert_eq!(seen[0].messages, seen[1].messages);
    assert_eq!(r.check.tree.steps.len(), 3);
    r.quit().await;
}

#[tokio::test]
async fn a_damaged_session_is_refused_and_left_as_it_is() {
    let mut r = Rig::new(typist()).await;
    r.ask(ROOT, "echo x > x.txt").await;
    let (opts, files, _dir) = (r.opts.clone(), r.files.clone(), r.dir.clone());
    r.quit().await;
    let good = std::fs::read_to_string(&opts.session_file).unwrap();
    let lines: Vec<_> = good.lines().collect();
    let without = |n: usize| {
        lines
            .iter()
            .enumerate()
            .filter(|l| l.0 != n)
            .map(|l| format!("{}\n", l.1))
            .collect::<String>()
    };
    for bad in [
        without(0),
        without(1),
        good.replacen("\"kind\"", "\"knid\"", 2),
        format!("garbage\n{good}"),
        format!("{good}{good}"),
    ] {
        std::fs::write(&opts.session_file, &bad).unwrap();
        assert!(rw_engine::load_tree(&opts.session_file).is_err());
        assert!(rw_engine::start(files.clone(), Arc::new(typist()), opts.clone()).is_err());
        assert_eq!(
            std::fs::read_to_string(&opts.session_file).unwrap(),
            bad,
            "a file that cannot be read was changed"
        );
    }
}

// ---------------------------------------------------------------- cancel

#[tokio::test]
async fn cancel_stops_one_run_and_leaves_the_other() {
    let mut r = Rig::new(Model::new(|s| {
        if s.said() == "hang" {
            vec![Act::Hang]
        } else {
            vec![Act::Sleep(50), Act::text("fine")]
        }
    }))
    .await;
    let a = r.start(ROOT, "hang").await;
    let b = r.start(ROOT, "work").await;
    r.send(Command::Cancel { run: a }).await;
    assert_eq!(r.finish(a).await, RunState::Cancelled);
    assert_eq!(r.finish(b).await, RunState::Done { passed: None });
    // Too late to matter.
    r.send(Command::Cancel { run: b }).await;
    r.send(Command::Cancel { run: a }).await;
    assert_eq!(
        r.for_ms(50)
            .await
            .iter()
            .filter(|e| matches!(e, Event::RunChanged { .. }))
            .count(),
        0
    );
    r.quit().await;
}

#[tokio::test]
async fn cancel_in_the_middle_of_several_tools_answers_every_call() {
    let mut r = Rig::new(Model::new(|s| {
        if s.said() == "go" {
            vec![
                write("w.txt", "1\n"),
                bash("echo 2 > s.txt; echo now; hang"),
                write("never.txt", "3\n"),
            ]
        } else {
            vec![Act::text("ok")]
        }
    }))
    .await;
    let run = r.start(ROOT, "go").await;
    r.until(|e, _| matches!(e, Event::ToolOutput { .. })).await;
    r.send(Command::Cancel { run }).await;
    assert_eq!(r.finish(run).await, RunState::Cancelled);
    let last = r.check.runs[&run].last;
    assert_eq!(
        text(&view(&r, last), "never.txt"),
        None,
        "a tool ran after the cancel"
    );
    r.ask(last, "next").await;
    assert!(r.quit().await.tree.steps.len() >= 4);
}

// ---------------------------------------------------------------- network

fn net() -> Model {
    once(|| {
        vec![Act::Call(
            "bash",
            json!({"command": "net", "network": true}),
        )]
    })
}

#[tokio::test]
async fn network_is_off_unless_asked() {
    let mut r = Rig::new(typist()).await;
    r.ask(ROOT, "net").await;
    assert!(!r.files.execs()[0].network);
    r.quit().await;
}

#[tokio::test]
async fn network_yes_no_and_always() {
    for (auto, yes) in [(false, true), (false, false), (true, true)] {
        let mut r = Rig::with(rig::base_files(), net(), |o| o.auto_network = auto).await;
        let run = r.start(ROOT, "x").await;
        if !auto {
            let Event::Ask {
                id,
                question,
                detail,
                ..
            } = r.until(|e, _| matches!(e, Event::Ask { .. })).await
            else {
                unreachable!()
            };
            assert!(!question.is_empty() && format!("{question}{detail}").contains("net"));
            r.for_ms(30).await;
            assert_eq!(r.check.runs[&run].state, RunState::Waiting);
            assert!(r.files.execs().is_empty(), "runs before the answer");
            r.send(Command::Answer {
                id: id + 1000,
                yes: !yes,
            })
            .await;
            r.for_ms(30).await;
            assert!(
                r.files.execs().is_empty(),
                "takes an answer to another question"
            );
            r.send(Command::Answer { id, yes }).await;
            r.send(Command::Answer { id, yes: !yes }).await;
        }
        assert_eq!(r.finish(run).await, RunState::Done { passed: None });
        assert_eq!(r.check.asks.len(), 0);
        assert_eq!(
            r.files.execs().iter().any(|e| e.network),
            yes,
            "auto {auto}, yes {yes}"
        );
        let (ok, out) = r.model.seen()[1].results().remove(0);
        assert!(!out.is_empty());
        if yes {
            assert!(ok && out.contains("network=true"), "{out}");
        } else {
            assert!(!out.contains("network=true"));
        }
        r.quit().await;
    }
}

#[tokio::test]
async fn cancel_works_while_waiting_for_an_answer() {
    let mut r = Rig::new(net()).await;
    let run = r.start(ROOT, "x").await;
    let Event::Ask { id, .. } = r.until(|e, _| matches!(e, Event::Ask { .. })).await else {
        unreachable!()
    };
    r.send(Command::Cancel { run }).await;
    assert_eq!(r.finish(run).await, RunState::Cancelled);
    r.send(Command::Answer { id, yes: true }).await;
    r.for_ms(50).await;
    assert!(r.files.execs().is_empty());
    r.quit().await;
}

#[tokio::test]
async fn lanes_ask_separately() {
    let mut r = Rig::new(net()).await;
    r.send(Command::Race {
        at: ROOT,
        text: "x".into(),
        lanes: 3,
        check: Some("true".into()),
    })
    .await;
    r.until(|_, c| c.asks.len() == 3).await;
    for (n, a) in r.check.asks.clone().into_iter().enumerate() {
        r.send(Command::Answer {
            id: a.id,
            yes: n == 1,
        })
        .await;
    }
    r.until(|e, _| matches!(e, Event::RaceEnded { .. })).await;
    assert_eq!(r.files.execs().iter().filter(|e| e.network).count(), 1);
    r.quit().await;
}

// ---------------------------------------------------------------- races

#[tokio::test]
async fn lanes_are_apart_and_the_passing_one_wins() {
    let mut r = Rig::new(Model::new(|s| match s.turn() {
        0 => vec![
            Act::Sleep(5 * (4 - s.lane) as u64),
            bash(&format!("echo lane {} > who.txt", s.lane)),
        ],
        _ => vec![Act::text("ok")],
    }))
    .await;
    let winner = r
        .race(ROOT, "x", 4, Some("grep -q 2 who.txt"))
        .await
        .expect("lane 2 passes");
    assert_eq!(
        text(&view(&r, winner), "who.txt").as_deref(),
        Some("lane 2\n")
    );
    let lanes: Vec<_> = r.check.runs.values().map(|r| (r.lane, r.state)).collect();
    assert_eq!(
        lanes,
        (0..4)
            .map(|l| (
                l,
                RunState::Done {
                    passed: Some(l == 2)
                }
            ))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        r.model
            .seen()
            .iter()
            .map(|s| s.lane)
            .collect::<HashSet<_>>(),
        (0..4).collect()
    );
    r.ask(winner, "carry on").await;
    r.quit().await;
}

#[tokio::test]
async fn no_lane_passes_no_winner() {
    let mut r = Rig::new(typist()).await;
    assert_eq!(
        r.race(ROOT, "echo x > x.txt", 3, Some("test -f y.txt"))
            .await,
        None
    );
    for check in ["broken", "timeout", "what is this"] {
        assert_eq!(r.race(ROOT, "echo", 2, Some(check)).await, None, "{check}");
    }
    r.quit().await;
}

#[tokio::test]
async fn a_failed_lane_cannot_win_and_does_not_block() {
    let mut r = Rig::new(Model::new(|s| {
        if s.lane == 1 {
            vec![Act::text("ok")]
        } else {
            vec![Act::Fail("down")]
        }
    }))
    .await;
    let winner = r.race(ROOT, "x", 3, Some("true")).await.unwrap();
    assert_eq!(r.check.runs[&r.check.tree.get(winner).unwrap().run].lane, 1);
    r.quit().await;
}

#[tokio::test]
async fn a_cancelled_lane_does_not_block_the_race() {
    let mut r = Rig::new(Model::new(|s| {
        if s.lane == 0 {
            vec![Act::Hang]
        } else {
            vec![Act::text("ok")]
        }
    }))
    .await;
    r.send(Command::Race {
        at: ROOT,
        text: "x".into(),
        lanes: 2,
        check: Some("true".into()),
    })
    .await;
    r.until(|_, c| {
        c.runs
            .values()
            .any(|r| matches!(r.state, RunState::Done { .. }))
    })
    .await;
    assert!(r.check.races.is_empty());
    let run = *r.check.runs.iter().find(|r| r.1.lane == 0).unwrap().0;
    r.send(Command::Cancel { run }).await;
    let Event::RaceEnded { winner, .. } =
        r.until(|e, _| matches!(e, Event::RaceEnded { .. })).await
    else {
        unreachable!()
    };
    assert!(winner.is_some());
    r.quit().await;
}

#[tokio::test]
async fn cancel_works_during_the_check() {
    let mut r = Rig::new(typist()).await;
    r.send(Command::Race {
        at: ROOT,
        text: "echo".into(),
        lanes: 2,
        check: Some("hang".into()),
    })
    .await;
    r.until(|_, c| c.runs.len() == 2 && c.runs.values().all(|r| r.state == RunState::Checking))
        .await;
    for run in [1, 0] {
        let run = *r.check.runs.keys().nth(run).unwrap();
        r.send(Command::Cancel { run }).await;
    }
    r.until(|e, _| matches!(e, Event::RaceEnded { winner: None, .. }))
        .await;
    r.quit().await;
}

#[tokio::test]
async fn the_check_sees_the_files_of_its_lane_and_leaves_no_trace() {
    let mut r = Rig::new(typist()).await;
    let start = r.ask(ROOT, "echo old > old.txt").await;
    let w = r
        .race(
            start,
            "echo new > new.txt",
            2,
            Some("echo junk > junk.txt; grep -q old old.txt; grep -q new new.txt"),
        )
        .await
        .unwrap();
    assert_eq!(text(&view(&r, w), "junk.txt"), None);
    r.ask(w, "cat new.txt").await;
    r.quit().await;
}

#[tokio::test]
async fn the_check_has_no_network() {
    let mut r = Rig::new(typist()).await;
    r.race(ROOT, "echo", 1, Some("net")).await;
    assert!(r.files.execs().iter().all(|e| !e.network));
    r.quit().await;
}

// ---------------------------------------------------------------- diff and apply

#[tokio::test]
async fn diffs_name_their_step() {
    let mut r = Rig::new(typist()).await;
    let a = r.ask(ROOT, "echo 1 > n.txt").await;
    let b = r.ask(a, "echo 2 > n.txt").await;
    let steps: Vec<_> = r.check.tree.steps.iter().map(|s| (s.id, s.layer)).collect();
    for (step, layer) in steps {
        for whole in [false, true] {
            r.send(Command::Diff { step, whole }).await;
            let Event::Diff { text, .. } = r.until(|e, _| matches!(e, Event::Diff { step: s, whole: w, .. } if (*s, *w) == (step, whole))).await else { unreachable!() };
            if whole || layer.is_some() {
                let shown = r
                    .check
                    .tree
                    .layers(step)
                    .last()
                    .map_or(String::new(), |l| files::diff_text(*l, whole));
                assert_eq!(text, shown, "step {step}, whole {whole}");
            }
        }
    }
    assert!(b > a);
    r.quit().await;
}

#[tokio::test]
async fn a_step_that_changed_nothing_has_an_empty_diff() {
    let mut r = Rig::new(typist()).await;
    let talk = r.ask(ROOT, "echo 1 > n.txt").await;
    r.ask(talk, "echo 2 > n.txt").await;
    // The closing words of the first run, and the user step after them: neither touched a file.
    for step in [talk, talk + 1] {
        assert!(r.check.tree.get(step).unwrap().changes.is_empty());
        r.send(Command::Diff { step, whole: false }).await;
        let Event::Diff { text, .. } = r.until(|e, _| matches!(e, Event::Diff { .. })).await else {
            unreachable!()
        };
        assert_eq!(
            text, "",
            "step {step} shows the changes of an earlier step as its own"
        );
    }
    r.quit().await;
}

#[tokio::test]
async fn apply_and_unapply() {
    let mut r = Rig::new(typist()).await;
    let a = r.ask(ROOT, "echo 1 > n.txt; rm a.txt").await;
    let before = r.files.real();
    r.send(Command::PlanApply { step: a }).await;
    let Event::ApplyPlanned { step, plan } = r
        .until(|e, _| matches!(e, Event::ApplyPlanned { .. }))
        .await
    else {
        unreachable!()
    };
    assert_eq!((step, plan.changes.len()), (a, 2));
    assert_eq!(r.files.real(), before, "planning writes nothing");
    r.send(Command::Apply { step: a }).await;
    let Event::Applied { step, id, files } =
        r.until(|e, _| matches!(e, Event::Applied { .. })).await
    else {
        unreachable!()
    };
    assert_eq!((step, files), (a, 2));
    assert_eq!(r.files.real(), view(&r, a));
    r.send(Command::Unapply { id: id.clone() }).await;
    r.until(|e, _| matches!(e, Event::Unapplied { id: i } if *i == id))
        .await;
    assert_eq!(r.files.real(), before);
    r.error(Command::Unapply { id }).await;
    r.quit().await;
}

#[tokio::test]
async fn applying_a_user_step_applies_the_files_it_stands_on() {
    let mut r = Rig::new(Model::new(|s| {
        if s.said() == "stop" {
            vec![Act::Hang]
        } else if s.turn() == 0 {
            vec![bash("echo 1 > n.txt")]
        } else {
            vec![Act::text("ok")]
        }
    }))
    .await;
    let a = r.ask(ROOT, "x").await;
    let run = r.start(a, "stop").await;
    let user = r.check.runs[&run].last;
    r.send(Command::Apply { step: user }).await;
    r.until(|e, _| matches!(e, Event::Applied { step, .. } if *step == user))
        .await;
    assert_eq!(text(&r.files.real(), "n.txt").as_deref(), Some("1\n"));
    r.quit().await;
}

#[tokio::test]
async fn conflicts_stop_an_apply() {
    let mut r = Rig::new(typist()).await;
    let a = r.ask(ROOT, "echo 1 > n.txt").await;
    r.files.set_conflicts(&["n.txt"]);
    let before = r.files.real();
    assert!(
        r.error(Command::Apply { step: a }).await.contains("n.txt"),
        "the error names the file"
    );
    assert_eq!(r.files.real(), before);
    r.quit().await;
}

#[tokio::test]
async fn nothing_to_apply_at_the_root_is_answered() {
    let mut r = Rig::new(typist()).await;
    for c in [
        Command::PlanApply { step: ROOT },
        Command::Apply { step: ROOT },
    ] {
        let n = r.check.replies;
        r.send(c).await;
        r.until(|_, c| c.replies > n).await;
    }
    assert_eq!(r.files.real(), r.files.base());
    r.quit().await;
}

// ---------------------------------------------------------------- broken files

#[tokio::test]
async fn broken_storage_ends_runs_instead_of_hanging_them() {
    let all = |f: fn(&mut Faults)| {
        let mut x = Faults::default();
        f(&mut x);
        x
    };
    for (name, faults) in [
        ("begin", all(|f| f.begin = 100)),
        ("commit", all(|f| f.commit = 100)),
        ("abandon", all(|f| f.abandon = 100)),
        ("write", all(|f| f.write = 100)),
        ("exec", all(|f| f.exec = 100)),
        ("read", all(|f| f.read = 100)),
    ] {
        let files = rig::base_files();
        files.set_faults(1, faults);
        let mut r = Rig::with(
            files,
            once(|| {
                vec![
                    write("x.txt", "1"),
                    bash("echo 2 > y.txt"),
                    Act::Call("read", json!({"path": "a.txt"})),
                ]
            }),
            |_| {},
        )
        .await;
        let run = r.start(ROOT, "x").await;
        let state = r.finish(run).await;
        if ["write", "exec", "read"].contains(&name) {
            assert_eq!(
                state,
                RunState::Done { passed: None },
                "{name}: the model should hear about it and go on"
            );
        }
        r.race(ROOT, "x", 2, Some("true")).await;
        r.quit().await;
    }
}

// ---------------------------------------------------------------- quit and slow readers

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn quit_ends_whatever_is_going_on() {
    let model = || {
        Model::new(|s| match s.said() {
            "think" => vec![Act::text("a"), Act::Hang],
            "tool" => vec![write("w.txt", "x"), bash("echo x > h.txt; echo out; hang")],
            "ask" => vec![Act::Call(
                "bash",
                json!({"command": "net", "network": true}),
            )],
            _ => vec![Act::text("ok")],
        })
    };
    for what in ["think", "tool", "ask"] {
        let mut r = Rig::new(model()).await;
        r.start(ROOT, what).await;
        r.for_ms(30).await;
        r.quit().await;
        let mut r = Rig::new(model()).await;
        r.send(Command::Race {
            at: ROOT,
            text: what.into(),
            lanes: 3,
            check: Some("hang".into()),
        })
        .await;
        r.for_ms(30).await;
        r.quit().await;
    }
    let mut r = Rig::new(model()).await;
    r.send(Command::Race {
        at: ROOT,
        text: "done".into(),
        lanes: 3,
        check: Some("echo x > x; hang".into()),
    })
    .await;
    r.until(|_, c| c.runs.values().any(|r| r.state == RunState::Checking))
        .await;
    let files = r.files.clone();
    r.quit().await;
    assert_eq!(files.open_layers(), Vec::<u32>::new(), "layers left open");
}

#[tokio::test]
async fn quit_right_after_a_prompt() {
    for n in 0..20 {
        let mut r = Rig::new(typist()).await;
        for _ in 0..n % 4 {
            r.send(Command::Prompt {
                at: ROOT,
                text: "echo x > x.txt".into(),
            })
            .await;
        }
        r.quit().await;
    }
}

#[tokio::test]
async fn dropping_the_commands_ends_the_engine() {
    let mut r = Rig::new(Model::new(|_| vec![Act::Hang])).await;
    r.start(ROOT, "x").await;
    r.cmds = tokio::sync::mpsc::channel(1).0;
    r.drain().await;
}

#[tokio::test]
async fn quit_ends_even_when_model_or_command_ignore_cancel() {
    for acts in [vec![Act::Stuck], vec![bash("echo x > x.txt; stuck")]] {
        let mut r = Rig::new(Model::new(move |_| acts.clone())).await;
        r.start(ROOT, "x").await;
        r.for_ms(30).await;
        r.quit().await;
    }
}

/// Waits until the engine let go of both fakes: nothing of it runs any more.
async fn gone(files: &Arc<MemFiles>, model: &Arc<Model>) {
    for _ in 0..3000 {
        if Arc::strong_count(files) == 1 && Arc::strong_count(model) == 1 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the engine still runs 30 s after Quit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_waits_for_a_reader_that_stopped() {
    for drop_reader in [false, true] {
        let mut r = Rig::new(Model::new(|s| {
            if s.turn() < 3 {
                vec![
                    Act::text("word ".repeat(50)),
                    bash("flood 3000; echo x >> x.txt"),
                ]
            } else {
                (0..500).map(|n| Act::text(format!("{n} "))).collect()
            }
        }))
        .await;
        for n in 0..300 {
            let c = if n % 10 == 0 {
                Command::Prompt {
                    at: ROOT,
                    text: "x".into(),
                }
            } else {
                Command::Diff {
                    step: ROOT,
                    whole: true,
                }
            };
            r.send(c).await;
        }
        // The work itself goes on, although nobody looks.
        for n in 0.. {
            if r.model.seen().len() == 30 * 4 {
                break;
            }
            assert!(
                n < 3000,
                "work stops at request {} when nobody reads",
                r.model.seen().len()
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if drop_reader {
            r.events = tokio::sync::mpsc::channel(1).1;
        }
        // An engine without a reader may have stopped by itself.
        let _ = r.cmds.send(Command::Quit).await;
        let Rig {
            files,
            model,
            events,
            check,
            ..
        } = r;
        drop(check);
        gone(&files, &model).await;
        drop(events);
        assert_eq!(files.violations.take(), Vec::<String>::new());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_reader_gets_everything() {
    let mut r = Rig::new(Model::new(|s| {
        if s.turn() == 0 {
            (0..2000)
                .map(|n| Act::text(format!("{n} ")))
                .chain([bash("flood 2000")])
                .collect()
        } else {
            vec![Act::text("ok")]
        }
    }))
    .await;
    r.send(Command::Prompt {
        at: ROOT,
        text: "x".into(),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    // The checker compares the live text with the step.
    r.until(|_, c| c.runs.len() == 1 && c.idle()).await;
    assert_eq!(r.check.tree.steps.len(), 4);
    r.quit().await;
}

// ---------------------------------------------------------------- sessions on disk

/// A session with forks, a race, odd letters and a cancelled command.
async fn busy_session() -> Rig {
    let mut r = Rig::new(typist()).await;
    let a = r.ask(ROOT, "echo größe 🦀 > ü.txt").await;
    let b = r.ask(a, "echo b >> a.txt; exit 3").await;
    r.race(a, "echo r > r.txt", 2, Some("true")).await;
    let run = r.start(b, "echo c > c.txt; echo now; hang").await;
    r.until(|e, _| matches!(e, Event::ToolOutput { .. })).await;
    r.send(Command::Cancel { run }).await;
    r.finish(run).await;
    r
}

/// The session as if the machine died when `bytes` of it were on disk. Everything beside the file is kept.
fn copy_session(r: &Rig, bytes: &[u8]) -> (rw_engine::Options, Arc<tempfile::TempDir>) {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    for f in std::fs::read_dir(r.dir.path())
        .unwrap()
        .flatten()
        .filter(|f| f.file_type().unwrap().is_file())
    {
        std::fs::copy(f.path(), dir.path().join(f.file_name())).unwrap();
    }
    let mut opts = r.opts.clone();
    opts.session_file = dir.path().join(r.session().file_name().unwrap());
    std::fs::write(&opts.session_file, bytes).unwrap();
    (opts, dir)
}

#[tokio::test]
async fn a_session_reloads_at_every_truncation_point() {
    let r = busy_session().await;
    let (files, tree) = (r.files.clone(), r.check.tree.clone());
    let bytes = std::fs::read(r.session()).unwrap();
    let mut sizes = HashSet::new();
    for cut in 0..=bytes.len() {
        let (opts, _dir) = copy_session(&r, &bytes[..cut]);
        // An empty file has no root yet; opening it for work makes one.
        if let Ok(t) = rw_engine::load_tree(&opts.session_file) {
            let known = Tree {
                steps: tree.steps[..t.steps.len()].to_vec(),
            };
            rig::same_tree(&t, &known);
            sizes.insert(t.steps.len());
        } else {
            assert!(cut < 400, "cut at {cut} of {} does not load", bytes.len());
        }
        // Opening is slower, so look closely only around line ends.
        let near_end =
            |c: usize| (c.saturating_sub(2)..c + 2).any(|i| bytes.get(i) == Some(&b'\n'));
        if near_end(cut) || cut % 97 == 0 || cut < 3 {
            let mut again = Rig::open(
                Arc::new(files.copy()),
                Arc::new(typist()),
                opts.clone(),
                r.dir.clone(),
            )
            .await;
            let n = again.check.tree.steps.len();
            if bytes[..cut].contains(&b'\n') {
                rig::same_tree(
                    &again.check.tree,
                    &Tree {
                        steps: tree.steps[..n].to_vec(),
                    },
                );
            }
            let whole_lines = bytes[..cut].iter().filter(|b| **b == b'\n').count();
            assert!(
                n + 1 >= whole_lines.min(tree.steps.len()),
                "cut at {cut} keeps {n} steps of {whole_lines} lines"
            );
            // Working on must not reuse layers or runs, and must leave a file that loads.
            again.ask(n as u32 - 1, "echo more > more.txt").await;
            let check = again.quit().await;
            assert!(check.tree.steps.len() > n);
        }
    }
    assert!(
        (1..=tree.steps.len()).all(|n| sizes.contains(&n)),
        "{sizes:?}"
    );
    r.quit().await;
}

#[tokio::test]
async fn a_finished_session_opens_with_all_it_had_and_forks_anywhere() {
    let r = busy_session().await;
    let (files, dir, opts) = (r.files.clone(), r.dir.clone(), r.opts.clone());
    let tree = r.quit().await.tree;
    let mut r = Rig::open(files, Arc::new(typist()), opts, dir).await;
    rig::same_tree(&r.check.tree, &tree);
    for at in 0..tree.steps.len() as u32 {
        r.ask(at, "echo z > z.txt").await;
    }
    r.quit().await;
}

#[tokio::test]
async fn two_engines_do_not_share_a_session_file() {
    let mut r = Rig::new(typist()).await;
    r.ask(ROOT, "echo").await;
    let second = rw_engine::start(r.files.clone(), Arc::new(typist()), r.opts.clone());
    assert!(
        second.is_err(),
        "a second engine opens the session while the first writes it"
    );
    r.quit().await;
}

#[tokio::test]
async fn steps_are_on_disk_when_they_are_shown() {
    let mut r = Rig::new(typist()).await;
    let run = r.start(ROOT, "echo x > x.txt").await;
    while !checker::is_final(r.check.runs[&run].state) {
        if let Event::StepAdded { step } = r.next().await {
            let saved = rw_engine::load_tree(&r.session()).unwrap();
            assert!(
                saved.steps.len() > step.id as usize,
                "step {} is shown but not saved",
                step.id
            );
        }
    }
    r.quit().await;
}
