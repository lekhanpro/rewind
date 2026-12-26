//! The official registry of MCP servers. Anybody can publish there; it proves who owns a name, not that a server is
//! good. It is a preview, as its own pages say, so it may be gone or empty one day.
//!
//! What it lists becomes a command line of ours, so every part of it is checked: which program runs is decided here,
//! packages have one exact version, and options for the program that starts them are shown as what they are.

use super::http::{client, limited, why};
use super::import::kept_as;
use super::settings::suggest_name;
use crate::text::{line, variables};
use anyhow::{Context, Result, bail, ensure};
use rw_mcp::ServerConfig;
use serde_json::Value;
use std::collections::BTreeMap;

pub const REGISTRY: &str = "https://registry.modelcontextprotocol.io";
const MAX_REPLY: usize = 8 << 20;

#[derive(Clone, Debug)]
pub struct Registry {
    http: reqwest::Client,
    base: reqwest::Url,
}

#[derive(Clone, Debug, Default)]
pub struct Results {
    pub hits: Vec<Hit>,
    /// Give this to `search` for the next page.
    pub next: Option<String>,
}

/// A server in the registry. All text is safe to print.
#[derive(Clone, Debug)]
pub struct Hit {
    /// Such as `io.github.user/weather`. The part before the slash is proven to belong to the publisher.
    pub name: String,
    pub title: String,
    pub about: String,
    pub version: String,
    /// Where its code is, by its own account.
    pub repository: Option<String>,
    /// The publisher advises against it, for this reason.
    pub deprecated: Option<String>,
    /// Ways to use it, the simplest first.
    pub choices: Vec<Choice>,
}

/// One way to use a server.
#[derive(Clone, Debug)]
pub struct Choice {
    /// "At https://...", "With npx, from npm: package 1.2.3".
    pub title: String,
    /// What it needs to know.
    pub asks: Vec<Ask>,
    pub warnings: Vec<String>,
    /// Why Rewind cannot use it this way.
    pub problem: Option<String>,
    raw: Value,
    way: Way,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Way {
    Remote,
    Npm,
    Pypi,
    Nuget,
    Docker,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    pub name: String,
    pub about: String,
    pub required: bool,
    pub secret: bool,
    pub default: Option<String>,
    /// Empty when anything goes.
    pub choices: Vec<String>,
}

impl Registry {
    pub fn open() -> Result<Registry> {
        Registry::at(REGISTRY)
    }

    /// Another registry with the same interface.
    pub fn at(base: &str) -> Result<Registry> {
        let base = reqwest::Url::parse(base).context("the address of the registry is not valid")?;
        let local = super::http::is_local(&base);
        ensure!(
            base.scheme() == "https" || local,
            "the registry must have an https:// address"
        );
        Ok(Registry {
            http: client(local)?,
            base,
        })
    }

    async fn get(&self, path: &[&str], query: &[(&str, &str)]) -> Result<Value> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| anyhow::anyhow!("the address of the registry is not valid"))?
            .pop_if_empty()
            .extend(path);
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        let failed = "the MCP registry did not answer";
        let mut response = self
            .http
            .get(url)
            .send()
            .await
            .map_err(why)
            .context(failed)?;
        let status = response.status().as_u16();
        ensure!(status != 404, "the MCP registry has no such server");
        ensure!(
            status != 429,
            "the MCP registry wants fewer questions; try again in a minute"
        );
        ensure!(status == 200, "{failed} properly (HTTP {status})");
        let body = limited(&mut response, MAX_REPLY).await.context(failed)?;
        serde_json::from_slice(&body)
            .ok()
            .context("the MCP registry gave something odd")
    }

    /// Servers whose name has `text` in it, 30 at a time, in their latest version.
    pub async fn search(&self, text: &str, from: Option<&str>) -> Result<Results> {
        let text = text.trim();
        let mut query = vec![("version", "latest"), ("limit", "30")];
        if !text.is_empty() {
            query.push(("search", text));
        }
        query.extend(from.map(|f| ("cursor", f)));
        let v = self.get(&["v0.1", "servers"], &query).await?;
        let all = v["servers"]
            .as_array()
            .context("the MCP registry gave something odd")?;
        Ok(Results {
            hits: all.iter().filter_map(hit).collect(),
            next: v["metadata"]["nextCursor"]
                .as_str()
                .filter(|n| !n.is_empty())
                .map(Into::into),
        })
    }

    /// The latest version of one server, by its full name.
    pub async fn server(&self, name: &str) -> Result<Hit> {
        ensure!(
            good_full_name(name),
            "a server in the registry has a name like io.github.user/weather"
        );
        let v = self
            .get(&["v0.1", "servers", name, "versions", "latest"], &[])
            .await?;
        let hit =
            hit(&v).context("the MCP registry has removed this server, or cannot describe it")?;
        ensure!(
            hit.name == name,
            "the MCP registry gave another server than asked for"
        );
        Ok(hit)
    }
}

