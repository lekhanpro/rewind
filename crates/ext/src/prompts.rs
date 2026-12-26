//! Skills and custom commands: markdown files that become text for the model. Lines in them that are for the shell are
//! run by the engine in the sandbox, once the user has agreed; see [`Prompt::approval`].

use crate::args::{Shell, Style, fill, shell_lines};
use crate::front::{self, Front, Value};
use crate::hooks::{content, named_files, visible};
use crate::places::{Origin, Places};
use crate::read::{self, head, line, list, show, walk};
use crate::trust::Approval;
use anyhow::{Result, anyhow, bail, ensure};
use rw_core::{Action, ToolSpec};
use serde_json::{Value as Json, json};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

/// Read when the list is made. Settings that do not end within it are not seen.
const HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 128 * 1024;
const MAX_FILE: usize = 128 * 1024;
const MAX_PER_FOLDER: usize = 300;
const MAX_ABOUT: usize = 1_536;
const MAX_ARGS: usize = 64 * 1024;
/// Lines for the shell in one file. More are left to the model.
const MAX_LINES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Skill,
    Command,
}

/// A skill or command. Its text is only read when it is used.
#[derive(Clone, Debug)]
pub struct Prompt {
    pub kind: Kind,
    /// What the user types after the slash. Unique.
    pub name: String,
    /// One line, safe to print.
    pub about: String,
    /// Shown after the name while typing.
    pub hint: String,
    pub origin: Origin,
    pub path: PathBuf,
    /// Whether it is listed for the user, and whether the model may start it on its own.
    pub by_user: bool,
    pub by_model: bool,
    /// Wishes of the file, as written there. A project's file can name any model, so ask before one that costs more.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The subagent that should do it.
    pub agent: Option<String>,
    /// Rules of `allowed-tools` for tools that the user is asked about, such as `WebFetch(domain:docs.rs)`. The others
    /// need no leave: everything they do happens in the sandbox.
    pub tools: Vec<String>,
    names: Vec<String>,
    style: Style,
    fence: Option<PathBuf>,
    project: PathBuf,
}

