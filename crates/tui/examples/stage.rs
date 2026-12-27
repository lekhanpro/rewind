//! Plays states that the demo does not reach, with a made-up engine, to look at them:
//!
//!     cargo run -p rw-tui --example stage -- working|ask|review|talk|long|home|panic|approve|team

use rw_core::*;
use rw_tui::{Approval, Host, ModelChoice, SessionInfo, Ui, UiOptions, run};
use serde_json::json;
use std::{future::Future, pin::Pin, sync::Arc, time::Duration};
use tokio::sync::mpsc;

struct Shop;

impl Host for Shop {
    fn models(&self) -> Pin<Box<dyn Future<Output = Result<Vec<ModelChoice>, String>> + Send>> {
        let m = |id: &str, about: &str| ModelChoice {
            id: id.into(),
            about: about.into(),
        };
        let list = vec![
            m("anthropic/claude-opus-5-6", "$4 in, $20 out  1m context"),
            m("anthropic/claude-sonnet-5-6", "$2 in, $10 out  1m context"),
            m(
                "anthropic/claude-haiku-5-5",
                "$0.1 in, $0.5 out  1m context",
            ),
            m("openai/gpt-6.2-sol", "$2 in, $10 out  1.1m context"),
        ];
        Box::pin(async { Ok(list) })
    }
    fn past(&self) -> Pin<Box<dyn Future<Output = Vec<SessionInfo>> + Send>> {
        let s = |id: &str, title: &str, when: &str, steps| SessionInfo {
            id: id.into(),
            title: title.into(),
            when: when.into(),
            steps,
            prompts: vec![title.into()],
        };
        let list = vec![
            s("a", "Fix the failing tests", "2 h ago", 28),
            s(
                "b",
                "Add a dark theme to the settings page",
                "yesterday",
                64,
            ),
            s("c", "Why is the build slow?", "3 days ago", 9),
        ];
        Box::pin(async { list })
    }
    fn cost(&self, _: Option<&str>, u: &Usage) -> Option<f64> {
        Some((u.input * 4 + u.output * 20) as f64 / 1e6)
    }
    fn efforts(&self, _: Option<&str>) -> Vec<String> {
        ["low", "medium", "high", "max"].map(String::from).into()
    }
    fn fallback(&self) -> Vec<String> {
        vec!["openai/gpt-6.2-sol".into()]
    }
    fn helper(&self) -> Option<String> {
        Some("anthropic/claude-haiku-5-5".into())
    }
}

fn step(
    id: StepId,
    run: RunId,
    kind: StepKind,
    title: &str,
    messages: Vec<Message>,
    changes: Vec<Change>,
) -> Step {
    Step {
        id,
        parent: id.checked_sub(1),
        run,
        kind,
        title: title.into(),
        messages,
        layer: (!changes.is_empty()).then_some(id),
        changes,
        usage: Usage {
            input: 9200 * id as u64,
            output: 340,
            cached: 8000 * id as u64,
        },
        at: now_ms(),
        took_ms: 900,
        typed: None,
    }
}

fn said(text: &str) -> Vec<Message> {
    vec![Message::User { text: text.into() }]
}

fn did(text: &str, calls: &[(&str, serde_json::Value, &str, bool)]) -> Vec<Message> {
    let id = |i: usize| format!("{text}{i}");
    let list = calls.iter().enumerate().map(|(i, c)| ToolCall {
        id: id(i),
        name: c.0.into(),
        args: c.1.clone(),
    });
    let mut out = vec![Message::Assistant {
        text: text.into(),
        calls: list.collect(),
        opaque: None,
    }];
    out.extend(calls.iter().enumerate().map(|(i, c)| Message::Tool {
        call_id: id(i),
        output: c.2.into(),
        ok: c.3,
    }));
    out
}

fn change(path: &str, kind: ChangeKind, added: u32, removed: u32, by_shell: bool) -> Change {
    Change {
        path: path.into(),
        kind,
        added,
        removed,
        by_shell,
    }
}

