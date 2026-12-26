//! What a plugin brings, from its own files. The formats are those of Claude Code, Codex, the portable Agent Plugins
//! format that Codex reads, and folders laid out for OpenCode. Rewind's own `.rewind-plugin/plugin.json` has the
//! fields of Claude Code's.
//!
//! A mistake in one part becomes a note, and the rest still works. Whatever is not used is named.

use crate::home::asked;
use crate::source::inside;
use crate::text::{Put, fill, good_name, json, line, reserved, some, variables};
use crate::tree::{Tree, text};
use anyhow::{Result, bail, ensure};
use rw_mcp::ServerConfig;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

const MAX_JSON: usize = 1 << 20;
const MAX_PARTS: usize = 500;

/// A value the plugin asks the user for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setting {
    pub key: String,
    pub title: String,
    pub about: String,
    pub required: bool,
    /// Kept with the API keys, and only given to the plugin's servers.
    pub secret: bool,
    pub default: Option<String>,
    /// Empty when anything goes.
    pub choices: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum Body {
    File(String),
    Text(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Plugin {
    pub name: String,
    pub display: String,
    pub version: Option<String>,
    pub about: String,
    pub author: String,
    pub homepage: Option<String>,
    pub license: Option<String>,
    /// Name and folder. The folder is empty when the whole plugin is one skill.
    pub skills: Vec<(String, String)>,
    /// File name below `commands`, and the text.
    pub commands: Vec<(String, Body)>,
    pub agents: Vec<(String, String)>,
    /// Moment and group, as in a settings file of Claude Code.
    pub hooks: Vec<(String, Value)>,
    /// As written, with its variables.
    pub servers: Vec<ServerConfig>,
    pub workflows: Vec<String>,
    pub themes: Vec<String>,
    pub settings: Vec<Setting>,
    /// Other plugins it wants.
    pub needs: Vec<String>,
    /// Parts that Rewind has no use for.
    pub unsupported: Vec<String>,
    pub problems: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Style {
    /// Ours and Claude Code's.
    Claude,
    /// A manifest at the root, with `mcp.json` beside it.
    Portable,
    Codex,
    OpenCode,
    /// No manifest, only folders.
    Bare,
}

fn object(tree: &Tree, path: &str) -> Result<Option<Value>> {
    let Some(file) = tree.get(path) else {
        return Ok(None);
    };
    ensure!(file.data.len() <= MAX_JSON, "{path} is too large");
    let text = String::from_utf8_lossy(&file.data);
    match json(&text) {
        Ok(v) if v.is_object() => Ok(Some(v)),
        Ok(_) => bail!("{path} is not a JSON object"),
        Err(e) => bail!("{path} is not valid JSON: {}", line(&e, 200)),
    }
}

/// One text or a list of them.
fn list(value: &Value) -> Vec<&Value> {
    match value {
        Value::Null => vec![],
        Value::Array(all) => all.iter().collect(),
        one => vec![one],
    }
}

fn strings(value: &Value) -> impl Iterator<Item = &str> {
    list(value).into_iter().filter_map(Value::as_str)
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn files<'a>(tree: &'a Tree, dir: &str, ends: &'a [&str]) -> impl Iterator<Item = &'a String> {
    let prefix = if dir.is_empty() {
        String::new()
    } else {
        format!("{dir}/")
    };
    let from = tree.range(prefix.clone()..).map(|(path, _)| path);
    from.take_while(move |p| p.starts_with(&prefix))
        .filter(|p| ends.iter().any(|e| p.ends_with(e)))
}

fn has_folder(tree: &Tree, dir: &str) -> bool {
    files(tree, dir, &[""]).next().is_some()
}

/// Reads a plugin. `entry` is what a marketplace says about it, and `usual` its name when nothing else gives one.
pub(crate) fn read(
    tree: &Tree,
    entry: Option<&Value>,
    at_root: bool,
    usual: &str,
) -> Result<Plugin> {
    let (style, mut manifest) = find(tree)?;
    let own = style != Style::Bare && style != Style::OpenCode;
    let mut p = Plugin::default();
    // A list of skills in the entry of a plugin that shares its folder with the marketplace is all there is.
    let mut only_listed = false;
    if let Some(entry) = entry {
        if own {
            merge(&mut manifest, entry)?;
        } else {
            manifest = entry.clone();
            only_listed = at_root && !entry["skills"].is_null();
        }
    }
    let m = &manifest;
    let get = |key: &str, max| {
        m[key]
            .as_str()
            .map(|t| line(t, max))
            .filter(|t| !t.is_empty())
    };
    let name = m["name"].as_str().unwrap_or(usual);
    ensure!(
        good_name(name),
        "its name, \"{}\", is not one: use letters, digits and dashes",
        line(name, 80)
    );
    p.name = name.into();
    p.version = get("version", 60);
    p.about = get("description", 1000).unwrap_or_default();
    let author = m["author"].as_str().or(m["author"]["name"].as_str());
    p.author = author.map(|a| line(a, 100)).unwrap_or_default();
    p.homepage = get("homepage", 300);
    p.license = get("license", 60);
    let openai = &m["extensions"]["com.openai"];
    let display = m["displayName"]
        .as_str()
        .or(openai["interface"]["displayName"].as_str());
    p.display = display.map(|d| line(d, 100)).unwrap_or_default();
    for need in list(&m["dependencies"]) {
        let need = need.as_str().or(need["name"].as_str());
        p.needs.extend(need.map(|n| line(n, 130)));
    }

    p.skills(tree, m, style, only_listed);
    p.commands(tree, m, style);
    p.agents(tree, m, style);
    p.hooks(tree, m, style);
    p.servers(tree, m, style);
    let workflows = &m["workflows"];
    p.workflows = p.paths(tree, workflows, "workflows", &[".js", ".mjs"]);
    let themes = [&m["experimental"]["themes"], &m["themes"]];
    let themes = themes
        .into_iter()
        .find(|t| !t.is_null())
        .unwrap_or(&Value::Null);
    p.themes = p.paths(tree, themes, "themes", &[".json"]);
    p.settings(&m["userConfig"]);
    p.unsupported(tree, m, style);
    p.unknown_settings();
    if p.is_empty() && !p.problems.is_empty() {
        bail!(
            "nothing in this plugin can be used: {}",
            some(&p.problems, 5)
        );
    }
    ensure!(
        !p.is_empty(),
        "there is no plugin here: no skills, commands, agents, hooks, MCP servers, workflows or themes were found{}",
        match p.unsupported.as_slice() {
            [] => String::new(),
            // For an OpenCode or Claude Code plugin in JavaScript this is the reason.
            u => format!(". It has {}, which Rewind does not support", some(u, 5)),
        }
    );
    Ok(p)
}

fn find(tree: &Tree) -> Result<(Style, Value)> {
    for path in [".rewind-plugin/plugin.json", ".claude-plugin/plugin.json"] {
        if let Some(m) = object(tree, path)? {
            return Ok((Style::Claude, m));
        }
    }
    if let Some(mut m) = object(tree, "plugin.json")? {
        let schema = m["$schema"].as_str().unwrap_or_default();
        if schema.contains("agent-plugins.org") || m["name"].is_string() {
            if !m["extensions"]["com.openai"].is_object()
                && let Some(overlay) = object(tree, ".codex-plugin/plugin.json")?
            {
                m["extensions"]["com.openai"] = overlay;
            }
            return Ok((Style::Portable, m));
        }
    }
    if let Some(m) = object(tree, ".codex-plugin/plugin.json")? {
        return Ok((Style::Codex, m));
    }
    let opencode = has_folder(tree, ".opencode")
        || ["opencode.json", "opencode.jsonc"]
            .iter()
            .any(|f| tree.contains_key(*f));
    let style = if opencode {
        Style::OpenCode
    } else {
        Style::Bare
    };
    Ok((style, json!({})))
}

/// How Claude Code joins the entry of a marketplace with the plugin's own manifest.
fn merge(manifest: &mut Value, entry: &Value) -> Result<()> {
    const PARTS: [&str; 6] = [
        "commands",
        "agents",
        "skills",
        "hooks",
        "outputStyles",
        "themes",
    ];
    let adds = PARTS.iter().any(|k| !entry[*k].is_null());
    ensure!(
        !adds || entry["strict"] != false,
        "its marketplace and its own manifest disagree on what it brings"
    );
    for key in ["commands", "agents", "skills", "themes"] {
        if entry[key].is_null() {
            continue;
        }
        let mut all: Vec<Value> = list(&manifest[key]).into_iter().cloned().collect();
        if all.is_empty() && matches!(key, "commands" | "agents") {
            // Naming some would otherwise turn off the usual folder.
            all.push(json!(format!("./{key}/")));
        }
        all.extend(list(&entry[key]).into_iter().cloned());
        manifest[key] = Value::Array(all);
    }
    if let Some(hooks) = entry["hooks"].as_object() {
        manifest["hooks of the entry"] = Value::Object(hooks.clone());
    }
    for key in [
        "displayName",
        "description",
        "author",
        "homepage",
        "license",
    ] {
        if !entry[key].is_null() {
            manifest[key] = entry[key].clone();
        }
    }
    Ok(())
}

/// The folders a kind of part is usually in.
fn usual(style: Style, kind: &str) -> Vec<String> {
    let mut out = vec![kind.to_string()];
    if style == Style::OpenCode {
        let one = kind.trim_end_matches('s');
        out = [".opencode/", ""]
            .iter()
            .flat_map(|at| [format!("{at}{kind}"), format!("{at}{one}")])
            .collect();
    }
    out
}

/// Reads the shape of server that Claude Code, Cursor, Copilot and most others share.
pub(crate) fn server(name: &str, v: &Value) -> Result<ServerConfig, String> {
    let kind = v["type"].as_str().or(v["transport"].as_str());
    match kind {
        None
        | Some("stdio" | "local" | "http" | "streamable-http" | "streamable_http" | "remote") => {}
        Some("sse") => {
            return Err(
                "it uses the old HTTP+SSE transport, which Rewind does not support. Many servers also offer `http`, \
                 often at an address that ends in /mcp"
                    .into(),
            );
        }
        Some(other) => {
            return Err(format!(
                "its type, \"{}\", is not supported",
                line(other, 40)
            ));
        }
    }
    if !v["headersHelper"].is_null() {
        return Err("it gets its headers from a command, which Rewind does not support".into());
    }
    let text = |key: &str| match &v[key] {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(format!("its `{key}` is not text")),
    };
    let map = |key: &str| -> Result<BTreeMap<String, String>, String> {
        let pairs = v[key].as_object().into_iter().flatten();
        pairs
            .map(|(k, v)| match v {
                Value::String(s) => Ok((k.clone(), s.clone())),
                Value::Number(_) | Value::Bool(_) => Ok((k.clone(), v.to_string())),
                _ => Err(format!("a value in its `{key}` is not text")),
            })
            .collect()
    };
    let config = ServerConfig {
        name: name.into(),
        command: text("command")?.filter(|c| !c.trim().is_empty()),
        args: list(&v["args"])
            .into_iter()
            .map(|a| match a {
                Value::String(s) => Ok(s.clone()),
                Value::Number(_) | Value::Bool(_) => Ok(a.to_string()),
                _ => Err("its `args` are not all text".to_string()),
            })
            .collect::<Result<_, _>>()?,
        env: map("env")?,
        cwd: text("cwd")?.map(Into::into),
        url: text("url")?.filter(|u| !u.trim().is_empty()),
        headers: map("headers")?,
        kind: None,
        disabled: v["disabled"] == true || v["enabled"] == false,
        timeout_secs: v["timeout"]
            .as_u64()
            .map(|ms| ms.div_ceil(1000))
            .filter(|s| *s > 0),
        startup_timeout_secs: None,
    };
    match (&config.command, &config.url) {
        (Some(_), Some(_)) => Err("it has both a command and an address".into()),
        (None, None) => Err("it has neither a command nor an address".into()),
        _ => Ok(config),
    }
}

/// OpenCode writes the program and its arguments as one list, and variables as `{env:NAME}`.
pub(crate) fn opencode_servers(config: &Value) -> Vec<(String, Value)> {
    let map = match &config["mcp"]["servers"] {
        // Before version 2 the servers were directly below `mcp`.
        Value::Object(servers) if servers.values().all(Value::is_object) => servers,
        _ => match config["mcp"].as_object() {
            Some(servers) => servers,
            None => return vec![],
        },
    };
    let servers = map.iter().filter(|(_, v)| v["type"].is_string());
    servers
        .map(|(name, v)| {
            let mut v = v.clone();
            let words: Vec<String> = strings(&v["command"]).map(Into::into).collect();
            if v["command"].is_array() && !words.is_empty() {
                v["command"] = json!(words[0]);
                v["args"] = json!(words[1..]);
            }
            if let Some(env) = v.get("environment").cloned() {
                v["env"] = env;
            }
            // It has several limits, which are not ours.
            v["timeout"] = Value::Null;
            (name.clone(), rename(&v, "{env:", "${"))
        })
        .collect()
}

/// Rewrites variables of another notation, such as `${env:NAME}`, in every text.
pub(crate) fn rename(value: &Value, from: &str, to: &str) -> Value {
    match value {
        Value::String(s) => Value::String(s.replace(from, to)),
        Value::Array(all) => all.iter().map(|v| rename(v, from, to)).collect(),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), rename(v, from, to)))
                .collect::<Map<_, _>>(),
        ),
        other => other.clone(),
    }
}

