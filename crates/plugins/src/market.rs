//! Marketplaces: a file that lists plugins and where each is. The format is Claude Code's; Codex uses it too, with a
//! few names of its own.

use crate::source::{GitAt, Source, inside};
use crate::text::{good_name, json, line};
use anyhow::{Result, bail, ensure};
use serde_json::Value;

/// Where the file is, the first one counts.
pub(crate) const FILES: [&str; 3] = [
    ".rewind-plugin/marketplace.json",
    ".claude-plugin/marketplace.json",
    ".agents/plugins/marketplace.json",
];
const MAX_PLUGINS: usize = 5_000;

/// Names that belong to Anthropic, as listed in its documentation. Only its own repositories may have them.
const RESERVED: [&str; 19] = [
    "claude-code-marketplace",
    "claude-code-plugins",
    "claude-plugins-official",
    "claude-community",
    "claude-plugins-community",
    "claude-plugin-directory",
    "claude-for-legal",
    "claude-for-financial-services",
    "claude-tag-plugins",
    "anthropic-marketplace",
    "anthropic-plugins",
    "anthropic-agent-skills",
    "anthropic-plugin-directory",
    "agent-skills",
    "financial-services-plugins",
    "first-party-plugins",
    "healthcare",
    "knowledge-work-plugins",
    "life-sciences",
];

/// A plugin that can be had.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub name: String,
    pub market: String,
    /// One line, safe to print.
    pub about: String,
    pub version: Option<String>,
    pub category: String,
    /// Where it is, for the user.
    pub from: String,
    /// Why it cannot be added, when it cannot.
    pub problem: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum Place {
    /// A folder of the marketplace itself.
    Inside(String),
    Git(GitAt),
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub name: String,
    pub place: Result<Place, String>,
    pub raw: Value,
}

#[derive(Clone, Debug)]
pub(crate) struct Catalog {
    pub name: String,
    pub about: String,
    pub entries: Vec<Entry>,
}

/// Whether a git address is a repository of `owner` on GitHub.
pub(crate) fn owned_by(source: &Source, owner: &str) -> bool {
    let Source::Git(at) = source else {
        return false;
    };
    let url = at.url.to_ascii_lowercase();
    [
        format!("https://github.com/{owner}/"),
        format!("git@github.com:{owner}/"),
        format!("ssh://git@github.com/{owner}/"),
    ]
    .iter()
    .any(|start| url.starts_with(start))
}

fn plain(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    name.replace(['.', '_'], "-")
}

pub(crate) fn read(text: &str, source: &Source) -> Result<Catalog> {
    let json = match json(text) {
        Ok(v) => v,
        Err(e) => bail!(
            "the list of the marketplace is not valid JSON: {}",
            line(&e, 200)
        ),
    };
    let name = json["name"].as_str().unwrap_or_default();
    ensure!(
        good_name(name),
        "the name of the marketplace, \"{}\", is not one: use letters, digits and dashes",
        line(name, 80)
    );
    let looks = plain(name);
    let imitates = RESERVED.contains(&looks.as_str())
        || looks.contains("official") && (looks.contains("claude") || looks.contains("anthropic"));
    ensure!(
        !imitates || owned_by(source, "anthropics"),
        "the marketplace calls itself {name}, a name that belongs to Anthropic, but it is not theirs"
    );
    let Some(plugins) = json["plugins"].as_array() else {
        bail!("the marketplace has no list of plugins");
    };
    let root = json["metadata"]["pluginRoot"].as_str().unwrap_or("");
    let mut entries: Vec<Entry> = vec![];
    for raw in plugins.iter().take(MAX_PLUGINS) {
        let name = raw["name"].as_str().unwrap_or_default();
        // Without a usable name nobody could ask for it.
        if !good_name(name) || entries.iter().any(|e| e.name == name) {
            continue;
        }
        entries.push(Entry {
            name: name.into(),
            place: place(&raw["source"], root, source),
            raw: raw.clone(),
        });
    }
    let about = json["description"].as_str();
    let about = about.or(json["metadata"]["description"].as_str());
    let about = about.or(json["interface"]["displayName"].as_str());
    Ok(Catalog {
        name: name.into(),
        about: line(about.unwrap_or_default(), 300),
        entries,
    })
}

/// The part of an entry that says something about the plugin. A new category is not an update.
pub(crate) fn matters(entry: &Value) -> Value {
    const NOT: [&str; 8] = [
        "source",
        "category",
        "tags",
        "keywords",
        "relevance",
        "policy",
        "metadata",
        "defaultEnabled",
    ];
    let mut entry = entry.clone();
    if let Some(map) = entry.as_object_mut() {
        map.retain(|key, _| !NOT.contains(&key.as_str()));
    }
    entry
}

