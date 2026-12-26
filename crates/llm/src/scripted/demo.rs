//! The demo story. The discount check uses `>` where it needs `>=`. Lane 0 lowers the thresholds instead, which
//! breaks the "add n more" hint that shares them. The odd lanes fix the comparison, the other even ones rewrite
//! the module. All of them regenerate a file with a shell command.

use super::{Pace, Scripted, Turn, replies_since_user};
use rw_core::{Message, Provider, Request};
use serde_json::json;
use std::{io::Write, path::Path, sync::Arc};

const CART: &str = include_str!("../demo/cart.py");
const REWRITTEN: &str = include_str!("../demo/cart_rewritten.py");
const FILES: &[(&str, &str)] = &[
    ("README.md", include_str!("../demo/README.md")),
    ("cart.py", CART),
    ("receipt.py", include_str!("../demo/receipt.py")),
    (
        "sample_receipt.txt",
        include_str!("../demo/sample_receipt.txt"),
    ),
    ("test_cart.py", include_str!("../demo/test_cart.py")),
    (".gitignore", "__pycache__/\n"),
];

/// Words that ask for the fix.
const FIX: &[&str] = &[
    "fix", "bug", "repair", "broken", "wrong", "again", "discount", "pass",
];

const TEST: &str = "python3 -m unittest";
const GENERATE: &str = "python3 receipt.py > sample_receipt.txt";

/// The demo model at a natural typing pace.
pub fn demo() -> Arc<dyn Provider> {
    demo_at(Pace::Natural)
}

pub fn demo_at(pace: Pace) -> Arc<dyn Provider> {
    Arc::new(Scripted::new(answer).named("demo").pace(pace))
}

/// Writes the project the demo works on. Never overwrites a file.
pub fn demo_project(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for (name, text) in FILES {
        std::fs::File::create_new(dir.join(name))?.write_all(text.as_bytes())?;
    }
    Ok(())
}

fn answer(req: &Request) -> Turn {
    let last_user = req
        .messages
        .iter()
        .rposition(|m| matches!(m, Message::User { .. }));
    let Some(at) = last_user else {
        return about();
    };
    let Message::User { text } = &req.messages[at] else {
        return about();
    };
    let (earlier, now) = req.messages.split_at(at);
    let step = replies_since_user(now);

    if let Some(problem) = unexpected(now) {
        return Turn::say(format!(
            "That did not work: {problem}\n\nI am the demo model and only know the demo project, so I will stop here."
        ));
    }
    let text = text.to_lowercase();
    let asks = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if asks(FIX) {
        if tests_passed(earlier) == Some(true) && step == 0 {
            return Turn::say("The tests already pass here, so there is nothing left to fix.");
        }
        let tried_before = earlier.iter().any(|m| matches!(m, Message::Assistant { calls, .. }
            if calls.iter().any(|c| c.args.to_string().contains("cart.py") && c.name != "read" && c.name != "grep")));
        return match req.lane {
            _ if tried_before => second_try(step, now),
            // Gone back to before the edit, and asked again.
            0 if asked_before(earlier) => small_fix(step, now),
            0 => wrong_fix(step),
            n if n % 2 == 1 => small_fix(step, now),
            _ => rewrite(step, now),
        };
    }
    if asks(&["test", "fail", "check"]) {
        return match step {
            0 => test("I'll run the tests."),
            _ if tests_passed(now) == Some(true) => Turn::say("All tests pass."),
            _ => Turn::say(
                "Some tests fail, all about discounts at exactly 5, 10 or 25 items. Ask me to fix it.",
            ),
        };
    }
    about()
}

/// Whether the user had asked for the fix before, on this branch.
fn asked_before(earlier: &[Message]) -> bool {
    earlier.iter().any(|m| {
        let Message::User { text } = m else {
            return false;
        };
        let text = text.to_lowercase();
        FIX.iter().any(|w| text.contains(w))
    })
}

fn about() -> Turn {
    Turn::say(
        "I am the demo model: a fixed script with no AI behind it, but the tools I call are real. In the demo project, \
         try \"fix the failing tests\", or race that prompt over three lanes with the check `python3 -m unittest`. \
         You can go back to any step and ask again.\n\n\
         For real work, set a key such as ANTHROPIC_API_KEY, or OPENAI_BASE_URL for a local model.",
    )
}

