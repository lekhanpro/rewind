//! What a tool call does, in the words a person would use.

use crate::clean::one_line;
use rw_buddy::Act;
use rw_core::ToolCall;
use serde_json::Value;

fn arg<'a>(call: &'a ToolCall, names: &[&str]) -> &'a str {
    names
        .iter()
        .find_map(|n| call.args.get(n)?.as_str())
        .unwrap_or("")
}

pub fn path(call: &ToolCall) -> &str {
    arg(call, &["path", "file_path"])
}

pub fn command(call: &ToolCall) -> Option<&str> {
    Some(arg(call, &["command", "cmd"])).filter(|c| !c.is_empty())
}

/// Reading and searching, which leave no trace and can share a line.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Quiet {
    Read,
    Search,
    List,
}

pub fn quiet(call: &ToolCall) -> Option<Quiet> {
    Some(match call.name.as_str() {
        "read" => Quiet::Read,
        "grep" | "glob" => Quiet::Search,
        "ls" => Quiet::List,
        _ => return None,
    })
}

/// The verb while it happens, the verb afterwards, and what it is done to.
pub fn words(call: &ToolCall) -> (&'static str, &'static str, String) {
    let file = || one_line(path(call));
    let here = |p: &str| p.is_empty() || p == ".";
    match call.name.as_str() {
        "read" => ("Reading", "Read", file()),
        "write" => ("Writing", "Wrote", file()),
        "edit" => ("Editing", "Edited", file()),
        "bash" => ("Running", "Ran", one_line(command(call).unwrap_or(""))),
        "check" => (
            "Checking with",
            "Checked with",
            one_line(command(call).unwrap_or("")),
        ),
        "ls" if here(path(call)) => ("Looking around", "Looked around", String::new()),
        "ls" => ("Listing", "Listed", file()),
        "grep" | "glob" => {
            let what = one_line(arg(call, &["pattern"]));
            let what = match path(call) {
                p if here(p) => what,
                p => format!("{what} in {}", one_line(p)),
            };
            ("Searching for", "Searched for", what)
        }
        "code" => {
            let what = one_line(arg(call, &["symbol", "path"]));
            match arg(call, &["action"]) {
                "uses" => ("Looking for uses of", "Looked for uses of", what),
                "map" => (
                    "Looking at the map of the code",
                    "Looked at the map of the code",
                    what,
                ),
                _ => ("Looking up", "Looked up", what),
            }
        }
        "fetch" => ("Fetching", "Fetched", one_line(arg(call, &["url"]))),
        "web_search" => (
            "Searching the web for",
            "Searched the web for",
            one_line(arg(call, &["query"])),
        ),
        "load_tools" => {
            let names = call.args["names"].as_array().into_iter().flatten();
            let names: Vec<_> = names.filter_map(Value::as_str).collect();
            match names.is_empty() {
                true => (
                    "Looking for tools with",
                    "Looked for tools with",
                    one_line(arg(call, &["search"])),
                ),
                false => ("Adding tools", "Added tools", one_line(&names.join(", "))),
            }
        }
        "task" => (
            "Handing over",
            "Handed over",
            one_line(arg(call, &["title", "prompt"])),
        ),
        "goal" => {
            let reached = call.args.get("reached").and_then(Value::as_bool);
            let did = match reached {
                Some(true) => "Reached the goal:",
                _ => "The goal is not reached:",
            };
            (
                "Looking at the goal",
                did,
                one_line(arg(call, &["evidence"])),
            )
        }
        "ask" => ("Asking", "Asked", one_line(arg(call, &["question"]))),
        "todo" => ("Planning", "Updated the list", String::new()),
        "job" => {
            let what = one_line(arg(call, &["name", "command"]));
            match arg(call, &["action"]) {
                "start" => (
                    "Starting in the background",
                    "Started in the background",
                    one_line(command(call).unwrap_or("")),
                ),
                "stop" => ("Stopping", "Stopped", what),
                "output" => ("Reading the output of", "Read the output of", what),
                "watch" => ("Watching", "Watches", what),
                _ => ("Looking at what runs", "Looked at what runs", String::new()),
            }
        }
        "terminal" => {
            let what = one_line(arg(call, &["name", "command"]));
            match arg(call, &["action"]) {
                "start" => (
                    "Opening a terminal for",
                    "Opened a terminal for",
                    one_line(command(call).unwrap_or("")),
                ),
                "keys" => {
                    let press = call.args["press"].as_array().into_iter().flatten();
                    let press: Vec<_> = press.filter_map(Value::as_str).collect();
                    let what = format!("{} {}", arg(call, &["text"]), press.join(" "));
                    ("Typing", "Typed", one_line(what.trim()))
                }
                "stop" => ("Closing the terminal", "Closed the terminal", what),
                _ => ("Looking at the terminal", "Looked at the terminal", what),
            }
        }
        "workflow" => {
            let what = one_line(arg(call, &["name", "resume"]));
            ("Running the workflow", "Ran the workflow", what)
        }
        "remember" => (
            "Remembering",
            "Remembered",
            one_line(arg(call, &["text", "note", "fact"])),
        ),
        other => {
            let args = match &call.args {
                Value::Object(o) if o.is_empty() => String::new(),
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            ("Using", "Used", one_line(&format!("{other} {args}")))
        }
    }
}

const TESTS: &[&str] = &[
    "test", "pytest", "unittest", "jest", "vitest", "rspec", "clippy", "lint", "tsc", "mypy",
    "check", "tox", "nextest", "phpunit",
];

pub fn is_test(call: &ToolCall) -> bool {
    call.name == "check"
        || command(call).is_some_and(|c| {
            c.split(|c: char| !c.is_alphanumeric() && c != '_')
                .any(|w| TESTS.contains(&w))
        })
}

/// Whether the exit code can be that of the test: with `cargo test | tail` or `cargo test; ls` it is another one's.
pub fn tells(call: &ToolCall) -> bool {
    let Some(line) = command(call) else {
        return is_test(call);
    };
    let line = line.trim().trim_end_matches(';');
    is_test(call) && (line.contains("pipefail") || !line.contains(['|', ';', '\n']))
}

/// Whether the sandbox is the likely reason for a failure.
pub fn was_blocked(output: &str) -> bool {
    blocked(output).is_some()
}

/// What the sandbox kept a call from, when that is the likely reason for its failure.
pub fn blocked(output: &str) -> Option<&'static str> {
    const NETWORK: &str = "no network in the sandbox";
    const FILES: &str = "stopped by the sandbox";
    [
        ("Temporary failure in name resolution", NETWORK),
        ("Could not resolve host", NETWORK),
        ("Network is unreachable", NETWORK),
        ("Read-only file system", FILES),
        ("Operation not permitted", FILES),
        ("outside the project", "outside the project"),
    ]
    .into_iter()
    .find_map(|(s, why)| output.contains(s).then_some(why))
}