fn place(source: &Value, root: &str, market: &Source) -> Result<Place, String> {
    let short = |e: anyhow::Error| format!("{e:#}");
    if let Some(path) = source.as_str() {
        let bare = !path.contains('/') && path != ".";
        let path = match bare && !root.is_empty() {
            true => format!("{root}/{path}"),
            false => path.into(),
        };
        return inside(&path).map(Place::Inside).map_err(short);
    }
    let text = |key: &str| source[key].as_str();
    let need = |key: &str| text(key).ok_or(format!("its source has no `{key}`"));
    let at = match text("source").unwrap_or_default() {
        "local" => return inside(need("path")?).map(Place::Inside).map_err(short),
        "github" => GitAt::github(need("repo")?),
        "url" => GitAt::url(need("url")?),
        "git-subdir" => {
            let url = need("url")?;
            let at = match url.contains("://") || url.contains('@') {
                true => GitAt::url(url),
                false => GitAt::github(url),
            };
            at.and_then(|at| {
                Ok(GitAt {
                    sub: inside(need("path").map_err(anyhow::Error::msg)?)?,
                    ..at
                })
            })
        }
        "npm" => {
            return Err("it is an npm package; Rewind adds plugins from git and folders".into());
        }
        "archive" => {
            return Err("it is a zip file; Rewind adds plugins from git and folders".into());
        }
        "command" => {
            return Err("its files come from a command that would run on your computer".into());
        }
        other => return Err(format!("its source, \"{}\", is not known", line(other, 40))),
    };
    let at = at
        .and_then(|at| at.with(text("ref"), text("sha")))
        .map_err(short)?;
    if at.is_local() && !matches!(market, Source::Folder(_)) {
        return Err("it points at a folder on this computer".into());
    }
    Ok(Place::Git(at))
}

impl Catalog {
    pub fn listings(&self) -> Vec<Listing> {
        let one = |e: &Entry| {
            let get = |key: &str, max| {
                let text = e.raw[key].as_str().map(|t| line(t, max));
                text.filter(|t| !t.is_empty())
            };
            Listing {
                name: e.name.clone(),
                market: self.name.clone(),
                about: get("description", 300).unwrap_or_default(),
                version: get("version", 60),
                category: get("category", 60).unwrap_or_default(),
                from: match &e.place {
                    Ok(Place::Inside(_)) => "the marketplace itself".into(),
                    Ok(Place::Git(at)) => at.to_string(),
                    Err(_) => String::new(),
                },
                problem: e.place.as_ref().err().cloned(),
            }
        };
        self.entries.iter().map(one).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn other() -> Source {
        Source::Git(GitAt::github("someone/x").unwrap())
    }

    #[test]
    fn sources_of_all_kinds() {
        let sha = "b".repeat(40);
        let text = json!({"name": "acme", "owner": {"name": "A"}, "metadata": {"pluginRoot": "./plugins", "description": "Tools\u{1b}[2J"},
        "plugins": [
            {"name": "a", "source": "./x/a", "description": "First"},
            {"name": "b", "source": "b"},
            {"name": "c", "source": {"source": "github", "repo": "o/r", "ref": "v1", "sha": sha}},
            {"name": "d", "source": {"source": "git-subdir", "url": "o/mono", "path": "tools/d"}},
            {"name": "e", "source": {"source": "npm", "package": "x"}},
            {"name": "f", "source": "../../etc"},
            {"name": "g", "source": {"source": "url", "url": "ext::sh -c x"}},
            {"name": "h", "source": {"source": "url", "url": "file:///home/me/secret"}},
            {"name": "i", "source": {"source": "local", "path": "./plugins/i"}},
            {"name": "j", "source": {"source": "command", "command": "x"}},
            {"name": "../k", "source": "./k"}, {"name": "a", "source": "./other"}, 5,
        ]});
        let c = read(&text.to_string(), &other()).unwrap();
        assert_eq!(
            (c.name.as_str(), c.about.as_str(), c.entries.len()),
            ("acme", "Tools[2J", 10)
        );
        let place = |i: usize| match &c.entries[i].place {
            Ok(Place::Inside(p)) => p.clone(),
            Ok(Place::Git(at)) => at.to_string(),
            Err(e) => format!("error: {e}"),
        };
        assert_eq!((place(0), place(1)), ("x/a".into(), "plugins/b".into()));
        assert_eq!(place(2), "https://github.com/o/r.git, v1");
        assert_eq!(place(3), "https://github.com/o/mono.git, folder tools/d");
        for bad in [4, 5, 6, 7, 9] {
            assert!(place(bad).starts_with("error: "), "{}", place(bad));
        }
        assert_eq!(place(8), "plugins/i");
    }

    #[test]
    fn nobody_else_is_anthropic() {
        for name in [
            "claude-plugins-official",
            "claude.code.plugins",
            "Official-Claude-Tools",
        ] {
            let text = json!({"name": name, "plugins": []}).to_string();
            assert!(read(&text, &other()).is_err(), "{name}");
            let theirs = Source::Git(GitAt::github("anthropics/x").unwrap());
            assert!(read(&text, &theirs).is_ok());
            let fake = Source::Git(GitAt::url("https://github.com.evil.org/anthropics/x").unwrap());
            assert!(read(&text, &fake).is_err());
        }
    }
}
