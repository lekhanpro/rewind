//! Subagents defined in markdown files.

use crate::front::{self, Front};
use crate::places::{Origin, Places};
use crate::prompts;
use crate::read::{self, line, show, walk};
use anyhow::{Result, anyhow, ensure};
use std::collections::HashSet;
use std::path::PathBuf;

const HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
const MAX_FILES: usize = 200;

#[derive(Clone, Debug)]
pub struct Agent {
    pub name: String,
    /// When to use it. One line, safe to print.
    pub about: String,
    pub origin: Origin,
    pub path: PathBuf,
    /// As written in the file. None means the model of the parent.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub max_turns: Option<u32>,
    /// It should only look and answer.
    pub plan: bool,
    /// Skills whose text it starts with.
    pub skills: Vec<String>,
    /// None means every tool the parent has.
    only: Option<Vec<String>>,
    without: Vec<String>,
    fence: Option<PathBuf>,
}

impl Agent {
    /// Its instructions, read when it is used.
    pub fn prompt(&self) -> Result<String> {
        let text =
            read::text(&self.path, self.fence.as_deref(), MAX_BODY).map_err(|e| anyhow!(e))?;
        let text = text.ok_or_else(|| anyhow!("{} is gone", show(&self.path)))?;
        ensure!(!text.cut, "{} is too large", show(&self.path));
        Ok(front::parse(&text.text).1.trim().into())
    }

    /// Whether it may use a tool, by the name Rewind has for it. This can only take tools away: never give an agent
    /// one that its parent does not have.
    pub fn allows(&self, tool: &str) -> bool {
        let on = |list: &[String]| list.iter().any(|t| fits(t, tool));
        self.only.as_deref().is_none_or(on) && !on(&self.without)
    }
}

/// What a tool of ours is called in files written for other agents.
pub(crate) fn names(tool: &str) -> &'static [&'static str] {
    match tool {
        "read" => &["Read", "view"],
        "write" => &["Write", "apply_patch"],
        "edit" => &["Edit", "MultiEdit", "NotebookEdit", "apply_patch"],
        "bash" => &["Bash", "Shell", "shell"],
        "ls" => &["LS", "list"],
        "grep" => &["Grep"],
        "glob" => &["Glob"],
        "skill" => &["Skill"],
        "web_search" => &["WebSearch"],
        "code" => &["LSP"],
        _ => &[],
    }
}

fn fits(written: &str, tool: &str) -> bool {
    // `Bash(git *)` counts as Bash: every command is in the sandbox anyway.
    let written = written.split('(').next().unwrap_or("").trim();
    if let Some(start) = written.strip_suffix('*') {
        return tool.starts_with(start);
    }
    written == tool
        || names(tool).iter().any(|n| written.eq_ignore_ascii_case(n))
        // Looking at a folder is part of reading.
        || tool == "ls" && matches!(written, "Read" | "read" | "Glob" | "glob")
        || (tool.starts_with("mcp__") && tool.strip_prefix(written).is_some_and(|r| r.starts_with("__")))
}