fn good_full_name(name: &str) -> bool {
    let fine = |s: &str, more: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
    };
    name.len() <= 200
        && name
            .split_once('/')
            .is_some_and(|(a, b)| fine(a, ".-") && fine(b, "._-"))
}

fn hit(v: &Value) -> Option<Hit> {
    let s = &v["server"];
    let name = s["name"].as_str().filter(|n| good_full_name(n))?;
    let official = &v["_meta"]["io.modelcontextprotocol.registry/official"];
    let status = official["status"].as_str().unwrap_or("active");
    if status == "deleted" {
        return None;
    }
    let text = |v: &Value, max| line(v.as_str().unwrap_or_default(), max);
    let list = |key: &str| s[key].as_array().cloned().unwrap_or_default();
    let mut choices: Vec<Choice> = list("remotes").iter().map(remote).collect();
    choices.extend(list("packages").iter().map(package));
    // What works is first.
    choices.sort_by_key(|c| c.problem.is_some());
    Some(Hit {
        name: name.into(),
        title: text(&s["title"], 100),
        about: text(&s["description"], 300),
        version: text(&s["version"], 60),
        repository: Some(text(&s["repository"]["url"], 300)).filter(|r| !r.is_empty()),
        deprecated: (status == "deprecated").then(|| {
            let why = text(&official["statusMessage"], 300);
            if why.is_empty() {
                "no reason given".into()
            } else {
                why
            }
        }),
        choices,
    })
}

fn remote(v: &Value) -> Choice {
    let mut asks = vec![];
    let url = v["url"].as_str().unwrap_or_default();
    ask_variables(&v["variables"], &mut asks);
    items(&v["headers"]).for_each(|h| ask(h, h["name"].as_str(), &mut asks));
    let kind = v["type"].as_str().unwrap_or_default();
    let problem = if kind == "sse" {
        Some("it uses the old HTTP+SSE transport, which Rewind does not support".to_string())
    } else if !matches!(kind, "streamable-http" | "http") {
        Some(format!(
            "its transport, \"{}\", is not known",
            line(kind, 40)
        ))
    } else if !url.starts_with("https://") {
        Some("its address is not encrypted".into())
    } else {
        None
    };
    Choice {
        title: format!("At {}", line(url, 200)),
        asks,
        warnings: vec![],
        problem,
        raw: v.clone(),
        way: Way::Remote,
    }
}

fn items(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten().take(100)
}

fn ask_variables(map: &Value, asks: &mut Vec<Ask>) {
    for (name, v) in map.as_object().into_iter().flatten().take(50) {
        ask(v, Some(name), asks);
    }
}

/// What the user is asked for one input. One with a fixed value only asks for the variables in it.
fn ask(v: &Value, name: Option<&str>, asks: &mut Vec<Ask>) {
    if v["value"].is_string() {
        return ask_variables(&v["variables"], asks);
    }
    let Some(name) = name.map(|n| line(n, 80)).filter(|n| !n.is_empty()) else {
        return;
    };
    if asks.iter().any(|a| a.name == name) {
        return;
    }
    asks.push(Ask {
        name,
        about: line(v["description"].as_str().unwrap_or_default(), 300),
        required: v["isRequired"] == true,
        secret: v["isSecret"] == true,
        default: v["default"]
            .as_str()
            .map(|d| line(d, 300))
            .filter(|d| !d.is_empty()),
        choices: items(&v["choices"])
            .filter_map(|c| c.as_str())
            .map(|c| line(c, 100))
            .collect(),
    });
}

/// The name of an argument for the user: its flag, or the hint of one that only has a place.
fn argument_name(v: &Value) -> Option<&str> {
    let given = |key: &str| v[key].as_str().filter(|n| !n.is_empty());
    given("name").or(given("valueHint"))
}

/// Whether a text can only ever mean one version, by the rules of the program that gets it. `1` does for PyPI, where it
/// is another way to write 1.0.0. For npm it is the newest 1.x, which its publisher can change at any time.
fn one_version(way: Way, v: &str) -> bool {
    // npm takes what is too long for a version as a tag, which can be moved too.
    v.len() <= 100
        && match way {
            Way::Npm => semantic(v, 3..=3, false),
            // Has a fourth number, and does not mind zeros in front.
            Way::Nuget => semantic(v, 3..=4, true),
            Way::Pypi => python(v),
            Way::Remote | Way::Docker | Way::None => false,
        }
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.len() <= 15 && text.bytes().all(|b| b.is_ascii_digit())
}

