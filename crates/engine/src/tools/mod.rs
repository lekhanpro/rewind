//! The tools the model can call. Every problem comes back as text the model can act on.

mod edit;
pub mod fetch;
pub mod search;
pub mod web;

use crate::kept::{self, Whole};
use crate::settings::Limits;
use crate::text::{cut_middle, head};
use anyhow::{anyhow, bail, ensure};
use rw_core::*;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::{Component, Path};
use std::time::Duration;
use tokio::sync::mpsc;

pub const MAX_READ_FILE: usize = 5_000_000;
const MAX_LINES: usize = 2000;
const MAX_LINE: usize = 2000;
/// How long a cancelled command gets to hand over its output before it is dropped.
pub const CANCEL_GRACE: Duration = Duration::from_secs(2);

pub const CANCELLED: &str = "cancelled by user";

// The aliases are names other agents use for the same thing, which models tend to slip into.

#[derive(Debug, Deserialize)]
pub struct Read {
    #[serde(alias = "file_path")]
    pub path: String,
    pub offset: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
pub struct Write {
    #[serde(alias = "file_path")]
    path: String,
    content: String,
}

#[derive(Debug, Deserialize)]
pub struct Edit {
    #[serde(alias = "file_path")]
    path: String,
    #[serde(alias = "old_string")]
    old: String,
    #[serde(alias = "new_string")]
    new: String,
    #[serde(default)]
    replace_all: bool,
}

#[derive(Debug, Deserialize)]
pub struct Bash {
    pub command: String,
    timeout: Option<u64>,
    /// Names of those that it has to reach, for the user.
    #[serde(default)]
    pub hosts: Vec<String>,
    #[serde(default)]
    pub network: bool,
}

#[derive(Debug, Deserialize)]
pub struct Ls {
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Grep {
    pattern: String,
    path: Option<String>,
    glob: Option<String>,
    #[serde(default)]
    ignore_case: bool,
}

#[derive(Debug, Deserialize)]
pub struct Glob {
    pattern: String,
    path: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct List {
    #[serde(alias = "todos")]
    pub items: Vec<Item>,
}

#[derive(Debug, Deserialize)]
pub struct Item {
    #[serde(alias = "content")]
    pub text: String,
    #[serde(default = "open", alias = "status")]
    pub state: Progress,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Progress {
    #[serde(alias = "pending", alias = "todo")]
    Open,
    #[serde(alias = "in_progress", alias = "doing")]
    Active,
    #[serde(alias = "completed")]
    Done,
}

fn open() -> Progress {
    Progress::Open
}

#[derive(Debug, Deserialize)]
pub struct Task {
    #[serde(alias = "description")]
    pub title: String,
    pub prompt: String,
    #[serde(alias = "subagent_type")]
    pub agent: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Fetch {
    pub url: String,
}

#[derive(Debug)]
pub enum Tool {
    Read(Read),
    Write(Write),
    Edit(Edit),
    Bash(Bash),
    Ls(Ls),
    Grep(Grep),
    Glob(Glob),
    // The run itself takes care of these.
    Todo(List),
    Task(Task),
    Fetch(Fetch),
}

/// The built-in tools with the usual limits.
pub fn specs() -> Vec<ToolSpec> {
    specs_with(&Limits::default())
}

pub fn specs_with(limits: &Limits) -> Vec<ToolSpec> {
    let timeout = format!(
        "Seconds before it is stopped. {} by default, {} at most.",
        limits.command_secs, limits.max_command_secs
    );
    let spec = |name: &str, description: &str, required: &[&str], properties: Value| ToolSpec {
        name: name.into(),
        description: description.into(),
        schema: json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }),
    };
    let s = |d: &str| json!({"type": "string", "description": d});
    let n = |d: &str| json!({"type": "integer", "minimum": 1, "description": d});
    let b = |d: &str| json!({"type": "boolean", "description": d});
    vec![
        spec(
            "read",
            "Read a text file with line numbers, or look at a picture or PDF. Long files come in parts: continue with offset.",
            &["path"],
            json!({
                "path": s("File, relative to the project."),
                "offset": n("First line to show, from 1."),
                "limit": n("How many lines to show, 2000 at most."),
            }),
        ),
        spec(
            "write",
            "Create a file, or replace all of an existing one. Folders are created as needed.",
            &["path", "content"],
            json!({"path": s("File, relative to the project."), "content": s("The whole new content.")}),
        ),
        spec(
            "edit",
            "Replace text in a file. `old` must match the file exactly, with its indentation and without the line numbers of \
             `read`, and occur once unless replace_all is set.",
            &["path", "old", "new"],
            json!({
                "path": s("File, relative to the project."),
                "old": s("The text to replace."),
                "new": s("Its replacement."),
                "replace_all": b("Replace every occurrence."),
            }),
        ),
        spec(
            "bash",
            "Run a shell command in the project folder, in a sandbox. Returns stdout, stderr and the exit code.",
            &["command"],
            json!({
                "command": s("The command."),
                "timeout": n(&timeout),
                "hosts": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Hosts on the internet that it has to reach over HTTP or HTTPS, such as \
                                    registry.npmjs.org. The user is asked for each.",
                },
                "network": b("Ask the user for the whole network. Only when `hosts` is not enough, such as for ssh."),
            }),
        ),
        spec(
            "ls",
            "List one folder, hidden files included. Folders end with a slash.",
            &[],
            json!({"path": s("Folder, relative to the project. The project itself by default.")}),
        ),
        spec(
            "grep",
            "Search file contents with a regular expression. Ignored files are skipped. Returns path:line:text.",
            &["pattern"],
            json!({
                "pattern": s("Regular expression."),
                "path": s("File or folder to search. The whole project by default."),
                "glob": s("Only files with matching names, such as *.rs"),
                "ignore_case": b("Ignore upper and lower case."),
            }),
        ),
        spec(
            "glob",
            "Find files by name, such as *.rs or src/**/*.ts. Ignored files are skipped.",
            &["pattern"],
            json!({
                "pattern": s("Pattern. Without a slash it matches names at any depth."),
                "path": s("Folder to look in. The whole project by default."),
            }),
        ),
        spec(
            "todo",
            "Show the user your list of what there is to do. Send the whole list each time. Only for work with three or more \
             separate parts.",
            &["items"],
            json!({"items": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "text": s("What to do, in a few words."),
                        "state": {"type": "string", "enum": ["open", "active", "done"]},
                    },
                    "required": ["text", "state"],
                    "additionalProperties": false,
                },
            }}),
        ),
        spec(
            "task",
            "Give a part of the work to another agent, which knows nothing of this conversation and answers with one report. \
             Several `task` calls in one reply run at the same time. An `explorer` only looks around, in the files as you have \
             them: for searches that would fill your own context. A `worker` changes files in a copy, which is merged into \
             yours at the end; what both of you changed stays yours and is reported as a conflict. A `lead` is a \
             worker that can start helpers of its own. Use leads only when the user wants a team.",
            &["title", "prompt"],
            json!({
                "title": s("What it is about, in a few words."),
                "prompt": s("The goal, the relevant paths, and what to report."),
                "agent": s("explorer (the default), worker, lead, or another listed here."),
            }),
        ),
        spec(
            "fetch",
            "Read a web page or a text file from the internet. The user is asked once for each host.",
            &["url"],
            json!({"url": s("Full address, beginning with https:// or http://.")}),
        ),
    ]
}