impl Prompt {
    /// The folder of a skill.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(&self.path)
    }

    /// As the sandbox shows it, which knows nothing of links in the user's home.
    pub(crate) fn real_dir(&self) -> PathBuf {
        let dir = self.dir();
        dir.canonicalize().unwrap_or_else(|_| dir.into())
    }

    /// The text without its header, as written.
    pub fn body(&self) -> Result<String> {
        let text =
            read::text(&self.path, self.fence.as_deref(), MAX_BODY).map_err(|e| anyhow!(e))?;
        let text = text.ok_or_else(|| anyhow!("{} is gone", show(&self.path)))?;
        let body = front::parse(&text.text).1.trim();
        ensure!(!body.is_empty(), "{} is empty", show(&self.path));
        Ok(match text.cut {
            true => format!("{body}\n\n[The rest of this file was cut.]"),
            false => body.into(),
        })
    }

    /// The text for the model, with `args` put in. Lines for the shell are not run: the text asks the model to.
    pub fn expand(&self, args: &str) -> Result<String> {
        self.filled(args, &mut |_| None)
    }

    /// The lines for the shell in it, with `args` put in.
    pub fn lines(&self, args: &str) -> Result<Vec<String>> {
        let mut out = vec![];
        let mut keep = |line: &str| {
            if out.len() < MAX_LINES {
                out.push(line.to_string());
            }
            None
        };
        self.filled(args, &mut keep)?;
        Ok(out)
    }

    /// The text with these outputs in the places of its lines for the shell.
    pub fn expand_with(&self, args: &str, outputs: Vec<String>) -> Result<String> {
        let mut outputs = outputs.into_iter();
        self.filled(args, &mut |_| outputs.next())
    }

    /// What the user must agree to before its lines run and its tools need no question. None when it wants neither, or
    /// when it is one of the user's own Rewind files.
    pub fn approval(&self, places: &Places) -> Result<Option<Approval>> {
        let mut lines = shell_lines(&self.body()?);
        lines.truncate(MAX_LINES);
        if lines.is_empty() && self.tools.is_empty() {
            return Ok(None);
        }
        let real = self.path.canonicalize().unwrap_or(self.path.clone());
        let own = self.origin == Origin::User
            && self.path.starts_with(&places.config)
            && !real.starts_with(places.top());
        if own {
            return Ok(None);
        }
        let files = named_files(places, lines.join("\n"));
        let mut hash = blake3::Hasher::new();
        let mut add = |part: &[u8]| {
            hash.update(&(part.len() as u64).to_le_bytes());
            hash.update(part);
        };
        add(b"prompt 1");
        if self.origin == Origin::Project {
            add(places.project.as_os_str().as_encoded_bytes());
        }
        add(self.path.as_os_str().as_encoded_bytes());
        for part in [&lines, &self.tools] {
            add(&(part.len() as u64).to_le_bytes());
            part.iter().for_each(|l| add(l.as_bytes()));
        }
        for file in &files {
            add(file.as_os_str().as_encoded_bytes());
            add(&content(file));
        }
        let kind = match self.kind {
            Kind::Skill => "skill",
            Kind::Command => "command",
        };
        let wants = match (lines.is_empty(), self.tools.is_empty()) {
            (false, true) => "run these lines whenever it is used",
            (true, _) => "use these tools without asking you",
            (false, false) => {
                "run these lines whenever it is used, and use these tools without asking you"
            }
        };
        let mut what: Vec<String> = lines.iter().map(|l| format!("$ {l}")).collect();
        what.extend(self.tools.iter().map(|t| format!("allowed: {t}")));
        let mut warnings = vec![];
        if !lines.is_empty() {
            let text = "The lines run in the sandbox without network, and what they change is thrown away.";
            warnings.push(text.into());
        }
        if !self.tools.is_empty() {
            let text = "The tools count for the rest of the turn in which it is used. They work outside of the sandbox.";
            warnings.push(text.into());
        }
        Ok(Some(Approval {
            title: format!("Let the {kind} `{}` {wants}", self.name),
            what: visible(&what.join("\n"), MAX_BODY),
            from: places.short(&self.path),
            files: files.iter().map(|f| places.short(f)).collect(),
            warnings,
            fingerprint: hash.finalize().to_hex().to_string(),
        }))
    }

    fn filled(&self, args: &str, shell: Shell) -> Result<String> {
        ensure!(args.len() <= MAX_ARGS, "the arguments are too long");
        let dir = self.real_dir().to_string_lossy().into_owned();
        let project = self.project.to_string_lossy().into_owned();
        let vars = [
            ("CLAUDE_SKILL_DIR", dir.clone()),
            ("REWIND_SKILL_DIR", dir),
            ("CLAUDE_PROJECT_DIR", project.clone()),
            ("REWIND_PROJECT_DIR", project),
        ];
        let text = fill(&self.body()?, args, &self.names, &vars, self.style, shell);
        if self.kind == Kind::Command {
            return Ok(text);
        }
        let files = self.files();
        if files.is_empty() {
            return Ok(text);
        }
        let files: Vec<String> = files.iter().map(|f| show(f)).collect();
        Ok(format!(
            "{text}\n\n[Files of the skill `{}`, in {}: {}]",
            self.name,
            show(&self.real_dir()),
            files.join(", ")
        ))
    }

    /// The other files of a skill, relative to its folder. At most 100.
    pub fn files(&self) -> Vec<PathBuf> {
        if self.kind == Kind::Command {
            return vec![];
        }
        let dir = self.dir();
        let found = walk(dir, self.fence.as_deref(), 3, 101, &|_| true);
        let found = found.iter().filter(|f| **f != self.path);
        found
            .filter_map(|f| f.strip_prefix(dir).ok().map(Into::into))
            .take(100)
            .collect()
    }

    /// One of the files of a skill. Nothing outside its folder can be read.
    pub fn file(&self, rel: &str) -> Result<String> {
        ensure!(self.kind == Kind::Skill, "a command has no files");
        let path = Path::new(rel);
        let plain = |c| matches!(c, Component::Normal(_) | Component::CurDir);
        ensure!(
            path.components().all(plain),
            "the path must be relative to the skill's folder"
        );
        let dir = self.dir().canonicalize()?;
        match read::text(&dir.join(path), Some(&dir), MAX_FILE) {
            Ok(Some(t)) if t.cut => Ok(format!("{}\n\n[The rest of this file was cut.]", t.text)),
            Ok(Some(t)) => Ok(t.text),
            Ok(None) => bail!("the skill `{}` has no file {}", self.name, line(rel, 200)),
            Err(e) => bail!(e),
        }
    }

    pub(crate) fn action(&self) -> Action {
        Action {
            name: self.name.clone(),
            about: head(&self.about, 200),
            args: self.hint.clone(),
            source: match self.kind {
                Kind::Skill => "skill".into(),
                Kind::Command => "command".into(),
            },
        }
    }
}

