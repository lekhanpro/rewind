//! Short labels for the timeline.

use crate::text::one_line;
use rw_core::ToolCall;

const MAX: usize = 60;

pub fn of_prompt(text: &str) -> String {
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    one_line(first, MAX)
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
        "todo" => "Update the list".into(),
        "task" => format!("Ask an agent: {}", arg(&["title", "description"])),
        "fetch" => format!("Fetch {}", arg(&["url"])),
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
