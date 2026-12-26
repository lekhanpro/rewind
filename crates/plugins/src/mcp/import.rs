//! Servers from the settings of other agents. Only the lists of servers are read. A value that is or could be a secret
//! is never taken over: a name stands in its place, and the user gives the value once more, to Rewind's own store.

use crate::manifest::{opencode_servers, rename, server};
use crate::text::{json, line, pays, reserved, secret_name, variables};
use rw_mcp::ServerConfig;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

const MAX_FILE: u64 = 64 << 20;

/// A server found somewhere else. Nothing is started or saved yet.
#[derive(Clone, Debug)]
pub struct Import {
    /// "Claude Code", "Codex", "OpenCode", "VS Code", "Copilot" or "Cursor".
    pub from: &'static str,
    pub file: PathBuf,
    /// It is in a file of the project, which can come from anyone.
    pub project: bool,
    pub config: ServerConfig,
    /// Names of values that were left behind. The server needs them.
    pub needs: Vec<String>,
}

/// Everything else in the file, such as the account of the user, is skipped while reading and never kept.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Claude {
    #[serde(rename = "mcpServers")]
    servers: Map<String, Value>,
    projects: BTreeMap<String, ClaudeProject>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ClaudeProject {
    #[serde(rename = "mcpServers")]
    servers: Map<String, Value>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Codex {
    mcp_servers: BTreeMap<String, Value>,
}

/// Looks for servers in the usual places below `home` (with `config` for `~/.config`) and in `project`. Returns them with
/// what could not be used, which is safe to print. Reads files, so call it where blocking is fine.
pub fn find(home: &Path, config: &Path, project: &Path) -> (Vec<Import>, Vec<String>) {
    let mut out = Finder {
        home: home.into(),
        project: project.into(),
        found: vec![],
        problems: vec![],
    };
    out.claude(&home.join(".claude.json"));
    out.shared("Claude Code", &project.join(".mcp.json"), true);
    out.codex(&home.join(".codex/config.toml"), false);
    out.codex(&project.join(".codex/config.toml"), true);
    for name in ["opencode.json", "opencode.jsonc"] {
        out.opencode(&config.join("opencode").join(name), false);
        out.opencode(&project.join(name), true);
        out.opencode(&project.join(".opencode").join(name), true);
    }
    for app in ["Code", "Code - Insiders", "VSCodium"] {
        out.shared("VS Code", &config.join(app).join("User/mcp.json"), false);
    }
    out.shared("VS Code", &project.join(".vscode/mcp.json"), true);
    out.shared("Copilot", &home.join(".copilot/mcp-config.json"), false);
    out.shared("Cursor", &home.join(".cursor/mcp.json"), false);
    out.shared("Cursor", &project.join(".cursor/mcp.json"), true);
    (out.found, out.problems)
}

struct Finder {
    home: PathBuf,
    project: PathBuf,
    found: Vec<Import>,
    problems: Vec<String>,
}

impl Finder {
    fn open(&mut self, path: &Path, project: bool) -> Option<File> {
        // A link in a project could point at a private file, whose text would then show up in a message.
        let meta = if project {
            path.symlink_metadata()
        } else {
            path.metadata()
        };
        let meta = meta.ok()?;
        if !meta.is_file() || meta.len() > MAX_FILE {
            self.problem(path, "it is not a plain file of a usual size");
            return None;
        }
        File::open(path)
            .map_err(|e| self.problem(path, &e.to_string()))
            .ok()
    }

    fn problem(&mut self, path: &Path, why: &str) {
        let path = line(&path.to_string_lossy(), 300);
        self.problems
            .push(format!("{path} was skipped: {}", line(why, 300)));
    }

    fn text(&mut self, path: &Path, project: bool) -> Option<String> {
        let mut text = String::new();
        let file = self.open(path, project)?;
        let read = file.take(MAX_FILE).read_to_string(&mut text);
        read.map_err(|e| self.problem(path, &e.to_string())).ok()?;
        Some(text)
    }

    fn json(&mut self, path: &Path, project: bool) -> Option<Value> {
        let text = self.text(path, project)?;
        json(&text).map_err(|e| self.problem(path, &e)).ok()
    }

    fn claude(&mut self, path: &Path) {
        let Some(file) = self.open(path, false) else {
            return;
        };
        let all: Claude = match serde_json::from_reader(BufReader::new(file)) {
            Ok(all) => all,
            // Its text could hold what is in the file.
            Err(e) => {
                let why = format!("it cannot be read, see line {}", e.line());
                return self.problem(path, &why);
            }
        };
        for (name, v) in &all.servers {
            self.add("Claude Code", path, false, name, v);
        }
        let here = all.projects.get(&*self.project.to_string_lossy());
        for (name, v) in here.iter().flat_map(|p| &p.servers) {
            self.add("Claude Code", path, false, name, v);
        }
    }

    /// Files with one object of servers, called `mcpServers` or, in VS Code, `servers`.
    fn shared(&mut self, from: &'static str, path: &Path, project: bool) {
        let Some(v) = self.json(path, project) else {
            return;
        };
        for key in ["mcpServers", "servers"] {
            for (name, v) in v[key].as_object().into_iter().flatten() {
                self.add(from, path, project, name, v);
            }
        }
    }

    fn opencode(&mut self, path: &Path, project: bool) {
        let Some(v) = self.json(path, project) else {
            return;
        };
        for (name, v) in opencode_servers(&v) {
            self.add("OpenCode", path, project, &name, &v);
        }
    }

    fn codex(&mut self, path: &Path, project: bool) {
        let Some(text) = self.text(path, project) else {
            return;
        };
        let all: Codex = match toml::from_str(&text) {
            Ok(all) => all,
            // The full message shows the line, with whatever is in it.
            Err(e) => return self.problem(path, &format!("it is not valid TOML: {}", e.message())),
        };
        for (name, mut v) in all.mcp_servers {
            let mut headers = v["http_headers"].as_object().cloned().unwrap_or_default();
            for (header, var) in v["env_http_headers"].as_object().into_iter().flatten() {
                if let Some(var) = var.as_str() {
                    headers.insert(header.clone(), format!("${{{var}}}").into());
                }
            }
            if let Some(var) = v["bearer_token_env_var"].as_str() {
                headers.insert("Authorization".into(), format!("Bearer ${{{var}}}").into());
            }
            let mut env = v["env"].as_object().cloned().unwrap_or_default();
            for var in v["env_vars"].as_array().into_iter().flatten() {
                if let Some(var) = var.as_str().or(var["name"].as_str()) {
                    env.insert(var.into(), format!("${{{var}}}").into());
                }
            }
            v["headers"] = headers.into();
            v["env"] = env.into();
            self.add("Codex", path, project, &name, &v);
            let secs = |key: &str| {
                v[key]
                    .as_f64()
                    .filter(|s| (1.0..86_400.0).contains(s))
                    .map(|s| s.ceil() as u64)
            };
            if let Some(i) = self
                .found
                .last_mut()
                .filter(|i| i.config.name == name && i.file == path)
            {
                i.config.timeout_secs = secs("tool_timeout_sec");
                i.config.startup_timeout_secs = secs("startup_timeout_sec");
            }
        }
    }

    fn add(&mut self, from: &'static str, path: &Path, project: bool, name: &str, v: &Value) {
        let mut v = rename(v, "${env:", "${");
        for (var, dir) in [
            ("${workspaceFolder}", &self.project),
            ("${CLAUDE_PROJECT_DIR}", &self.project),
            ("${CLAUDE_PROJECT_DIR:-.}", &self.project),
            ("${userHome}", &self.home),
        ] {
            v = rename(&v, var, &dir.to_string_lossy());
        }
        let mut config = match server(name, &v) {
            Ok(c) => c,
            Err(why) => {
                let text = format!("the server {}: {why}", line(name, 80));
                return self.problem(path, &text);
            }
        };
        if let Some(var) = inputs(&mut config) {
            let text = format!(
                "the server {}: it uses ${{{}}}, which only {from} knows",
                line(name, 80),
                line(&var, 80)
            );
            return self.problem(path, &text);
        }
        // Not even one of a plugin: this is a file, and anybody can write one.
        let ours = crate::manifest::all_variables(&config);
        if let Some(var) = ours.iter().find(|v| reserved(v)) {
            let text = format!(
                "the server {}: it asks for {}. Under such names Rewind keeps logins and secrets of other things, and no \
                 server gets those",
                line(name, 80),
                line(var, 80)
            );
            return self.problem(path, &text);
        }
        if v["envFile"].is_string() {
            let text = format!(
                "the server {}: it reads variables from a file of its own",
                line(name, 80)
            );
            return self.problem(path, &text);
        }
        let mut needs: Vec<String> = hide(&mut config)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        needs.extend(crate::manifest::all_variables(&config));
        needs.sort();
        needs.dedup();
        self.found.push(Import {
            from,
            file: path.into(),
            project,
            config,
            needs,
        });
    }
}

fn texts(config: &mut ServerConfig) -> impl Iterator<Item = &mut String> {
    let one = config.command.iter_mut().chain(config.url.iter_mut());
    let one = one.chain(config.args.iter_mut());
    one.chain(config.env.values_mut())
        .chain(config.headers.values_mut())
}

/// `${input:api-key}`, which VS Code asks for, becomes `${API_KEY}`. Returns a variable that nobody else knows.
fn inputs(config: &mut ServerConfig) -> Option<String> {
    for text in texts(config) {
        for var in variables(text) {
            if let Some(id) = var.strip_prefix("input:") {
                *text = text.replace(&format!("${{{var}}}"), &format!("${{{}}}", upper(id)));
            } else if var.is_empty() || !var.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Some(var);
            }
        }
    }
    None
}

