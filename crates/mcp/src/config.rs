//! Which servers to run, and what the user should know before one runs for the first time.

use crate::wire::clean;
use reqwest::Url;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// What a server process gets from our environment. API keys and tokens are not among it, so a config has to name
/// the ones a server needs, such as `"env": {"GITHUB_TOKEN": "${GITHUB_TOKEN}"}`.
const ENV: [&str; 17] = [
    "HOME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOGNAME",
    "PATH",
    "SHELL",
    "SSL_CERT_DIR",
    "SSL_CERT_FILE",
    "TERM",
    "TMPDIR",
    "TZ",
    "USER",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
];

/// Field names follow the `mcpServers` files other agents use. `args`, `env`, `url` and `headers` may refer to
/// environment variables as `${NAME}` or `${NAME:-default}`.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerConfig {
    pub name: String,
    /// The program to run, for a local server.
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    /// The endpoint, for a remote server.
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    /// Optional: `stdio`, `http` or `streamable-http`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub disabled: bool,
    /// Limit for one tool call, 300 by default.
    pub timeout_secs: Option<u64>,
    /// Limit for getting ready, 30 by default. Counts the time a runner such as npx needs to download the server.
    pub startup_timeout_secs: Option<u64>,
}

/// Values can be secrets, so only names are shown.
impl fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let t = self.trust();
        f.debug_struct("ServerConfig")
            .field("name", &self.name)
            .field("what", &t.what)
            .field("shares", &t.shares)
            .finish_non_exhaustive()
    }
}

/// What to show the user before a server is started for the first time.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Trust {
    pub name: String,
    /// The command line that would run, or the URL that would be contacted.
    pub what: String,
    /// Environment variables and headers it is given. Secrets are left out, references are shown as written.
    pub shares: Vec<String>,
    pub warnings: Vec<String>,
    /// Remember this once the user agrees. It changes with anything that decides what runs or what is shared.
    pub fingerprint: String,
}

