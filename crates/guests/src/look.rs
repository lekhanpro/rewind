//! Gives the tools of guests the names and arguments that Rewind's own have, so that they are shown the same way and
//! another model can read them later.

use serde_json::{Map, Value, json};
use std::path::Path;

pub struct Look {
    pub name: String,
    pub args: Value,
    /// Files it edits itself, rather than with a command. Relative to the project.
    pub edits: Vec<String>,
}

/// A path as the user knows it: without the project's folder in front. Others stay whole.
pub fn short(path: &str, project: &Path) -> String {
    match Path::new(path).strip_prefix(project) {
        Ok(rest) if rest.as_os_str().is_empty() => ".".into(),
        Ok(rest) => rest.to_string_lossy().into_owned(),
        Err(_) => path.into(),
    }
}

/// Whether a path a guest names lies in the project, whatever dots it has.
pub fn inside(path: &str, project: &Path) -> bool {
    let path = Path::new(path);
    let rest = match path.is_absolute() {
        true => path.strip_prefix(project).ok(),
        false => Some(path),
    };
    let up = |r: &Path| {
        let mut parts = r.components();
        parts.any(|c| matches!(c, std::path::Component::ParentDir))
    };
    rest.is_some_and(|r| !up(r))
}

fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| !s.is_empty())
}

/// The first of `keys` that has text.
fn first<'a>(args: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| text(&args[*k]))
}

/// Tools of Claude Code.
pub fn claude(name: &str, input: &Value, project: &Path) -> Look {
    let path = first(input, &["file_path", "path", "notebook_path"]).map(|p| short(p, project));
    let edit = |args: Value| Look {
        name: if name == "Write" { "write" } else { "edit" }.into(),
        args,
        edits: path.clone().into_iter().collect(),
    };
    let plain = |name: &str, args: Value| Look {
        name: name.into(),
        args,
        edits: vec![],
    };
    match name {
        "Bash" => plain("bash", some(&[("command", &input["command"])])),
        "Read" => plain(
            "read",
            some(&[
                ("path", &json!(path)),
                ("offset", &input["offset"]),
                ("limit", &input["limit"]),
            ]),
        ),
        "Write" => edit(some(&[
            ("path", &json!(path)),
            ("content", &input["content"]),
        ])),
        "Edit" => edit(some(&[
            ("path", &json!(path)),
            ("old", &input["old_string"]),
            ("new", &input["new_string"]),
            ("replace_all", &input["replace_all"]),
        ])),
        "NotebookEdit" => edit(some(&[
            ("path", &json!(path)),
            ("new", &input["new_source"]),
        ])),
        "Glob" => plain(
            "glob",
            some(&[("pattern", &input["pattern"]), ("path", &json!(path))]),
        ),
        "Grep" => plain(
            "grep",
            some(&[
                ("pattern", &input["pattern"]),
                ("path", &json!(path)),
                ("glob", &input["glob"]),
            ]),
        ),
        "WebFetch" => plain("fetch", some(&[("url", &input["url"])])),
        "Agent" | "Task" => plain(
            "task",
            some(&[
                ("title", &input["description"]),
                ("prompt", &input["prompt"]),
                ("agent", &input["subagent_type"]),
            ]),
        ),
        _ => plain(name, object(input)),
    }
}