/// A name as it can be typed. None when it holds anything odd.
pub(crate) fn name(text: &str) -> Option<String> {
    let text = text.split_whitespace().collect::<Vec<_>>().join("-");
    let fine = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/');
    let good = !text.is_empty()
        && text.chars().count() <= 64
        && text.chars().all(fine)
        && text.starts_with(|c: char| c.is_alphanumeric() || c == '_');
    good.then_some(text)
}

struct Folder {
    dir: PathBuf,
    origin: Origin,
    style: Style,
    /// Between the folders of a command's name.
    join: &'static str,
}

fn folders(places: &Places, user: &[(PathBuf, Style)], project: &[(&str, Style)]) -> Vec<Folder> {
    let folder = |dir: PathBuf, origin, style| Folder {
        join: if dir
            .components()
            .any(|c| c.as_os_str().to_string_lossy().contains("opencode"))
        {
            "/"
        } else {
            ":"
        },
        dir,
        origin,
        style,
    };
    let own = user
        .iter()
        .map(|(d, s)| folder(d.clone(), Origin::User, *s));
    let near = places.roots.iter().flat_map(|root| {
        let each = project.iter();
        each.map(move |(d, s)| folder(root.join(d), Origin::Project, *s))
    });
    own.chain(near).collect()
}

pub(crate) fn load(places: &Places, reserved: &[&str], warnings: &mut Vec<String>) -> Vec<Prompt> {
    use Style::{Claude, Plain};
    let (home, config) = (&places.home, &places.config);
    let skills = folders(
        places,
        &[
            (config.join("skills"), Plain),
            (home.join(".agents/skills"), Plain),
            (home.join(".claude/skills"), Claude),
        ],
        &[
            (".rewind/skills", Plain),
            (".agents/skills", Plain),
            (".claude/skills", Claude),
            (".opencode/skills", Plain),
            (".dsh/skills", Plain),
        ],
    );
    let commands = folders(
        places,
        &[
            (config.join("commands"), Plain),
            (home.join(".claude/commands"), Claude),
            (home.join(".config/opencode/commands"), Plain),
            (home.join(".config/opencode/command"), Plain),
            (home.join(".codex/prompts"), Plain),
        ],
        &[
            (".rewind/commands", Plain),
            (".claude/commands", Claude),
            (".opencode/commands", Plain),
            (".opencode/command", Plain),
        ],
    );
    let mut found = vec![];
    for f in &skills {
        for dir in list(&f.dir, places.fence(f.origin))
            .into_iter()
            .take(MAX_PER_FOLDER)
        {
            let given = dir.file_name().unwrap_or_default().to_string_lossy();
            found.push((Kind::Skill, f, given.into_owned(), dir.join("SKILL.md")));
        }
    }
    let markdown = |p: &Path| p.extension().is_some_and(|e| e == "md");
    for f in &commands {
        for path in walk(&f.dir, places.fence(f.origin), 4, MAX_PER_FOLDER, &markdown) {
            let rel = path
                .strip_prefix(&f.dir)
                .unwrap_or(&path)
                .with_extension("");
            let parts: Vec<_> = rel.iter().map(|p| p.to_string_lossy()).collect();
            found.push((Kind::Command, f, parts.join(f.join), path));
        }
    }
    // The user's own come first, so that a project cannot take the name of one. Skills win over commands.
    found.sort_by_key(|(_, f, ..)| f.origin);

    let mut out: Vec<Prompt> = vec![];
    let mut files = HashSet::new();
    let mut names: HashSet<String> = reserved.iter().map(|r| r.to_string()).collect();
    for (kind, folder, given, path) in found {
        // The same folder is often linked from several places.
        if path.canonicalize().is_ok_and(|real| !files.insert(real)) {
            continue;
        }
        let fence = places.fence(folder.origin);
        let text = match read::text(&path, fence, HEAD) {
            Ok(Some(t)) => t.text,
            Ok(None) => continue,
            Err(e) => {
                warnings.push(e);
                continue;
            }
        };
        let (front, body) = front::parse(&text);
        if front.flag("disabled") == Some(true) {
            continue;
        }
        let own = front
            .text("name")
            .filter(|_| kind == Kind::Skill)
            .and_then(name);
        let Some(mut name) = own.or_else(|| name(&given)) else {
            warnings.push(format!(
                "{} was ignored: its name has odd characters",
                show(&path)
            ));
            continue;
        };
        if names.contains(&name) {
            let longer = format!("{}:{name}", folder.origin.word());
            if names.contains(&longer) {
                warnings.push(format!(
                    "{} was ignored: the name {name} is taken",
                    show(&path)
                ));
                continue;
            }
            name = longer;
        }
        names.insert(name.clone());
        let mut p = prompt(kind, name, folder, path, &front, body);
        p.fence = fence.map(Into::into);
        p.project = places.project.clone();
        out.push(p);
    }
    out
}

