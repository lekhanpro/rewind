//! How tool calls, and the files they change, look in an editor.

use crate::editor::{Edit, MAX_TEXT};
use crate::patch;
use crate::text::{block, clean, code, head, inside, one_line};
use rw_core::*;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Results are for a quick look; the model gets more.
const MAX_RESULT: usize = 20_000;
/// More diffs than this would bury the conversation.
pub const MAX_DIFFS: usize = 60;

/// The task list is shown as a plan and not as a call.
pub fn is_plan(call: &ToolCall) -> bool {
    call.name == "todo"
}

/// Arguments by any of the names models use for them. The engine accepts the same ones, also as text.
pub struct Args(Value);

impl Args {
    pub fn of(call: &ToolCall) -> Self {
        Self(match &call.args {
            Value::String(raw) => serde_json::from_str(raw).unwrap_or_default(),
            other => other.clone(),
        })
    }

    pub fn str(&self, names: &[&str]) -> &str {
        let found = names.iter().find_map(|n| self.0.get(n)?.as_str());
        found.unwrap_or("")
    }

    pub fn path(&self, project: &Path) -> Option<PathBuf> {
        match self.str(&["path", "file_path"]) {
            "" => None,
            path => inside(path, project),
        }
    }
}

/// The name of a client's tool call. Calls are only unique within their run.
pub fn id(run: RunId, call: &str) -> String {
    format!("{run}-{call}")
}

pub fn text(text: impl Into<String>) -> Value {
    json!({"type": "content", "content": {"type": "text", "text": text.into()}})
}

pub fn location(project: &Path, path: &Path, line: Option<u32>) -> Value {
    let mut out = json!({"path": project.join(path)});
    if let Some(line) = line {
        out["line"] = line.into();
    }
    out
}

pub fn diff(project: &Path, edit: &Edit) -> Value {
    json!({"type": "diff", "path": project.join(&edit.path), "oldText": edit.old, "newText": edit.new})
}

/// The first line that differs, from 1.
pub fn first_change(edit: &Edit) -> Option<u32> {
    let old = edit.old.as_deref()?.lines();
    let same = old
        .zip(edit.new.lines())
        .take_while(|(a, b)| a == b)
        .count();
    Some(same as u32 + 1)
}

/// What a call looks like when it begins, without its status.
pub fn begin(run: RunId, call: &ToolCall, project: &Path) -> Value {
    let args = Args::of(call);
    let path = args.path(project);
    let shown = path.as_deref().map(|p| match p.to_string_lossy() {
        p if p.is_empty() => "the project".to_string(),
        p => one_line(&p, 200),
    });
    let shown = shown.unwrap_or_else(|| one_line(args.str(&["path", "file_path"]), 200));
    let place = if shown.is_empty() {
        "the project"
    } else {
        &shown
    };
    let pattern = || code(&one_line(args.str(&["pattern"]), 100));
    let mut line = None;
    let (kind, title) = match call.name.as_str() {
        "read" => {
            line = args.0["offset"].as_u64().map(|n| n as u32);
            let from = line.map_or(String::new(), |n| format!(" from line {n}"));
            ("read", format!("Read {place}{from}"))
        }
        "write" => ("edit", format!("Write {place}")),
        "edit" => ("edit", format!("Edit {place}")),
        "ls" => ("read", format!("List {place}")),
        "grep" => ("search", format!("Search {place} for {}", pattern())),
        "glob" => ("search", format!("Find {} in {place}", pattern())),
        "code" => (
            "search",
            format!("Look up {}", one_line(args.str(&["symbol", "path"]), 300)),
        ),
        "bash" | "check" => ("execute", one_line(args.str(&["command"]), 500)),
        "task" => (
            "think",
            format!(
                "Agent: {}",
                one_line(args.str(&["title", "description"]), 120)
            ),
        ),
        "fetch" => (
            "fetch",
            format!("Read {}", one_line(args.str(&["url"]), 300)),
        ),
        "web_search" => (
            "fetch",
            format!("Search the web for {}", one_line(args.str(&["query"]), 300)),
        ),
        "skill" => (
            "read",
            format!(
                "Use the skill {}",
                one_line(args.str(&["name", "skill"]), 80)
            ),
        ),
        "remember" => ("other", "Remember a note".into()),
        "goal" => ("other", "Look at the goal".into()),
        "ask" => ("other", one_line(args.str(&["question"]), 300)),
        name => match name.strip_prefix("mcp__").and_then(|n| n.split_once("__")) {
            Some((server, tool)) => (
                "other",
                format!("{} ({})", one_line(tool, 80), one_line(server, 40)),
            ),
            None => ("other", one_line(name, 80)),
        },
    };
    let title = if title.trim().is_empty() {
        call.name.clone()
    } else {
        title
    };
    // Whole files are in the diff already.
    let input = match (call.name.as_str(), &call.args) {
        ("write" | "edit", _) => json!({"path": args.str(&["path", "file_path"])}),
        (_, args) => args.clone(),
    };
    let mut out = json!({
        "toolCallId": id(run, &call.id),
        "title": title,
        "name": call.name,
        "kind": kind,
        "rawInput": input,
    });
    let touches = matches!(call.name.as_str(), "read" | "write" | "edit");
    if let Some(path) = path.filter(|_| touches) {
        out["locations"] = json!([location(project, &path, line)]);
    }
    if call.name == "bash" {
        // The title may be cut, and what runs must be there in full.
        out["content"] = json!([text(command(args.str(&["command"])))]);
    }
    out
}

