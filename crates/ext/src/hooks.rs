//! Hooks: the user's own programs, run at certain moments. The files are those of Claude Code and Codex.

use crate::agents::names;
use crate::places::{Origin, Places};
use crate::read::{self, line, show};
use crate::trust::{Approval, Trust};
use regex::Regex;
use rw_core::{Change, StepId, ToolCall};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_CONFIG: usize = 1024 * 1024;
const MAX_HOOKS: usize = 200;
const MAX_COMMAND: usize = 16 * 1024;
const MAX_HASHED: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum When {
    Prompt,
    BeforeTool,
    AfterTool,
    AfterFailure,
    AfterStep,
    Finish,
    Start,
    End,
    Compact,
    Notify,
    AgentFinish,
}

impl When {
    /// Our names and those of other agents. One of ours can stand for two.
    fn parse(name: &str) -> &'static [When] {
        match name {
            "prompt" | "UserPromptSubmit" => &[When::Prompt],
            "before_tool" | "PreToolUse" => &[When::BeforeTool],
            "after_tool" => &[When::AfterTool, When::AfterFailure],
            "PostToolUse" => &[When::AfterTool],
            "PostToolUseFailure" => &[When::AfterFailure],
            "after_step" => &[When::AfterStep],
            "finish" | "Stop" => &[When::Finish],
            "session_start" | "SessionStart" => &[When::Start],
            "session_end" | "SessionEnd" => &[When::End],
            "before_compact" | "PreCompact" => &[When::Compact],
            "notification" | "Notification" => &[When::Notify],
            "agent_finish" | "SubagentStop" => &[When::AgentFinish],
            _ => &[],
        }
    }

    /// As sent to the hook.
    pub fn name(self) -> &'static str {
        match self {
            When::Prompt => "UserPromptSubmit",
            When::BeforeTool => "PreToolUse",
            When::AfterTool => "PostToolUse",
            When::AfterFailure => "PostToolUseFailure",
            When::AfterStep => "AfterStep",
            When::Finish => "Stop",
            When::Start => "SessionStart",
            When::End => "SessionEnd",
            When::Compact => "PreCompact",
            When::Notify => "Notification",
            When::AgentFinish => "SubagentStop",
        }
    }

    fn words(self) -> &'static str {
        match self {
            When::Prompt => "on every prompt",
            When::BeforeTool => "before a tool",
            When::AfterTool => "after a tool",
            When::AfterFailure => "after a tool fails",
            When::AfterStep => "after every step",
            When::Finish => "when a run finishes",
            When::Start => "when a session starts",
            When::End => "when a session ends",
            When::Compact => "before older steps are summarised",
            When::Notify => "when you are needed",
            When::AgentFinish => "when a helper finishes",
        }
    }

    fn has_tool(self) -> bool {
        matches!(
            self,
            When::BeforeTool | When::AfterTool | When::AfterFailure
        )
    }

    /// Whether `matcher` means something here. Other tools ignore it then, too.
    fn has_matcher(self) -> bool {
        !matches!(self, When::Prompt | When::AfterStep | When::Finish)
    }

    /// Those about tools and steps work on files that are not in the real folder yet, so that is where they belong.
    fn is_inside(self) -> bool {
        self.has_tool() || self == When::AfterStep
    }
}

/// What has just happened, or is about to.
#[derive(Clone, Debug)]
pub enum Moment {
    Prompt {
        text: String,
    },
    BeforeTool {
        call: ToolCall,
    },
    AfterTool {
        call: ToolCall,
        output: String,
        ok: bool,
    },
    /// Best sent while the layer is still open, so that what the hook changes belongs to the step.
    AfterStep {
        step: Option<StepId>,
        title: String,
        changes: Vec<Change>,
    },
    /// `again` when a hook has already sent the model back to work in this run.
    Finish {
        text: String,
        again: bool,
    },
    /// `source` as Claude Code names it: `startup` or `resume`.
    Start {
        source: &'static str,
    },
    /// `reason`: `prompt_input_exit` when the user left, else `other`.
    End {
        reason: &'static str,
    },
    /// `wish` is what the user wants kept. None when it happens by itself.
    Compact {
        auto: bool,
        wish: Option<String>,
    },
    /// `kind`: `permission_prompt` or `idle_prompt`.
    Notify {
        kind: &'static str,
        text: String,
    },
    /// Like `Finish`, for the helper `id`. `kind` is the name of the agent.
    AgentFinish {
        id: String,
        kind: String,
        text: String,
        again: bool,
    },
}