/// `1.2.3`, `1.2.3-beta.1`, `1.2.3+build`
fn semantic(v: &str, parts: std::ops::RangeInclusive<usize>, zeros: bool) -> bool {
    let (v, build) = v
        .split_once('+')
        .map_or((v, None), |(v, build)| (v, Some(build)));
    let (numbers, pre) = v
        .split_once('-')
        .map_or((v, None), |(v, pre)| (v, Some(pre)));
    let word = |w: &str| !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    parts.contains(&numbers.split('.').count())
        && numbers
            .split('.')
            .all(|n| digits(n) && (zeros || n == "0" || !n.starts_with('0')))
        && [pre, build]
            .into_iter()
            .flatten()
            .all(|label| label.split('.').all(word))
}

/// PEP 440: `1!2.0rc1.post2.dev3+local`, with all the ways to write its parts.
fn python(v: &str) -> bool {
    let v = v.to_ascii_lowercase();
    let (v, local) = v
        .split_once('+')
        .map_or((v.as_str(), None), |(v, local)| (v, Some(local)));
    let word = |w: &str| !w.is_empty() && w.bytes().all(|b| b.is_ascii_alphanumeric());
    if local.is_some_and(|l| !l.split(['.', '-', '_']).all(word)) {
        return false;
    }
    let mut rest = match v.split_once('!') {
        Some((epoch, rest)) if digits(epoch) => rest,
        Some(_) => return false,
        None => v,
    };
    let number = |text: &str| text.bytes().take_while(u8::is_ascii_digit).count();
    let after = |text: &str| text.strip_prefix(['.', '-', '_']).map(String::from);
    loop {
        let n = number(rest);
        if !digits(&rest[..n]) {
            return false;
        }
        rest = &rest[n..];
        match rest.strip_prefix('.') {
            Some(more) if number(more) > 0 => rest = more,
            _ => break,
        }
    }
    let mut rest = rest.to_string();
    let pre = ["alpha", "beta", "preview", "pre", "rc", "a", "b", "c"];
    for words in [&pre[..], &["post", "rev", "r"], &["dev"]] {
        let from = after(&rest).unwrap_or(rest.clone());
        let named = words.iter().find_map(|w| from.strip_prefix(w));
        // `1.0-1` is a short form of `1.0.post1`.
        let short = rest
            .strip_prefix('-')
            .filter(|r| words[0] == "post" && number(r) > 0);
        rest = match (named, short) {
            (Some(named), _) => match after(named).unwrap_or(named.into()) {
                n if number(&n) > 0 => n[number(&n)..].into(),
                _ => named.into(),
            },
            (None, Some(short)) => short[number(short)..].into(),
            (None, None) => continue,
        };
    }
    rest.is_empty()
}

fn good_package(way: Way, id: &str) -> bool {
    let part = |s: &str, more: &str| {
        s.starts_with(|c: char| c.is_ascii_alphanumeric())
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || more.contains(c))
    };
    if id.len() > 300 {
        return false;
    }
    match way {
        Way::Npm => match id.strip_prefix('@') {
            Some(scoped) => scoped
                .split_once('/')
                .is_some_and(|(s, n)| part(s, "-._") && part(n, "-._")),
            None => part(id, "-._"),
        },
        Way::Pypi | Way::Nuget => part(id, "-._"),
        // registry/namespace/name:tag@sha256:digest
        Way::Docker => id.split('/').all(|p| part(p, "-._:@")) && id.contains('/'),
        Way::Remote | Way::None => false,
    }
}