pub fn command(line: &str) -> String {
    block(&clean(line), "sh")
}

/// The change of a file as far as the arguments of a call tell it, for when nobody saw the file itself.
pub fn guess(call: &ToolCall, project: &Path) -> Option<Edit> {
    let args = Args::of(call);
    let (old, new) = match call.name.as_str() {
        "edit" => (
            Some(args.str(&["old", "old_string"])),
            args.str(&["new", "new_string"]),
        ),
        "write" => (None, args.str(&["content"])),
        _ => return None,
    };
    let path = args.path(project)?;
    Some(Edit {
        path,
        old: old.map(String::from),
        new: new.into(),
    })
}

/// Whether `edit` can be what `call` did.
pub fn fits(call: &ToolCall, edit: &Edit) -> bool {
    let args = Args::of(call);
    match call.name.as_str() {
        "write" => edit.new == args.str(&["content"]),
        // Line ends may have been adapted to the file.
        _ => args
            .str(&["new", "new_string"])
            .lines()
            .all(|l| edit.new.contains(l)),
    }
}

/// What a call gave back.
pub fn result(call: &ToolCall, output: &str) -> Vec<Value> {
    let output = clean(output);
    if output.trim().is_empty() {
        return vec![];
    }
    let shown = head(&output, MAX_RESULT);
    let shown = match call.name.as_str() {
        // Written to be read.
        "task" => shown,
        "read" => block(&shown, language(Args::of(call).str(&["path", "file_path"]))),
        "bash" | "check" => {
            let line = command(Args::of(call).str(&["command"]));
            format!("{line}\n\n{}", block(&shown, ""))
        }
        _ => block(&shown, ""),
    };
    vec![text(shown)]
}

fn language(path: &str) -> &str {
    let end = path.rsplit(['/', '.']).next().unwrap_or("");
    if path.contains('.') && end.len() < 12 && end.bytes().all(|b| b.is_ascii_alphanumeric()) {
        end
    } else {
        ""
    }
}

/// Files that a step changed, as content for a tool call.
#[derive(Default)]
pub struct Files {
    pub list: Vec<(PathBuf, Value)>,
}