impl Moment {
    pub fn when(&self) -> When {
        match self {
            Moment::Prompt { .. } => When::Prompt,
            Moment::BeforeTool { .. } => When::BeforeTool,
            Moment::AfterTool { ok: true, .. } => When::AfterTool,
            Moment::AfterTool { ok: false, .. } => When::AfterFailure,
            Moment::AfterStep { .. } => When::AfterStep,
            Moment::Finish { .. } => When::Finish,
            Moment::Start { .. } => When::Start,
            Moment::End { .. } => When::End,
            Moment::Compact { .. } => When::Compact,
            Moment::Notify { .. } => When::Notify,
            Moment::AgentFinish { .. } => When::AgentFinish,
        }
    }

    /// What the matcher is compared with. The first is the name that hooks are told.
    fn about(&self) -> Vec<&str> {
        match self {
            Moment::BeforeTool { call } | Moment::AfterTool { call, .. } => {
                let own = std::iter::once(call.name.as_str());
                own.chain(names(&call.name).iter().copied()).collect()
            }
            Moment::Start { source } => vec![source],
            Moment::End { reason } => vec![reason],
            Moment::Compact { auto: true, .. } => vec!["auto"],
            Moment::Compact { auto: false, .. } => vec!["manual"],
            Moment::Notify { kind, .. } => vec![kind],
            Moment::AgentFinish { kind, .. } => match kind.as_str() {
                "explorer" => vec!["Explore", "explorer"],
                "worker" => vec!["general-purpose", "worker"],
                own => vec![own],
            },
            Moment::Prompt { .. } | Moment::AfterStep { .. } | Moment::Finish { .. } => vec![],
        }
    }

    pub(crate) fn call(&self) -> Option<&ToolCall> {
        match self {
            Moment::BeforeTool { call } | Moment::AfterTool { call, .. } => Some(call),
            _ => None,
        }
    }
}

