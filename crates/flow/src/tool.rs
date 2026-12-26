//! How a model writes, starts and resumes workflows, and what it gets back.

use crate::library::Library;
use crate::preview::agents;
use crate::run::{Again, Flow, How, Outcome};
use crate::script::Script;
use anyhow::{Result, bail, ensure};
use rw_core::ToolSpec;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt::Write;

pub const TOOL: &str = "workflow";

/// What a model has to know to write a good one. It asks for this, so that it costs nothing until then.
pub const GUIDE: &str = include_str!("guide.md");

/// The most a result takes in the conversation.
const MAX_RESULT: usize = 48_000;

/// The tool. `note` is `Library::note`, the workflows there are.
pub fn spec(note: &str) -> ToolSpec {
    let note = match note.is_empty() {
        true => String::new(),
        false => format!("\nWorkflows there are, for `name`:\n{note}"),
    };
    let s = |d: &str| json!({"type": "string", "description": d});
    ToolSpec {
        name: TOOL.into(),
        description: format!(
            "Run a script that directs many agents and returns one result. For work that is too big for one conversation or \
             the same for many items: a review of many files, a migration, research with cross-checks. For one to three \
             agents use `task`. Use it when the user asks for a workflow, or when the task clearly needs one; the user sees \
             the plan and has to agree.\n\
             Before you write your first script, call this with only `guide: true`. It explains the format, which is that of \
             Claude Code's workflows.{note}"
        ),
        schema: json!({
            "type": "object",
            "properties": {
                "guide": {"type": "boolean", "description": "Returns how to write a script. Nothing is started."},
                "script": s("A new script, beginning with `export const meta = {…}`."),
                "name": s("Or an existing workflow."),
                "args": {"description": "The input, which the script sees as `args`. Give lists and objects as JSON, not as text."},
                "budget": {"type": "integer", "minimum": 1, "description": "Output tokens for all agents together. Only if the user set a limit."},
                "resume": s("The id of a workflow that was stopped or failed, to go on with it."),
                "edits": {
                    "type": "array",
                    "description": "With `resume`: changes to its script first. Each `old` has to be in it exactly once.",
                    "items": {
                        "type": "object",
                        "properties": {"old": {"type": "string"}, "new": {"type": "string"}},
                        "required": ["old", "new"],
                        "additionalProperties": false,
                    },
                },
            },
            "additionalProperties": false,
        }),
    }
}

/// What a model asked for.
#[derive(Debug)]
pub enum Request {
    /// Answer with `GUIDE`.
    Guide,
    /// Show the preview, ask the user, then `Flow::start`.
    Start {
        script: Script,
        args: Option<Value>,
        budget: Option<u64>,
    },
    /// The same with `Flow::resume`. `script` is the one to preview.
    Resume {
        id: String,
        script: Script,
        again: Again,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default)]
    guide: bool,
    script: Option<String>,
    name: Option<String>,
    args: Option<Value>,
    budget: Option<u64>,
    resume: Option<String>,
    #[serde(default)]
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
struct Edit {
    old: String,
    new: String,
}

/// Reads a call of the tool. The error is for the model.
pub fn request(flow: &Flow, args: &Value) -> Result<Request> {
    let a = Args::deserialize(args)?;
    // Some models send every field and leave it empty.
    let given = |s: Option<String>| s.filter(|s| !s.trim().is_empty());
    let (script, name, resume) = (given(a.script), given(a.name), given(a.resume));
    let new = script
        .map(|s| Script::parse("workflow.js", &s))
        .transpose()?;
    let input = a.args.filter(|v| !v.is_null()).map(unwrap_text);
    let budget = a.budget.filter(|b| *b > 0);
    if let Some(id) = resume {
        ensure!(name.is_none(), "Give either `name` or `resume`.");
        let mut script = match new {
            Some(new) => new,
            None => flow.script(&id)?,
        };
        if !a.edits.is_empty() {
            let mut source = script.source.to_string();
            for Edit { old, new } in &a.edits {
                match source.matches(old.as_str()).count() {
                    1 if !old.is_empty() => source = source.replacen(old.as_str(), new, 1),
                    0 => bail!("Nothing was done: this is not in the script:\n{old}"),
                    n => bail!(
                        "Nothing was done: this is {n} times in the script, so give more of what is around it:\n{old}"
                    ),
                }
            }
            script = Script::parse(&script.file, &source)?;
        }
        let again = Again {
            script: Some(script.clone()),
            args: input,
            budget,
        };
        return Ok(Request::Resume { id, script, again });
    }
    ensure!(
        a.edits.is_empty(),
        "`edits` only works together with `resume`."
    );
    let script = match (new, name) {
        (Some(_), Some(_)) => bail!("Give either `script` or `name`."),
        (Some(script), None) => script,
        (None, Some(name)) => flow.library.find(name.trim_start_matches('/'))?.script,
        (None, None) if a.guide => return Ok(Request::Guide),
        (None, None) => bail!(
            "Give `script`, `name` or `resume`, or `guide: true` to learn how to write a script."
        ),
    };
    Ok(Request::Start {
        script,
        args: input,
        budget,
    })
}

/// Models often send a list as text, and scripts then fail in odd ways.
fn unwrap_text(value: Value) -> Value {
    let inner = value
        .as_str()
        .map(str::trim)
        .filter(|s| s.starts_with(['[', '{']));
    let inner = inner.and_then(|s| serde_json::from_str(s).ok());
    inner.unwrap_or(value)
}