fn prompt(
    kind: Kind,
    name: String,
    folder: &Folder,
    path: PathBuf,
    front: &Front,
    body: &str,
) -> Prompt {
    let first = || {
        body.lines()
            .map(|l| l.trim_start_matches(['#', ' ']))
            .find(|l| !l.is_empty())
    };
    let mut about = front
        .text("description")
        .or_else(first)
        .unwrap_or("")
        .to_string();
    if let Some(when) = front.text("when_to_use") {
        about = format!("{about} {when}");
    }
    let names = match front.get("arguments") {
        Some(Value::Text(t)) => t.split_whitespace().map(Into::into).collect(),
        Some(Value::List(l)) => l.clone(),
        _ => vec![],
    };
    let word = |n: &String| {
        n.starts_with(|c: char| c.is_alphabetic())
            && n.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
    };
    let hint = match front.get("argument-hint") {
        // Written as [file], which reads as a list.
        Some(Value::List(l)) => format!("[{}]", l.join(", ")),
        Some(Value::Text(t)) => t.clone(),
        _ => names
            .iter()
            .map(|n: &String| format!("<{n}>"))
            .collect::<Vec<_>>()
            .join(" "),
    };
    let wish = |key: &str| {
        front
            .text(key)
            .map(|t| line(t, 100))
            .filter(|t| t != "inherit")
    };
    Prompt {
        kind,
        name,
        about: line(&about, MAX_ABOUT),
        hint: line(&hint, 80),
        origin: folder.origin,
        path,
        by_user: front.flag("user-invocable") != Some(false),
        by_model: kind == Kind::Skill && front.flag("disable-model-invocation") != Some(true),
        model: wish("model"),
        effort: wish("effort"),
        agent: wish("agent"),
        tools: rules(front),
        // An odd one keeps its place, so that the others still count right.
        names: names
            .into_iter()
            .take(20)
            .map(|n| if word(&n) { n } else { "\0".into() })
            .collect(),
        style: folder.style,
        fence: None,
        project: PathBuf::new(),
    }
}

/// The rules of `allowed-tools` that make a difference here.
fn rules(front: &Front) -> Vec<String> {
    let text = match front.get("allowed-tools") {
        Some(Value::Text(t)) => t.clone(),
        Some(Value::List(l)) => l.join(","),
        _ => return vec![],
    };
    // With spaces or commas between them, but not inside of brackets.
    let (mut out, mut depth) = (vec![String::new()], 0);
    for c in text.chars() {
        depth += (c == '(') as i32 - (c == ')') as i32;
        match c {
            ' ' | ',' if depth <= 0 => out.push(String::new()),
            c => out.last_mut().expect("never empty").push(c),
        }
    }
    let asks = |r: &String| {
        let tool = r.split('(').next().unwrap_or("");
        matches!(tool, "WebFetch" | "WebSearch") || tool.starts_with("mcp__")
    };
    let mut out: Vec<String> = out.into_iter().filter(asks).collect();
    out.dedup();
    out.truncate(50);
    out.iter().map(|r| line(r, 200)).collect()
}

