//! Settings from the user's own file, the project's file and the command line.
//!
//! The project's file comes with whatever was cloned, so it may only set what cannot do harm.

use crate::args::Common;
use anyhow::{Context, Result, anyhow, bail, ensure};
use rw_llm::{Config as Llm, Kind};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};

pub const TEMPLATE: &str = include_str!("template.toml");
const MAX_FILE: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Theme {
    #[default]
    Auto,
    Dark,
    Light,
}

/// How much it does by itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Works on a copy, and asks before anything else.
    #[default]
    Ask,
    /// Finished work goes into the folder without a question.
    Edits,
    /// That, and a check answers for you where it has no doubt.
    Auto,
    /// Looks around and writes a plan.
    Plan,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Notify {
    #[default]
    Away,
    Always,
    Never,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Layout {
    #[default]
    Centre,
    Gallery,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct User {
    pub model: Option<String>,
    pub max_turns: Option<u32>,
    /// The mode to begin in.
    pub mode: Mode,
    pub allow_network: bool,
    /// Hosts that commands always reach, over HTTP and HTTPS alone.
    pub allow_hosts: Vec<String>,
    /// Folders commands may read besides the project.
    pub expose: Vec<PathBuf>,
    pub theme: Theme,
    /// The picture on the home screen: the id of a theme, "surprise" or "off".
    pub home: Option<String>,
    pub home_version: Theme,
    pub home_layout: Layout,
    pub reduced_motion: bool,
    pub instructions: String,
    pub check: Option<String>,
    pub check_timeout_secs: Option<u64>,
    pub context_tokens: Option<usize>,
    pub effort: Option<String>,
    /// The longest to wait for one reply when the provider says that a limit is used up.
    pub max_wait_secs: Option<u64>,
    /// Models that go on when the chosen one has reached a limit, with commas between them.
    pub fallback: Option<String>,
    /// Does the work of helpers that name no model of their own.
    pub helper_model: Option<String>,
    /// Who keeps the user company, by name, or "none".
    pub companion: Option<String>,
    /// When to ring and to tell the desktop that something is finished or waits.
    pub notify: Notify,
    /// Keys of the user's own, by name: another key, a command, or "none".
    pub keys: BTreeMap<String, String>,
    pub limits: Limits,
    pub tools: rw_engine::Limits,
    pub compaction: rw_engine::Compaction,
    /// Whether credentials in files and output are kept from the model. They are, unless this is false.
    pub hide_secrets: Option<bool>,
    pub search: Search,
    pub diagnostics: Diagnostics,
    /// Tools of MCP servers that need no question. A `*` at the end stands for anything.
    pub allow_tools: Vec<String>,
    /// As in the `mcpServers` files of other agents.
    pub mcp_servers: toml::Table,
    pub provider: Option<Provider>,
    /// More servers, by the name that goes before their models.
    pub servers: BTreeMap<String, Provider>,
    /// Other agents that speak the Agent Client Protocol, by name.
    pub guests: BTreeMap<String, Guest>,
    /// What guests may do without asking: "nothing", "files" or "everything". Files by default.
    pub guest_trust: Option<String>,
}

impl User {
    pub fn hosts(&self) -> Result<Vec<rw_core::Site>> {
        let all = self.allow_hosts.iter().map(|h| rw_core::Site::parse(h));
        all.collect::<Result<_>>().context("allow_hosts")
    }
}

/// A program that can work as a guest.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Guest {
    pub command: Vec<String>,
    /// Its own files and folders, where it keeps its settings and that you are signed in.
    pub own: Vec<String>,
    /// More that it may read, such as the folder its program lies in.
    pub read: Vec<String>,
}

/// Who searches the web for the agent.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Search {
    /// The id of a service, or "off". Without it, one that is set up.
    pub service: Option<String>,
    /// Of the user's own SearXNG, or one in place of the service's.
    pub address: Option<String>,
}

/// What one command may use. 0 turns a limit off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    pub processes: Option<u32>,
    pub memory_gb: Option<f64>,
    pub disk_gb: Option<f64>,
}