/// Why a call that failed was never made. The engine says so only in words, which are meant for the model. A command
/// that ran ends with its exit code, so none can pretend to have been refused.
pub fn refused(call: &ToolCall, output: &str) -> Option<String> {
    let output = output.trim();
    if output.contains("[exit code ") {
        return None;
    }
    if let Some(why) =
        output.strip_prefix("A hook of the user refused this call, so nothing was done: ")
    {
        return Some(format!("a hook said no: {}", first_line(why)));
    }
    if output.starts_with("The user refused network access") {
        return Some("you said no to the network".into());
    }
    let no = [
        "The user did not allow this, so nothing was done.",
        "The user refused this call, so nothing was done.",
        "The user does not want this remembered.",
        "The user did not want this workflow, so nothing was started.",
    ];
    if no.iter().any(|n| output.starts_with(n)) {
        return Some("you said no".into());
    }
    let outside = command(call).is_none() && output.contains("is outside the project.");
    outside.then(|| "it is outside the project".into())
}

fn first_line(text: &str) -> String {
    one_line(text.lines().next().unwrap_or(""))
}

/// The same while the user is asked whether it may.
pub fn wants(call: &ToolCall) -> &'static str {
    match call.name.as_str() {
        "read" => "Wants to read",
        "write" => "Wants to write",
        "edit" => "Wants to edit",
        "bash" => "Wants to run",
        "check" => "Wants to check with",
        "fetch" => "Wants to fetch",
        "task" => "Wants to hand over",
        "workflow" => "Wants to run the workflow",
        "remember" => "Wants to remember",
        "job" => "Wants to keep running",
        "ask" => "Asks",
        _ => "Wants to use",
    }
}

/// What came of a question, in words for the one who answered it. The model reads the same as said by the user.
pub fn answer(text: &str) -> String {
    let line = |l: &str| {
        for (old, new) in [
            ("The user chose: ", "You chose "),
            ("The user wrote: ", "You wrote "),
        ] {
            if let Some(what) = l.strip_prefix(old) {
                return format!("{new}{what}");
            }
        }
        match l.starts_with("The user gave no answer.") {
            true => "You gave no answer, so it does what seems best".into(),
            false => l.into(),
        }
    };
    text.lines().map(line).collect::<Vec<_>>().join("\n")
}