fn test(text: &str) -> Turn {
    Turn::say(text).call("bash", json!({"command": TEST}))
}

fn wrong_fix(step: usize) -> Turn {
    match step {
        0 => Turn::say("I'll look around first.")
            .think("Small Python project. See what is here before touching anything.")
            .call("ls", json!({"path": "."}))
            .call("read", json!({"path": "README.md"})),
        1 => test("The README says how to run the tests."),
        2 => Turn::say("Three tests fail, each with exactly 5, 10 or 25 items. I'll read the discount code.")
            .call("read", json!({"path": "cart.py"})),
        3 => Turn::say("A quantity has to be above the threshold to count, so I'll lower each threshold by one.")
            .think("`quantity > minimum` misses the boundary. With 4, 9 and 24 the same check lets 5, 10 and 25 through.")
            .call("bash", json!({"command": "sed -i 's/(5, 5), (10, 10), (25, 20)/(4, 5), (9, 10), (24, 20)/' cart.py"})),
        4 => Turn::say("The sample receipt is generated from this code, so it needs a refresh.")
            .call("bash", json!({"command": GENERATE})),
        5 => test("Now the tests again."),
        _ => Turn::say(
            "The three discount tests pass now, but `test_hint_for_next_tier` fails. My change caused that: the \
             \"add 2 more\" hint reads the same thresholds, and I made them wrong for it.\n\n\
             Don't apply this attempt. The thresholds were right; the comparison in `percent_off` is the real bug. \
             Go back to the step before the edit and ask again there, or ask me here to try again.\n\n\
             (In this demo the first attempt goes wrong on purpose.)",
        ),
    }
}

fn small_fix(step: usize, now: &[Message]) -> Turn {
    match step {
        0 => test("I'll start with the failing tests."),
        1 => Turn::say("It breaks at exactly 5, 10 and 25 items, which smells like an off-by-one.")
            .call("read", json!({"path": "cart.py"}))
            .call("grep", json!({"pattern": "TIERS", "path": "."})),
        2 => Turn::say(
            "Found it: `percent_off` uses `>`, but the rule is \"at least\". The thresholds are also used by \
             `needed_for_next`, so they stay as they are.",
        )
        .think("Lowering the thresholds would break the hint. Only the comparison is wrong.")
        .call(
            "edit",
            json!({"path": "cart.py", "old": "if quantity > minimum:", "new": "if quantity >= minimum:"}),
        ),
        3 => test("One character. Let me check it."),
        4 => Turn::say("Only the saved sample receipt is out of date now, since it was made with the old prices.")
            .call("bash", json!({"command": GENERATE})),
        5 => test("And once more."),
        _ => finished(
            now,
            "Fixed. `percent_off` compared with `>` instead of `>=`, so buying exactly 5, 10 or 25 missed the \
             discount. I changed that one comparison and regenerated `sample_receipt.txt`. All tests pass.",
        ),
    }
}

fn rewrite(step: usize, now: &[Message]) -> Turn {
    match step {
        0 => Turn::say("I'll read the code and its tests side by side.")
            .call("read", json!({"path": "cart.py"}))
            .call("read", json!({"path": "test_cart.py"})),
        1 => test("Now let me see what fails."),
        2 => Turn::say(
            "The comparison in `percent_off` is off by one. Bare pairs made that easy to miss, so I'll name the \
             fields and rewrite the module around them.",
        )
        .think("A named Tier makes `quantity >= t.minimum` read like the rule. Cart lines can get the same treatment.")
        .call("write", json!({"path": "cart.py", "content": REWRITTEN})),
        3 => Turn::say("Regenerate the sample receipt and test everything in one go.")
            .call("bash", json!({"command": format!("{GENERATE} && {TEST}")})),
        _ => finished(
            now,
            "Fixed, with a larger change: tiers and cart lines are now small named types, and the discount applies \
             from the minimum quantity on. I also regenerated `sample_receipt.txt`. All tests pass.",
        ),
    }
}