/// About the run a hook belongs to.
#[derive(Clone, Debug, Default)]
pub struct Session {
    pub id: String,
    pub model: String,
    /// In plan mode.
    pub plan: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Program {
    Shell(String),
    Direct(Vec<String>),
}

#[derive(Clone, Debug)]
enum Matcher {
    All,
    Names(Vec<String>),
    Pattern(Regex),
}

/// The `if` of Claude Code: `Bash(git *)`.
#[derive(Clone, Debug)]
struct Only {
    tool: String,
    pattern: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Hook {
    pub when: When,
    pub origin: Origin,
    /// Where it is written.
    pub file: PathBuf,
    /// Runs in the sandbox on the files of the open step. Otherwise with the user's rights on the real folder.
    pub sandbox: bool,
    pub timeout: Duration,
    /// False when nobody waits for it. It can then change nothing.
    pub wait: bool,
    /// Its failure, not only its refusal, stops what it guards.
    pub strict: bool,
    pub(crate) program: Program,
    matcher: Matcher,
    matcher_text: String,
    only: Option<Only>,
    /// One of the user's own Rewind files, trusted as it is.
    own: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Hooks {
    pub(crate) list: Vec<Hook>,
}

impl Hooks {
    pub(crate) fn load(places: &Places, warnings: &mut Vec<String>) -> Hooks {
        let (home, project) = (&places.home, &places.project);
        let mut files = vec![
            (places.config.join("hooks.json"), Origin::User, true),
            (home.join(".claude/settings.json"), Origin::User, false),
            (home.join(".codex/hooks.json"), Origin::User, false),
        ];
        for name in [
            ".rewind/hooks.json",
            ".claude/settings.json",
            ".claude/settings.local.json",
            ".codex/hooks.json",
        ] {
            files.push((project.join(name), Origin::Project, false));
        }
        let mut out = Hooks::default();
        let mut seen: HashSet<String> = HashSet::new();
        for (path, mut origin, mut own) in files {
            // A project that holds the user's settings, such as a dotfiles folder: the model works on it.
            if path
                .canonicalize()
                .is_ok_and(|p| p.starts_with(places.top()))
            {
                (origin, own) = (Origin::Project, false);
            }
            let text = match read::text(&path, places.fence(origin), MAX_CONFIG) {
                Ok(Some(t)) if !t.cut => t.text,
                Ok(None) => continue,
                Ok(Some(_)) => {
                    warnings.push(format!("{} was ignored: it is too large", show(&path)));
                    continue;
                }
                Err(e) => {
                    warnings.push(e);
                    continue;
                }
            };
            let json: Value = match serde_json::from_str(&text) {
                Ok(j) => j,
                Err(e) => {
                    warnings.push(format!(
                        "the hooks in {} were ignored: {}",
                        show(&path),
                        line(&e.to_string(), 200)
                    ));
                    continue;
                }
            };
            if json["disableAllHooks"] == true {
                continue;
            }
            for (event, groups) in json["hooks"].as_object().into_iter().flatten() {
                let whens = When::parse(event);
                for group in groups.as_array().into_iter().flatten() {
                    for entry in group["hooks"].as_array().into_iter().flatten() {
                        for when in whens {
                            match hook(entry, group, *when, &path, origin, own) {
                                // The same one in several files runs once, as in Claude Code.
                                Ok(h)
                                    if !seen.insert(format!(
                                        "{:?}",
                                        (h.when, &h.matcher_text, &h.program, h.sandbox)
                                    )) => {}
                                Ok(h) if out.list.len() < MAX_HOOKS => out.list.push(h),
                                Ok(_) => {
                                    warnings.push(format!("there are more than {MAX_HOOKS} hooks; the rest were ignored"));
                                    return out;
                                }
                                Err(why) => warnings.push(format!(
                                    "a hook for {} in {} was ignored: {why}",
                                    when.name(),
                                    show(&path)
                                )),
                            }
                        }
                    }
                }
            }
        }
        out
    }

    pub fn list(&self) -> &[Hook] {
        &self.list
    }

    /// Those the user has to be asked about before they can run. Show each, then `Trust::record` the answer.
    pub fn pending(&self, places: &Places, trust: &Trust) -> Vec<Approval> {
        let mut seen = HashSet::new();
        let asked = self.list.iter().filter_map(|h| h.approval(places));
        asked
            .filter(|a| {
                trust.answer(&a.fingerprint).is_none() && seen.insert(a.fingerprint.clone())
            })
            .collect()
    }

    pub(crate) fn matching<'a>(
        &'a self,
        moment: &'a Moment,
        places: &'a Places,
    ) -> impl Iterator<Item = &'a Hook> {
        self.list.iter().filter(move |h| h.fits(moment, places))
    }

    /// Whether the user has to be asked before all of them can run.
    pub fn waits(&self, moment: &Moment, places: &Places, trust: &Trust) -> bool {
        let asked = self
            .matching(moment, places)
            .filter_map(|h| h.approval(places));
        asked
            .into_iter()
            .any(|a| trust.answer(&a.fingerprint).is_none())
    }