/// Tells the model which hosts it need not ask for.
pub fn name_hosts(specs: &mut [ToolSpec], hosts: &[Site]) {
    let names: Vec<_> = hosts.iter().take(40).map(Site::to_string).collect();
    if let Some(bash) = specs
        .iter_mut()
        .find(|s| s.name == "bash" && !names.is_empty())
    {
        let text = format!(" It always reaches these hosts: {}.", names.join(", "));
        bash.description.push_str(&text);
    }
}

/// Whether it leaves everything as it is, so that plan mode and explorers have it.
pub fn only_looks(name: &str) -> bool {
    matches!(
        name,
        "read" | "ls" | "grep" | "glob" | "fetch" | web::TOOL | crate::code::TOOL
    )
}

/// The arguments as an object, also when they came as text.
pub fn args(call: &ToolCall, truncated: bool) -> anyhow::Result<Value> {
    Ok(match &call.args {
        Value::Null => json!({}),
        Value::String(s) if s.trim().is_empty() => json!({}),
        Value::String(raw) => match serde_json::from_str::<Value>(raw) {
            Ok(v) if v.is_object() => v,
            Ok(_) => bail!("The arguments of `{}` must be a JSON object.", call.name),
            Err(_) if truncated => bail!(
                "Your reply hit the output limit, so the arguments of `{}` were cut off and nothing was done. Send \
                 less at once, for example write the file in several smaller parts.",
                call.name
            ),
            Err(e) => bail!(
                "The arguments of `{}` are not valid JSON ({e}). Nothing was done. They began with: {}\nSend the \
                 call again as one JSON object, with quotes, backslashes and newlines inside strings escaped.",
                call.name,
                head(raw, 200)
            ),
        },
        other => other.clone(),
    })
}

