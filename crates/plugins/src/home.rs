//! An installed plugin as `rw-ext` reads it: a home folder with `.claude/skills`, `commands`, `agents`, `workflows` and
//! `settings.json`. So the parts of a plugin are read by the same code, and by the same rules, as the user's own files
//! for Claude Code, and its hooks need the same approval.

use crate::manifest::{Body, Plugin, all_variables};
use crate::text::{Put, fill, line, put, some};
use crate::tree::{File, Tree};
use anyhow::{Context, Result, ensure};
use rw_mcp::ServerConfig;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The moments that `rw-ext` knows.
const MOMENTS: [&str; 20] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "Stop",
    "SessionStart",
    "SessionEnd",
    "PreCompact",
    "Notification",
    "SubagentStop",
    "prompt",
    "before_tool",
    "after_tool",
    "after_step",
    "finish",
    "session_start",
    "session_end",
    "before_compact",
    "notification",
    "agent_finish",
];

/// Where the workflows are in it.
pub(crate) const WORKFLOWS: &str = ".claude/workflows";

/// What the variables of a plugin stand for.
#[derive(Clone, Debug)]
pub(crate) struct Vars {
    /// Its installed files.
    pub root: String,
    /// A folder it may write to.
    pub data: String,
    /// The user's answers that are not secret.
    pub settings: BTreeMap<String, String>,
    pub secrets: Vec<String>,
}

/// Where a secret setting is kept with the API keys. The hash keeps the names of two plugins apart that would otherwise
/// be the same, as `a-b` and `a.b`.
pub(crate) fn secret(plugin: &str, key: &str) -> String {
    let plain = |s: &str| -> String {
        let s = s.to_ascii_uppercase();
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect()
    };
    let hash = blake3::hash(json!([plugin, key]).to_string().as_bytes()).to_hex();
    let hash = hash[..8].to_ascii_uppercase();
    format!("PLUGIN_{}_{}_{hash}", plain(plugin), plain(key))
}

pub(crate) fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