impl Files {
    /// Reads both sides of everything a step changed. What cannot be shown is named in words.
    pub async fn of(files: &dyn rw_core::Files, project: &Path, step: &Step) -> Files {
        let Some(layer) = step.layer.filter(|_| !step.changes.is_empty()) else {
            return Files::default();
        };
        if step.changes.len() > MAX_DIFFS {
            let what = format!("{} files changed.", step.changes.len());
            return Files {
                list: vec![(PathBuf::new(), text(what))],
            };
        }
        let patches = files.diff(layer, false).await.unwrap_or_default();
        let patches = patch::parse(&patches);
        let mut list = vec![];
        for change in &step.changes {
            let patch = patches
                .iter()
                .find(|p| p.path == change.path && !p.binary && !p.link);
            let shown = match patch {
                Some(patch) => both(files, layer, patch).await,
                None => None,
            };
            let shown = match shown {
                Some(edit) => diff(project, &edit),
                None => text(line(change)),
            };
            list.push((change.path.clone(), shown));
        }
        Files { list }
    }

    /// Takes out what belongs to `path`.
    pub fn take(&mut self, path: &Path) -> Option<Value> {
        let i = self.list.iter().position(|f| f.0 == path)?;
        Some(self.list.remove(i).1)
    }
}

async fn both(
    files: &dyn rw_core::Files,
    layer: LayerId,
    patch: &patch::FilePatch,
) -> Option<Edit> {
    let new = match patch.deleted {
        true => String::new(),
        false => string(
            files
                .read(layer, &patch.path.to_string_lossy())
                .await
                .ok()??,
        )?,
    };
    let old = patch.undo(&new)?;
    Some(Edit {
        path: patch.path.clone(),
        old: (!patch.added).then_some(old),
        new,
    })
}

pub fn string(bytes: Vec<u8>) -> Option<String> {
    String::from_utf8(bytes)
        .ok()
        .filter(|t| t.len() <= MAX_TEXT)
}

/// One change in words.
pub fn line(c: &Change) -> String {
    let path = code(&c.path.to_string_lossy());
    match c.kind {
        ChangeKind::Deleted => format!("{path} deleted"),
        ChangeKind::Added if c.added == 1 => format!("{path} new, 1 line"),
        ChangeKind::Added => format!("{path} new, {} lines", c.added),
        ChangeKind::Modified => format!("{path} +{} -{}", c.added, c.removed),
    }
}

/// The entries of a plan.
pub fn entries(items: &[Todo]) -> Value {
    let entry = |t: &Todo| {
        let status = match t.state {
            TodoState::Open => "pending",
            TodoState::Active => "in_progress",
            TodoState::Done => "completed",
        };
        json!({"content": clean(&t.text), "priority": "medium", "status": status})
    };
    items.iter().map(entry).collect()
}

/// The list in a call of the todo tool.
pub fn todos(call: &ToolCall) -> Option<Vec<Todo>> {
    let args = Args::of(call).0;
    let items = args.get("items").or(args.get("todos"))?.as_array()?;
    let one = |i: &Value| {
        let of = |a: &str, b: &str| i.get(a).or(i.get(b)).and_then(Value::as_str);
        let state = match of("state", "status") {
            Some("done" | "completed") => TodoState::Done,
            Some("active" | "in_progress" | "doing") => TodoState::Active,
            _ => TodoState::Open,
        };
        Some(Todo {
            text: of("text", "content")?.into(),
            state,
        })
    };
    Some(items.iter().filter_map(one).collect())
}