    /// Whether anything would run, so that the caller can skip the work.
    pub fn any(&self, moment: &Moment, places: &Places) -> bool {
        self.matching(moment, places).next().is_some()
    }
}

fn hook(
    entry: &Value,
    group: &Value,
    when: When,
    file: &Path,
    origin: Origin,
    own: bool,
) -> Result<Hook, String> {
    match entry["type"].as_str() {
        Some("command") | None => {}
        Some(other) => return Err(format!("the type `{}` is not supported", line(other, 40))),
    }
    let command = entry["command"]
        .as_str()
        .map(str::trim)
        .filter(|c| !c.is_empty());
    let command = command.ok_or("it has no command")?;
    let program = match &entry["args"] {
        Value::Null => Program::Shell(command.into()),
        Value::Array(args) => {
            let args = args.iter().map(|a| a.as_str().map(String::from));
            let args = args
                .collect::<Option<Vec<_>>>()
                .ok_or("its args are not all text")?;
            Program::Direct(std::iter::once(command.into()).chain(args).collect())
        }
        _ => return Err("its args are not a list".into()),
    };
    let size = match &program {
        Program::Shell(s) => s.len(),
        Program::Direct(d) => d.iter().map(String::len).sum(),
    };
    if size > MAX_COMMAND {
        return Err("its command is too long".into());
    }
    if entry["shell"]
        .as_str()
        .is_some_and(|s| s != "bash" && s != "sh")
    {
        return Err("only bash is supported".into());
    }
    let matcher_text = if when.has_matcher() {
        group["matcher"].as_str().unwrap_or("")
    } else {
        ""
    };
    let only = match entry["if"].as_str() {
        // Claude Code never runs these either.
        Some(_) if !when.has_tool() => return Err("`if` only works for tools".into()),
        Some(rule) => Some(only(rule).ok_or("its `if` is not understood")?),
        None => None,
    };
    // Nobody wants to wait when they leave.
    let (usual, most) = match when {
        When::Prompt => (30.0, 3600.0),
        When::End => (1.5, 60.0),
        _ => (600.0, 3600.0),
    };
    let secs = entry["timeout"].as_f64().unwrap_or(usual).clamp(0.1, most);
    Ok(Hook {
        when,
        origin,
        file: file.into(),
        sandbox: entry["sandbox"].as_bool().unwrap_or(when.is_inside()),
        timeout: Duration::from_secs_f64(secs),
        wait: entry["async"] != true,
        strict: entry["onFailure"] == "block",
        program,
        matcher: matcher(matcher_text)?,
        matcher_text: matcher_text.into(),
        only,
        own,
    })
}

/// Plain names are compared whole, anything else is a regular expression that may match anywhere.
fn matcher(text: &str) -> Result<Matcher, String> {
    if text.is_empty() || text == "*" {
        return Ok(Matcher::All);
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ' | ',' | '|');
    if text.chars().all(plain) {
        let names = text.split(['|', ',']).map(|n| n.trim().to_string());
        return Ok(Matcher::Names(names.filter(|n| !n.is_empty()).collect()));
    }
    let regex = regex::RegexBuilder::new(text).size_limit(1 << 20).build();
    let regex = regex.map_err(|_| format!("the matcher `{}` is not valid", line(text, 80)))?;
    Ok(Matcher::Pattern(regex))
}

fn only(rule: &str) -> Option<Only> {
    let rule = rule.trim();
    let (tool, pattern) = match rule.split_once('(') {
        Some((tool, rest)) => (tool, Some(rest.strip_suffix(')')?.trim())),
        None => (rule, None),
    };
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '*');
    (!tool.is_empty() && tool.chars().all(fine)).then(|| Only {
        tool: tool.into(),
        // `git:*` is the older way to write `git *`.
        pattern: pattern
            .filter(|p| !p.is_empty() && *p != "*")
            .map(|p| p.strip_suffix(":*").map_or(p.into(), |s| format!("{s} *"))),
    })
}

/// `*` stands for anything.
fn wild(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut i, mut j, mut back) = (0, 0, None);
    while j < t.len() {
        if i < p.len() && p[i] == b'*' {
            back = Some((i, j));
            i += 1;
        } else if i < p.len() && p[i] == t[j] {
            (i, j) = (i + 1, j + 1);
        } else if let Some((star, from)) = back {
            back = Some((star, from + 1));
            (i, j) = (star + 1, from + 1);
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == b'*')
}

impl Hook {
    fn fits(&self, moment: &Moment, places: &Places) -> bool {
        if self.when != moment.when() {
            return false;
        }
        let all = moment.about();
        let mut all = all.iter();
        let named = match &self.matcher {
            Matcher::All => true,
            Matcher::Names(names) => all.any(|n| names.iter().any(|m| m == n)),
            Matcher::Pattern(regex) => all.any(|n| regex.is_match(n)),
        };
        let only = |o: &Only| match moment.call() {
            Some(call) => moment.about().iter().any(|n| wild(&o.tool, n)) && o.fits(call, places),
            None => true,
        };
        named && self.only.as_ref().is_none_or(only)
    }