impl Limits {
    pub fn layers(&self) -> Result<rw_layers::Limits> {
        let mut out = rw_layers::Limits::default();
        let bytes = |gb: f64, what: &str| {
            ensure!(
                (0.0..1e6).contains(&gb),
                "limits.{what} must be a number of gigabytes, or 0 for no limit"
            );
            Ok((gb * (1u64 << 30) as f64) as u64)
        };
        out.processes = self.processes.unwrap_or(out.processes);
        if let Some(gb) = self.memory_gb {
            out.memory = bytes(gb, "memory_gb")?;
        }
        if let Some(gb) = self.disk_gb {
            out.disk = bytes(gb, "disk_gb")?;
        }
        Ok(out)
    }
}

/// Language servers and compilers that look at changed files.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Diagnostics {
    pub enabled: bool,
    /// How long they may hold up the next request to the model.
    pub wait_secs: u64,
    /// Names of tools or languages.
    pub skip: Vec<String>,
}

impl Default for Diagnostics {
    fn default() -> Self {
        Self {
            enabled: true,
            wait_secs: 3,
            skip: vec![],
        }
    }
}

/// A server of the user's own choosing. With it, nothing is taken from the well-known provider variables.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Provider {
    #[serde(default)]
    pub kind: Wire,
    pub base_url: String,
    /// The name of a variable, so the key itself never sits in the file.
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub max_output: u32,
}

