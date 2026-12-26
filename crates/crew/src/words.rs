//! What a tool call does, in the words a person would use. Guests name their tools their own way.

use crate::{state::Tool, text::one_line};
use rw_core::ToolCall;
use serde_json::Value;

pub(crate) fn tool(call: &ToolCall) -> Tool {
    let arg = |names: &[&str]| {
        let found = names.iter().find_map(|n| call.args.get(n)?.as_str());
        one_line(found.unwrap_or(""))
    };
    let file = || arg(&["path", "file_path", "filename"]);
    let (now, done, object, quiet) = match call.name.to_lowercase().as_str() {
        "read" | "read_file" => ("Reading", "Read", file(), true),
        "ls" | "list" | "list_dir" => ("Looking around", "Looked around", file(), true),
        "grep" | "glob" | "search" => (
            "Searching for",
            "Searched for",
            arg(&["pattern", "query"]),
            true,
        ),
        "write" | "write_file" => ("Writing", "Wrote", file(), false),
        "edit" | "multiedit" | "apply_patch" => ("Editing", "Edited", file(), false),
        "bash" | "shell" | "exec" => ("Running", "Ran", arg(&["command", "cmd"]), false),
        "check" => (
            "Checking with",
            "Checked with",
            arg(&["command", "cmd"]),
            false,
        ),
        "fetch" | "webfetch" => ("Fetching", "Fetched", arg(&["url"]), false),
        "websearch" | "web_search" => (
            "Searching the web for",
            "Searched the web for",
            arg(&["query"]),
            false,
        ),
        "task" | "agent" => (
            "Handing over",
            "Handed over",
            arg(&["title", "description", "prompt"]),
            false,
        ),
        "todo" | "todowrite" | "plan" => ("Planning", "Planned", String::new(), true),
        _ => {
            let args = match &call.args {
                Value::Object(o) if o.is_empty() => String::new(),
                Value::Null => String::new(),
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let args: String = args.chars().take(400).collect();
            (
                "Using",
                "Used",
                one_line(&format!("{} {args}", call.name)),
                false,
            )
        }
    };
    Tool {
        id: call.id.clone(),
        now,
        done,
        object,
        quiet,
        ok: None,
        ended: None,
        output: String::new(),
        added: 0,
        removed: 0,
    }
}