/// Checks a call before anything runs.
pub fn parse(call: &ToolCall, truncated: bool, project: &Path) -> anyhow::Result<Tool> {
    let args = args(call, truncated)?;
    fn to<T: DeserializeOwned>(name: &str, args: Value) -> anyhow::Result<T> {
        serde_json::from_value(args).map_err(|e| {
            let schema = specs().into_iter().find(|s| s.name == name);
            let schema = schema.map_or(Value::Null, |s| s.schema);
            anyhow!(
                "Wrong arguments for `{name}`: {e}. Expected: {}. Required: {}",
                schema["properties"],
                schema["required"]
            )
        })
    }
    let name = call.name.as_str();
    let clean = |path: &mut String| -> anyhow::Result<()> {
        *path = relative(path, project)?;
        Ok(())
    };
    let clean_dir = |path: &mut Option<String>| -> anyhow::Result<()> {
        let given = path.as_deref().filter(|p| !p.is_empty()).unwrap_or(".");
        *path = Some(relative(given, project)?);
        Ok(())
    };
    Ok(match name {
        "read" => {
            let mut a: Read = to(name, args)?;
            clean(&mut a.path)?;
            Tool::Read(a)
        }
        "write" => {
            let mut a: Write = to(name, args)?;
            clean(&mut a.path)?;
            Tool::Write(a)
        }
        "edit" => {
            let mut a: Edit = to(name, args)?;
            clean(&mut a.path)?;
            Tool::Edit(a)
        }
        "bash" => {
            let a: Bash = to(name, args)?;
            ensure!(!a.command.trim().is_empty(), "`command` is empty.");
            ensure!(!a.command.contains('\0'), "`command` contains a NUL byte.");
            Tool::Bash(a)
        }
        "ls" => {
            let mut a: Ls = to(name, args)?;
            clean_dir(&mut a.path)?;
            Tool::Ls(a)
        }
        "grep" => {
            let mut a: Grep = to(name, args)?;
            ensure!(!a.pattern.is_empty(), "`pattern` is empty.");
            clean_dir(&mut a.path)?;
            Tool::Grep(a)
        }
        "glob" => {
            let mut a: Glob = to(name, args)?;
            if let Some(rest) = within(Path::new(&a.pattern), project) {
                a.pattern = rest.to_string_lossy().into_owned();
            }
            ensure!(!a.pattern.is_empty(), "`pattern` is empty.");
            ensure!(
                !a.pattern.starts_with(['!', '/']) && !a.pattern.split('/').any(|p| p == ".."),
                "`pattern` must be relative to the project and not start with `!`. Use `path` to look in a folder."
            );
            clean_dir(&mut a.path)?;
            Tool::Glob(a)
        }
        "todo" => {
            let mut a: List = to(name, args)?;
            a.items.retain(|i| !i.text.trim().is_empty());
            ensure!(a.items.len() <= 50, "Keep the list to 50 items at most.");
            Tool::Todo(a)
        }
        "task" => {
            let a: Task = to(name, args)?;
            ensure!(!a.prompt.trim().is_empty(), "`prompt` is empty.");
            Tool::Task(a)
        }
        "fetch" => Tool::Fetch(to(name, args)?),
        other => {
            let names: Vec<_> = specs().into_iter().map(|s| s.name).collect();
            bail!(
                "There is no tool `{other}`. The tools are: {}.",
                names.join(", ")
            )
        }
    })
}