pub(crate) fn load(places: &Places, warnings: &mut Vec<String>) -> Vec<Agent> {
    let mut dirs = vec![
        (places.config.join("agents"), Origin::User),
        (places.home.join(".claude/agents"), Origin::User),
        (places.home.join(".config/opencode/agents"), Origin::User),
        (places.home.join(".config/opencode/agent"), Origin::User),
    ];
    for root in &places.roots {
        for dir in [
            ".rewind/agents",
            ".claude/agents",
            ".opencode/agents",
            ".opencode/agent",
        ] {
            dirs.push((root.join(dir), Origin::Project));
        }
    }
    let (mut out, mut files, mut taken) = (vec![], HashSet::new(), HashSet::new());
    for (dir, origin) in dirs {
        let fence = places.fence(origin);
        let found = walk(&dir, fence, 4, MAX_FILES, &|p| {
            p.extension().is_some_and(|e| e == "md")
        });
        for path in found {
            if path.canonicalize().is_ok_and(|real| !files.insert(real)) {
                continue;
            }
            let text = match read::text(&path, fence, HEAD) {
                Ok(Some(t)) => t.text,
                Ok(None) => continue,
                Err(e) => {
                    warnings.push(e);
                    continue;
                }
            };
            let front = front::parse(&text).0;
            // Without a description it is a note that happens to lie there, such as a README.
            let Some(about) = front.text("description") else {
                continue;
            };
            let off = [front.flag("disabled"), front.flag("disable")].contains(&Some(true));
            if off || front.text("mode") == Some("primary") {
                continue;
            }
            let given = path.strip_prefix(&dir).unwrap_or(&path).with_extension("");
            let given = front
                .text("name")
                .map_or(given.to_string_lossy().into_owned(), Into::into);
            let Some(mut name) = prompts::name(&given) else {
                warnings.push(format!(
                    "{} was ignored: its name has odd characters",
                    show(&path)
                ));
                continue;
            };
            if taken.contains(&name) {
                name = format!("{}:{name}", origin.word());
            }
            if !taken.insert(name.clone()) {
                warnings.push(format!(
                    "{} was ignored: the name {name} is taken",
                    show(&path)
                ));
                continue;
            }
            let (only, without) = tools(&front);
            let wish = |key: &str| {
                front
                    .text(key)
                    .map(|t| line(t, 100))
                    .filter(|t| t != "inherit")
            };
            let turns = ["maxTurns", "steps", "maxSteps"]
                .iter()
                .find_map(|k| front.text(k)?.parse().ok());
            out.push(Agent {
                name,
                about: line(about, 1_000),
                origin,
                model: wish("model"),
                effort: wish("effort"),
                max_turns: turns.filter(|n| *n > 0),
                plan: front.text("permissionMode") == Some("plan"),
                skills: front
                    .list("skills")
                    .unwrap_or_default()
                    .into_iter()
                    .take(32)
                    .collect(),
                only,
                without,
                fence: fence.map(Into::into),
                path,
            });
        }
    }
    out
}

/// The tools an agent is held to, and those it must not have. A rule that cannot be followed exactly is read in the
/// stricter way.
fn tools(front: &Front) -> (Option<Vec<String>>, Vec<String>) {
    let mut without = front.list("disallowedTools").unwrap_or_default();
    let only = front.list("tools").filter(|t| !t.iter().any(|t| t == "*"));
    // OpenCode: `tools: {write: false}` and `permission: {edit: deny}`.
    for (tool, state) in ["tools", "permission"]
        .iter()
        .flat_map(|k| front.maps(k).iter().flatten())
    {
        if matches!(state.as_str(), "false" | "deny") {
            without.push(tool.clone());
        }
    }
    // OpenCode: a list of rules where the last one that matches wins.
    let mut rules: Vec<(String, bool)> = vec![];
    for rule in front.maps("permissions") {
        let get = |key: &str| rule.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
        let (Some(action), Some(effect)) = (get("action"), get("effect")) else {
            continue;
        };
        let all = matches!(get("resource"), None | Some("*"));
        if effect == "deny" || all {
            rules.retain(|(a, _)| a != action && (action != "*" || !all));
            rules.push((action.into(), effect == "deny"));
        }
    }
    if rules.iter().any(|(a, deny)| a == "*" && *deny) {
        let allowed = rules
            .into_iter()
            .filter(|(a, deny)| a != "*" && !deny)
            .map(|(a, _)| a);
        return (Some(allowed.collect()), without);
    }
    without.extend(rules.into_iter().filter(|(_, deny)| *deny).map(|(a, _)| a));
    // OpenCode's edit covers every way to change a file.
    if without.iter().any(|t| t == "edit") {
        without.push("write".into());
    }
    (only, without)
}

/// The list of agents for a tool's description. At most `max` characters.
pub(crate) fn note(agents: &[Agent], max: usize) -> String {
    let each = max
        .checked_div(agents.len())
        .unwrap_or(0)
        .saturating_sub(24)
        .max(40);
    let mut out = String::new();
    for a in agents {
        let entry = format!("- {}: {}\n", a.name, read::head(&a.about, each));
        if out.len() + entry.len() <= max {
            out.push_str(&entry);
        }
    }
    out
}