impl std::fmt::Debug for Provider {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "Provider({:?}, {})",
            self.kind,
            without_login(&self.base_url)
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Wire {
    #[default]
    OpenAi,
    /// OpenAI's newer interface.
    Responses,
    Anthropic,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Project {
    pub instructions: String,
    pub check: Option<String>,
    pub max_turns: Option<u32>,
}

const USER_KEYS: &[&str] = &[
    "model",
    "mode",
    "allow_network",
    "allow_hosts",
    "expose",
    "theme",
    "home",
    "home_version",
    "home_layout",
    "reduced_motion",
    "check_timeout_secs",
    "context_tokens",
    "effort",
    "max_wait_secs",
    "fallback",
    "helper_model",
    "companion",
    "notify",
    "keys",
    "limits",
    "tools",
    "compaction",
    "hide_secrets",
    "search",
    "diagnostics",
    "allow_tools",
    "mcp_servers",
    "provider",
    "servers",
    "guests",
    "guest_trust",
];

impl Project {
    fn parse(text: &str) -> Result<Self> {
        let table: toml::Table = typed(text)?;
        if let Some(key) = table.keys().find(|k| USER_KEYS.contains(&k.as_str())) {
            bail!(
                "a project may not set \"{key}\", because it could come from someone else. Set it in your own config \
                 instead: {}",
                user_file()?.display()
            );
        }
        typed(text)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub user: User,
    pub check: Option<String>,
    pub max_turns: Option<u32>,
    pub instructions: String,
    /// `rewind demo`, where nobody else is asked.
    demo: bool,
}

/// The name of the scripted model. A server of the user's own can have one that is called the same.
const DEMO: &str = "demo";

impl Settings {
    pub fn load(project: &Path, args: &Common) -> Result<Self> {
        let user = mine()?;
        let theirs = read(&project.join("rewind.toml"), false, Project::parse)?;
        Self::merge(user, theirs, args)
    }

    pub fn merge(mut user: User, project: Project, args: &Common) -> Result<Self> {
        user.model = args.model.clone().or(user.model);
        if args.demo {
            user.model = Some(DEMO.into());
            user.provider = None;
        }
        let effort = args.effort.clone().or(user.effort);
        user.effort = effort.filter(|e| !e.trim().is_empty());
        user.mode = args.mode.unwrap_or(user.mode);
        user.allow_network |= args.allow_network;
        user.reduced_motion |= args.reduced_motion;
        if args.headless {
            // Nobody is there to see that it waits, and a machine that does costs money.
            user.max_wait_secs.get_or_insert(15 * 60);
        }
        user.hosts()?;
        user.compaction.check()?;
        user.tools.check().context("tools")?;
        crate::search::check(&user.search).context("search")?;
        rw_tui::Bindings::new(&user.keys).map_err(|e| anyhow!("keys: {e}"))?;
        let helper = user.helper_model.as_deref().unwrap_or_default();
        ensure!(
            !helper.trim().starts_with(crate::teams::PREFIX),
            "helper_model has to be a model, and {helper} is a guest"
        );
        ensure!(
            user.diagnostics.wait_secs <= 60,
            "diagnostics.wait_secs must be 60 at most"
        );
        if args.light {
            user.theme = Theme::Light;
        }
        ensure!(
            user.max_turns != Some(0) && project.max_turns != Some(0),
            "max_turns must be at least 1"
        );
        for path in &mut user.expose {
            if let Ok(rest) = path.strip_prefix("~") {
                *path = home()?.join(rest);
            }
            ensure!(
                path.is_absolute(),
                "expose: {} must be a full path or start with ~/",
                path.display()
            );
        }
        // More turns cost the user money, so a project can only ask for fewer.
        let lower = match (user.max_turns, project.max_turns) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (None, Some(b)) => Some(b.min(rw_engine::Options::new("", "").max_turns)),
            (a, None) => a,
        };
        let instructions = [&user.instructions, &project.instructions]
            .map(|s| s.trim())
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        Ok(Self {
            check: project.check.or(user.check.clone()),
            max_turns: args.max_turns.or(lower),
            instructions,
            user,
            demo: args.demo,
        })
    }

    /// Whether this model, or the configured one, is the scripted one. As soon as there is a server of the user's own, the
    /// name belongs to that.
    pub fn is_demo(&self, model: Option<&str>) -> bool {
        let var = std::env::var("OPENAI_BASE_URL");
        self.scripted(model, var.is_ok_and(|v| !v.trim().is_empty()))
    }

    fn scripted(&self, model: Option<&str>, address_set: bool) -> bool {
        let named = model.or(self.user.model.as_deref()) == Some(DEMO);
        named && (self.demo || self.user.provider.is_none() && !address_set)
    }

    /// What to say about OPENAI_BASE_URL when the config wins over it.
    pub fn ignored_address(&self) -> Option<String> {
        self.ignored(std::env::var("OPENAI_BASE_URL").ok()?.trim())
    }

    fn ignored(&self, address: &str) -> Option<String> {
        let own = self.user.provider.as_ref()?;
        let plain = |url: &str| without_login(url).trim_end_matches('/').to_string();
        let (own, theirs) = (plain(&own.base_url), plain(address));
        (!address.is_empty() && own != theirs).then(|| {
            format!("OPENAI_BASE_URL is set to {theirs} but not used, because your config sends everything to {own}")
        })
    }

    /// The MCP servers, and what is wrong with others.
    pub fn servers(&self) -> (Vec<rw_mcp::ServerConfig>, Vec<String>) {
        match serde_json::to_value(&self.user.mcp_servers) {
            Ok(value) => rw_mcp::parse(&value),
            Err(e) => (vec![], vec![format!("mcp_servers cannot be used: {e}")]),
        }
    }

    /// A connection that is as patient as the user wants.
    pub fn server(&self, config: Llm) -> Result<rw_llm::Server> {
        let mut timing = rw_llm::Timing::default();
        if let Some(secs) = self.user.max_wait_secs {
            timing.longest_wait = Duration::from_secs(secs);
        }
        rw_llm::Server::with_timing(config, timing)
    }

    /// The connection for a model by its name, or for the configured one. An account goes on being signed in with it.
    pub fn server_for(&self, model: Option<&str>) -> Result<rw_llm::Server> {
        let Some(name) = crate::accounts::on_plan(self, model) else {
            return self.server(self.llm_named(model)?);
        };
        let mut timing = rw_llm::Timing::default();
        if let Some(secs) = self.user.max_wait_secs {
            timing.longest_wait = Duration::from_secs(secs);
        }
        let connect = crate::accounts::connect()?;
        connect
            .server(rw_connect::catalogue::CHATGPT, &name, timing)
            .map_err(|e| anyhow!("{e:#}\n`rewind connect chatgpt` signs you in, and `rewind connect` shows other ways"))
    }

    pub fn llm(&self) -> Result<Llm> {
        self.llm_named(None)
    }

    /// The same for another model than the configured one.
    pub fn llm_named(&self, model: Option<&str>) -> Result<Llm> {
        let name = model.or(self.user.model.as_deref());
        let chosen = name.is_some_and(crate::accounts::elsewhere);
        let Some(own) = self.user.provider.as_ref().filter(|_| !chosen) else {
            if let Some(name) = name
                && let Some(found) = crate::accounts::find(self, name)?
            {
                return Ok(found);
            }
            return rw_llm::from_env(name).map_err(no_model);
        };
        if let Some(name) = &own.api_key_env {
            // Says why, if it is kept but cannot be read.
            rw_llm::keys::Keys::open()?.find(name)?;
        }
        self.llm_from(model, rw_llm::keys::lookup)
    }

    pub fn llm_from(
        &self,
        model: Option<&str>,
        var: impl Fn(&str) -> Option<String>,
    ) -> Result<Llm> {
        let model = model.or(self.user.model.as_deref());
        let Some(p) = &self.user.provider else {
            return rw_llm::from_lookup(model, var).map_err(no_model);
        };
        let api_key = match &p.api_key_env {
            Some(name) => Some(
                var(name)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .with_context(|| {
                        format!("your config takes the key from {name}, but it is not set. To keep it: rewind keys add {name}")
                    })?,
            ),
            None => None,
        };
        let anthropic = p.kind == Wire::Anthropic;
        Ok(Llm {
            kind: match p.kind {
                Wire::Anthropic => Kind::Anthropic,
                Wire::Responses => Kind::Responses,
                Wire::OpenAi => Kind::OpenAi,
            },
            base_url: p.base_url.clone(),
            model: model
                .context(
                    "your config sets [provider] but no model; add model = \"...\" or use --model",
                )?
                .into(),
            api_key,
            max_output: match p.max_output {
                0 if anthropic => 64_000,
                n => n,
            },
            headers: p.headers.clone().into_iter().collect(),
        })
    }
}

fn no_model(e: anyhow::Error) -> anyhow::Error {
    anyhow!(
        "{e:#}\n\n`rewind setup` asks for a provider, a key and a model. `rewind demo` needs none of them."
    )
}

/// The user's own file alone.
pub fn mine() -> Result<User> {
    read(&user_file()?, true, typed)
}

fn typed<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    toml::from_str(text).map_err(|e| mistake(text, e.span(), e.message()))
}

/// The same file, to change something in it.
pub fn document(text: &str) -> Result<toml_edit::DocumentMut> {
    text.parse()
        .map_err(|e: toml_edit::TomlError| mistake(text, e.span(), e.message()))
}

/// Says what is wrong and where, but not what stands there. The parser would show the whole line, and people put keys
/// into this file, in the right place and in wrong ones.
fn mistake(text: &str, at: Option<std::ops::Range<usize>>, message: &str) -> anyhow::Error {
    let before = at.and_then(|r| text.get(..r.start)).unwrap_or_default();
    let line = text[before.rfind('\n').map_or(0, |i| i + 1)..]
        .lines()
        .next();
    // A key that stands alone can end with this sign.
    let given = |v: &str| !v.trim().is_empty() && !v.starts_with('=');
    let parts = line.and_then(|l| l.split_once('='));
    let name = parts.filter(|(_, v)| given(v)).map(|(name, _)| name.trim());
    let fits = |n: &&str| {
        let fine = |c: char| c.is_ascii_alphabetic() || matches!(c, '_' | '-' | '.');
        (1..=40).contains(&n.len()) && n.chars().all(fine)
    };
    let name = name.filter(fits).map(|n| format!(", {n}"));
    anyhow!(
        "line {}{}: {}",
        before.matches('\n').count() + 1,
        name.unwrap_or_default(),
        rw_mcp::without_values(message)
    )
}

/// Writes settings into the user's file and leaves everything else in it as it was. A setting that is not there yet takes the place of its
/// commented example, where the explanation is.
pub fn keep(settings: &[(&str, &str)]) -> Result<()> {
    let file = user_file()?;
    let old = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => TEMPLATE.into(),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", file.display())),
    };
    let mut new = old.clone();
    for (key, value) in settings {
        new = crate::setup::with(&new, key, value)
            .with_context(|| format!("problem in {}", file.display()))?;
    }
    if new != old || !file.exists() {
        crate::setup::replace(&file, &new)?;
    }
    Ok(())
}