    /// The command as it would be written in a shell.
    pub fn line(&self) -> String {
        match &self.program {
            Program::Shell(s) => s.clone(),
            Program::Direct(words) => words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" "),
        }
    }

    /// What the user must agree to first, by the content of the project's files right now. None for hooks in the
    /// user's own Rewind file, unless they run a file of the project outside the sandbox.
    pub fn approval(&self, places: &Places) -> Option<Approval> {
        let files = self.files(places);
        if self.own && (self.sandbox || files.is_empty()) {
            return None;
        }
        let mut hash = blake3::Hasher::new();
        let mut add = |part: &[u8]| {
            hash.update(&(part.len() as u64).to_le_bytes());
            hash.update(part);
        };
        add(b"hook 1");
        // The user's hooks for other agents are asked about once, not in every project.
        if self.origin == Origin::Project {
            add(places.project.as_os_str().as_encoded_bytes());
        }
        add(self.when.name().as_bytes());
        add(self.matcher_text.as_bytes());
        add(format!(
            "{:?} {} {} {}",
            self.only, self.sandbox, self.strict, self.wait
        )
        .as_bytes());
        add(format!("{:?}", self.program).as_bytes());
        for file in &files {
            add(file.as_os_str().as_encoded_bytes());
            add(&content(file));
        }
        let mut warnings = vec![];
        if !self.sandbox {
            warnings.push(
                "Runs outside the sandbox with your rights. What it changes is not recorded in steps and cannot be undone."
                    .into(),
            );
        }
        if !files.is_empty() {
            warnings.push("You are asked again when a file listed here changes, but not for files that those use.".into());
        }
        let scope = match self.matcher_text.as_str() {
            "" | "*" => String::new(),
            m => format!(" ({})", visible(m, 200)),
        };
        Some(Approval {
            title: format!("Run a hook {}{scope}", self.when.words()),
            what: visible(&self.line(), MAX_COMMAND * 6),
            from: places.short(&self.file),
            files: files.iter().map(|f| places.short(f)).collect(),
            warnings,
            fingerprint: hash.finalize().to_hex().to_string(),
        })
    }

    fn files(&self, places: &Places) -> Vec<PathBuf> {
        named_files(
            places,
            match &self.program {
                Program::Shell(s) => s.clone(),
                Program::Direct(d) => d.join("\n"),
            },
        )
    }
}

/// Files of the project that a command names, or that its runner reads.
pub(crate) fn named_files(places: &Places, mut text: String) -> Vec<PathBuf> {
    for name in PROJECT_VARS {
        text = text
            .replace(&format!("${{{name}}}"), "")
            .replace(&format!("${name}"), "");
    }
    let root = places.project.to_string_lossy();
    let text = text.replace(&*root, "");
    let ends = |c: char| c.is_whitespace() || "\"'`;|&<>()=$,".contains(c);
    let mut words: Vec<&str> = text
        .split(ends)
        .map(|w| w.trim_start_matches(['/', '\\']))
        .collect();
    for (runner, file) in [
        ("npm", "package.json"),
        ("npx", "package.json"),
        ("pnpm", "package.json"),
        ("yarn", "package.json"),
        ("bun", "package.json"),
        ("make", "Makefile"),
        ("just", "justfile"),
    ] {
        if words.contains(&runner) {
            words.push(file);
        }
    }
    // `cd scripts && ./run.sh`
    let mut dirs = vec![places.project.clone()];
    let mut out: Vec<PathBuf> = vec![];
    for word in words
        .into_iter()
        .filter(|w| !w.is_empty() && w.len() < 1_000)
        .take(200)
    {
        for n in 0..dirs.len() {
            // Built from its parts, so that `./x` and `x` are the same file.
            let path: PathBuf = dirs[n].join(word).components().collect();
            match path.metadata() {
                Ok(m) if m.is_file() && !out.contains(&path) => out.push(path),
                Ok(m) if m.is_dir() && dirs.len() < 8 && !matches!(word, "." | "..") => {
                    dirs.push(path)
                }
                _ => {}
            }
        }
    }
    out.sort();
    out.truncate(50);
    out
}

