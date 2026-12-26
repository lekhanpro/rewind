//! Short labels for the timeline.

use crate::text::one_line;
use rw_core::{Message, StepKind, ToolCall, Tree};

const MAX: usize = 60;

pub fn of_prompt(text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    one_line(first, MAX)
}

/// A name for the whole session, from the first task in it. None when nothing was said yet.
pub fn of_session(tree: &Tree) -> Option<String> {
    named(tree, true).or_else(|| named(tree, false))
}

/// With `task`, only from a message that asks for something.
pub fn named(tree: &Tree, task: bool) -> Option<String> {
    let steps = tree.steps.iter().filter(|s| s.kind == StepKind::User);
    let mut names = steps.filter_map(|s| {
        let Some(Message::User { text }) = s.messages.first() else {
            return None;
        };
        if s.title.starts_with("! ") {
            // A command the user ran by hand.
            return (!task).then(|| s.title.clone());
        }
        // Commands from files keep what was typed as their title.
        let said = match s.title.starts_with('/') {
            true => s.title.as_str(),
            false => text,
        };
        let mut name = task_name(said);
        if name.is_empty() && !task {
            // Better than nothing to tell it from others.
            name = of_prompt(said);
        }
        (!task || name.split_whitespace().count() > 1 || name.starts_with('/')).then_some(name)
    });
    names.find(|n| !n.is_empty())
}

fn task_name(text: &str) -> String {
    const POLITE: &[&str] = &[
        "hi",
        "hello",
        "hey",
        "ok",
        "okay",
        "please",
        "can you",
        "could you",
        "would you",
        "i want you to",
        "i need you to",
        "i'd like you to",
        "so",
        "now",
        "/plan",
        "/goal",
    ];
    let text = one_line(text, 400);
    let mut rest = text.as_str();
    loop {
        rest = rest.trim_start_matches([' ', ',', '!', '.', ':', '-', '#', '*']);
        let cut = POLITE.iter().find_map(|p| {
            let start = rest.get(..p.len())?;
            let after = rest[p.len()..].chars().next();
            let whole = after.is_none_or(|c| !c.is_alphanumeric());
            (start.eq_ignore_ascii_case(p) && whole).then_some(p.len())
        });
        match cut {
            Some(n) => rest = &rest[n..],
            None => break,
        }
    }
    let end = [". ", "? ", "! "].iter().filter_map(|e| rest.find(e)).min();
    let rest = rest[..end.unwrap_or(rest.len())].trim_end_matches(['.', '?', '!', ' ']);
    let mut chars = rest.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    one_line(&(first.unwrap_or_default() + chars.as_str()), MAX)
}

pub fn of_reply(text: &str, calls: &[ToolCall]) -> String {
    let acts = |c: &&ToolCall| matches!(c.name.as_str(), "write" | "edit" | "bash" | "task");
    let mut labels: Vec<String> = calls.iter().filter(acts).map(of_call).collect();
    if labels.is_empty() {
        labels = calls.iter().map(of_call).collect();
    }
    let mut seen = std::collections::HashSet::new();
    labels.retain(|l| seen.insert(l.clone()));
    match labels.as_slice() {
        [] => first_sentence(text),
        [one] => one_line(one, MAX),
        [first, rest @ ..] => format!("{} +{} more", one_line(first, MAX - 9), rest.len()),
    }
}

fn of_call(call: &ToolCall) -> String {
    let arg = |names: &[&str]| {
        names
            .iter()
            .find_map(|n| call.args.get(n)?.as_str())
            .unwrap_or("")
    };
    let path = arg(&["path", "file_path"]);
    let file = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    let label = match call.name.as_str() {
        "read" => format!("Read {file}"),
        "write" => format!("Write {file}"),
        "edit" => format!("Edit {file}"),
        "bash" => format!("Run {}", of_prompt(arg(&["command"]))),
        "ls" if file.is_empty() || file == "." => "List files".into(),
        "ls" => format!("List {file}"),
        "grep" => format!("Search {}", arg(&["pattern"])),
        "glob" => format!("Find {}", arg(&["pattern"])),
        "code" => match arg(&["symbol", "path"]) {
            "" => "Look at the map of the code".into(),
            what => format!("Look up {what}"),
        },
        "todo" => "Update the list".into(),
        "task" => format!("Ask an agent: {}", arg(&["title", "description"])),
        "ask" => format!("Ask you: {}", arg(&["question"])),
        "goal" => "Report on the goal".into(),
        "fetch" => format!("Fetch {}", arg(&["url"])),
        "load_tools" => "Look for tools".into(),
        "web_search" => format!("Search the web for {}", arg(&["query"])),
        other => format!("Call {other}"),
    };
    label.trim().to_string()
}

fn first_sentence(text: &str) -> String {
    let line = of_prompt(text);
    let line = line.trim_start_matches(['#', '*', ' ']);
    let end = line.find(". ").map_or(line.len(), |i| i + 1);
    match &line[..end] {
        "" => "Empty reply".into(),
        s => s.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "1".into(),
            name: name.into(),
            args,
        }
    }

    #[test]
    fn sessions_are_named_after_the_first_task() {
        for (said, name) in [
            (
                "Hi! Could you please fix the login bug? It fails.",
                "Fix the login bug",
            ),
            ("/plan add a dark theme", "Add a dark theme"),
            ("so\nnow add\ntests.", "Add tests"),
            ("please", ""),
            ("sort v1.2 files", "Sort v1.2 files"),
            ("Socks are missing", "Socks are missing"),
            ("été, s'il vous plaît", "Été, s'il vous plaît"),
        ] {
            assert_eq!(task_name(said), name);
        }
        let step = |n: usize, title: &str, text: &str| {
            let step = json!({
                "id": n, "parent": n - 1, "run": 1, "kind": "user", "title": title,
                "messages": [{"role": "user", "text": text}], "layer": null, "changes": [],
                "usage": {"input": 0, "output": 0, "cached": 0}, "at": 0, "took_ms": 0,
            });
            serde_json::from_value(step).unwrap()
        };
        let of = |steps: Vec<rw_core::Step>| of_session(&Tree { steps });
        assert_eq!(of(vec![]), None);
        let hi = || step(1, "hello", "hello");
        assert_eq!(of(vec![hi()]).as_deref(), Some("hello"));
        let run = || step(2, "! ls", "I ran this command");
        assert_eq!(of(vec![run(), hi()]).as_deref(), Some("! ls"));
        let all = vec![
            hi(),
            run(),
            step(3, "fix it now", "fix it now"),
            step(4, "more work", "more work"),
        ];
        assert_eq!(of(all).as_deref(), Some("Fix it now"));
        let skill = step(1, "/review the api", "A long text from a file.");
        assert_eq!(of(vec![skill]).as_deref(), Some("/review the api"));
    }

    #[test]
    fn titles() {
        let edit = call("edit", json!({"path": "shop/cart.py"}));
        let read = call("read", json!({"path": "a.py"}));
        let run = call("bash", json!({"command": "python3 -m unittest\n"}));
        assert_eq!(of_reply("", &[read.clone(), edit.clone()]), "Edit cart.py");
        assert_eq!(
            of_reply("", std::slice::from_ref(&run)),
            "Run python3 -m unittest"
        );
        assert_eq!(of_reply("", &[edit, run]), "Edit cart.py +1 more");
        assert_eq!(of_reply("All good. More.", &[]), "All good.");
        assert_eq!(of_reply("", &[call("edit", json!("{bro"))]), "Edit");
        assert_eq!(of_prompt("\n fix it\nplease"), "fix it");
    }
}