/// Files that do something later without anyone starting them. These are never applied without a question.
pub fn acts_alone(path: &Path) -> bool {
    let whole = path.to_string_lossy().to_lowercase();
    let mut parts: Vec<&str> = whole.split('/').collect();
    let name = parts.pop().unwrap_or("");
    let folders = [
        ".git",
        ".githooks",
        ".husky",
        ".vscode",
        ".idea",
        ".zed",
        ".fleet",
        ".devcontainer",
        ".cargo",
        ".github",
        ".claude",
        ".cursor",
        ".codex",
        ".rewind",
        ".agents",
    ];
    let names = [
        ".git",
        ".pre-commit-config.yaml",
        "lefthook.yml",
        "lefthook.yaml",
        ".lefthook.yml",
        ".huskyrc",
        ".envrc",
        "mise.toml",
        ".mise.toml",
        ".autoenv",
        ".env.leave",
        ".devcontainer.json",
        ".exrc",
        ".vimrc",
        ".nvimrc",
        ".nvim.lua",
        ".lvimrc",
        ".dir-locals.el",
        ".npmrc",
        ".yarnrc",
        ".yarnrc.yml",
        ".pnpmfile.cjs",
        "sitecustomize.py",
        "usercustomize.py",
        ".gitlab-ci.yml",
        "azure-pipelines.yml",
        "jenkinsfile",
        ".travis.yml",
        ".gitattributes",
        ".gitmodules",
        ".gitconfig",
        ".mcp.json",
        "rewind.toml",
    ];
    names.contains(&name) || name.ends_with(".pth") || parts.iter().any(|p| folders.contains(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Value) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: name.into(),
            args,
        }
    }

    #[test]
    fn calls_have_a_title_a_kind_and_a_place() {
        let project = Path::new("/p");
        let of = |name: &str, args: Value| begin(2, &call(name, args), project);
        let read = of("read", json!({"file_path": "/p/src/a.rs", "offset": 7}));
        assert_eq!(
            (&read["title"], &read["kind"]),
            (&json!("Read src/a.rs from line 7"), &json!("read"))
        );
        assert_eq!(
            read["locations"],
            json!([{"path": "/p/src/a.rs", "line": 7}])
        );
        assert_eq!(read["toolCallId"], "2-c");
        let write = of("write", json!({"path": "a", "content": "long"}));
        assert_eq!(write["rawInput"], json!({"path": "a"}));
        assert_eq!(
            of("bash", json!({"command": "make\ntest"}))["title"],
            "make test"
        );
        assert_eq!(
            of("grep", json!({"pattern": "x"}))["title"],
            "Search the project for `x`"
        );
        assert_eq!(of("ls", json!({"path": "."}))["title"], "List the project");
        assert_eq!(of("mcp__git__log", json!({}))["title"], "log (git)");
        // Arguments that came as text, that are broken, or that lead elsewhere.
        assert_eq!(of("edit", json!("{\"path\": \"b\"}"))["title"], "Edit b");
        assert_eq!(of("bash", json!("{\"comm"))["title"], "bash");
        assert!(
            of("read", json!({"path": "/etc/passwd"}))
                .get("locations")
                .is_none()
        );
    }

    #[test]
    fn what_runs_by_itself_is_known() {
        for p in [
            ".git/hooks/x",
            ".vscode/tasks.json",
            "sub/.envrc",
            ".github/workflows/ci.yml",
            "a/x.pth",
        ] {
            assert!(acts_alone(Path::new(p)), "{p}");
        }
        for p in [
            "src/main.rs",
            "docs/github/x.md",
            "package.json",
            "Makefile",
        ] {
            assert!(!acts_alone(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn plans() {
        let c = call(
            "todo",
            json!({"todos": [{"content": "a", "status": "in_progress"}, {"text": "b"}, {}]}),
        );
        let plan = entries(&todos(&c).unwrap());
        assert_eq!(
            plan[0],
            json!({"content": "a", "priority": "medium", "status": "in_progress"})
        );
        assert_eq!(
            (plan[1]["status"].as_str(), plan.as_array().unwrap().len()),
            (Some("pending"), 2)
        );
    }

    #[test]
    fn the_place_of_a_change() {
        let e = |old: &str, new: &str| Edit {
            path: "a".into(),
            old: Some(old.into()),
            new: new.into(),
        };
        assert_eq!(first_change(&e("a\nb\nc", "a\nx\nc")), Some(2));
        assert_eq!(first_change(&e("a\n", "a\nb\n")), Some(2));
        assert_eq!(
            first_change(&Edit {
                old: None,
                ..e("", "")
            }),
            None
        );
    }
}