/// Set for every hook to the project folder.
pub(crate) const PROJECT_VARS: [&str; 2] = ["CLAUDE_PROJECT_DIR", "REWIND_PROJECT_DIR"];

/// Stands for the content of a file. For a very large or unreadable one, anything that changes with it.
pub(crate) fn content(path: &Path) -> Vec<u8> {
    let Ok(Some(file)) = read::open(path, None) else {
        return b"unreadable".into();
    };
    let Ok(meta) = file.metadata() else {
        return b"unreadable".into();
    };
    if meta.len() > MAX_HASHED {
        return format!(
            "{} {} {} {}",
            meta.len(),
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec()
        )
        .into();
    }
    let mut hash = blake3::Hasher::new();
    match hash.update_reader(file.take(MAX_HASHED + 1)) {
        Ok(h) => h.finalize().as_bytes().to_vec(),
        Err(_) => b"unreadable".into(),
    }
}

/// Shows what would otherwise hide: control characters, and letters from outside ASCII that reorder or vanish.
pub(crate) fn visible(text: &str, max: usize) -> String {
    let mut out = String::new();
    for c in text.chars() {
        let mut same = [0; 4];
        if c == '\n'
            || (c != '\r' && c != '\t' && read::clean(c.encode_utf8(&mut same)).starts_with(c))
        {
            out.push(c);
        } else {
            out.extend(c.escape_unicode());
        }
    }
    read::head(&out, max)
}

pub(crate) fn quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./:@%+,".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        return word.into();
    }
    format!("'{}'", word.replace('\'', r"'\''"))
}

impl Only {
    fn fits(&self, call: &ToolCall, places: &Places) -> bool {
        let Some(pattern) = &self.pattern else {
            return true;
        };
        // `git *` also stands for `git` alone.
        let on = |text: &str| wild(pattern, text) || pattern.strip_suffix(" *") == Some(text);
        if let Some(command) = call.args["command"].as_str() {
            // Every part of a longer line counts, so that `cd x && git push` is seen.
            let parts = command.split([';', '|', '&', '\n', '(', ')', '`']);
            return on(command.trim()) || parts.map(str::trim).any(on);
        }
        let Some(path) = call.args["path"].as_str() else {
            // What cannot be judged is better seen than missed.
            return true;
        };
        let rel = Path::new(path)
            .strip_prefix(&places.project)
            .map_or(path.into(), |p| p.to_string_lossy());
        let rel = rel.trim_start_matches("./");
        let pattern = pattern
            .trim_start_matches("./")
            .trim_start_matches('/')
            .replace("**", "*");
        let name = rel.rsplit('/').next().unwrap_or(rel);
        wild(&pattern, rel)
            || (!pattern.contains('/') && wild(&pattern, name))
            || pattern.strip_prefix("*/").is_some_and(|p| wild(p, rel))
    }
}

// ---------------------------------------------------------------- what a hook is told

/// The arguments of our tools under the names that hooks of Claude Code expect.
fn translate(call: &ToolCall, project: &Path) -> Value {
    let Value::Object(args) = &call.args else {
        return json!({"raw": call.args});
    };
    let mut out = Map::new();
    for (key, value) in args {
        let (key, value) = match (call.name.as_str(), key.as_str()) {
            ("read" | "write" | "edit", "path") => {
                let path = value
                    .as_str()
                    .map(|p| project.join(p.trim_start_matches("./")));
                (
                    "file_path",
                    path.map_or(Value::Null, |p| json!(p.to_string_lossy())),
                )
            }
            ("edit", "old") => ("old_string", value.clone()),
            ("edit", "new") => ("new_string", value.clone()),
            ("bash", "timeout") => (
                "timeout",
                value
                    .as_u64()
                    .map_or(Value::Null, |s| json!(s.saturating_mul(1000))),
            ),
            (_, key) => (key, value.clone()),
        };
        out.insert(key.into(), value);
    }
    Value::Object(out)
}