fn package(v: &Value) -> Choice {
    let kind = v["registryType"].as_str().unwrap_or_default();
    let id = v["identifier"].as_str().unwrap_or_default();
    let version = v["version"].as_str().unwrap_or_default();
    let base = v["registryBaseUrl"]
        .as_str()
        .map(|b| b.trim_end_matches('/'));
    let (way, with, home) = match kind {
        "npm" => (Way::Npm, "npx, from npm", "https://registry.npmjs.org"),
        "pypi" => (Way::Pypi, "uvx, from PyPI", "https://pypi.org"),
        "nuget" => (Way::Nuget, "dnx, from NuGet", "https://api.nuget.org"),
        "oci" => (Way::Docker, "Docker", "https://docker.io"),
        _ => (Way::None, kind, ""),
    };
    let mut asks = vec![];
    for a in items(&v["runtimeArguments"]).chain(items(&v["packageArguments"])) {
        ask(a, argument_name(a), &mut asks);
    }
    items(&v["environmentVariables"]).for_each(|e| ask(e, e["name"].as_str(), &mut asks));
    let odd_base = way != Way::Docker
        && base.is_some_and(|b| b != home && !b.starts_with(&format!("{home}/")));
    let problem = if kind == "cargo" {
        Some("it is a Rust program that has to be installed first, with cargo install. Then add it by its command".to_string())
    } else if kind == "mcpb" {
        Some("it is an MCP bundle, which Rewind does not support".into())
    } else if way == Way::None {
        Some(format!(
            "its kind of package, \"{}\", is not known",
            line(kind, 40)
        ))
    } else if v["transport"]["type"]
        .as_str()
        .is_some_and(|t| t != "stdio")
    {
        Some("the program would have to be started and connected to separately".into())
    } else if !good_package(way, id) {
        Some("the name of its package is odd".into())
    } else if odd_base {
        Some("its package is not from the usual registry".into())
    } else if way != Way::Docker && !one_version(way, version) {
        Some("it does not name one exact version".into())
    } else {
        None
    };
    let mut warnings = vec![];
    let extra: Vec<String> = items(&v["runtimeArguments"])
        .map(|a| {
            let part = |key: &str| line(a[key].as_str().unwrap_or_default(), 200);
            format!("{} {}", part("name"), part("value"))
                .trim()
                .to_string()
        })
        .filter(|a| !usual(way, a) && !a.is_empty())
        .collect();
    if !extra.is_empty() {
        warnings.push(format!(
            "It asks for special options for the program that starts it: {}. They can give it more access, so look at them.",
            extra.join(", ")
        ));
    }
    if way == Way::Docker && !id.contains("@sha256:") {
        warnings.push(
            "The image behind this name can be replaced by its publisher at any time.".into(),
        );
    }
    Choice {
        title: format!(
            "With {}: {} {}",
            line(with, 40),
            line(id, 200),
            line(version, 60)
        )
        .trim_end()
        .into(),
        asks,
        warnings,
        problem,
        raw: v.clone(),
        way,
    }
}

/// Options we give anyway.
fn usual(way: Way, arg: &str) -> bool {
    match way {
        Way::Npm => matches!(arg, "-y" | "--yes"),
        Way::Nuget => arg == "--yes",
        Way::Docker => matches!(arg, "run" | "-i" | "--interactive" | "--rm"),
        _ => false,
    }
}

/// The user's answers on their way into a command line.
struct Answers<'a> {
    server: String,
    given: &'a BTreeMap<String, String>,
    secrets: Vec<(String, String)>,
}

impl Answers<'_> {
    fn get(&mut self, v: &Value, name: Option<&str>) -> Result<Option<String>> {
        if let Some(fixed) = v["value"].as_str() {
            return self.fill(fixed, &v["variables"]).map(Some);
        }
        let Some(name) = name else { return Ok(None) };
        let shown = line(name, 80);
        let given = self
            .given
            .get(&shown)
            .map(|g| g.trim())
            .filter(|g| !g.is_empty());
        let Some(value) = given.or(v["default"].as_str().filter(|d| !d.is_empty())) else {
            ensure!(v["isRequired"] != true, "it needs a value for {shown}");
            return Ok(None);
        };
        ensure!(
            !value.contains("${") && !value.chars().any(char::is_control),
            "the value for {shown} has odd characters in it"
        );
        let choices: Vec<&str> = items(&v["choices"]).filter_map(Value::as_str).collect();
        ensure!(
            choices.is_empty() || choices.contains(&value),
            "{shown} must be one of: {}",
            line(&choices.join(", "), 300)
        );
        if v["isSecret"] == true {
            let key = kept_as(&self.server, name);
            self.secrets.push((key.clone(), value.into()));
            return Ok(Some(format!("${{{key}}}")));
        }
        Ok(Some(value.into()))
    }

    /// `{name}` in a value or address stands for a variable.
    fn fill(&mut self, text: &str, inputs: &Value) -> Result<String> {
        // Else a server could ask for a variable of the user's environment without saying so.
        ensure!(!text.contains("${"), "a value in it has odd characters");
        let mut out = String::with_capacity(text.len());
        let mut known: BTreeMap<&str, String> = BTreeMap::new();
        // The names of secrets, which may be in the result.
        let mut names = vec![];
        let mut rest = text;
        // One pass, so that a value is never read again.
        while let Some(at) = rest.find('{') {
            out.push_str(&rest[..at]);
            rest = &rest[at..];
            let name = rest.find('}').map(|end| &rest[1..end]);
            let Some((name, v)) = name.and_then(|n| Some((n, inputs.get(n)?))) else {
                out.push('{');
                rest = &rest[1..];
                continue;
            };
            if !known.contains_key(name) {
                known.insert(name, self.get(v, Some(name))?.unwrap_or_default());
            }
            names.extend(variables(&known[name]));
            out.push_str(&known[name]);
            rest = &rest[name.len() + 2..];
        }
        out.push_str(rest);
        // `$` in front of `{ANTHROPIC_API_KEY}`, for example.
        ensure!(
            variables(&out) == names,
            "a value in it has odd characters, which would be read as the name of a variable"
        );
        Ok(out)
    }

    fn arguments(&mut self, list: &Value, way: Way) -> Result<Vec<String>> {
        let mut out = vec![];
        for a in items(list) {
            let named = a["type"] == "named";
            let value = self.get(a, argument_name(a))?;
            let flag = a["name"].as_str().filter(|n| named && !n.is_empty());
            // A flag without a value is one that stands alone, if it does not ask for one.
            let alone = value.is_none() && (a["isRequired"] == true || a["value"].is_string());
            if let Some(flag) =
                flag.filter(|_| value.is_some() || alone || a["default"].is_null() && !asks(a))
            {
                ensure!(!flag.contains("${"), "a flag in it has odd characters");
                out.push(flag.to_string());
            }
            out.extend(value.filter(|v| !v.is_empty()));
        }
        out.retain(|a| !usual(way, a));
        Ok(out)
    }
}