/// Whether a rule of `allowed-tools` covers this call. `host` is that of a web page.
pub fn allows(rule: &str, tool: &str, host: Option<&str>) -> bool {
    let (name, inner) = match rule.split_once('(') {
        Some((name, inner)) => (name, Some(inner.trim_end_matches(')').trim())),
        None => (rule, None),
    };
    match (name, tool, host) {
        ("WebSearch", "web_search", _) => true,
        ("WebFetch", "fetch", Some(host)) => match inner {
            None | Some("" | "*") => true,
            Some(inner) => match inner.strip_prefix("domain:").map(str::trim) {
                Some(domain) => match domain.strip_prefix("*.") {
                    Some(end) => host.strip_suffix(end).is_some_and(|h| h.ends_with('.')),
                    None => host == domain,
                },
                None => false,
            },
        },
        (name, tool, _) if name.starts_with("mcp__") && inner.is_none() => {
            // A server, all of its tools, or one of them.
            let rest = match name.strip_suffix('*') {
                Some(start) => return tool.starts_with(start) && start.len() > 5,
                None => tool.strip_prefix(name),
            };
            rest.is_some_and(|r| r.is_empty() || r.starts_with("__"))
        }
        _ => false,
    }
}

/// The list of skills for the system prompt, at most `max` characters. Empty when the model may start none.
pub(crate) fn note(prompts: &[Prompt], max: usize) -> String {
    let skills: Vec<&Prompt> = prompts.iter().filter(|p| p.by_model).collect();
    if skills.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "# Skills\n\nInstructions for certain kinds of work. When a task fits one, call the tool `skill` with its name \
         first, then follow it as far as it serves what the user asked. Those marked (project) came with this folder, \
         not from the user.\n",
    );
    // Room is shared evenly, so that one long description cannot push the others out.
    let each = (max.saturating_sub(out.len()) / skills.len()).saturating_sub(24);
    let mut left = 0;
    for s in &skills {
        let mark = if s.origin == Origin::Project {
            " (project)"
        } else {
            ""
        };
        let about = head(&s.about, each.saturating_sub(s.name.len()).max(40));
        let entry = format!("\n- {}{mark}: {about}", s.name);
        if out.len() + entry.len() > max {
            left += 1;
        } else {
            out.push_str(&entry);
        }
    }
    if left > 0 {
        out.push_str(&format!("\n\n{left} more did not fit."));
    }
    out
}

pub(crate) fn tool() -> ToolSpec {
    ToolSpec {
        name: "skill".into(),
        description: "Read the instructions of a skill, or one of the files that belong to it."
            .into(),
        schema: json!({
            "type": "object",
            "properties": {
                "name": {"type": "string", "description": "One of the listed skills."},
                "args": {"type": "string", "description": "What to use it on, if it takes arguments."},
                "file": {"type": "string", "description": "A file of the skill, relative to its folder, instead of the instructions."},
            },
            "required": ["name"],
            "additionalProperties": false,
        }),
    }
}

pub(crate) fn call(prompts: &[Prompt], args: &Json) -> Result<String> {
    let text = |key: &str| args[key].as_str().unwrap_or("");
    let skill = wanted(prompts, args)?;
    match text("file") {
        "" => skill.expand(text("args")),
        file => skill.file(file),
    }
}

/// The skill that a call of the tool is about.
pub(crate) fn wanted<'a>(prompts: &'a [Prompt], args: &Json) -> Result<&'a Prompt> {
    let name = args["name"].as_str().unwrap_or("");
    let name = name.trim().trim_start_matches('/');
    let skill = prompts.iter().find(|p| p.by_model && p.name == name);
    let Some(skill) = skill else {
        let names = prompts
            .iter()
            .filter(|p| p.by_model)
            .map(|p| p.name.as_str());
        bail!(
            "there is no skill `{}`; there are: {}",
            line(name, 80),
            names.take(100).collect::<Vec<_>>().join(", ")
        );
    };
    Ok(skill)
}