impl ServerConfig {
    pub fn trust(&self) -> Trust {
        let mut warnings = vec![];
        let what = match (&self.command, &self.url) {
            (Some(command), _) => {
                warnings.push(
                    "Runs outside the sandbox with your rights. What it changes is not recorded in steps and cannot be \
                     undone."
                        .into(),
                );
                let words = std::iter::once(command).chain(&self.args);
                words.map(|w| word(w)).collect::<Vec<_>>().join(" ")
            }
            (None, Some(url)) => {
                if Url::parse(url).is_ok_and(|u| u.scheme() == "http" && !is_local(&u)) {
                    warnings.push("The connection is not encrypted.".into());
                }
                clean(url).replace(['\n', '\t'], " ")
            }
            (None, None) => String::new(),
        };
        let share = |name: &String, value: &String, hide: bool| {
            if hide && !value.contains("${") {
                format!("{}=[hidden]", word(name))
            } else {
                format!("{}={}", word(name), word(value))
            }
        };
        let env = self.env.iter().map(|(n, v)| share(n, v, secret_name(n)));
        let headers = self.headers.iter().map(|(n, v)| share(n, v, true));
        let decides = json!([
            self.name,
            self.command,
            self.args,
            self.env,
            self.cwd,
            self.url,
            self.headers
        ]);
        Trust {
            name: word(&self.name),
            what: match &self.cwd {
                Some(dir) => format!("{what} (in {})", word(&dir.to_string_lossy())),
                None => what,
            },
            shares: env.chain(headers).collect(),
            warnings,
            fingerprint: blake3::hash(decides.to_string().as_bytes())
                .to_hex()
                .to_string(),
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        match self.kind.as_deref() {
            None | Some("stdio" | "http" | "streamable-http" | "streamable_http") => {}
            Some("sse") => {
                return Err(
                    "it uses the old HTTP+SSE transport, which Rewind does not support. Many servers also offer \
                     `http`, often at a URL ending in /mcp"
                        .into(),
                );
            }
            Some(other) => return Err(format!("unknown type {other:?}")),
        }
        match (&self.command, &self.url) {
            _ if self.name.trim().is_empty() => Err("it has no name".into()),
            (Some(_), Some(_)) => Err("give either `command` or `url`, not both".into()),
            (None, None) => Err("it needs a `command` or a `url`".into()),
            (Some(c), _) if c.trim().is_empty() => Err("`command` is empty".into()),
            _ => Ok(()),
        }
    }

    /// The same with every `${NAME}` filled in.
    pub(crate) fn expanded(&self) -> Result<Self, String> {
        let get = |name: &str| std::env::var(name).ok();
        let map = |m: &BTreeMap<String, String>| {
            m.iter()
                .map(|(k, v)| Ok((k.clone(), expand(v, get)?)))
                .collect::<Result<_, String>>()
        };
        let one = |v: &Option<String>| v.as_ref().map(|v| expand(v, get)).transpose();
        Ok(Self {
            command: one(&self.command)?,
            url: one(&self.url)?,
            args: self
                .args
                .iter()
                .map(|a| expand(a, get))
                .collect::<Result<_, _>>()?,
            env: map(&self.env)?,
            headers: map(&self.headers)?,
            ..self.clone()
        })
    }

    pub(crate) fn environment(&self) -> BTreeMap<String, String> {
        let ours = ENV
            .iter()
            .filter_map(|n| Some((n.to_string(), std::env::var(n).ok()?)));
        let mut env: BTreeMap<_, _> = ours.collect();
        env.extend(self.env.clone());
        env
    }

    /// Values that must not turn up in error messages, longest first.
    pub(crate) fn secrets(&self) -> Vec<String> {
        let env = self.env.iter().filter(|(n, _)| secret_name(n));
        let mut all: Vec<String> = env
            .map(|(_, v)| v.as_str())
            .chain(
                self.headers
                    .values()
                    .map(|v| v.strip_prefix("Bearer ").unwrap_or(v)),
            )
            .filter(|v| v.len() >= 6)
            .map(String::from)
            .collect();
        all.sort_by_key(|v| std::cmp::Reverse(v.len()));
        all
    }
}

/// Reads the value of an `mcpServers` object, from JSON or converted from TOML. Servers that make no sense are
/// returned as messages, so that one mistake does not take the others down. Disabled ones are left out.
pub fn parse(servers: &Value) -> (Vec<ServerConfig>, Vec<String>) {
    let Some(map) = servers.as_object() else {
        return (
            vec![],
            vec!["The list of MCP servers must be an object with a name for each.".into()],
        );
    };
    let (mut good, mut bad) = (vec![], vec![]);
    for (name, v) in map {
        match serde_json::from_value::<ServerConfig>(v.clone()) {
            Ok(c) if c.disabled => {}
            Ok(c) => good.push(ServerConfig {
                name: name.clone(),
                ..c
            }),
            Err(e) => bad.push(format!(
                "MCP server {} was ignored: {}",
                word(name),
                without_values(&e.to_string())
            )),
        }
    }
    (good, bad)
}

/// What a parser says about a settings file, without the text it found there: somebody may have put a key in the wrong
/// place, and errors end up on screens and in bug reports.
pub fn without_values(message: &str) -> String {
    let mut out = message.to_string();
    if let Some(start) = out.find("string \"") {
        let end = out.rfind("\", expected").map_or(out.len(), |e| e + 1);
        if start < end {
            out.replace_range(start..end, "a text");
        }
    }
    if let Some(rest) = out.strip_prefix("unknown variant `") {
        let expected = rest.rfind("`, expected").map_or("", |at| &rest[at + 1..]);
        out = format!("a word that is not known here{expected}");
    }
    out
}

pub(crate) fn is_local(u: &Url) -> bool {
    let host = u.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    [
        "KEY", "TOKEN", "SECRET", "PASS", "PWD", "AUTH", "CRED", "COOKIE",
    ]
    .iter()
    .any(|s| name.contains(s))
}

/// As typed when simple, else quoted, so that nothing in a config can pass itself off as something it is not.
fn word(w: &str) -> String {
    let simple = |c: char| c.is_ascii_alphanumeric() || "-_./:@=+,%${}~".contains(c);
    if !w.is_empty() && w.chars().all(simple) {
        return w.into();
    }
    // Debug escapes control and invisible characters.
    format!("{w:?}")
}

fn expand(s: &str, get: impl Fn(&str) -> Option<String>) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let inner = &rest[start + 2..];
        let Some(end) = inner.find('}') else {
            rest = &rest[start..];
            break;
        };
        let (name, default) = match inner[..end].split_once(":-") {
            Some((n, d)) => (n, Some(d)),
            None => (&inner[..end], None),
        };
        match (
            get(name).filter(|v| !v.is_empty() || default.is_none()),
            default,
        ) {
            (Some(v), _) => out.push_str(&v),
            (None, Some(d)) => out.push_str(d),
            (None, None) => {
                return Err(format!(
                    "the environment variable {} is not set",
                    word(name)
                ));
            }
        }
        rest = &inner[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_no_values() {
        for (message, safe) in [
            (
                "invalid type: string \"sk-1 \\\", expected\", expected a map",
                "invalid type: a text, expected a map",
            ),
            (
                "unknown variant `sk-1`, expected `a` or `b`",
                "a word that is not known here, expected `a` or `b`",
            ),
            (
                "unknown field `x`, expected `y`",
                "unknown field `x`, expected `y`",
            ),
            ("invalid value: string \"sk-1", "invalid value: a text"),
        ] {
            assert_eq!(without_values(message), safe);
        }
        let (_, bad) = parse(&json!({"a": {"command": "x", "args": "--key=sk-1"}}));
        assert!(!bad[0].contains("sk-1"), "{bad:?}");
    }

    #[test]
    fn variables() {
        let get = |n: &str| match n {
            "A" => Some("1".to_string()),
            "E" => Some(String::new()),
            _ => None,
        };
        let ok = |s: &str| expand(s, get).unwrap();
        assert_eq!(ok("x${A}y${A}"), "x1y1");
        assert_eq!(ok("${B:-d}${E:-e}$A ${"), "de$A ${");
        assert_eq!(ok("a${A}b${"), "a1b${");
        assert!(expand("${B}", get).unwrap_err().contains("B is not set"));
    }

    #[test]
    fn trust_shows_what_matters_and_hides_secrets() {
        let (servers, bad) = parse(&json!({
            "gh": {"command": "npx", "args": ["-y", "a b\n\u{1b}[2K"], "env": {
                "GH_TOKEN": "s3cret-value", "API_KEY": "${API_KEY}", "LD_PRELOAD": "/x.so"}},
            "web": {"type": "http", "url": "http://example.com/mcp", "headers": {"Authorization": "Bearer abcdefg"}},
            "off": {"command": "x", "disabled": true},
            "bad": {"command": 5},
        }));
        assert_eq!((servers.len(), bad.len()), (2, 1));
        let gh = servers[0].trust();
        assert_eq!(gh.what, r#"npx -y "a b\n\u{1b}[2K""#);
        assert_eq!(
            gh.shares,
            [
                "API_KEY=${API_KEY}",
                "GH_TOKEN=[hidden]",
                "LD_PRELOAD=/x.so"
            ]
        );
        let web = servers[1].trust();
        assert_eq!(web.shares, ["Authorization=[hidden]"]);
        assert_eq!(web.warnings, ["The connection is not encrypted."]);
        let shown = format!("{servers:?}");
        assert!(!shown.contains("s3cret") && !shown.contains("abcdefg"));

        let mut changed = servers[0].clone();
        changed.timeout_secs = Some(5);
        assert_eq!(changed.trust().fingerprint, gh.fingerprint);
        changed.env.insert("GH_TOKEN".into(), "other".into());
        assert_ne!(changed.trust().fingerprint, gh.fingerprint);
    }

    #[test]
    fn mistakes_are_explained() {
        let c = |v: Value| serde_json::from_value::<ServerConfig>(v).unwrap().check();
        assert!(c(json!({"name": "a", "command": "x"})).is_ok());
        assert!(c(json!({"name": "a", "command": "x", "url": "y"})).is_err());
        assert!(c(json!({"name": "a"})).is_err());
        let e = c(json!({"name": "a", "url": "y", "type": "sse"})).unwrap_err();
        assert!(e.contains("old HTTP+SSE"));
    }
}
