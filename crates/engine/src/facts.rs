//! What the user should know when a run is done, from what is on record and not from what the model says: which files
//! changed, whether anything was tested after that, and what is left.

use crate::text::one_line;
use rw_core::*;
use std::collections::BTreeMap;

/// Words in a command that say that it checks something.
const CHECKS: &[&str] = &[
    "test", "tests", "pytest", "unittest", "check", "clippy", "lint", "eslint", "ruff", "mypy",
    "pyright", "tsc", "vet", "build", "compile", "make", "ctest", "nextest", "rspec", "phpunit",
    "jest", "vitest", "tox", "verify",
];
/// Commands that only look or move things about, whatever else their line says.
const NO_CHECKS: &[&str] = &[
    "cat", "ls", "grep", "rg", "echo", "printf", "sed", "awk", "head", "tail", "find", "git", "cp",
    "mv", "rm", "mkdir", "touch", "wc", "diff", "which", "chmod", "ln", "export", "tee", "sleep",
    "curl", "less", "file", "stat", "pip", "sort", "command", "type", "test", "[",
];

/// The part of a command line that checks something, and whether its exit code is that of the whole line.
fn check(line: &str) -> Option<(String, bool)> {
    let mut from = 0;
    let mut found = None;
    // Good enough for what models write; a separator in quotes at worst hides a check.
    let parts = line.split_inclusive(['\n', ';', '|', '&']);
    for part in parts {
        let to = from + part.len();
        let words = part.trim_end_matches(['\n', ';', '|', '&']);
        let mut names = words
            .split_whitespace()
            .skip_while(|w| w.contains('=') || ["time", "env", "timeout", "sudo"].contains(w));
        let first = names.clone().next().unwrap_or("");
        let is_word = |w: &str| {
            let w = w.rsplit('/').next().unwrap_or(w);
            w.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|w| CHECKS.contains(&w))
        };
        if !NO_CHECKS.contains(&first) && names.any(is_word) {
            // Only && passes a failure on.
            let rest = line[to..].trim_start_matches('&');
            let ends = match line[..to].chars().next_back() {
                Some('&') if !line[to..].starts_with('&') => false,
                Some('|' | ';' | '\n') => rest.trim().is_empty(),
                _ => !rest.contains(['|', ';', '\n']),
            };
            // "2>&1" was cut in the middle.
            let words = words.trim().trim_end_matches("2>").trim_end();
            found = Some((words.to_string(), ends));
        }
        from = to;
    }
    found
}

/// The part of the command that checks something, when its own exit code does not come through.
pub fn unsure(line: &str) -> Option<String> {
    let (what, whole) = check(line)?;
    (!whole).then(|| one_line(&what, 80))
}