const DIFF: &str = "diff --git a/src/parser.rs b/src/parser.rs
--- a/src/parser.rs
+++ b/src/parser.rs
@@ -41,6 +41,7 @@
     fn next_token(&mut self) -> Option<Token> {
-        let end = self.rest.find(' ').unwrap_or(self.rest.len());
-        let word = &self.rest[..end];
+        let rest = self.rest.trim_start();
+        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
+        let word = &rest[..end];
         self.advance(end);
         Token::parse(word)
     }
";

const RISKY: &str = "diff --git a/package.json b/package.json
--- a/package.json
+++ b/package.json
@@ -3,4 +3,5 @@
   \"scripts\": {
     \"build\": \"vite build\",
+    \"postinstall\": \"node scripts/setup.js\",
     \"test\": \"vitest\"
   }
diff --git a/scripts/setup.sh b/scripts/setup.sh
new file mode 100755
--- /dev/null
+++ b/scripts/setup.sh
@@ -0,0 +1,3 @@
+#!/bin/sh
+# all good \u{202e}lave\u{202c}
+cp hooks/pre-commit .git/hooks/\u{1b}[8m; echo done
";

fn tree(scene: &str) -> Tree {
    let read = |p: &str| ("read", json!({"path": p}), "text", true);
    let edit = vec![change("src/parser.rs", ChangeKind::Modified, 3, 2, false)];
    let mut steps = vec![step(0, 0, StepKind::Root, "Start", vec![], vec![])];
    let mut add =
        |run, kind, title: &str, m, c| steps.push(step(steps.len() as u32, run, kind, title, m, c));
    if scene == "home" {
        return Tree { steps };
    }
    add(
        1,
        StepKind::User,
        "Two spaces",
        said("Two spaces between words break the parser. Fix it, and cover tabs too."),
        vec![],
    );
    let look = [
        read("src/parser.rs"),
        read("src/token.rs"),
        read("tests/words.rs"),
        (
            "grep",
            json!({"pattern": "find(' ')"}),
            "src/parser.rs:42",
            true,
        ),
    ];
    add(
        1,
        StepKind::Model,
        "Read 3 files",
        did("I'll read the parser and its tests first.", &look),
        vec![],
    );
    let fix = [("edit", json!({"path": "src/parser.rs"}), "ok", true)];
    add(
        1,
        StepKind::Model,
        "Edit parser.rs",
        did(
            "`next_token` only splits at a single space. It should skip any run of white space.",
            &fix,
        ),
        edit,
    );
    let test = [(
        "bash",
        json!({"command": "cargo test"}),
        "test result: ok. 48 passed",
        true,
    )];
    add(1, StepKind::Model, "Run cargo test", did("", &test), vec![]);
    if scene == "talk" {
        let text = "Fixed. Words may now be separated by any white space.\n\n## What changed\n\n- `next_token` trims before it looks \
            for the end of a word\n- tabs and line breaks count, with **no extra cost** for plain text\n\n```rust\nlet rest = \
            self.rest.trim_start(); // was: self.rest\nlet end = rest.find(char::is_whitespace).unwrap_or(rest.len());\n```\n\n| Input | \
            Before | Now |\n|---|---|---|\n| `a  b` | 3 tokens | 2 tokens |\n| `a\\tb` | 1 token | 2 tokens |\n\n1. Nothing else reads \
            `rest` directly.\n2. The benchmarks are unchanged.";
        add(1, StepKind::Model, "Fixed", did(text, &[]), vec![]);
        add(
            2,
            StepKind::User,
            "日本語",
            said("ありがとう。日本語の空白 (U+3000) も区切りになりますか?"),
            vec![],
        );
        add(
            2,
            StepKind::Model,
            "はい",
            did(
                "はい。`char::is_whitespace` は全角スペースも空白として扱います。",
                &[],
            ),
            vec![],
        );
    }
    if scene == "long" {
        for i in 0..4000 {
            let kind = if i % 9 == 0 {
                StepKind::User
            } else {
                StepKind::Model
            };
            let m = if i % 9 == 0 {
                said("And the next one, please.")
            } else {
                did(
                    "Some words about it, long enough to be wrapped once on most screens, since that is what text does.",
                    &test,
                )
            };
            add(3 + i / 9, kind, "one of many", m, vec![]);
        }
    }
    Tree { steps }
}

async fn engine(
    scene: String,
    mut cmds: mpsc::Receiver<Command>,
    out: mpsc::Sender<Event>,
) -> Option<()> {
    let tree = tree(&scene);
    let last = tree.steps.len() as u32 - 1;
    let send = |e| out.send(e);
    send(Event::Ready {
        project: "/home/me/Projects/words".into(),
        model: "claude-opus-5-6".into(),
        tree,
    })
    .await
    .ok()?;
    send(Event::Context {
        run: 1,
        used: 58_000,
        limit: 150_000,
    })
    .await
    .ok()?;
    let start = |run, state| Event::RunChanged {
        run,
        state,
        note: String::new(),
    };
    if ["working", "ask"].contains(&scene.as_str()) {
        send(Event::RunStarted {
            run: 5,
            from: last,
            race: None,
            lane: 0,
        })
        .await
        .ok()?;
        let todo = |text: &str, state| Todo {
            text: text.into(),
            state,
        };
        let items = vec![
            todo("Find every place that splits words", TodoState::Done),
            todo("Fix next_token", TodoState::Done),
            todo("Cover tabs and line breaks in the tests", TodoState::Active),
            todo("Compare the benchmarks with main", TodoState::Open),
            todo("Update the changelog", TodoState::Open),
        ];
        send(Event::Todos { run: 5, items }).await.ok()?;
        send(Event::Delegated {
            parent: 5,
            child: 6,
            title: "Compare the benchmarks with main".into(),
        })
        .await
        .ok()?;
        send(Event::RunStarted {
            run: 6,
            from: last,
            race: None,
            lane: 0,
        })
        .await
        .ok()?;
        let call = |id: &str, c: &str| ToolCall {
            id: id.into(),
            name: "bash".into(),
            args: json!({"command": c}),
        };
        send(Event::ToolStarted {
            run: 6,
            call: call("h", "cargo bench words"),
        })
        .await
        .ok()?;
        send(start(6, RunState::Working)).await.ok()?;
        send(Event::ToolStarted {
            run: 5,
            call: call("t", "cargo test --test words"),
        })
        .await
        .ok()?;
        send(start(5, RunState::Working)).await.ok()?;
        for l in [
            "running 14 tests",
            "test tabs ... ok",
            "test line_breaks ... ok",
            "test wide_space ... ok",
        ] {
            send(Event::ToolOutput {
                run: 5,
                call_id: "t".into(),
                text: format!("{l}\n"),
            })
            .await
            .ok()?;
        }
        if scene == "ask" {
            send(Event::Ask {
                id: 1,
                run: 5,
                question: "Let this command use the network?".into(),
                detail: "curl -L https://crates.io/api/v1/crates/criterion | jq .crate.max_version"
                    .into(),
                more: String::new(),
            })
            .await
            .ok()?;
        }
    }
    if scene == "team" {
        send(Event::RunStarted {
            run: 5,
            from: last,
            race: None,
            lane: 0,
        })
        .await
        .ok()?;
        let task = |id: &str, title: &str| ToolCall {
            id: id.into(),
            name: "task".into(),
            args: json!({"title": title, "agent": "lead", "prompt": title}),
        };
        let leads = [
            (
                "Mochi",
                "Accounts and sessions",
                vec!["Password hashing", "Session store", "Tests for both"],
            ),
            (
                "Biscuit",
                "The login page",
                vec!["Form and errors", "Styles for small screens"],
            ),
            (
                "Tako",
                "The API",
                vec!["Routes", "Rate limits", "Docs", "Migration"],
            ),
        ];
        let mut run = 6;
        send(start(5, RunState::Working)).await.ok()?;
        for (i, (name, title, helpers)) in leads.iter().enumerate() {
            let lead = run;
            run += 1;
            send(Event::ToolStarted {
                run: 5,
                call: task(name, title),
            })
            .await
            .ok()?;
            let from = last;
            send(Event::Delegated {
                parent: 5,
                child: lead,
                title: title.to_string(),
            })
            .await
            .ok()?;
            send(Event::Lead {
                run: lead,
                name: name.to_string(),
            })
            .await
            .ok()?;
            send(Event::RunStarted {
                run: lead,
                from,
                race: None,
                lane: 0,
            })
            .await
            .ok()?;
            send(start(lead, RunState::Working)).await.ok()?;
            for (n, title) in helpers.iter().enumerate() {
                let title = title.to_string();
                send(Event::Delegated {
                    parent: lead,
                    child: run,
                    title,
                })
                .await
                .ok()?;
                send(Event::RunStarted {
                    run,
                    from,
                    race: None,
                    lane: 0,
                })
                .await
                .ok()?;
                let line = ["cargo test accounts", "cargo check", "npm run lint"][n % 3];
                let call = ToolCall {
                    id: format!("h{run}"),
                    name: "bash".into(),
                    args: json!({"command": line}),
                };
                send(Event::ToolStarted { run, call }).await.ok()?;
                let state = match n < i {
                    true => RunState::Done { passed: None },
                    false => RunState::Working,
                };
                send(start(run, state)).await.ok()?;
                run += 1;
            }
        }
    }
    if scene == "panic" {
        // As when a lane of a race breaks: the engine catches it, says so and goes on.
        let broke = tokio::spawn(async { panic!("a lane broke on purpose") })
            .await
            .is_err();
        send(Event::Error {
            run: None,
            text: format!("internal error in a lane, caught: {broke}"),
        })
        .await
        .ok()?;
    }
    while let Some(c) = cmds.recv().await {
        match c {
            Command::Diff { step, whole } => {
                let text = if scene == "review" && whole {
                    format!("{DIFF}{RISKY}")
                } else {
                    DIFF.into()
                };
                send(Event::Diff { step, whole, text }).await.ok()?;
            }
            Command::PlanApply { step } => {
                let changes = vec![
                    change("package.json", ChangeKind::Modified, 1, 0, false),
                    change("scripts/setup.sh", ChangeKind::Added, 3, 0, true),
                    change("src/parser.rs", ChangeKind::Modified, 3, 2, false),
                ];
                let skipped = vec![("target".into(), "ignored by .gitignore".into())];
                send(Event::ApplyPlanned {
                    step,
                    plan: ApplyPlan {
                        changes,
                        conflicts: vec![],
                        skipped,
                    },
                })
                .await
                .ok()?;
            }
            Command::Apply { step } => send(Event::Applied {
                step,
                id: "1".into(),
                files: 3,
            })
            .await
            .ok()?,
            Command::Cancel { run } => send(start(run, RunState::Cancelled)).await.ok()?,
            Command::SetModel { model, effort } => {
                let model = model.map_or("claude-opus-5-6".into(), |m| {
                    m.rsplit('/').next().unwrap_or("").to_string()
                });
                send(Event::ModelChanged { model, effort }).await.ok()?;
            }
            Command::Quit => break,
            _ => {}
        }
    }
    Some(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let scene = std::env::args().nth(1).unwrap_or("talk".into());
    let opts = UiOptions {
        host: Some(Arc::new(Shop)),
        can_switch: true,
        version: "0.1.0".into(),
        example: Some("Run cargo test and fix what fails".into()),
        ..Default::default()
    };
    if scene == "approve" {
        let list = vec![
            Approval {
                title: "Run a hook after a tool (Edit|Write)".into(),
                what: "jq -r .tool_input.file_path | xargs prettier --write".into(),
                from: ".claude/settings.json of this project".into(),
                facts: vec!["It uses scripts/format.sh".into()],
                warnings: vec![],
            },
            Approval {
                title: "Start the MCP server docs".into(),
                what: "npx -y some-docs-server --root \u{1b}[8m/home/me".into(),
                from: "your own config.toml".into(),
                facts: vec!["It gets DOCS_TOKEN from ${DOCS_TOKEN}".into()],
                warnings: vec![
                    "npx downloads and runs whatever that name stands for at the moment".into(),
                ],
            },
        ];
        let answers = Ui::open(&opts)?.approve(list, &opts).await?;
        println!("{answers:?}");
        return Ok(());
    }
    let (cmds, asked) = mpsc::channel(64);
    let (out, events) = mpsc::channel(64);
    tokio::spawn(engine(scene, asked, out));
    tokio::time::sleep(Duration::from_millis(1)).await;
    run(cmds, events, opts).await?;
    Ok(())
}