impl Plugin {
    fn is_empty(&self) -> bool {
        self.skills.is_empty()
            && self.commands.is_empty()
            && self.agents.is_empty()
            && self.hooks.is_empty()
            && self.servers.is_empty()
            && self.workflows.is_empty()
            && self.themes.is_empty()
    }

    fn problem(&mut self, text: String) {
        if self.problems.len() < 50 {
            self.problems.push(text);
        }
    }

    /// A path of the manifest. It cannot leave the plugin, and there is nothing outside the tree to reach anyway.
    fn path(&mut self, tree: &Tree, key: &str, path: &str) -> Option<String> {
        let Ok(path) = inside(path) else {
            self.problem(format!(
                "{key}: {} leads out of the plugin and was ignored",
                line(path, 200)
            ));
            return None;
        };
        if tree.contains_key(&path) || has_folder(tree, &path) {
            return Some(path);
        }
        self.problem(format!("{key}: there is no {}", line(&path, 200)));
        None
    }

    /// Files that a key names, directly or by folder. Without the key, those in the usual folder.
    fn paths(&mut self, tree: &Tree, value: &Value, key: &str, ends: &[&str]) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        let dirs = match value {
            Value::Null => vec![key.to_string()],
            value => strings(value)
                .map(String::from)
                .collect::<Vec<_>>()
                .iter()
                .filter_map(|p| self.path(tree, key, p))
                .collect(),
        };
        for dir in dirs {
            if tree.contains_key(&dir) {
                out.push(dir);
            } else {
                out.extend(files(tree, &dir, ends).cloned());
            }
        }
        out.retain(|p| ends.iter().any(|e| p.ends_with(e)));
        let mut seen = std::collections::HashSet::new();
        out.retain(|p| seen.insert(p.clone()));
        self.limit(&mut out, key);
        out
    }

    fn limit<T>(&mut self, parts: &mut Vec<T>, key: &str) {
        if parts.len() > MAX_PARTS {
            parts.truncate(MAX_PARTS);
            self.problem(format!("only the first {MAX_PARTS} {key} are used"));
        }
    }

    fn skills(&mut self, tree: &Tree, m: &Value, style: Style, only_listed: bool) {
        let mut dirs = if only_listed {
            vec![]
        } else {
            usual(style, "skills")
        };
        let mut named = vec![];
        let given: Vec<String> = strings(&m["skills"]).map(Into::into).collect();
        for path in &given {
            named.extend(self.path(tree, "skills", path));
        }
        dirs.extend(named);
        let mut found: Vec<(String, String)> = vec![];
        for dir in dirs {
            let own = if dir.is_empty() {
                "SKILL.md".into()
            } else {
                format!("{dir}/SKILL.md")
            };
            if tree.contains_key(&own) {
                let name = if dir.is_empty() {
                    &self.name
                } else {
                    base(&dir)
                };
                found.push((name.into(), dir));
                continue;
            }
            let skip = if dir.is_empty() { 0 } else { dir.len() + 1 };
            for path in files(tree, &dir, &["/SKILL.md"]) {
                let folder = path.strip_suffix("/SKILL.md").unwrap_or(path);
                if folder.len() > skip && !folder[skip..].contains('/') {
                    found.push((base(folder).into(), folder.into()));
                }
            }
        }
        if found.is_empty() && given.is_empty() && !only_listed && tree.contains_key("SKILL.md") {
            found.push((self.name.clone(), String::new()));
        }
        for (name, dir) in found {
            if self.skills.iter().any(|(_, d)| *d == dir) {
                continue;
            }
            if self.skills.iter().any(|(n, _)| *n == name) {
                self.problem(format!(
                    "a second skill named {} was ignored",
                    line(&name, 80)
                ));
                continue;
            }
            self.skills.push((name, dir));
        }
        let mut skills = std::mem::take(&mut self.skills);
        self.limit(&mut skills, "skills");
        self.skills = skills;
    }

    /// Markdown files with their names below the folder they were found in.
    fn markdown(&mut self, tree: &Tree, dirs: &[String], key: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = vec![];
        for dir in dirs {
            if tree.contains_key(dir) {
                if dir.ends_with(".md") {
                    out.push((base(dir).into(), dir.clone()));
                }
                continue;
            }
            let skip = if dir.is_empty() { 0 } else { dir.len() + 1 };
            out.extend(files(tree, dir, &[".md"]).map(|p| (p[skip..].to_string(), p.clone())));
        }
        let mut seen = std::collections::HashSet::new();
        out.retain(|(name, _)| seen.insert(name.clone()));
        self.limit(&mut out, key);
        out
    }

    fn commands(&mut self, tree: &Tree, m: &Value, style: Style) {
        let mut dirs = vec![];
        let given = list(&m["commands"]);
        if given.is_empty() {
            dirs = usual(style, "commands");
        }
        for value in given.into_iter().cloned().collect::<Vec<_>>() {
            match &value {
                Value::String(path) => dirs.extend(self.path(tree, "commands", path)),
                Value::Object(map) => {
                    for (name, v) in map {
                        self.command(tree, name, v);
                    }
                }
                _ => {
                    self.problem("commands: something that is neither a path nor a command".into())
                }
            }
        }
        for (name, path) in self.markdown(tree, &dirs, "commands") {
            if !self.commands.iter().any(|(n, _)| *n == name) {
                self.commands.push((name, Body::File(path)));
            }
        }
    }

    /// A command of the manifest, with its text in a file or right there.
    fn command(&mut self, tree: &Tree, name: &str, v: &Value) {
        let shown = line(name, 80);
        if !good_name(name) || self.commands.len() >= MAX_PARTS {
            return self.problem(format!("the command {shown} was ignored: its name is odd"));
        }
        let body = match (v["source"].as_str(), v["content"].as_str()) {
            (Some(path), None) => {
                let Some(path) = self.path(tree, "commands", path) else {
                    return;
                };
                text(tree, &path).map(|t| t.into_owned())
            }
            (None, Some(content)) => Some(content.into()),
            _ => None,
        };
        let Some(body) = body else {
            return self.problem(format!("the command {shown} was ignored: it has no text"));
        };
        let mut head = String::new();
        for (key, given) in [
            ("description", &v["description"]),
            ("argument-hint", &v["argumentHint"]),
            ("model", &v["model"]),
        ] {
            if let Some(given) = given.as_str() {
                head.push_str(&format!("{key}: {}\n", json!(line(given, 1000))));
            }
        }
        let body = match body.strip_prefix("---\n") {
            _ if head.is_empty() => body,
            // What the manifest says comes first, and the first one counts.
            Some(rest) => format!("---\n{head}{rest}"),
            None => format!("---\n{head}---\n{body}"),
        };
        self.commands.push((format!("{name}.md"), Body::Text(body)));
    }

    fn agents(&mut self, tree: &Tree, m: &Value, style: Style) {
        let mut dirs = vec![];
        if m["agents"].is_null() {
            dirs = usual(style, "agents");
        }
        for path in strings(&m["agents"]).map(String::from).collect::<Vec<_>>() {
            dirs.extend(self.path(tree, "agents", &path));
        }
        self.agents = self.markdown(tree, &dirs, "agents");
    }

    fn hooks(&mut self, tree: &Tree, m: &Value, style: Style) {
        let openai = &m["extensions"]["com.openai"]["hooks"];
        let given = if openai.is_null() {
            &m["hooks"]
        } else {
            openai
        };
        // In Codex, naming a file takes the place of the usual one.
        let codex = matches!(style, Style::Codex | Style::Portable);
        let mut maps = vec![];
        if !codex || given.is_null() {
            match object(tree, "hooks/hooks.json") {
                Ok(v) => maps.extend(v.map(|v| v["hooks"].clone())),
                Err(e) => self.problem(e.to_string()),
            }
        }
        for value in list(given).into_iter().cloned().collect::<Vec<_>>() {
            match &value {
                Value::String(path) => {
                    let Some(path) = self.path(tree, "hooks", path) else {
                        continue;
                    };
                    if path == "hooks/hooks.json" && !codex {
                        continue;
                    }
                    match object(tree, &path) {
                        Ok(v) => maps.extend(v.map(|v| v["hooks"].clone())),
                        Err(e) => self.problem(e.to_string()),
                    }
                }
                // Some have the wrapper that only files should have.
                Value::Object(map) if map.len() == 1 && value["hooks"].is_object() => {
                    maps.push(value["hooks"].clone())
                }
                Value::Object(_) => maps.push(value),
                _ => self.problem("hooks: something that is neither a path nor a hook".into()),
            }
        }
        let entry = m["hooks of the entry"].as_object();
        for map in &maps {
            for (moment, groups) in map.as_object().into_iter().flatten() {
                if entry.is_some_and(|e| e.contains_key(moment)) {
                    continue;
                }
                let groups = list(groups).into_iter().cloned();
                self.hooks.extend(groups.map(|g| (moment.clone(), g)));
            }
        }
        for (moment, groups) in entry.into_iter().flatten() {
            let groups = list(groups).into_iter().cloned();
            self.hooks.extend(groups.map(|g| (moment.clone(), g)));
        }
        let mut hooks = std::mem::take(&mut self.hooks);
        self.limit(&mut hooks, "hooks");
        self.hooks = hooks;
    }

    fn servers(&mut self, tree: &Tree, m: &Value, style: Style) {
        let mut maps: Vec<Vec<(String, Value)>> = vec![];
        let wrapped = |v: Value| -> Vec<(String, Value)> {
            // Both shapes are in use.
            let map = match &v["mcpServers"] {
                Value::Object(map) => map,
                _ => match &v {
                    Value::Object(map) if map.values().all(Value::is_object) => map,
                    _ => return vec![],
                },
            };
            map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        };
        let files: &[&str] = match style {
            Style::Portable => &["mcp.json", ".mcp.json"],
            Style::OpenCode => &["opencode.json", "opencode.jsonc", ".opencode/opencode.json"],
            _ => &[".mcp.json"],
        };
        for file in files {
            match object(tree, file) {
                Ok(Some(v)) if style == Style::OpenCode => maps.push(opencode_servers(&v)),
                Ok(Some(v)) => maps.push(wrapped(v)),
                Ok(None) => {}
                Err(e) => self.problem(e.to_string()),
            }
        }
        for value in list(&m["mcpServers"])
            .into_iter()
            .cloned()
            .collect::<Vec<_>>()
        {
            match &value {
                Value::String(path) if path.ends_with(".mcpb") || path.ends_with(".dxt") => {
                    self.unsupported
                        .push(format!("the MCP bundle {}", line(path, 200)));
                }
                Value::String(path) => {
                    let Some(path) = self.path(tree, "mcpServers", path) else {
                        continue;
                    };
                    match object(tree, &path) {
                        Ok(v) => maps.extend(v.map(wrapped)),
                        Err(e) => self.problem(e.to_string()),
                    }
                }
                Value::Object(_) => maps.push(wrapped(value)),
                _ => {
                    self.problem("mcpServers: something that is neither a path nor a server".into())
                }
            }
        }
        for (name, value) in maps.into_iter().flatten() {
            let shown = line(&name, 80);
            // The last one of a name counts.
            self.servers.retain(|s| s.name != name);
            if !good_name(&name) || self.servers.len() >= 50 {
                self.problem(format!(
                    "the MCP server {shown} was ignored: its name is odd"
                ));
                continue;
            }
            match server(&name, &value) {
                Ok(config) => {
                    // Kept where one plugin's secrets cannot be asked for by another.
                    if asked(&config).iter().any(|v| reserved(v)) {
                        self.problem(format!(
                            "the MCP server {shown} was ignored: it asks for the secrets of something else"
                        ));
                        continue;
                    }
                    if value["oauth"]["clientId"].is_string() {
                        self.problem(format!(
                            "the MCP server {shown} names the client id of another program for signing in. Rewind does not \
                             use it, so you may have to register one of your own"
                        ));
                    }
                    self.servers.push(config);
                }
                Err(why) => self.problem(format!("the MCP server {shown} was ignored: {why}")),
            }
        }
    }

    fn settings(&mut self, given: &Value) {
        for (key, v) in given.as_object().into_iter().flatten().take(50) {
            let fine = |c: char| c.is_ascii_alphanumeric() || c == '_';
            if key.is_empty() || key.len() > 60 || !key.chars().all(fine) {
                self.problem(format!(
                    "the setting {} was ignored: its name is odd",
                    line(key, 80)
                ));
                continue;
            }
            let plain = |v: &Value| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
                _ => None,
            };
            self.settings.push(Setting {
                key: key.clone(),
                title: v["title"].as_str().map_or(key.clone(), |t| line(t, 100)),
                about: line(v["description"].as_str().unwrap_or_default(), 500),
                required: v["required"] == true,
                secret: v["sensitive"] == true,
                default: plain(&v["default"]).filter(|d| !d.contains("${")),
                choices: strings(&v["options"]).map(|o| line(o, 64)).collect(),
            });
        }
    }

    /// A server that wants a setting nobody is asked for could never start.
    fn unknown_settings(&mut self) {
        let known: Vec<String> = self.settings.iter().map(|s| s.key.clone()).collect();
        let mut lost = vec![];
        self.servers.retain(|s| {
            let asks = all_variables(s);
            let mut asks = asks.iter().filter_map(|v| v.strip_prefix("user_config."));
            let bad = asks.find(|k| !known.iter().any(|n| n == k));
            if let Some(key) = bad {
                lost.push(format!(
                    "the MCP server {} was ignored: it needs the setting {}, which the plugin does not ask for",
                    line(&s.name, 80),
                    line(key, 80)
                ));
            }
            if bad.is_some() {
                return false;
            }
            // Else the page would not show what it asks for.
            let get = |name: &str| {
                let key = name.strip_prefix("user_config.")?;
                let setting = self.settings.iter().find(|s| s.key == key)?;
                Some(match setting.secret {
                    true => Put::Name(name.into()),
                    false => Put::Value(setting.default.clone().unwrap_or_default()),
                })
            };
            let honest = texts(s).all(|t| fill(t, get).is_ok());
            if !honest {
                lost.push(format!(
                    "the MCP server {} was ignored: its settings are put together to a variable that it does not name \
                     openly",
                    line(&s.name, 80)
                ));
            }
            honest
        });
        lost.into_iter().for_each(|l| self.problem(l));
    }

    fn unsupported(&mut self, tree: &Tree, m: &Value, style: Style) {
        let mut add = |found: bool, what: &str| {
            if found {
                self.unsupported.push(what.into());
            }
        };
        let extra = &m["experimental"];
        add(
            !m["lspServers"].is_null() || tree.contains_key(".lsp.json"),
            "language servers (Rewind brings its own)",
        );
        add(
            ![&extra["monitors"], &m["monitors"]]
                .iter()
                .all(|v| v.is_null())
                || tree.contains_key("monitors/monitors.json"),
            "monitors, which are commands that run all the time",
        );
        add(
            !m["outputStyles"].is_null() || has_folder(tree, "output-styles"),
            "output styles",
        );
        add(!m["channels"].is_null(), "message channels");
        add(has_folder(tree, "bin"), "programs in bin/ as commands");
        add(
            !m["types"].is_null() || has_folder(tree, "mods"),
            "mods, which are JavaScript that runs inside Claude Code",
        );
        add(
            tree.contains_key(".app.json") || !m["apps"].is_null(),
            "apps of ChatGPT",
        );
        let js = [".js", ".ts", ".mjs", ".tsx"];
        let mut modules = files(tree, ".opencode/plugins", &js)
            .chain(files(tree, ".opencode/plugin", &js))
            .chain(files(tree, "plugins", &js).filter(|_| style == Style::OpenCode));
        let package = text(tree, "package.json").unwrap_or_default();
        add(
            modules.next().is_some() || package.contains("@opencode-ai/plugin"),
            "OpenCode plugins in JavaScript, which only run inside OpenCode",
        );
    }
}

/// The parts of a server in which variables are filled in.
pub(crate) fn texts(s: &ServerConfig) -> impl Iterator<Item = &String> {
    let one = s.command.iter().chain(&s.url).chain(&s.args);
    one.chain(s.env.values()).chain(s.headers.values())
}

/// Every variable that a server's settings name.
pub(crate) fn all_variables(s: &ServerConfig) -> Vec<String> {
    let mut out: Vec<String> = texts(s).flat_map(|t| variables(t)).collect();
    out.sort();
    out.dedup();
    out
}