/// A name for a variable or key.
pub(crate) fn upper(text: &str) -> String {
    let text = text.trim_start_matches('-').to_ascii_uppercase();
    let text: String = text
        .chars()
        .take(60)
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    match text.starts_with(|c: char| c.is_ascii_alphabetic()) {
        true => text,
        false => format!("V{text}"),
    }
}

/// The name that a secret of a server is kept under. Never one that belongs to a model or a login: the secret would take
/// the place of that key, and the server would get it.
pub(crate) fn kept_as(server: &str, what: &str) -> String {
    let name = format!("{}_{}", upper(server), upper(what));
    match pays(&name) || reserved(&name) {
        true => format!("MCP_SERVER_{name}"),
        false => name,
    }
}

/// Looks like a key, whatever it is called.
pub(crate) fn looks_secret(value: &str) -> bool {
    const STARTS: [&str; 16] = [
        "sk-",
        "sk_",
        "pk_",
        "rk_",
        "ghp_",
        "gho_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "xox",
        "AKIA",
        "AIza",
        "eyJ",
        "npm_",
        "hf_",
        "ntn_",
    ];
    if STARTS.iter().any(|s| value.starts_with(s)) {
        return true;
    }
    // user:password@host
    if let Some((_, rest)) = value.split_once("://") {
        let host = rest.split(['/', '?']).next().unwrap_or_default();
        if host
            .split_once('@')
            .is_some_and(|(user, _)| user.contains(':'))
        {
            return true;
        }
        let query = rest.split_once('?').map_or("", |q| q.1);
        return query.split('&').any(|p| {
            let (name, value) = p.split_once('=').unwrap_or((p, ""));
            secret_name(name) && !value.is_empty() || looks_secret(value)
        });
    }
    // Long, without words or folders in it.
    let plain = value.len() >= 20
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-+=.".contains(c));
    plain
        && value.chars().any(|c| c.is_ascii_digit())
        && value.chars().any(|c| c.is_ascii_alphabetic())
        && !value.contains("--")
        && value.matches(['.', '-']).count() < 4
}