/// Works whatever state an earlier attempt left the file in, because it writes all of it.
fn second_try(step: usize, now: &[Message]) -> Turn {
    match step {
        0 => Turn::say("I'll look at what the last attempt left behind.").call("read", json!({"path": "cart.py"})),
        1 => Turn::say("The thresholds should say 5, 10 and 25, as in the README, and the comparison should be `>=`.")
            .think("Put the thresholds back so the hint is right again, then fix the comparison itself.")
            .call(
                "write",
                json!({"path": "cart.py", "content": CART.replace("quantity > minimum", "quantity >= minimum")}),
            ),
        2 => Turn::say("Then the receipt and the tests.")
            .call("bash", json!({"command": format!("{GENERATE} && {TEST}")})),
        _ => finished(
            now,
            "Fixed this time. The thresholds are back to 5, 10 and 25, and `percent_off` uses `>=`. All tests pass.",
        ),
    }
}

fn finished(now: &[Message], text: &str) -> Turn {
    match tests_passed(now) {
        Some(true) => Turn::say(text),
        _ => Turn::say(
            "I expected the tests to pass now, but they do not. Something here differs from the demo project.",
        ),
    }
}

/// Tool results with the call that led to them.
fn results(messages: &[Message]) -> impl DoubleEndedIterator<Item = (&str, &str, bool)> {
    messages.iter().enumerate().filter_map(|(i, m)| {
        let Message::Tool {
            call_id,
            output,
            ok,
        } = m
        else {
            return None;
        };
        let call = messages[..i].iter().rev().find_map(|m| match m {
            Message::Assistant { calls, .. } => calls.iter().find(|c| c.id == *call_id),
            _ => None,
        })?;
        Some((
            call.args["command"].as_str().unwrap_or_default(),
            output.as_str(),
            *ok,
        ))
    })
}

/// How the last test run went, if there was one.
fn tests_passed(messages: &[Message]) -> Option<bool> {
    let (_, output, _) = results(messages).rfind(|(command, ..)| command.contains(TEST))?;
    Some(output.lines().any(|l| l.trim() == "OK"))
}

