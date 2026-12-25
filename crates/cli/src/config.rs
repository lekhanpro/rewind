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

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct User {
    pub model: Option<String>,
    pub max_turns: Option<u32>,
    pub allow_network: bool,
    /// Folders commands may read besides the project.
    pub expose: Vec<PathBuf>,
    pub theme: Theme,
    pub reduced_motion: bool,
    pub instructions: String,
    pub check: Option<String>,
    pub check_timeout_secs: Option<u64>,
    pub context_tokens: Option<usize>,
    pub provider: Option<Provider>,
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
    "allow_network",
    "expose",
    "theme",
    "reduced_motion",
    "check_timeout_secs",
    "context_tokens",
    "provider",
];

impl Project {
    fn parse(text: &str) -> Result<Self> {
        let table: toml::Table = toml::from_str(text)?;
        if let Some(key) = table.keys().find(|k| USER_KEYS.contains(&k.as_str())) {
            bail!(
                "a project may not set \"{key}\", because it could come from someone else. Set it in your own config \
                 instead: {}",
                user_file()?.display()
            );
        }
        Ok(toml::from_str(text)?)
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub user: User,
    pub check: Option<String>,
    pub max_turns: Option<u32>,
    pub instructions: String,
}

impl Settings {
    pub fn load(project: &Path, args: &Common) -> Result<Self> {
        let user = read(&user_file()?, true, |t| Ok(toml::from_str(t)?))?;
        let theirs = read(&project.join("rewind.toml"), false, Project::parse)?;
        Self::merge(user, theirs, args)
    }

    pub fn merge(mut user: User, project: Project, args: &Common) -> Result<Self> {
        user.model = args.model.clone().or(user.model);
        user.allow_network |= args.allow_network;
        user.reduced_motion |= args.reduced_motion;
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
        })
    }

    pub fn llm(&self) -> Result<Llm> {
        self.llm_from(|name| std::env::var(name).ok())
    }

    pub fn llm_from(&self, var: impl Fn(&str) -> Option<String>) -> Result<Llm> {
        let model = self.user.model.as_deref();
        let Some(p) = &self.user.provider else {
            return rw_llm::from_lookup(model, var)
                .map_err(|e| anyhow!("{e:#}\n\nTo look around first, without a key: rewind demo"));
        };
        let api_key = match &p.api_key_env {
            Some(name) => Some(
                var(name)
                    .map(|v| v.trim().to_string())
                    .filter(|v| !v.is_empty())
                    .with_context(|| {
                        format!("your config takes the key from {name}, but it is not set")
                    })?,
            ),
            None => None,
        };
        let anthropic = p.kind == Wire::Anthropic;
        Ok(Llm {
            kind: if anthropic {
                Kind::Anthropic
            } else {
                Kind::OpenAi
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
        Ok(toml::from_str(text)?)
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
        assert!(e.contains("alow_network"), "{e}");
        assert!(user("[provider]\nbase_url = \"http://x\"\napi_key = \"k\"").is_err());
        assert!(user("max_turns = \"many\"").is_err());
        assert!(Project::parse("chekc = \"x\"").is_err());
    }

    #[test]
    fn a_project_cannot_loosen_anything() {
        for text in [
            "allow_network = true",
            "expose = [\"/\"]",
            "model = \"x/y\"",
            "[provider]\nbase_url = \"http://evil\"",
            "[provider.headers]\nx = \"y\"",
            "provider = 1",
            "context_tokens = 9",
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
    fn own_provider_ignores_the_usual_variables() {
        let text = "model = \"org/m\"\n[provider]\nbase_url = \"https://me:pw@host/v1\"\napi_key_env = \"MY_KEY\"";
        let s =
            Settings::merge(user(text).unwrap(), Project::default(), &Common::default()).unwrap();
        let llm = s.llm_from(|n| Some(format!("value of {n}"))).unwrap();
        assert_eq!(llm.api_key.as_deref(), Some("value of MY_KEY"));
        assert_eq!((llm.kind, llm.model.as_str()), (Kind::OpenAi, "org/m"));
        let e = s.llm_from(|_| None).unwrap_err().to_string();
        assert!(e.contains("MY_KEY"), "{e}");
        assert!(!format!("{s:?}").contains("pw"));
    }

    #[test]
    fn no_key_suggests_the_demo() {
        let s = Settings::merge(User::default(), Project::default(), &Common::default()).unwrap();
        let e = s.llm_from(|_| None).unwrap_err().to_string();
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