/// A value of the environment that cannot be a secret: a switch, a number, a level or a folder.
pub(crate) fn harmless(value: &str) -> bool {
    let short = value.len() <= 12
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    let path =
        (value.starts_with('/') || value.starts_with("~/")) && !value.contains(['=', '?', '@']);
    let address = value.contains("://") && !looks_secret(value) && !value.contains(['?', '@']);
    value.is_empty()
        || short
        || path
        || address
        || matches!(value, "TRUE" | "FALSE" | "True" | "False")
}

/// Whether the word after this option is a header, as for curl and mcp-remote.
fn header(option: &str) -> bool {
    option == "-H" || option.to_ascii_lowercase().contains("header")
}

/// The name of a secret in `--key=value`, `--env=KEY=value` or `Authorization: Bearer value`, and where its value begins.
fn value_in(arg: &str, mut header_next: bool) -> Option<(String, usize)> {
    let mut from = 0;
    for (at, sign) in arg.match_indices(['=', ':']) {
        let name = arg[from..at].trim();
        if arg[at..].starts_with("://") || name.is_empty() || name.contains(char::is_whitespace) {
            break;
        }
        let rest = &arg[at + 1..];
        let value = rest.trim_start();
        // Other things have colons as well, such as `image:tag` and `auth:read`.
        if (sign == "=" || header_next)
            && !value.is_empty()
            && (secret_name(name) || looks_secret(value))
        {
            // The word in front is not secret, and a key with a space in it cannot be kept.
            let scheme = value.split_once(' ').filter(|(s, key)| {
                sign == ":" && s.chars().all(|c| c.is_ascii_alphabetic()) && !key.contains(' ')
            });
            let value = scheme.map_or(value, |(_, key)| key);
            return (!value.is_empty()).then(|| (name.into(), arg.len() - value.len()));
        }
        header_next |= header(name);
        from = at + 1;
    }
    None
}