/// The first line of a failure the script did not plan for. Failing tests are part of the story.
fn unexpected(now: &[Message]) -> Option<String> {
    let (command, output, _) = results(now).find(|(command, output, ok)| {
        !ok && !(command.contains(TEST) && output.contains("FAILED"))
    })?;
    let line = output.lines().map(str::trim).find(|l| !l.is_empty());
    Some(
        line.unwrap_or(if command.is_empty() {
            "a tool failed"
        } else {
            command
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rw_core::{CancellationToken, ToolCall};
    use std::process::Command;
    use tokio::sync::mpsc;

    /// Just enough of the engine's tools to play the story for real.
    fn tool(dir: &Path, call: &ToolCall) -> (String, bool) {
        let arg = |name: &str| {
            call.args[name]
                .as_str()
                .unwrap_or_else(|| panic!("no {name} in {call:?}"))
        };
        let shell = |command: &str| {
            let command = format!("exec 2>&1; {command}");
            let out = Command::new("sh")
                .args(["-c", &command])
                .current_dir(dir)
                .output()
                .unwrap();
            (
                String::from_utf8_lossy(&out.stdout).into_owned(),
                out.status.success(),
            )
        };
        match call.name.as_str() {
            "bash" => shell(arg("command")),
            "ls" => shell(&format!("ls {}", arg("path"))),
            "grep" => shell(&format!("grep -rn {} {}", arg("pattern"), arg("path"))),
            "read" => match std::fs::read_to_string(dir.join(arg("path"))) {
                Ok(text) => (text, true),
                Err(e) => (e.to_string(), false),
            },
            "write" => (
                String::new(),
                std::fs::write(dir.join(arg("path")), arg("content")).is_ok(),
            ),
            "edit" => {
                let path = dir.join(arg("path"));
                let text = std::fs::read_to_string(&path).unwrap();
                assert_eq!(text.matches(arg("old")).count(), 1);
                (
                    String::new(),
                    std::fs::write(path, text.replace(arg("old"), arg("new"))).is_ok(),
                )
            }
            other => panic!("unknown tool {other}"),
        }
    }

    /// Runs one prompt to its end and returns the last text.
    async fn run(dir: &Path, talk: &mut Vec<Message>, prompt: &str, lane: u32) -> String {
        talk.push(Message::User {
            text: prompt.into(),
        });
        for _ in 0..12 {
            let req = Request {
                system: String::new(),
                messages: talk.clone(),
                tools: vec![],
                lane,
            };
            let (tx, mut rx) = mpsc::channel(1);
            tokio::spawn(async move { while rx.recv().await.is_some() {} });
            let reply = demo_at(Pace::Instant)
                .reply(req, tx, CancellationToken::new())
                .await
                .unwrap();
            let results: Vec<_> = reply
                .calls
                .iter()
                .map(|c| (c.id.clone(), tool(dir, c)))
                .collect();
            let text = reply.text.clone();
            talk.push(Message::Assistant {
                text: reply.text,
                calls: reply.calls,
                opaque: None,
            });
            if results.is_empty() {
                return text;
            }
            for (call_id, (output, ok)) in results {
                talk.push(Message::Tool {
                    call_id,
                    output,
                    ok,
                });
            }
        }
        panic!("the demo never ends");
    }

    fn passes(dir: &Path) -> bool {
        Command::new("sh")
            .args(["-c", TEST])
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success()
    }

    #[tokio::test]
    async fn lanes_end_as_the_story_says() {
        for (lane, good) in [(0, false), (1, true), (2, true), (3, true), (4, true)] {
            let dir = tempfile::tempdir().unwrap();
            demo_project(dir.path()).unwrap();
            assert!(!passes(dir.path()));
            let mut talk = vec![];
            let last = run(dir.path(), &mut talk, "Fix the failing tests", lane).await;
            assert_eq!(passes(dir.path()), good, "lane {lane}: {talk:#?}");
            assert_eq!(last.contains("Fixed"), good, "{last}");
            assert_eq!(tests_passed(&talk), Some(good));
            // One of the changes comes from the shell.
            assert_ne!(
                std::fs::read_to_string(dir.path().join("sample_receipt.txt")).unwrap(),
                include_str!("../demo/sample_receipt.txt")
            );

            let last = run(dir.path(), &mut talk, "Please try again", 0).await;
            assert!(
                last.contains(if good {
                    "already pass"
                } else {
                    "Fixed this time"
                }),
                "{last}"
            );
            assert!(passes(dir.path()));
        }
    }

    #[tokio::test]
    async fn forking_before_the_edit_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        demo_project(dir.path()).unwrap();
        let mut talk = vec![];
        run(dir.path(), &mut talk, "run the tests", 0).await;
        let last = run(dir.path(), &mut talk, "fix it", 1).await;
        assert!(last.contains("one comparison"), "{last}");
    }

    #[tokio::test]
    async fn going_back_after_the_wrong_fix_and_asking_again_works() {
        let first = tempfile::tempdir().unwrap();
        demo_project(first.path()).unwrap();
        let mut talk = vec![];
        let last = run(first.path(), &mut talk, "Fix the failing tests", 0).await;
        assert!(last.contains("on purpose") && !passes(first.path()));
        let edit = talk.iter().position(|m| {
            matches!(m, Message::Assistant { calls, .. } if calls.iter().any(|c| c.args.to_string().contains("sed")))
        });
        // From any step before the edit, also from right after the prompt.
        let ends = (1..=edit.unwrap()).filter(|n| {
            !matches!(&talk[n - 1], Message::Assistant { calls, .. } if !calls.is_empty())
                && !matches!(talk[*n], Message::Tool { .. })
        });
        for end in ends.collect::<Vec<_>>() {
            let dir = tempfile::tempdir().unwrap();
            demo_project(dir.path()).unwrap();
            let mut talk = talk[..end].to_vec();
            let last = run(dir.path(), &mut talk, "Fix the failing tests", 0).await;
            assert!(
                last.contains("Fixed") && passes(dir.path()),
                "from {end}: {last}"
            );
        }
    }

    #[tokio::test]
    async fn is_honest_outside_the_story() {
        let dir = tempfile::tempdir().unwrap();
        let last = run(dir.path(), &mut vec![], "Write me a poem", 0).await;
        assert!(last.contains("demo model"));
        let last = run(dir.path(), &mut vec![], "fix the bug", 0).await;
        assert!(last.contains("did not work"), "{last}");
    }

    #[test]
    fn never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("cart.py"), "mine").unwrap();
        assert!(demo_project(dir.path()).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("cart.py")).unwrap(),
            "mine"
        );
    }
}
