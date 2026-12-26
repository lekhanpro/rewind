//! `rewind export`: one line of a session as markdown that a person can read.

use rw_core::*;
use rw_tui::clean;
use std::collections::BTreeMap;

/// Longer results are cut in the middle; the session has them whole.
const MAX_RESULT: usize = 4_000;

pub fn markdown(tree: &Tree, step: StepId, session: &str, project: &str) -> String {
    let path = tree.path(step);
    let steps: Vec<&Step> = path.iter().filter_map(|id| tree.get(*id)).collect();
    let title = steps.iter().find(|s| s.kind == StepKind::User);
    let title = title.map_or("Empty session".into(), |s| line(&s.title));
    let mut out = format!("# {title}\n\nProject {}, session {session}", line(project));
    let others = tree.steps.len() - steps.len();
    out.push_str(&match others {
        0 => ".\n".to_string(),
        n => format!(", up to step {step}. {n} steps on other branches are not shown.\n"),
    });
    let mut usage = Usage::default();
    let mut files: BTreeMap<String, (u32, u32, bool)> = BTreeMap::new();
    for s in &steps {
        usage += s.usage;
        for c in &s.changes {
            let f = files.entry(line(&c.path.to_string_lossy())).or_default();
            *f = (f.0 + c.added, f.1 + c.removed, f.2 | c.by_shell);
        }
        write(&mut out, s);
    }
    if !files.is_empty() {
        out.push_str("\n## Files changed\n\n");
        for (path, (added, removed, by_shell)) in files {
            let how = if by_shell { ", by a command" } else { "" };
            out.push_str(&format!("- {} +{added} -{removed}{how}\n", code(&path)));
        }
    }
    if usage != Usage::default() {
        out.push_str(&format!(
            "\n{} tokens sent, {} of them from the cache, and {} received.\n",
            usage.input, usage.cached, usage.output
        ));
    }
    out
}

fn write(out: &mut String, step: &Step) {
    if step.kind == StepKind::Root {
        return;
    }
    // The heading only changes with the speaker, so that a long run reads as one.
    let mut results = BTreeMap::new();
    for m in &step.messages {
        if let Message::Tool {
            call_id,
            output,
            ok,
        } = m
        {
            results.insert(call_id.as_str(), (output, ok));
        }
    }
    for m in &step.messages {
        match m {
            Message::Files { files } => {
                for f in files {
                    out.push_str(&format!("\nAttached: {}\n", clean(&f.name)));
                }
            }
            Message::User { text } => {
                // What the user typed, and below it what the model got for that.
                let typed = step.typed.as_ref().filter(|_| *m == step.messages[0]);
                let quoted = match typed {
                    Some(line) => format!("{}\n\n{}", clean(line), clean(text)),
                    None => clean(text),
                };
                let quoted: Vec<_> = quoted.trim().lines().map(|l| format!("> {l}")).collect();
                let who = if rw_core::by_user(text) {
                    "You"
                } else {
                    "Told to the model"
                };
                out.push_str(&format!("\n## {who}\n\n{}\n", quoted.join("\n")));
            }
            Message::Assistant { text, calls, .. } => {
                out.push_str(&format!("\n<!-- step {} -->\n", step.id));
                if !text.trim().is_empty() {
                    out.push_str(&format!("\n{}\n", clean(text).trim()));
                }
                for c in calls {
                    call(out, c, results.get(c.id.as_str()).copied());
                }
            }
            Message::Tool { .. } => {}
        }
    }
    if !step.changes.is_empty() {
        let names = step.changes.iter().map(|c| {
            let sign = match c.kind {
                ChangeKind::Added => "new",
                ChangeKind::Modified => "changed",
                ChangeKind::Deleted => "deleted",
            };
            format!("{} {sign}", code(&line(&c.path.to_string_lossy())))
        });
        out.push_str(&format!(
            "\n*Step {}: {}*\n",
            step.id,
            names.collect::<Vec<_>>().join(", ")
        ));
    }
}