/// What comes after the project in a whole path, also when it leads there through a link.
pub fn within<'a>(path: &'a Path, project: &Path) -> Option<&'a Path> {
    if let Ok(rest) = path.strip_prefix(project) {
        return Some(rest);
    }
    let whole = path.is_absolute().then(|| path.ancestors())?;
    let real = project.canonicalize().ok()?;
    let mut above = whole.filter(|p| p.canonicalize().is_ok_and(|p| p == real));
    path.strip_prefix(above.next()?).ok()
}

/// The path relative to the project, without `.` and `..`. Models often send absolute paths, so those inside the
/// project are accepted. Files does the real checking; this is for clear messages.
pub fn relative(path: &str, project: &Path) -> anyhow::Result<String> {
    ensure!(!path.trim().is_empty(), "`path` is empty.");
    ensure!(!path.contains('\0'), "`path` contains a NUL byte.");
    let given = Path::new(path);
    let mut parts: Vec<&str> = vec![];
    for part in within(given, project).unwrap_or(given).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(p) => parts.extend(p.to_str()),
            Component::ParentDir if parts.pop().is_some() => {}
            _ => bail!(
                "{path} is outside the project. Use a path relative to {}.",
                project.display()
            ),
        }
    }
    Ok(if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    })
}

/// What a tool needs to run.
pub struct Cx<'a> {
    pub files: &'a dyn Files,
    pub limits: &'a Limits,
    pub layer: LayerId,
    /// What commands without network reach all the same.
    pub hosts: &'a [Site],
    pub cancel: &'a CancellationToken,
}

impl Cx<'_> {
    pub async fn exec(
        &self,
        command: String,
        timeout_secs: u64,
        network: bool,
        on_out: impl FnMut((Stream, String)) + Send,
    ) -> anyhow::Result<ExecResult> {
        let (tx, rx) = mpsc::channel(64);
        let cmd = Exec {
            command,
            timeout_secs,
            network,
        };
        let (files, layer, stop) = (self.files, self.layer, self.cancel.clone());
        let run = async {
            match network || self.hosts.is_empty() {
                true => files.exec(layer, cmd, tx, stop).await,
                false => files.exec_reaching(layer, cmd, self.hosts, tx, stop).await,
            }
        };
        let run = async {
            tokio::select! {
                r = run => r,
                _ = async {
                    self.cancel.cancelled().await;
                    tokio::time::sleep(CANCEL_GRACE).await;
                } => Err(anyhow!("the command did not stop in time")),
            }
        };
        pump(run, rx, on_out).await
    }

    async fn text(&self, path: &str) -> anyhow::Result<String> {
        let Some(bytes) = self.files.read(self.layer, path).await? else {
            bail!("{path} does not exist. Use `glob` or `ls` to find the right path.");
        };
        ensure!(
            bytes.len() <= MAX_READ_FILE,
            "{path} is too large to open ({} MB). Use `grep`, or `bash` with head, tail or sed, to see parts of it.",
            bytes.len() / 1_000_000
        );
        match String::from_utf8(bytes) {
            Ok(s) if !s.contains('\0') => Ok(s),
            _ => bail!(
                "{path} is not a UTF-8 text file. Use `bash` with file, xxd or iconv to inspect it."
            ),
        }
    }
}

/// Runs `fut` while handing over everything it sends.
pub async fn pump<T, R>(
    fut: impl Future<Output = R>,
    mut rx: mpsc::Receiver<T>,
    mut on: impl FnMut(T),
) -> R {
    tokio::pin!(fut);
    let mut open = true;
    loop {
        tokio::select! {
            biased;
            item = rx.recv(), if open => match item {
                Some(item) => on(item),
                None => open = false,
            },
            result = &mut fut => {
                while let Ok(item) = rx.try_recv() {
                    on(item);
                }
                return result;
            }
        }
    }
}