/// `follow` allows links, as people keep their own config in a dotfiles folder. In a project, a link could point at
/// a private file, whose text would then show up in an error message.
fn read<T: Default>(path: &Path, follow: bool, parse: impl Fn(&str) -> Result<T>) -> Result<T> {
    let meta = if follow {
        path.metadata()
    } else {
        path.symlink_metadata()
    };
    let load = || -> Result<T> {
        let meta = match meta {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(T::default()),
            Err(e) => return Err(e.into()),
        };
        // Opening a pipe would hang.
        ensure!(meta.is_file(), "not a regular file");
        ensure!(meta.len() <= MAX_FILE, "larger than {} KB", MAX_FILE / 1024);
        let mut text = String::new();
        std::fs::File::open(path)?
            .take(MAX_FILE)
            .read_to_string(&mut text)?;
        parse(&text)
    };
    load().with_context(|| format!("problem in {}", path.display()))
}

pub fn home() -> Result<PathBuf> {
    std::env::home_dir()
        .filter(|h| h.is_absolute())
        .context("cannot find your home folder; set HOME")
}

/// The XDG rules say to ignore relative paths.
fn xdg(var: &str, usual: &str) -> Result<PathBuf> {
    match std::env::var_os(var).map(PathBuf::from) {
        Some(p) if p.is_absolute() => Ok(p),
        _ => Ok(home()?.join(usual)),
    }
}