/// `steps` are those of the run, oldest first. `open` counts what is not done of the model's own list.
pub fn about(steps: &[&Step], open: (usize, usize), left_out: &[String]) -> String {
    let mut files: BTreeMap<String, ChangeKind> = BTreeMap::new();
    let mut last_check: Option<(String, bool, bool)> = None;
    let mut changed_since = false;
    for step in steps {
        for c in &step.changes {
            let path = c.path.display().to_string();
            match (files.get(&path), c.kind) {
                (Some(ChangeKind::Added), ChangeKind::Deleted) => drop(files.remove(&path)),
                (Some(ChangeKind::Added), _) => {}
                (_, kind) => drop(files.insert(path, kind)),
            }
        }
        let Some(Message::Assistant { calls, .. }) = step.messages.first() else {
            continue;
        };
        // What a check leaves behind, such as a snapshot, is no reason to run it again.
        let mut by_shell = step.changes.iter().any(|c| c.by_shell);
        for call in calls {
            let ok = step.messages.iter().any(
                |m| matches!(m, Message::Tool { call_id, ok: true, .. } if *call_id == call.id),
            );
            match call.name.as_str() {
                "write" | "edit" | "task" if ok && !step.changes.is_empty() => changed_since = true,
                "bash" => match check(call.args["command"].as_str().unwrap_or("")) {
                    Some((line, whole)) => {
                        last_check = Some((line, whole, ok));
                        changed_since = false;
                    }
                    None if by_shell => {
                        changed_since = true;
                        by_shell = false;
                    }
                    None => {}
                },
                _ => {}
            }
        }
    }
    let mut out = vec![];
    if !files.is_empty() {
        let names: Vec<&str> = files.keys().take(3).map(String::as_str).collect();
        let more = match files.len() {
            n if n > names.len() => format!(" and {} more", n - names.len()),
            _ => String::new(),
        };
        let s = if files.len() == 1 { "" } else { "s" };
        out.push(format!(
            "{} file{s} changed: {}{more}.",
            files.len(),
            names.join(", ")
        ));
    }
    match last_check {
        Some((line, whole, ok)) => {
            let line = one_line(&line, 60);
            let when = match (changed_since, files.is_empty()) {
                (true, _) => ", but files changed after that",
                (false, true) => "",
                (false, false) => " after the last change",
            };
            out.push(match (whole, ok) {
                (true, true) => format!("`{line}` passed{when}."),
                (true, false) => format!(
                    "`{line}` failed the last time it ran{}.",
                    if changed_since { when } else { "" }
                ),
                (false, _) => format!("`{line}` ran{when}, but its exit code was not kept."),
            });
        }
        None if !files.is_empty() => out.push("No test or build was run.".into()),
        None => {}
    }
    if open.0 > 0 {
        out.push(format!(
            "{} of {} items on its list are not done.",
            open.0, open.1
        ));
    }
    if let [first, rest @ ..] = left_out {
        let more = match rest.len() {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        out.push(format!(
            "Ignored by git, so not part of an apply: {first}{more}."
        ));
    }
    out.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_are_recognised() {
        let c = |l: &str| check(l).map(|c| (c.0, c.1));
        let yes = |l: &str, part: &str, whole| assert_eq!(c(l), Some((part.into(), whole)), "{l}");
        yes("cargo test", "cargo test", true);
        yes(
            "cd app && FOO=1 npm run test:unit",
            "FOO=1 npm run test:unit",
            true,
        );
        yes(
            "python3 -m unittest 2>&1 | tail -5",
            "python3 -m unittest",
            false,
        );
        yes("make || true", "make", false);
        yes("./run_tests.sh; echo done", "./run_tests.sh", false);
        yes("make && ls", "make", true);
        for no in [
            "cat test.py",
            "grep -r test .",
            "ls tests",
            "git diff && echo test",
            "",
            "python x.py",
            "[ -f test ]",
        ] {
            assert_eq!(c(no), None, "{no}");
        }
    }

    fn step(
        calls: &[(&str, serde_json::Value, bool)],
        changes: &[(&str, bool, ChangeKind)],
    ) -> Step {
        let call = |(n, c): (usize, &(&str, serde_json::Value, bool))| ToolCall {
            id: n.to_string(),
            name: c.0.into(),
            args: c.1.clone(),
        };
        let mut messages = vec![Message::Assistant {
            text: String::new(),
            calls: calls.iter().enumerate().map(call).collect(),
            opaque: None,
        }];
        messages.extend(calls.iter().enumerate().map(|(n, c)| Message::Tool {
            call_id: n.to_string(),
            output: String::new(),
            ok: c.2,
        }));
        let change = |c: &(&str, bool, ChangeKind)| Change {
            path: c.0.into(),
            kind: c.2,
            added: 1,
            removed: 0,
            by_shell: c.1,
        };
        Step {
            id: 1,
            parent: Some(0),
            run: 1,
            kind: StepKind::Model,
            title: String::new(),
            messages,
            layer: None,
            changes: changes.iter().map(change).collect(),
            usage: Usage::default(),
            at: 0,
            took_ms: 0,
            typed: None,
        }
    }

    #[test]
    fn notes_say_what_happened() {
        let note = |steps: &[Step]| about(&steps.iter().collect::<Vec<_>>(), (0, 0), &[]);
        let bash = |l: &str, ok| ("bash", json!({"command": l}), ok);
        let edit = || ("edit", json!({}), true);
        let changed = |p| (p, false, ChangeKind::Modified);
        assert_eq!(note(&[step(&[("read", json!({}), true)], &[])]), "");
        let one = || step(&[edit()], &[changed("a.rs")]);
        assert_eq!(
            note(&[one()]),
            "1 file changed: a.rs. No test or build was run."
        );
        assert_eq!(
            note(&[
                one(),
                step(
                    &[bash("make test", true)],
                    &[("snap", true, ChangeKind::Added)]
                )
            ]),
            "2 files changed: a.rs, snap. `make test` passed after the last change."
        );
        assert_eq!(
            note(&[step(&[bash("make test", false)], &[]), one()]),
            "1 file changed: a.rs. `make test` failed the last time it ran, but files changed after that."
        );
        assert_eq!(
            note(&[one(), step(&[bash("make test | tail", true)], &[])]),
            "1 file changed: a.rs. `make test` ran after the last change, but its exit code was not kept."
        );
        assert_eq!(
            note(&[step(&[bash("make test", true)], &[])]),
            "`make test` passed."
        );
        // Made and deleted again.
        let made = step(
            &[bash("python gen.py", true)],
            &[("tmp", true, ChangeKind::Added)],
        );
        let gone = step(
            &[bash("rm tmp", true)],
            &[("tmp", true, ChangeKind::Deleted)],
        );
        assert_eq!(note(&[made, gone]), "");
        let all = one();
        assert_eq!(
            about(&[&all], (1, 4), &["out/x".into(), "out/y".into()]),
            "1 file changed: a.rs. No test or build was run. 1 of 4 items on its list are not done. Ignored by git, so not \
             part of an apply: out/x and 1 more."
        );
    }
}