impl Tool {
    /// A command the user typed.
    pub fn shell(command: String, network: bool) -> Self {
        Tool::Bash(Bash {
            command,
            timeout: Some(u64::MAX),
            hosts: vec![],
            network,
        })
    }

    /// Whether it can change files, and so whether the step needs a layer.
    pub fn changes_files(&self) -> bool {
        matches!(self, Tool::Write(_) | Tool::Edit(_) | Tool::Bash(_))
    }

    /// The file it writes, when that is known beforehand.
    pub fn writes(&self) -> Option<&str> {
        match self {
            Tool::Write(Write { path, .. }) | Tool::Edit(Edit { path, .. }) => Some(path),
            _ => None,
        }
    }

    /// The file it works on.
    pub fn file(&self) -> Option<&str> {
        match self {
            Tool::Read(a) => Some(&a.path),
            _ => self.writes(),
        }
    }

    /// Ok is a success, Err a failure the model should read.
    pub async fn run(
        self,
        cx: &Cx<'_>,
        mut on_out: impl FnMut(String) + Send,
    ) -> anyhow::Result<String> {
        match self {
            Tool::Read(a) => read(&cx.text(&a.path).await?, &a, cx.limits.read_bytes()),
            Tool::Write(a) => {
                ensure!(a.path != ".", "`path` must name a file.");
                cx.files
                    .write(cx.layer, &a.path, a.content.as_bytes())
                    .await?;
                Ok(format!(
                    "Wrote {} ({} lines).",
                    a.path,
                    a.content.lines().count()
                ))
            }
            Tool::Edit(a) => {
                let text = cx.text(&a.path).await?;
                let (new, done) = edit::apply(&text, &a)?;
                cx.files.write(cx.layer, &a.path, new.as_bytes()).await?;
                Ok(done)
            }
            Tool::Bash(a) => bash(cx, a, &mut on_out).await,
            Tool::Ls(a) => search::ls(cx, a).await,
            Tool::Grep(a) => search::grep(cx, a).await,
            Tool::Glob(a) => search::glob(cx, a).await,
            Tool::Todo(_) | Tool::Task(_) | Tool::Fetch(_) => {
                bail!("this tool cannot be used here")
            }
        }
    }
}

pub fn read(text: &str, a: &Read, max: usize) -> anyhow::Result<String> {
    let total = text.lines().count();
    let from = a.offset.unwrap_or(1).max(1);
    if total == 0 {
        return Ok("(the file is empty)".into());
    }
    ensure!(
        from <= total,
        "{} has only {total} lines, so there is nothing at line {from}.",
        a.path
    );
    let limit = a.limit.unwrap_or(MAX_LINES).clamp(1, MAX_LINES);
    let mut out = String::new();
    let mut last = from - 1;
    for (i, line) in text.lines().enumerate().skip(from - 1).take(limit) {
        let shown = head(line, MAX_LINE);
        // At least one line, or it would never go on.
        if out.len() + shown.len() > max && !out.is_empty() {
            break;
        }
        let cut = if shown.len() < line.len() {
            " [line cut]"
        } else {
            ""
        };
        out.push_str(&format!("{:>5}\t{shown}{cut}\n", i + 1));
        last = i + 1;
    }
    if last < total {
        out.push_str(&format!(
            "[lines {from} to {last} of {total}. Continue with offset {}.]",
            last + 1
        ));
    }
    Ok(out)
}