/// The way back, for a hook that changes the arguments. It cannot give a command network access.
pub(crate) fn translate_back(call: &ToolCall, new: &Value, project: &Path) -> Option<Value> {
    let mut out = Map::new();
    for (key, value) in new.as_object()? {
        let (key, value) = match (call.name.as_str(), key.as_str()) {
            ("read" | "write" | "edit", "file_path") => {
                let path = value.as_str()?;
                let rel = Path::new(path)
                    .strip_prefix(project)
                    .map_or(path.into(), |p| p.to_string_lossy());
                ("path", json!(rel))
            }
            ("edit", "old_string") => ("old", value.clone()),
            ("edit", "new_string") => ("new", value.clone()),
            ("bash", "timeout") => ("timeout", json!(value.as_u64()?.div_ceil(1000).max(1))),
            ("bash", "network" | "description" | "run_in_background") => continue,
            (_, key) => (key, value.clone()),
        };
        out.insert(key.into(), value);
    }
    if let Some(network) = call.args.get("network").filter(|_| call.name == "bash") {
        out.insert("network".into(), network.clone());
    }
    Some(Value::Object(out))
}

pub(crate) fn input(moment: &Moment, session: &Session, places: &Places) -> Value {
    let mut out = json!({
        "session_id": session.id,
        "transcript_path": null,
        "cwd": places.project.to_string_lossy(),
        "hook_event_name": moment.when().name(),
        "model": session.model,
        "permission_mode": if session.plan { "plan" } else { "default" },
    });
    if let Some(call) = moment.call() {
        out["tool_name"] = json!(names(&call.name).first().copied().unwrap_or(&call.name));
        out["tool_input"] = translate(call, &places.project);
        out["tool_use_id"] = json!(call.id);
    }
    match moment {
        Moment::Prompt { text } => out["prompt"] = json!(text),
        Moment::BeforeTool { .. } => {}
        Moment::AfterTool { output, ok, .. } => {
            out[if *ok { "tool_response" } else { "error" }] = json!(output);
        }
        Moment::AfterStep {
            step,
            title,
            changes,
        } => {
            out["step"] = json!(step);
            out["title"] = json!(title);
            out["changes"] = json!(changes);
        }
        Moment::Finish { text, again } => {
            out["last_assistant_message"] = json!(text);
            out["stop_hook_active"] = json!(again);
        }
        Moment::Start { source } => out["source"] = json!(source),
        Moment::End { reason } => out["reason"] = json!(reason),
        Moment::Compact { auto, wish } => {
            out["trigger"] = json!(if *auto { "auto" } else { "manual" });
            out["custom_instructions"] = json!(wish);
        }
        Moment::Notify { kind, text } => {
            out["message"] = json!(text);
            out["title"] = json!("Rewind");
            out["notification_type"] = json!(kind);
        }
        Moment::AgentFinish {
            id, text, again, ..
        } => {
            out["agent_id"] = json!(id);
            out["agent_type"] = json!(moment.about().first());
            out["agent_transcript_path"] = Value::Null;
            out["last_assistant_message"] = json!(text);
            out["stop_hook_active"] = json!(again);
            out["background_tasks"] = json!([]);
            out["session_crons"] = json!([]);
        }
    }
    out
}

/// The same with every text cut to `max` bytes.
pub(crate) fn shorten(value: &mut Value, max: usize) {
    match value {
        Value::String(s) if s.len() > max => {
            let mut end = max;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
            s.push_str("[cut]");
        }
        Value::Array(list) => {
            list.truncate(max);
            list.iter_mut().for_each(|v| shorten(v, max));
        }
        Value::Object(map) => map.values_mut().for_each(|v| shorten(v, max)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards() {
        for (p, t, want) in [
            ("git *", "git push", true),
            ("git *", "github", false),
            ("*.ts", "a/b.ts", true),
            ("a*b*c", "aXXbYYc", true),
            ("a*b*c", "aXXbYY", false),
            ("", "", true),
            ("", "a", false),
        ] {
            assert_eq!(wild(p, t), want, "{p} {t}");
        }
        assert!(!wild(&"*a".repeat(2_000), &"b".repeat(20_000)));
    }

    #[test]
    fn hidden_characters_show() {
        assert_eq!(
            visible("a\u{202e}b\x1b[2J\r\nc", 100),
            "a\\u{202e}b\\u{1b}[2J\\u{d}\nc"
        );
    }
}