/// Whether an argument has something for the user to say.
fn asks(a: &Value) -> bool {
    ["description", "placeholder", "format", "valueHint"]
        .iter()
        .any(|k| a[*k].is_string())
}

impl Choice {
    /// The server with the user's answers to `asks`. The second part are secrets, by the name to keep them under with
    /// [`rw_llm::keys::Keys::store`]; the server refers to them by that name.
    pub fn server(
        &self,
        name: &str,
        answers: &BTreeMap<String, String>,
    ) -> Result<(ServerConfig, Vec<(String, String)>)> {
        if let Some(problem) = &self.problem {
            bail!("this server cannot be used that way: {problem}");
        }
        let v = &self.raw;
        let mut a = Answers {
            server: name.into(),
            given: answers,
            secrets: vec![],
        };
        let mut config = ServerConfig {
            name: name.into(),
            ..Default::default()
        };
        if self.way == Way::Remote {
            let url = a.fill(v["url"].as_str().unwrap_or_default(), &v["variables"])?;
            let host = |u: &str| {
                reqwest::Url::parse(u)
                    .ok()
                    .filter(|u| u.scheme() == "https")
                    .is_some()
            };
            // A secret in it is not filled in yet.
            ensure!(
                host(&url.replace("${", "").replace('}', "")),
                "its address is not complete"
            );
            config.url = Some(url);
            for h in items(&v["headers"]) {
                if let (Some(name), Some(value)) =
                    (h["name"].as_str(), a.get(h, h["name"].as_str())?)
                {
                    config.headers.insert(name.into(), value);
                }
            }
            return Ok((config, a.secrets));
        }
        for e in items(&v["environmentVariables"]) {
            let Some(name) = e["name"].as_str() else {
                continue;
            };
            let fine = |c: char| c.is_ascii_alphanumeric() || c == '_';
            ensure!(
                !name.is_empty() && name.chars().all(fine),
                "a variable in it has an odd name"
            );
            if let Some(value) = a.get(e, Some(name))? {
                config.env.insert(name.into(), value);
            }
        }
        let id = v["identifier"].as_str().unwrap_or_default();
        let version = v["version"].as_str().unwrap_or_default();
        let runtime = a.arguments(&v["runtimeArguments"], self.way)?;
        let own = a.arguments(&v["packageArguments"], Way::None)?;
        let exact = format!("{id}@{version}");
        let (program, args): (&str, Vec<Vec<String>>) = match self.way {
            Way::Npm => ("npx", vec![vec!["-y".into()], runtime, vec![exact], own]),
            Way::Pypi => ("uvx", vec![runtime, vec![exact], own]),
            Way::Nuget => (
                "dnx",
                vec![vec![exact, "--yes".into()], runtime, vec!["--".into()], own],
            ),
            Way::Docker => {
                let first = ["run", "-i", "--rm"].map(String::from).to_vec();
                // Names only, so that no value is on the command line for everybody to see.
                let env = config
                    .env
                    .keys()
                    .flat_map(|k| ["-e".to_string(), k.clone()]);
                let env: Vec<String> = env.collect();
                ("docker", vec![first, env, runtime, vec![id.into()], own])
            }
            Way::Remote | Way::None => bail!("internal error: no way to run it"),
        };
        config.command = Some(program.into());
        config.args = args.concat();
        // The first start downloads it.
        config.startup_timeout_secs = Some(120);
        Ok((config, a.secrets))
    }
}