/// What a call had said until the user stopped it. None when it ended by itself.
pub fn stopped(output: &str) -> Option<&str> {
    let end = output.trim_end();
    let end = end
        .strip_suffix("[cancelled by user]")
        .or_else(|| end.strip_suffix("cancelled by user"))?;
    (end.is_empty() || end.ends_with('\n')).then(|| end.trim_end())
}

/// A call that was made and did not work.
pub fn failed(call: &ToolCall) -> Option<&'static str> {
    Some(match call.name.as_str() {
        "read" => "Could not read",
        "write" => "Could not write",
        "edit" => "Could not edit",
        "ls" => "Could not list",
        "fetch" => "Could not fetch",
        _ => return None,
    })
}

/// What a refused call would have done.
pub fn undone(call: &ToolCall) -> &'static str {
    match call.name.as_str() {
        "read" => "Did not read",
        "write" => "Did not write",
        "edit" => "Did not edit",
        "bash" => "Did not run",
        "check" => "Did not check with",
        "ls" => "Did not list",
        "grep" | "glob" => "Did not search for",
        "fetch" => "Did not fetch",
        "web_search" => "Did not search the web for",
        "task" => "Did not hand over",
        "workflow" => "Did not start the workflow",
        "remember" => "Did not remember",
        "ask" => "Did not ask",
        "job" => "Did not keep running",
        _ => "Did not use",
    }
}

#[cfg(test)]
#[test]
fn only_the_test_itself_says_that_it_passed() {
    let tells = |line: &str| {
        tells(&ToolCall {
            id: String::new(),
            name: "bash".into(),
            args: serde_json::json!({ "command": line }),
        })
    };
    assert!(
        tells("npm test")
            && tells("cd a && cargo test 2>&1")
            && tells("set -o pipefail; npm test | tail -5")
    );
    for line in [
        "npm test 2>&1 | tail -25",
        "npm test; ls",
        "npm test\necho done",
        "npm test || true",
        "ls",
    ] {
        assert!(!tells(line), "{line}");
    }
}

pub fn act(call: &ToolCall) -> Act {
    match call.name.as_str() {
        "read" | "grep" | "glob" | "ls" | "fetch" | "web_search" => Act::Read,
        "write" | "edit" => Act::Type,
        "check" => Act::Test,
        _ if is_test(call) => Act::Test,
        "bash" => Act::Run,
        _ => Act::Think,
    }
}

/// "Read 4 files, searched twice".
pub fn merged(calls: &[&ToolCall]) -> String {
    let count = |k| calls.iter().filter(|c| quiet(c) == Some(k)).count();
    let times = |n: usize| match n {
        1 => "once".to_string(),
        2 => "twice".to_string(),
        n => format!("{n} times"),
    };
    let mut seen: Vec<&str> = calls
        .iter()
        .filter(|c| quiet(c) == Some(Quiet::Read))
        .map(|c| path(c))
        .collect();
    seen.sort_unstable();
    seen.dedup();
    let mut parts = vec![];
    match seen.as_slice() {
        [] => {}
        [one] => parts.push(format!("read {}", one_line(one))),
        [a, b] => parts.push(format!("read {} and {}", one_line(a), one_line(b))),
        many => parts.push(format!("read {} files", many.len())),
    }
    match (count(Quiet::Search), calls) {
        (0, _) => {}
        (1, [one]) => parts.push(format!("searched for {}", words(one).2)),
        (n, _) => parts.push(format!("searched {}", times(n))),
    }
    match count(Quiet::List) {
        0 => {}
        1 => parts.insert(0, "looked around".into()),
        n => parts.insert(0, format!("looked around {}", times(n))),
    }
    let s = parts.join(", ");
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| {
        f.to_uppercase().collect::<String>() + c.as_str()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall {
            id: "x".into(),
            name: name.into(),
            args,
        }
    }

    #[test]
    fn lines_say_what_happened() {
        let read = |p| call("read", json!({"path": p}));
        let (a, b, c) = (read("a.py"), read("b.py"), read("c.py"));
        let g = call("grep", json!({"pattern": "TIERS", "path": "."}));
        assert_eq!(merged(&[&a]), "Read a.py");
        assert_eq!(merged(&[&a, &b, &g]), "Read a.py and b.py, searched once");
        assert_eq!(
            merged(&[&a, &b, &c, &a, &g, &g]),
            "Read 3 files, searched twice"
        );
        assert_eq!(merged(&[&g]), "Searched for TIERS");
        assert!(is_test(&call(
            "bash",
            json!({"command": "python3 -m unittest"})
        )));
        assert!(!is_test(&call("bash", json!({"command": "echo contest"}))));
    }
}