/// A tool call of the Agent Client Protocol, which has a kind, a title for people, and whatever input the agent uses.
pub fn acp(call: &Value, project: &Path) -> Look {
    let input = &call["rawInput"];
    let title = text(&call["title"]).unwrap_or("tool");
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let mut paths: Vec<String> = vec![];
    let diffs = list(&call["content"]);
    let diffs: Vec<&Value> = diffs.iter().filter(|c| c["type"] == "diff").collect();
    let locations = list(&call["locations"]);
    for found in diffs.iter().copied().chain(&locations) {
        if let Some(path) = text(&found["path"]).map(|p| short(p, project))
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    let path = paths.first().cloned().or_else(|| {
        let named = first(
            input,
            &["path", "file_path", "filePath", "file", "absolute_path"],
        );
        named.map(|p| short(p, project))
    });
    let look = |name: &str, args: Value| Look {
        name: name.into(),
        args,
        edits: vec![],
    };
    match call["kind"].as_str().unwrap_or("other") {
        "execute" => {
            let command = match &input["command"] {
                Value::Array(words) => {
                    let words = words.iter().filter_map(Value::as_str);
                    words.collect::<Vec<_>>().join(" ")
                }
                v => text(v).or(text(&input["cmd"])).unwrap_or(title).to_string(),
            };
            look("bash", json!({"command": command}))
        }
        "edit" | "delete" | "move" => {
            let args = match (diffs.first(), &path) {
                (Some(d), Some(p)) if d["oldText"].is_string() => {
                    json!({"path": p, "old": d["oldText"], "new": d["newText"]})
                }
                (Some(d), Some(p)) => json!({"path": p, "content": d["newText"]}),
                (None, Some(p)) => json!({"path": p, "title": title}),
                (_, None) => json!({"title": title}),
            };
            let whole = args.get("content").is_some();
            Look {
                name: if whole { "write" } else { "edit" }.into(),
                args,
                edits: path.into_iter().chain(paths.into_iter().skip(1)).collect(),
            }
        }
        "read" if path.is_some() => look("read", json!({"path": path})),
        "search" => {
            let pattern = first(input, &["pattern", "query", "regex"]).unwrap_or(title);
            look("grep", json!({"pattern": pattern}))
        }
        "fetch" => {
            let url = first(input, &["url", "query"]).unwrap_or(title);
            look("fetch", json!({"url": url}))
        }
        _ => {
            let mut args = object(input);
            if let Some(args) = args.as_object_mut() {
                args.entry("title").or_insert(title.into());
            }
            look(text(&call["name"]).unwrap_or("tool"), args)
        }
    }
}

/// An item of Codex. None for those that are no tools.
pub fn codex(item: &Value, project: &Path) -> Option<Look> {
    let plain = |name: &str, args: Value| Look {
        name: name.into(),
        args,
        edits: vec![],
    };
    Some(match item["type"].as_str()? {
        "commandExecution" => {
            let command = match &item["command"] {
                Value::Array(words) => {
                    let words = words.iter().filter_map(Value::as_str);
                    words.collect::<Vec<_>>().join(" ")
                }
                v => v.as_str().unwrap_or_default().to_string(),
            };
            plain("bash", json!({"command": command}))
        }
        "fileChange" => {
            let changes = item["changes"].as_array().cloned().unwrap_or_default();
            let paths = changes.iter().filter_map(|c| text(&c["path"]));
            let paths: Vec<String> = paths.map(|p| short(p, project)).collect();
            let diffs = changes.iter().filter_map(|c| text(&c["diff"]));
            let diff = diffs.collect::<Vec<_>>().join("\n");
            Look {
                name: "edit".into(),
                args: json!({"path": paths.join(", "), "diff": diff}),
                edits: paths,
            }
        }
        "mcpToolCall" => plain(
            item["tool"].as_str().unwrap_or("tool"),
            object(&item["arguments"]),
        ),
        "dynamicToolCall" => plain(
            item["tool"].as_str().unwrap_or("tool"),
            object(&item["arguments"]),
        ),
        // The documentation has the first name, the published schema the second.
        "collabToolCall" | "collabAgentToolCall" => plain(
            "task",
            some(&[("title", &item["tool"]), ("prompt", &item["prompt"])]),
        ),
        "webSearch" => plain("web_search", some(&[("query", &item["query"])])),
        "imageView" => {
            let path = text(&item["path"]).map(|p| short(p, project));
            plain("read", json!({"path": path}))
        }
        _ => return None,
    })
}

/// Those that are not null.
fn some(pairs: &[(&str, &Value)]) -> Value {
    let pairs = pairs.iter().filter(|(_, v)| !v.is_null());
    let map: Map<String, Value> = pairs.map(|(k, v)| (k.to_string(), (*v).clone())).collect();
    map.into()
}

fn object(v: &Value) -> Value {
    match v {
        Value::Object(_) => v.clone(),
        Value::Null => json!({}),
        other => json!({"input": other}),
    }
}

/// The start and the end of a text that is too long.
pub fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.into();
    }
    let (mut head, mut tail) = (max / 2, text.len() - max / 2);
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    let left = tail - head;
    format!(
        "{}\n[... {left} bytes left out ...]\n{}",
        &text[..head],
        &text[tail..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "/work/app";

    #[test]
    fn claude_tools_look_like_ours() {
        let of = |name: &str, input: Value| claude(name, &input, Path::new(AT));
        let edit = of(
            "Edit",
            json!({"file_path": "/work/app/src/a.rs", "old_string": "a", "new_string": "b"}),
        );
        assert_eq!(
            (edit.name.as_str(), &edit.edits[..]),
            ("edit", &["src/a.rs".to_string()][..])
        );
        assert_eq!(
            edit.args,
            json!({"path": "src/a.rs", "old": "a", "new": "b"})
        );
        let bash = of("Bash", json!({"command": "ls", "description": "x"}));
        assert_eq!(
            (bash.name.as_str(), bash.args),
            ("bash", json!({"command": "ls"}))
        );
        let other = of("mcp__x__y", json!("text"));
        assert_eq!(
            (other.name.as_str(), other.args),
            ("mcp__x__y", json!({"input": "text"}))
        );
        assert_eq!(
            of("Read", json!({"file_path": "/etc/passwd"})).args["path"],
            "/etc/passwd"
        );
    }

    #[test]
    fn acp_tools_look_like_ours() {
        let of = |call: Value| acp(&call, Path::new(AT));
        let run = of(
            json!({"kind": "execute", "title": "Run ls", "rawInput": {"command": ["ls", "-l"]}}),
        );
        assert_eq!(
            (run.name.as_str(), run.args),
            ("bash", json!({"command": "ls -l"}))
        );
        let bare = of(json!({"kind": "execute", "title": "ls"}));
        assert_eq!(bare.args, json!({"command": "ls"}));
        let edit = of(json!({"kind": "edit", "title": "Edit", "content": [
            {"type": "diff", "path": "/work/app/a", "oldText": "1", "newText": "2"},
            {"type": "diff", "path": "/work/app/b", "oldText": null, "newText": "3"},
        ]}));
        assert_eq!(edit.args, json!({"path": "a", "old": "1", "new": "2"}));
        assert_eq!(edit.edits, ["a", "b"]);
        let new = of(
            json!({"kind": "edit", "content": [{"type": "diff", "path": "/work/app/b", "newText": "3"}]}),
        );
        assert_eq!(
            (new.name.as_str(), new.args),
            ("write", json!({"path": "b", "content": "3"}))
        );
        let odd = of(json!({"title": "Think", "rawInput": null}));
        assert_eq!(
            (odd.name.as_str(), odd.args),
            ("tool", json!({"title": "Think"}))
        );
        assert_eq!(of(json!({})).name, "tool");
    }

    #[test]
    fn codex_items_look_like_ours() {
        let of = |item: Value| codex(&item, Path::new(AT));
        let edit = of(
            json!({"type": "fileChange", "changes": [{"path": "/work/app/a", "kind": "add", "diff": "+x"}]}),
        );
        assert_eq!(edit.unwrap().edits, ["a"]);
        assert!(of(json!({"type": "agentMessage"})).is_none() && of(json!({})).is_none());
    }

    #[test]
    fn only_paths_in_the_project_are_inside() {
        let at = Path::new(AT);
        for yes in ["/work/app/a", "a/b", "/work/app"] {
            assert!(inside(yes, at), "{yes}");
        }
        for no in [
            "/work/app/../x",
            "../x",
            "/work/application",
            "/etc",
            "a/../../b",
        ] {
            assert!(!inside(no, at), "{no}");
        }
    }

    #[test]
    fn long_texts_keep_both_ends() {
        let cut = cut(&"é".repeat(100), 21);
        assert!(cut.starts_with("éé") && cut.ends_with("é") && cut.contains("bytes left out"));
    }
}