fn call(out: &mut String, call: &ToolCall, result: Option<(&String, &bool)>) {
    let text = |key: &str| call.args[key].as_str().map(clean);
    let (what, body) = match call.name.as_str() {
        "bash" => ("Command".to_string(), text("command")),
        "write" => (
            format!("Write {}", code(&text("path").unwrap_or_default())),
            text("content"),
        ),
        "edit" => {
            let part = |mark: char, key: &str| {
                let text = text(key).unwrap_or_default();
                text.lines()
                    .map(|l| format!("{mark}{l}\n"))
                    .collect::<String>()
            };
            let diff = part('-', "old") + &part('+', "new");
            (
                format!("Edit {}", code(&text("path").unwrap_or_default())),
                Some(diff),
            )
        }
        name => {
            let args = clean(&call.args.to_string());
            (
                format!("Tool {}", code(name)),
                Some(args).filter(|a| a != "{}"),
            )
        }
    };
    out.push_str(&format!("\n**{what}**\n"));
    if let Some(body) = body.filter(|b| !b.trim().is_empty()) {
        out.push_str(&fenced(
            if call.name == "edit" { "diff" } else { "" },
            &body,
        ));
    }
    if let Some((output, ok)) = result
        && !output.trim().is_empty()
    {
        let how = if *ok { "Result" } else { "Failed" };
        out.push_str(&format!("\n<details><summary>{how}</summary>\n"));
        out.push_str(&fenced("", &clean(output)));
        out.push_str("\n</details>\n");
    }
}

/// With a fence longer than any in the text.
fn fenced(kind: &str, text: &str) -> String {
    let mut text = text.trim_end().to_string();
    if text.len() > MAX_RESULT {
        let near = |mut at: usize| {
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            at
        };
        let (a, b) = (near(MAX_RESULT / 2), near(text.len() - MAX_RESULT / 2));
        text = format!(
            "{}\n[... {} bytes left out ...]\n{}",
            &text[..a],
            b - a,
            &text[b..]
        );
    }
    let fence = "`".repeat(longest(&text).max(2) + 1);
    format!("\n{fence}{kind}\n{text}\n{fence}\n")
}

fn longest(text: &str) -> usize {
    let runs = text.split(|c| c != '`').map(str::len);
    runs.max().unwrap_or(0)
}

fn code(text: &str) -> String {
    match text.contains('`') {
        true => format!("`` {text} ``"),
        false => format!("`{text}`"),
    }
}

fn line(text: &str) -> String {
    clean(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_session_as_text() {
        let step = |id: u32, kind, messages| Step {
            id,
            parent: id.checked_sub(1),
            run: 1,
            kind,
            title: format!("t{id}"),
            messages,
            layer: None,
            changes: vec![],
            usage: Usage::default(),
            at: 0,
            took_ms: 0,
            typed: None,
        };
        let mut model = step(
            2,
            StepKind::Model,
            vec![
                Message::Assistant {
                    text: "On it.".into(),
                    calls: vec![ToolCall {
                        id: "a".into(),
                        name: "bash".into(),
                        args: json!({"command": "cat x.md"}),
                    }],
                    opaque: None,
                },
                Message::Tool {
                    call_id: "a".into(),
                    output: "\x1b[31m```\ncode\n```".into(),
                    ok: false,
                },
            ],
        );
        model.changes.push(Change {
            path: "a.rs".into(),
            kind: ChangeKind::Added,
            added: 3,
            removed: 0,
            by_shell: true,
        });
        let user = Message::User {
            text: "do\nit".into(),
        };
        let tree = Tree {
            steps: vec![
                step(0, StepKind::Root, vec![]),
                step(1, StepKind::User, vec![user]),
                model,
            ],
        };
        let text = markdown(&tree, 2, "s", "/p\x1b[2J");
        assert!(
            text.starts_with("# t1\n\nProject /p, session s.\n"),
            "{text}"
        );
        for part in [
            "> do\n> it\n",
            "**Command**\n\n```\ncat x.md\n```",
            "````\n```\ncode\n```\n````",
            "- `a.rs` +3 -0, by a command",
        ] {
            assert!(text.contains(part), "{part:?} in {text}");
        }
        assert!(!text.contains('\x1b'));
        assert!(markdown(&tree, 1, "s", "p").contains("1 steps on other branches"));
        assert!(fenced("", &"é".repeat(9000)).len() < 5000);
    }
}