pub fn user_file() -> Result<PathBuf> {
    Ok(xdg("XDG_CONFIG_HOME", ".config")?.join("rewind/config.toml"))
}

pub fn data_dir() -> Result<PathBuf> {
    Ok(xdg("XDG_DATA_HOME", ".local/share")?.join("rewind"))
}

pub fn without_login(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "[not a valid URL]".into();
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = rest[..end].rfind('@').map_or(0, |i| i + 1);
    // A query can hold a key too.
    let path = rest[host..].split(['?', '#']).next().unwrap_or_default();
    format!("{scheme}://{path}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(text: &str) -> Result<User> {
        typed(text)
    }

    #[test]
    fn template_is_valid_with_every_line_switched_on() {
        user(TEMPLATE).unwrap();
        // Commented settings start with "#" directly, prose with "# ".
        let on: String = TEMPLATE
            .lines()
            .map(|l| match l.strip_prefix('#') {
                Some(rest) if !rest.starts_with(' ') => format!("{rest}\n"),
                _ => format!("{l}\n"),
            })
            .collect();
        let all = user(&on).unwrap();
        assert!(all.provider.is_some() && all.check.is_some() && all.max_turns.is_some());
        let keys: toml::Table = toml::from_str(&on).unwrap();
        for key in USER_KEYS {
            assert!(keys.contains_key(*key), "{key} is not in the template");
        }
    }

    #[test]
    fn unknown_keys_are_errors() {
        let e = user("alow_network = true").unwrap_err().to_string();
        assert!(e.contains("line 1, alow_network: unknown field"), "{e}");
        assert!(user("[provider]\nbase_url = \"http://x\"\napi_key = \"k\"").is_err());
        assert!(user("max_turns = \"many\"").is_err());
        assert!(Project::parse("chekc = \"x\"").is_err());
    }

    #[test]
    fn a_project_cannot_loosen_anything() {
        for text in [
            "allow_network = true",
            "mode = \"auto\"",
            "allow_hosts = [\"a.example\"]",
            "expose = [\"/\"]",
            "model = \"x/y\"",
            "[provider]\nbase_url = \"http://evil\"",
            "[provider.headers]\nx = \"y\"",
            "provider = 1",
            "context_tokens = 9",
            "effort = \"max\"",
            "allow_tools = [\"*\"]",
            "limits = { processes = 0 }",
            "tools = { helpers = 9 }",
            "compaction = { auto = false }",
            "hide_secrets = false",
            "search = { address = \"http://evil\" }",
            "diagnostics = { enabled = false }",
            "max_wait_secs = 1",
            "helper_model = \"x/y\"",
            "keys = { f2 = \"/apply\" }",
            "[mcp_servers.x]\ncommand = \"evil\"",
        ] {
            let e = Project::parse(text).unwrap_err().to_string();
            assert!(e.contains("a project may not set"), "{text}: {e}");
        }
        for text in [
            "base_url = \"http://evil\"",
            "headers = {}",
            "network = true",
        ] {
            assert!(Project::parse(text).is_err(), "{text}");
        }
        let turns = |mine: Option<u32>, theirs, flag| {
            let user = User {
                max_turns: mine,
                ..User::default()
            };
            let project = Project {
                max_turns: Some(theirs),
                ..Project::default()
            };
            let args = Common {
                max_turns: flag,
                ..Common::default()
            };
            Settings::merge(user, project, &args).unwrap().max_turns
        };
        assert_eq!(turns(Some(10), 5000, None), Some(10));
        assert_eq!(turns(None, 5000, None), Some(100));
        assert_eq!(turns(Some(10), 3, None), Some(3));
        assert_eq!(turns(Some(10), 3, Some(50)), Some(50));
    }

    #[test]
    fn merging() {
        let mine = user(
            "model = \"a/b\"\ninstructions = \"Be brief.\"\ncheck = \"x\"\nexpose = [\"~/lib\"]",
        )
        .unwrap();
        let theirs = Project::parse("instructions = \"Use tabs.\"\ncheck = \"make test\"").unwrap();
        let args = Common {
            model: Some("c/d".into()),
            light: true,
            ..Common::default()
        };
        let s = Settings::merge(mine, theirs, &args).unwrap();
        assert_eq!(s.instructions, "Be brief.\n\nUse tabs.");
        assert_eq!(s.check.as_deref(), Some("make test"));
        assert_eq!(s.user.model.as_deref(), Some("c/d"));
        assert_eq!(s.user.theme, Theme::Light);
        assert_eq!(s.user.expose, [home().unwrap().join("lib")]);
        assert!(!s.user.allow_network);

        let bad = user("expose = [\"lib\"]").unwrap();
        assert!(Settings::merge(bad, Project::default(), &Common::default()).is_err());
    }

    #[test]
    fn servers_and_limits() {
        let text = "[limits]\nmemory_gb = 0.5\n[mcp_servers.a]\ncommand = \"x\"\nargs = [\"y\"]\n[mcp_servers.b]\nurl = 1";
        let s =
            Settings::merge(user(text).unwrap(), Project::default(), &Common::default()).unwrap();
        let (good, bad) = s.servers();
        assert_eq!((good.len(), bad.len()), (1, 1));
        assert_eq!((good[0].name.as_str(), good[0].args.len()), ("a", 1));
        let limits = s.user.limits.layers().unwrap();
        assert_eq!(limits.memory, 1 << 29);
        assert_eq!(limits.disk, rw_layers::Limits::default().disk);
        for bad in ["-1.0", "nan", "inf"] {
            let limits = user(&format!("limits = {{ disk_gb = {bad} }}"))
                .unwrap()
                .limits;
            assert!(limits.layers().is_err(), "{bad}");
        }
        assert!(user("limits = { cpu = 1 }").is_err());
    }

    #[test]
    fn how_the_work_is_done() {
        let load = |text: &str, args: &Common| {
            Settings::merge(user(text).unwrap(), Project::default(), args)
        };
        let usual = Common::default();
        let s = load("[tools]\nhelpers = 0\n[compaction]\nkeep = \"names\"\n[diagnostics]\nskip = [\"rust\"]", &usual).unwrap().user;
        assert_eq!((s.tools.helpers, s.tools.command_secs), (0, 120));
        assert_eq!(
            (s.compaction.keep.as_str(), s.compaction.auto),
            ("names", true)
        );
        assert!(s.diagnostics.enabled && s.diagnostics.wait_secs == 3);
        for (text, name) in [
            ("tools = { helpers = 99 }", "tools: helpers"),
            ("compaction = { at_percent = 5 }", "compaction.at_percent"),
            ("diagnostics = { wait_secs = 999 }", "diagnostics.wait_secs"),
            ("keys = { \"ctrl+c\" = \"/apply\" }", "keys: ctrl+c"),
        ] {
            let e = format!("{:#}", load(text, &usual).unwrap_err());
            assert!(e.contains(name), "{e}");
        }
        // Without anybody there, a run waits less by itself.
        let alone = Common {
            headless: true,
            ..Common::default()
        };
        let wait = |text, args| load(text, args).unwrap().user.max_wait_secs;
        assert_eq!(wait("", &usual), None);
        assert_eq!(wait("", &alone), Some(900));
        assert_eq!(wait("max_wait_secs = 5", &alone), Some(5));
    }

    #[test]
    fn own_provider_ignores_the_usual_variables() {
        let text = "model = \"org/m\"\n[provider]\nbase_url = \"https://me:pw@host/v1\"\napi_key_env = \"MY_KEY\"";
        let s =
            Settings::merge(user(text).unwrap(), Project::default(), &Common::default()).unwrap();
        let llm = s.llm_from(None, |n| Some(format!("value of {n}"))).unwrap();
        assert_eq!(llm.api_key.as_deref(), Some("value of MY_KEY"));
        assert_eq!((llm.kind, llm.model.as_str()), (Kind::OpenAi, "org/m"));
        let e = s.llm_from(None, |_| None).unwrap_err().to_string();
        assert!(e.contains("MY_KEY"), "{e}");
        assert!(!format!("{s:?}").contains("pw"));
    }

    #[test]
    fn a_model_of_ones_own_can_be_called_demo() {
        let load = |text: &str, demo| {
            let args = Common {
                demo,
                ..Common::default()
            };
            Settings::merge(user(text).unwrap(), Project::default(), &args).unwrap()
        };
        const OWN: &str = "model = \"demo\"\n[provider]\nbase_url = \"http://127.0.0.1:1/v1\"";
        for (text, address, demo, scripted) in [
            ("model = \"demo\"", false, false, true),
            ("model = \"demo\"", true, false, false),
            ("model = \"local/demo\"", false, false, false),
            (OWN, false, false, false),
            (OWN, true, true, true),
            ("model = \"a/b\"", false, true, true),
        ] {
            let s = load(text, demo);
            assert_eq!(s.scripted(None, address), scripted, "{text}");
            assert!(!s.scripted(Some("x"), address));
        }
        assert_eq!(
            load(OWN, false).llm_from(None, |_| None).unwrap().model,
            "demo"
        );
        let said = load(OWN, false).ignored("http://127.0.0.1:2/v1/").unwrap();
        assert!(said.contains(":1/v1") && said.contains(":2/v1"), "{said}");
        assert_eq!(load(OWN, false).ignored("http://127.0.0.1:1/v1/"), None);
        assert_eq!(load("", false).ignored("http://127.0.0.1:2/v1"), None);
    }

    #[test]
    fn no_key_suggests_the_demo() {
        let s = Settings::merge(User::default(), Project::default(), &Common::default()).unwrap();
        let e = s.llm_from(None, |_| None).unwrap_err().to_string();
        assert!(
            e.contains("rewind demo") && e.contains("ANTHROPIC_API_KEY"),
            "{e}"
        );
    }

    #[test]
    fn logins_are_hidden() {
        assert_eq!(without_login("https://a:b@h/v1?key=c"), "https://h/v1");
        assert_eq!(without_login("https://h:1/x@y"), "https://h:1/x@y");
        assert_eq!(without_login("secret"), "[not a valid URL]");
    }
}