impl Library {
    /// The tool with the workflows of this library.
    pub fn tool(&self) -> ToolSpec {
        spec(&self.note())
    }
}

/// Who reads what became of a workflow.
#[derive(Clone, Copy)]
enum Reader<'a> {
    Model,
    /// With the command that goes on.
    User(&'a str),
}

impl Outcome {
    /// For the model that started it. What became of the files is not said here, except for conflicts, since only the
    /// program knows where it put them.
    pub fn report(&self) -> String {
        self.text(Reader::Model)
    }

    /// The same for people. `go_on` is what they type to go on with it, where they are.
    pub fn summary(&self, go_on: &str) -> String {
        self.text(Reader::User(go_on))
    }

    /// The first line of both.
    fn headline(&self, reader: Reader) -> String {
        let (name, failed) = (&self.name, self.failures.len());
        match (self.how, reader) {
            (How::Done, _) if failed > 0 => format!(
                "The workflow `{name}` is done, but {failed} of its {} failed.",
                agents(self.done + failed as u32)
            ),
            (How::Done, _) => format!("The workflow `{name}` is done."),
            (How::Failed, _) => format!("The workflow `{name}` failed: {}", self.error),
            (How::Stopped, _) if !self.error.is_empty() => {
                format!("The workflow `{name}` was stopped: {}.", self.error)
            }
            (How::Stopped, Reader::Model) => format!("The user stopped the workflow `{name}`."),
            (How::Stopped, _) => format!("The workflow `{name}` was stopped."),
        }
    }

    fn text(&self, reader: Reader) -> String {
        let mut out = self.headline(reader);
        let _ = write!(out, "\n{} answered", agents(self.done));
        if self.reused > 0 {
            let _ = write!(out, ", {} of them in an earlier round", self.reused);
        }
        let used = self.usage.output;
        let _ = match (self.silent, used) {
            (0, _) => writeln!(out, ". {used} output tokens were used."),
            (_, 0) => writeln!(out, ". They did not say how many tokens they used."),
            (n, _) => writeln!(
                out,
                ". {used} output tokens were used, without those of {}, which did not say.",
                agents(n)
            ),
        };
        if !self.failures.is_empty() {
            let _ = writeln!(out, "{} failed:", self.failures.len());
            some(&mut out, &self.failures, |(label, why)| {
                format!("{label}: {}", short(why, 300))
            });
        }
        if !self.conflicts.is_empty() {
            let then = match reader {
                Reader::Model => "you have to bring in what the other one did",
                Reader::User(_) => "what the other one did is not in the result",
            };
            let _ = writeln!(
                out,
                "CONFLICTS. Agents that worked at the same time changed the same files. The first version was kept, and \
                 {then}:"
            );
            for c in &self.conflicts {
                let path = c.path.display();
                let _ = match &c.blocked_by {
                    None => writeln!(
                        out,
                        "- {path}: kept is that of `{}`, left out that of `{}`",
                        c.kept, c.other
                    ),
                    Some(by) => writeln!(
                        out,
                        "- {path}: that of `{}` was left out, since `{}` made {}, and one would have to be a file and a \
                         folder at once",
                        c.other,
                        c.kept,
                        by.display()
                    ),
                };
            }
        }
        if !self.left.is_empty() {
            let _ = writeln!(out, "LEFT OUT. These files could not be taken over:");
            some(&mut out, &self.left, |l| {
                let (path, why) = (l.path.display(), short(&l.why, 200));
                format!("{path} of `{}`: {why}", l.by)
            });
        }
        for a in &self.aside {
            let _ = writeln!(
                out,
                "The branch `{}` was not joined, so its {} files changed nothing.",
                a.branch,
                a.files.len()
            );
        }
        if self.how == How::Done || !self.result.is_null() {
            let result = match &self.result {
                Value::String(s) => s.clone(),
                other => serde_json::to_string_pretty(other).unwrap_or_default(),
            };
            let _ = write!(out, "\nWhat it returned:\n{}", short(&result, MAX_RESULT));
        }
        if self.how != How::Done {
            let done = match self.done {
                0 => String::new(),
                n => format!(" without asking the {} again that got done", agents(n)),
            };
            let _ = match reader {
                Reader::Model => write!(
                    out,
                    "\nTo go on{done}, call `{TOOL}` with `resume: \"{}\"`, and with `edits` if the script has to change.",
                    self.id
                ),
                Reader::User(command) => write!(out, "\nTo go on{done}: {command}"),
            };
        }
        out
    }
}

/// The first ones as a list.
fn some<T>(out: &mut String, all: &[T], line: impl Fn(&T) -> String) {
    const MOST: usize = 10;
    for one in all.iter().take(MOST) {
        let _ = writeln!(out, "- {}", line(one));
    }
    if all.len() > MOST {
        let _ = writeln!(out, "- and {} more", all.len() - MOST);
    }
}

fn short(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.into();
    }
    let cut = (0..=max)
        .rev()
        .find(|n| text.is_char_boundary(*n))
        .unwrap_or(0);
    format!(
        "{}\n[{} more bytes were left out]",
        &text[..cut],
        text.len() - cut
    )
}