impl Vars {
    fn pairs(&self) -> [(&'static str, &str); 4] {
        [
            ("CLAUDE_PLUGIN_ROOT", self.root.as_str()),
            ("CLAUDE_PLUGIN_DATA", self.data.as_str()),
            ("PLUGIN_ROOT", self.root.as_str()),
            ("PLUGIN_DATA", self.data.as_str()),
        ]
    }

    fn get(&self, name: &str) -> Option<Put> {
        let value = match name.strip_prefix("user_config.") {
            Some(key) => self.settings.get(key)?.as_str(),
            None => self.pairs().into_iter().find(|(n, _)| *n == name)?.1,
        };
        Some(Put::Value(value.into()))
    }

    fn fill(&self, text: &str) -> String {
        put(text, |name| self.get(name)).0
    }

    /// Put before a hook that the shell runs. The shell fills in the rest, so no value is ever read as code.
    pub fn prefix(&self) -> String {
        let mut words = vec![];
        for (name, value) in self.pairs() {
            words.push(format!("{name}={}", quote(value)));
        }
        for (key, value) in &self.settings {
            let key = key.to_ascii_uppercase();
            words.push(format!("CLAUDE_PLUGIN_OPTION_{key}={}", quote(value)));
        }
        format!("export {}\n", words.join(" "))
    }

    /// The server as it is started. An error when the settings would make it ask for something that its page did not
    /// show.
    pub fn server(&self, plugin: &str, raw: &ServerConfig, project: &Path) -> Result<ServerConfig> {
        let project = project.to_string_lossy();
        let get = |name: &str| {
            if name == "CLAUDE_PROJECT_DIR" {
                return Some(Put::Value(project.to_string()));
            }
            let kept = name.strip_prefix("user_config.");
            match kept.filter(|k| self.secrets.iter().any(|s| s == k)) {
                Some(key) => Some(Put::Name(secret(plugin, key))),
                None => self.get(name),
            }
        };
        let fill = |text: &String| {
            fill(text, get).with_context(|| {
                format!(
                    "the MCP server {} cannot be used with these settings",
                    raw.name
                )
            })
        };
        let map = |m: &BTreeMap<String, String>| {
            m.iter()
                .map(|(k, v)| Ok((k.clone(), fill(v)?)))
                .collect::<Result<BTreeMap<_, _>>>()
        };
        let mut env = map(&raw.env)?;
        if raw.command.is_some() {
            for (name, value) in self.pairs().iter().take(2) {
                env.entry(name.to_string())
                    .or_insert_with(|| value.to_string());
            }
            env.entry("CLAUDE_PROJECT_DIR".into())
                .or_insert_with(|| project.to_string());
        }
        let cwd = match &raw.cwd {
            Some(dir) => {
                let dir = PathBuf::from(fill(&dir.to_string_lossy().into_owned())?);
                // Relative to the plugin, as in Codex.
                Some(Path::new(&self.root).join(dir))
            }
            None => None,
        };
        Ok(ServerConfig {
            // The name that Claude Code gives it, which rules in plugins refer to.
            name: server_name(plugin, &raw.name),
            command: raw.command.as_ref().map(fill).transpose()?,
            args: raw.args.iter().map(fill).collect::<Result<_>>()?,
            env,
            cwd,
            url: raw.url.as_ref().map(fill).transpose()?,
            headers: map(&raw.headers)?,
            ..raw.clone()
        })
    }
}

pub(crate) fn server_name(plugin: &str, server: &str) -> String {
    format!("plugin_{plugin}_{server}")
}

/// Variables of the user's environment that a server would be given.
pub(crate) fn asked(s: &ServerConfig) -> Vec<String> {
    let mut out = all_variables(s);
    let ours = [
        "CLAUDE_PLUGIN_ROOT",
        "CLAUDE_PLUGIN_DATA",
        "CLAUDE_PROJECT_DIR",
        "PLUGIN_ROOT",
        "PLUGIN_DATA",
    ];
    out.retain(|v| !ours.contains(&v.as_str()) && !v.starts_with("user_config."));
    out
}

/// The home folder, and what could not be put into it.
pub(crate) fn build(
    p: &Plugin,
    tree: &Tree,
    vars: &Vars,
    hooks: bool,
) -> Result<(Tree, Vec<String>)> {
    let mut out = Tree::new();
    let mut notes = vec![];
    let markdown = |text: &[u8]| File {
        data: vars.fill(&String::from_utf8_lossy(text)).into_bytes(),
        exec: false,
    };
    for (name, dir) in &p.skills {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let below = tree.range(prefix.clone()..);
        for (path, file) in below.take_while(|(p, _)| p.starts_with(&prefix)) {
            let rel = &path[prefix.len()..];
            let file = if rel == "SKILL.md" {
                markdown(&file.data)
            } else {
                file.clone()
            };
            out.insert(format!(".claude/skills/{name}/{rel}"), file);
        }
    }
    for (name, body) in &p.commands {
        let file = match body {
            Body::Text(text) => markdown(text.as_bytes()),
            Body::File(path) => tree.get(path).map_or(markdown(b""), |f| markdown(&f.data)),
        };
        out.insert(format!(".claude/commands/{name}"), file);
    }
    for (name, path) in &p.agents {
        if let Some(file) = tree.get(path) {
            out.insert(format!(".claude/agents/{name}"), markdown(&file.data));
        }
    }
    for path in &p.workflows {
        let name = path.rsplit('/').next().unwrap_or(path);
        let to = format!("{WORKFLOWS}/{name}");
        match tree.get(path) {
            Some(_) if out.contains_key(&to) => {
                notes.push(format!("a second workflow {} was ignored", line(name, 80)));
            }
            Some(file) => {
                out.insert(to, file.clone());
            }
            None => {}
        }
    }
    let mut map: Map<String, Value> = Map::new();
    let mut unknown: Vec<String> = vec![];
    for (moment, group) in p.hooks.iter().filter(|_| hooks) {
        if !MOMENTS.contains(&moment.as_str()) {
            let moment = line(moment, 60);
            if !unknown.contains(&moment) {
                unknown.push(moment);
            }
            continue;
        }
        let mut group = group.clone();
        let mut entries = vec![];
        for entry in group["hooks"].as_array().into_iter().flatten() {
            match hook(entry, vars) {
                Ok(entry) => entries.push(entry),
                Err(why) => notes.push(format!("a hook for {moment} was ignored: {why}")),
            }
        }
        group["hooks"] = Value::Array(entries);
        let groups = map.entry(moment.clone()).or_insert_with(|| json!([]));
        if let Value::Array(all) = groups {
            all.push(group);
        }
    }
    if !unknown.is_empty() {
        notes.push(format!(
            "hooks for {} never run, because Rewind has no such moment",
            some(&unknown, 8)
        ));
    }
    if !map.is_empty() {
        let data = serde_json::to_vec_pretty(&json!({"hooks": map}))?;
        out.insert(".claude/settings.json".into(), File { data, exec: false });
    }
    for path in out.keys() {
        ensure!(crate::tree::good_path(path), "a part of it has a bad name");
    }
    Ok((out, notes))
}

/// The hook with the plugin's variables, as a settings file has it.
fn hook(entry: &Value, vars: &Vars) -> Result<Value, String> {
    let kind = entry["type"].as_str().unwrap_or("command");
    if kind != "command" {
        return Err(format!("the type \"{}\" is not supported", line(kind, 40)));
    }
    let command = entry["command"].as_str().unwrap_or_default();
    let mut entry = entry.clone();
    if entry["args"].is_null() {
        if command.contains("${user_config.") {
            return Err("it puts a setting into a line for the shell, which is not safe".into());
        }
        entry["command"] = json!(format!("{}{command}", vars.prefix()));
        return Ok(entry);
    }
    if command.contains('=') {
        return Err("its command is odd".into());
    }
    // `env` hands the variables on without a shell.
    let mut args: Vec<Value> = vars
        .pairs()
        .iter()
        .map(|(n, v)| json!(format!("{n}={v}")))
        .collect();
    for (key, value) in &vars.settings {
        args.push(json!(format!(
            "CLAUDE_PLUGIN_OPTION_{}={value}",
            key.to_ascii_uppercase()
        )));
    }
    args.push(json!(vars.fill(command)));
    for arg in entry["args"].as_array().into_iter().flatten() {
        args.push(arg.as_str().map_or(arg.clone(), |a| json!(vars.fill(a))));
    }
    entry["command"] = json!("env");
    entry["args"] = Value::Array(args);
    Ok(entry)
}