async fn bash(
    cx: &Cx<'_>,
    a: Bash,
    on_out: &mut (dyn FnMut(String) + Send),
) -> anyhow::Result<String> {
    let limits = cx.limits;
    let max = limits.output_bytes;
    let blind = crate::facts::unsure(&a.command);
    let timeout = a.timeout.unwrap_or(limits.command_secs);
    let timeout = timeout.clamp(1, limits.max_command_secs);
    // Also in case the command has to be dropped before it can return its output itself.
    let mut seen = Whole::default();
    let result = cx
        .exec(a.command, timeout, a.network, |(_, chunk)| {
            seen.push(&chunk);
            on_out(chunk);
        })
        .await;
    let (result, output) = match result {
        Ok(mut r) => {
            let output = std::mem::take(&mut r.output);
            (Ok(r), kept::shorten(cx, output, seen, max).await)
        }
        Err(e) => (Err(e), cut_middle(seen.finish(), max)),
    };
    let with = |note: String| match output.trim_end() {
        "" => note,
        out => format!("{out}\n{note}"),
    };
    match result {
        Ok(r) if r.timed_out => bail!(with(format!(
            "[stopped after {timeout} seconds. If it needs longer, set `timeout`, {} at most. A server has to run in \
                 the background of the command that tests it, and nothing can wait for input.]",
            limits.max_command_secs
        ))),
        Ok(r) => match r.code {
            Some(0) if output.trim().is_empty() => Ok("(no output)".into()),
            Some(0) => {
                let whose = blind.map_or(String::new(), |line| {
                    format!("[The exit code is not that of `{line}`, so look at its output.]\n")
                });
                Ok(with(whose + "[exit code 0]"))
            }
            Some(code) => bail!(with(format!("[exit code {code}]"))),
            None if cx.cancel.is_cancelled() => bail!(with(format!("[{CANCELLED}]"))),
            None => bail!(with("[killed]".into())),
        },
        Err(_) if cx.cancel.is_cancelled() => bail!(with(format!("[{CANCELLED}]"))),
        Err(e) => bail!(with(format!("[the command could not run: {e:#}]"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(name: &str, args: Value) -> Result<Tool, String> {
        let call = ToolCall {
            id: "1".into(),
            name: name.into(),
            args,
        };
        parse(&call, false, Path::new("/home/me/app")).map_err(|e| e.to_string())
    }

    #[test]
    fn arguments_are_checked() {
        let bad = |n, a, want: &str| {
            let e = check(n, a).unwrap_err();
            assert!(e.contains(want), "{e}");
        };
        bad("read", json!({}), "missing field `path`");
        bad("read", json!({"path": "../x"}), "outside the project");
        bad(
            "read",
            json!({"path": "/etc/passwd"}),
            "outside the project",
        );
        bad("bash", json!({"command": " "}), "empty");
        bad("bash", json!("{\"command\": \"ls"), "not valid JSON");
        bad("fly", json!({}), "no tool `fly`");
        bad("glob", json!({"pattern": "../*"}), "relative");
        assert!(matches!(
            check("read", json!({"file_path": "/home/me/app/src/./a/../b.rs"})),
            Ok(Tool::Read(r)) if r.path == "src/b.rs"
        ));
        assert!(
            matches!(check("ls", json!("")), Ok(Tool::Ls(l)) if l.path.as_deref() == Some("."))
        );
    }

    #[test]
    fn a_link_to_the_project_is_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().canonicalize().unwrap().join("real");
        std::fs::create_dir_all(real.join("src")).unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("link")).unwrap();
        let at = |p: &str| relative(dir.path().join(p).to_str().unwrap(), &real);
        assert_eq!(at("link/src/new.rs").unwrap(), "src/new.rs");
        assert_eq!(at("link").unwrap(), ".");
        assert!(at("other/x").is_err() && at("link/../x").is_err());
    }

    #[test]
    fn read_in_parts() {
        let text: String = (1..=10).map(|i| format!("l{i}\n")).collect();
        let part = |offset, limit| {
            let path = "f".into();
            read(
                &text,
                &Read {
                    path,
                    offset,
                    limit,
                },
                40_000,
            )
        };
        let out = part(Some(3), Some(2)).unwrap();
        assert!(out.starts_with("    3\tl3\n    4\tl4\n[lines 3 to 4 of 10"));
        assert!(part(Some(11), None).is_err());
        assert!(!part(None, None).unwrap().contains("Continue"));
    }
}