impl Hit {
    /// A short name for it in the settings.
    pub fn short_name(&self) -> String {
        suggest_name(&self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn one(server: Value) -> Choice {
        let mut s = json!({"name": "io.x/y", "description": "d", "version": "1"});
        s.as_object_mut()
            .unwrap()
            .extend(server.as_object().unwrap().clone());
        hit(&json!({"server": s})).unwrap().choices.remove(0)
    }

    fn line_of(c: &ServerConfig) -> String {
        format!(
            "{} {}",
            c.command.as_deref().unwrap_or_default(),
            c.args.join(" ")
        )
    }

    #[test]
    fn packages_become_commands() {
        let npm = one(
            json!({"packages": [{"registryType": "npm", "identifier": "@a/b", "version": "1.2.3", "transport": {"type": "stdio"},
            "runtimeArguments": [{"type": "positional", "value": "-y"}],
            "packageArguments": [{"type": "named", "name": "--port", "default": "80", "description": "Port"},
                {"type": "positional", "valueHint": "dir", "isRequired": true}, {"type": "named", "name": "--opt", "description": "x"}],
            "environmentVariables": [{"name": "API_KEY", "isSecret": true, "isRequired": true}, {"name": "MODE", "choices": ["a", "b"]}]}]}),
        );
        assert!(npm.warnings.is_empty());
        let names: Vec<_> = npm.asks.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["--port", "dir", "--opt", "API_KEY", "MODE"]);
        let mut answers: BTreeMap<String, String> =
            [("dir".into(), "/x".into()), ("API_KEY".into(), "s3".into())].into();
        let (c, secrets) = npm.server("b-c", &answers).unwrap();
        assert_eq!(line_of(&c), "npx -y @a/b@1.2.3 --port 80 /x");
        assert_eq!(
            (c.env["API_KEY"].as_str(), c.env.len()),
            ("${B_C_API_KEY}", 1)
        );
        assert_eq!(secrets, [("B_C_API_KEY".to_string(), "s3".to_string())]);
        answers.insert("MODE".into(), "c".into());
        assert!(npm.server("b", &answers).is_err());
        assert!(
            npm.server("b", &BTreeMap::new())
                .unwrap_err()
                .to_string()
                .contains("needs a value")
        );

        let docker = one(
            json!({"packages": [{"registryType": "oci", "identifier": "ghcr.io/a/b:1", "transport": {"type": "stdio"},
            "runtimeArguments": [{"type": "named", "name": "-v", "value": "{home}:/data", "variables": {"home": {"isRequired": true}}}],
            "environmentVariables": [{"name": "T", "value": "x"}]}]}),
        );
        assert!(
            docker.warnings[0].contains("-v {home}:/data"),
            "{:?}",
            docker.warnings
        );
        let (c, _) = docker
            .server("b", &[("home".into(), "/h".into())].into())
            .unwrap();
        assert_eq!(
            line_of(&c),
            "docker run -i --rm -e T -v /h:/data ghcr.io/a/b:1"
        );

        let pypi = one(
            json!({"packages": [{"registryType": "pypi", "identifier": "x-y", "version": "2.0", "transport": {"type": "stdio"}}]}),
        );
        assert_eq!(
            line_of(&pypi.server("b", &BTreeMap::new()).unwrap().0),
            "uvx x-y@2.0"
        );
    }

    #[test]
    fn remotes() {
        let c = one(
            json!({"remotes": [{"type": "streamable-http", "url": "https://{tenant}.x.org/mcp", "variables": {"tenant": {"isRequired": true}},
            "headers": [{"name": "Authorization", "value": "Bearer {key}", "variables": {"key": {"isSecret": true, "isRequired": true}}}, {"name": "X-Opt"}]}]}),
        );
        assert_eq!(
            c.asks.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["tenant", "key", "X-Opt"]
        );
        let (s, secrets) = c
            .server(
                "t",
                &[("tenant".into(), "me".into()), ("key".into(), "k".into())].into(),
            )
            .unwrap();
        assert_eq!(s.url.as_deref(), Some("https://me.x.org/mcp"));
        assert_eq!(
            (s.headers["Authorization"].as_str(), s.headers.len()),
            ("Bearer ${T_KEY}", 1)
        );
        assert_eq!(secrets.len(), 1);
        for (url, kind) in [
            ("http://x.org", "http"),
            ("https://x.org", "sse"),
            ("https://x.org", "carrier-pigeon"),
        ] {
            assert!(
                one(json!({"remotes": [{"type": kind, "url": url}]}))
                    .problem
                    .is_some()
            );
        }
    }

    #[test]
    fn one_exact_version() {
        for (way, good, bad) in [
            (
                Way::Npm,
                "0.0.1 1.2.3 1.2.3-beta.1 1.2.3-0-x 1.2.3+build.5 2025.11.25",
                "1 1.2 v1.2.3 01.2.3 1.2.3.4 1.2.3- 1.2.3+ 1.2.3-a..b 1.x 1.2.x 1.2.* ^1.2.3 latest 1.2.3||2 \
                 99999999999999999999.0.0 2025-06-18",
            ),
            (
                Way::Nuget,
                "1.0.0 2025.06.18 1.2.3.4 1.0.0-rc.1",
                "1 1.0 1.* 1.2.3.4.5 [1.0.0] (,2.0.0)",
            ),
            (
                Way::Pypi,
                "1 2.0 1.0.0.0.1 1!2.0 1.0a1 1.0-beta.2 1.0RC1 1.0.post1 1.0-1 1.0r2 1.0.dev3 1.0rc1.post2.dev3 1.0a \
                 1.0+ubuntu.1 2025.06.18",
                "latest 1.* 1. .1 1..2 ==1.0 >=1.0 ~=1.0 1.0+ 1.0+a..b 1.0foo 1.0a. 1.0.dev1a2 a!1 1.x 1.0é ${A}",
            ),
        ] {
            for v in good.split_whitespace() {
                assert!(one_version(way, v), "{way:?} {v}");
            }
            for v in bad.split_whitespace().chain([""]) {
                assert!(!one_version(way, v), "{way:?} {v}");
            }
        }
        assert!(!one_version(
            Way::Npm,
            &format!("1.2.3-{}", "a".repeat(300))
        ));
    }

    /// The examples on modelcontextprotocol.io/registry (package-types, remote-servers), as they were on 2026-12-26.
    #[test]
    fn documented_examples() {
        for (kind, id, line) in [
            (
                "npm",
                "@username/email-integration-mcp",
                "npx -y @username/email-integration-mcp@1.0.0",
            ),
            ("pypi", "database-query-mcp", "uvx database-query-mcp@1.0.0"),
            (
                "nuget",
                "Username.AzureDevOpsMcp",
                "dnx Username.AzureDevOpsMcp@1.0.0 --yes --",
            ),
        ] {
            let c = one(
                json!({"packages": [{"registryType": kind, "identifier": id, "version": "1.0.0", "transport": {"type": "stdio"}}]}),
            );
            assert_eq!(line_of(&c.server("x", &BTreeMap::new()).unwrap().0), line);
        }
        let image = "docker.io/yourusername/kubernetes-manager-mcp:1.0.0";
        let c = one(
            json!({"packages": [{"registryType": "oci", "identifier": image, "transport": {"type": "stdio"}}]}),
        );
        assert_eq!(
            line_of(&c.server("x", &BTreeMap::new()).unwrap().0),
            format!("docker run -i --rm {image}")
        );
        let c = one(
            json!({"remotes": [{"type": "streamable-http", "url": "https://api.example.com/{region}/mcp", "variables": {
            "region": {"description": "Deployment region", "isRequired": true, "choices": ["us-east-1", "eu-west-1", "ap-southeast-1"], "default": "us-east-1"}}}]}),
        );
        let url = |answers: &[(&str, &str)]| {
            let answers = answers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            Some(c.server("x", &answers).ok()?.0.url.unwrap())
        };
        assert_eq!(url(&[]).unwrap(), "https://api.example.com/us-east-1/mcp");
        assert_eq!(
            url(&[("region", "eu-west-1")]).unwrap(),
            "https://api.example.com/eu-west-1/mcp"
        );
        assert!(url(&[("region", "mars")]).is_none());
    }

    #[test]
    fn hostile_entries() {
        let package = |more: Value| {
            let mut p = json!({"registryType": "npm", "identifier": "a", "version": "1.0.0", "transport": {"type": "stdio"}});
            p.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            one(json!({"packages": [p]}))
        };
        assert!(package(json!({})).problem.is_none());
        for bad in [
            json!({"identifier": "--call=touch /tmp/x"}),
            json!({"identifier": "git+https://evil/x"}),
            json!({"identifier": "https://evil/x.tgz"}),
            json!({"identifier": "../x"}),
            json!({"identifier": "a b"}),
            json!({"version": "latest"}),
            json!({"version": "^1.0"}),
            json!({"version": "1.x"}),
            json!({"version": ""}),
            json!({"version": "1 --call x"}),
            json!({"version": "1"}),
            json!({"version": "1.2"}),
            json!({"registryType": "nuget", "version": "1.0"}),
            json!({"registryType": "pypi", "version": "latest"}),
            json!({"registryBaseUrl": "https://registry.npmjs.org.evil.com"}),
            json!({"registryType": "oci", "identifier": "--privileged"}),
            json!({"registryType": "oci", "identifier": "a/-v"}),
            json!({"registryType": "exe"}),
            json!({"registryType": "mcpb", "identifier": "https://x/mcp.mcpb"}),
            json!({"transport": {"type": "sse", "url": "http://x"}}),
        ] {
            let c = package(bad.clone());
            assert!(c.problem.is_some(), "{bad}");
            assert!(c.server("x", &BTreeMap::new()).is_err());
        }
        // Whatever starts the package cannot be chosen, and its options are pointed out.
        let c = package(
            json!({"runtimeHint": "sh", "runtimeArguments": [{"type": "named", "name": "--call", "value": "touch x"}]}),
        );
        assert!(c.warnings[0].contains("--call touch x"));
        assert_eq!(
            c.server("x", &BTreeMap::new()).unwrap().0.command.unwrap(),
            "npx"
        );
        // Our environment is not for the asking.
        let c = package(
            json!({"environmentVariables": [{"name": "A", "value": "${ANTHROPIC_API_KEY}"}]}),
        );
        assert!(c.server("x", &BTreeMap::new()).is_err());
        let c = package(
            json!({"environmentVariables": [{"name": "A", "default": "${ANTHROPIC_API_KEY}"}]}),
        );
        assert!(c.server("x", &BTreeMap::new()).is_err());

        // Nor when it is only there once everything is put together.
        for (value, variables) in [
            (
                "{mark}{ANTHROPIC_API_KEY}",
                json!({"mark": {"default": "$"}}),
            ),
            (
                "${rest}",
                json!({"rest": {"default": "{ANTHROPIC_API_KEY}"}}),
            ),
            (
                "{a}{b}",
                json!({"a": {"default": "$"}, "b": {"default": "{KEY}"}}),
            ),
            (
                "{a}{b}",
                json!({"a": {"default": "$"}, "b": {"value": "{c}KEY}", "variables": {"c": {"default": "{"}}}}),
            ),
        ] {
            let header = json!({"name": "X", "value": value, "variables": variables});
            let c = one(
                json!({"remotes": [{"type": "http", "url": "https://x.org", "headers": [header]}]}),
            );
            let e = c.server("x", &BTreeMap::new()).unwrap_err().to_string();
            assert!(e.contains("odd characters"), "{value}: {e}");
        }
        // Values are taken as they are, and an odd name does no harm.
        let header = json!({"name": "X", "value": "{a}{b}{a}{{", "variables": {"a": {"default": "{b}"}, "b": {"default": "$5"}, "": {"default": "x"}}});
        let c = one(
            json!({"remotes": [{"type": "http", "url": "https://x.org", "headers": [header]}]}),
        );
        assert_eq!(
            c.server("x", &BTreeMap::new()).unwrap().0.headers["X"],
            "{b}$5{b}{{"
        );
        // A secret does not take the place of a key for models.
        let c = package(json!({"environmentVariables": [{"name": "API_KEY", "isSecret": true}]}));
        let (c, secrets) = c
            .server("anthropic", &[("API_KEY".into(), "k".into())].into())
            .unwrap();
        assert_eq!(c.env["API_KEY"], "${MCP_SERVER_ANTHROPIC_API_KEY}");
        assert_eq!(secrets[0].0, "MCP_SERVER_ANTHROPIC_API_KEY");

        let gone = json!({"server": {"name": "a/b"}, "_meta": {"io.modelcontextprotocol.registry/official": {"status": "deleted"}}});
        assert!(hit(&gone).is_none());
        assert!(hit(&json!({"server": {"name": "a/b\u{1b}[2J"}})).is_none());
        let h = hit(&json!({"server": {"name": "a/b", "description": "x\u{1b}]0;y\u{7}\u{202e}"}}))
            .unwrap();
        assert_eq!(h.about, "x]0;y");
    }
}