/// Puts names in the place of everything that could be a secret, and returns the names with what they stood for.
pub(crate) fn hide(config: &mut ServerConfig) -> Vec<(String, String)> {
    let server = config.name.clone();
    let named = |what: &str| kept_as(&server, what);
    let mut out: Vec<(String, String)> = vec![];
    let mut put = |name: String, value: String| {
        // The same name for two values would mix them up.
        let mut full = name.clone();
        let mut n = 2;
        while out.iter().any(|(k, v)| *k == full && *v != value) {
            full = format!("{name}_{n}");
            n += 1;
        }
        let shown = format!("${{{full}}}");
        if !out.iter().any(|(k, _)| *k == full) {
            out.push((full, value));
        }
        shown
    };
    let open = |value: &str| variables(value).is_empty();
    for (name, value) in &mut config.env {
        if open(value) && (secret_name(name) && !value.is_empty() || !harmless(value)) {
            *value = put(named(name), value.clone());
        }
    }
    for (name, value) in &mut config.headers {
        if !open(value) || value.is_empty() {
            continue;
        }
        let key = named(name);
        // The word in front is not secret, and a key with a space in it cannot be kept.
        *value = match value.split_once(' ') {
            Some((scheme, rest))
                if scheme.chars().all(|c| c.is_ascii_alphabetic())
                    && !rest.trim().contains(' ') =>
            {
                format!("{scheme} {}", put(key, rest.trim().into()))
            }
            _ => put(key, value.clone()),
        };
    }
    let mut flag: Option<String> = None;
    for arg in &mut config.args {
        let before = flag.take();
        if !open(arg) {
            continue;
        }
        // Headers typed without quotes: `Authorization: Bearer value` is three words then.
        let word = arg.trim_end_matches(':');
        if ["bearer", "basic"].contains(&word.to_ascii_lowercase().as_str()) && before.is_some()
            || word.len() < arg.len() && secret_name(word)
        {
            flag = Some(format!("{word}_KEY"));
            continue;
        }
        let header = before.as_deref().is_some_and(header);
        if let Some((name, at)) = value_in(arg, header) {
            *arg = format!("{}{}", &arg[..at], put(named(&name), arg[at..].into()));
            continue;
        }
        if arg.split_once('=').is_some_and(|(n, _)| !n.contains("://")) {
            continue;
        }
        if arg.starts_with('-') && !looks_secret(arg) {
            flag = Some(arg.clone());
            continue;
        }
        // `-e NAME` for docker passes a variable on; the word after it is a name, not a value.
        if before.as_deref().is_some_and(secret_name) || looks_secret(arg) {
            let name = named(before.as_deref().unwrap_or("SECRET"));
            *arg = put(name, arg.clone());
        }
    }
    if let Some(url) = config.url.as_mut().filter(|u| open(u) && looks_secret(u)) {
        *url = put(named("URL"), url.clone());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hidden(v: Value) -> (ServerConfig, Vec<(String, String)>) {
        let mut c = server("my-db", &v).unwrap();
        let names = hide(&mut c);
        (c, names)
    }

    #[test]
    fn secrets_stay_where_they_are() {
        let (c, names) = hidden(json!({
            "command": "npx",
            "args": ["-y", "@scope/package-name-long-1@1.2.3", "--api-key", "hunter2", "--port=3000", "--token=abc",
                "postgresql://me:pw@host/db", "/home/me/files", "ghp_abcdefabcdef", "0123456789abcdef0123456789"],
            "env": {"LOG_LEVEL": "info", "PORT": "8080", "DB": "postgres://u:p@h/d", "PASS": "x", "OTHER": "Some Phrase Here",
                "REF": "${MINE}", "DIR": "/srv/data", "API": "https://api.example.com/v1"},
        }));
        let text = format!("{:?} {:?}", c.args, c.env);
        for secret in [
            "hunter2",
            "abc\"",
            "me:pw",
            "ghp_",
            "0123456789abcdef",
            "u:p",
            "Some Phrase",
        ] {
            assert!(!text.contains(secret), "{secret}: {text}");
        }
        for kept in [
            "info",
            "8080",
            "/srv/data",
            "https://api.example.com/v1",
            "${MINE}",
            "--port=3000",
            "/home/me/files",
            "@scope/package-name-long-1@1.2.3",
        ] {
            assert!(text.contains(kept), "{kept}: {text}");
        }
        assert_eq!(c.args[3], "${MY_DB_API_KEY}");
        assert_eq!(
            names.iter().find(|(n, _)| n == "MY_DB_API_KEY").unwrap().1,
            "hunter2"
        );
        assert_eq!(names.len(), 9 - 1, "{names:?}");

        let (c, names) = hidden(
            json!({"url": "https://h/mcp?api_key=1", "headers": {"Authorization": "Bearer abc", "X-Id": "a b c"}}),
        );
        assert_eq!(c.headers["Authorization"], "Bearer ${MY_DB_AUTHORIZATION}");
        assert_eq!(
            (c.headers["X-Id"].as_str(), c.url.as_deref()),
            ("${MY_DB_X_ID}", Some("${MY_DB_URL}"))
        );
        assert_eq!(names.len(), 3);
    }
}
