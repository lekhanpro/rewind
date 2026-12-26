//! Where a plugin or marketplace comes from. An address ends up as an argument of git, so only shapes that are known to
//! be plain addresses pass.

use crate::text::{good_name, line};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Folder(PathBuf),
    Git(GitAt),
    /// A plugin of a marketplace that was added.
    Market {
        plugin: String,
        market: String,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitAt {
    pub url: String,
    /// A branch or tag. None for the usual branch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Exactly this commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha: Option<String>,
    /// The folder in the repository. Empty for all of it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sub: String,
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Source::Folder(path) => write!(f, "{}", line(&path.to_string_lossy(), 300)),
            Source::Git(at) => at.fmt(f),
            Source::Market { plugin, market } => write!(f, "{plugin}@{market}"),
        }
    }
}

impl fmt::Display for GitAt {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.url)?;
        if !self.sub.is_empty() {
            write!(f, ", folder {}", self.sub)?;
        }
        match &self.reference {
            Some(reference) => write!(f, ", {reference}"),
            None => Ok(()),
        }
    }
}

pub(crate) fn is_sha(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A branch or tag that git cannot take for an option, a range or a rule for renaming.
fn good_reference(text: &str) -> bool {
    let fine = |c: char| c.is_ascii_alphanumeric() || "-_./+@#=".contains(c);
    !text.is_empty()
        && text.len() <= 200
        && text.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && text.chars().all(fine)
        && !["..", "//", "@{", "/."].iter().any(|s| text.contains(s))
        && !text.ends_with(['/', '.'])
        && !text.ends_with(".lock")
}

/// A folder inside a repository, as `./a/b`, `a/b`, `.` or nothing.
pub(crate) fn inside(path: &str) -> Result<String> {
    let odd = || format!("\"{}\" is not a folder inside it", line(path, 200));
    ensure!(!path.starts_with('/') && !path.contains('\\'), odd());
    let parts = path.split('/').filter(|p| !matches!(*p, "" | "."));
    let path = parts.collect::<Vec<_>>().join("/");
    ensure!(path.is_empty() || crate::tree::good_path(&path), odd());
    Ok(path)
}

fn good_host(host: &str) -> bool {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    !name.is_empty()
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        && port.is_none_or(|p| p.parse::<u16>().is_ok())
}

fn good_rest(path: &str) -> bool {
    let fine = |c: char| c.is_ascii_alphanumeric() || "-_./~+%@".contains(c);
    !path.is_empty() && !path.starts_with('-') && path.chars().all(fine) && !path.contains("..")
}

fn good_user(user: &str) -> bool {
    user.starts_with(|c: char| c.is_ascii_alphanumeric())
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

impl GitAt {
    pub(crate) fn is_local(&self) -> bool {
        self.url.starts_with("file://")
    }

    /// `owner/repo` on GitHub.
    pub(crate) fn github(repo: &str) -> Result<GitAt> {
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        let parts: Vec<&str> = repo.split('/').collect();
        ensure!(
            parts.len() == 2 && parts.iter().all(|p| good_name(p)),
            "\"{}\" is not a repository on GitHub; it should be like owner/name",
            line(repo, 200)
        );
        GitAt::url(&format!("https://github.com/{repo}.git"))
    }

    /// `https://`, `ssh://`, `git@host:path` or `file:///`.
    pub(crate) fn url(url: &str) -> Result<GitAt> {
        let odd = || {
            format!(
                "\"{}\" is not an address of a git repository",
                line(url, 200)
            )
        };
        ensure!(url.len() <= 1000, odd());
        let at = |url: String| {
            Ok(GitAt {
                url,
                ..Default::default()
            })
        };
        let Some((scheme, rest)) = url.split_once("://") else {
            // git@host:path
            let (user, rest) = url.split_once('@').with_context(odd)?;
            let (host, path) = rest.split_once(':').with_context(odd)?;
            // Not `ext::sh -c`, which is a way to run a command.
            ensure!(
                good_user(user) && good_host(host) && good_rest(path) && !path.starts_with(':'),
                odd()
            );
            return at(url.into());
        };
        match scheme {
            "https" => {
                ensure!(
                    !rest.split('/').next().unwrap_or("").contains('@'),
                    "the address holds a user name or password. Leave it out; git asks its own store of passwords"
                );
                let (host, path) = rest.split_once('/').with_context(odd)?;
                ensure!(good_host(host) && good_rest(path), odd());
                at(url.trim_end_matches('/').into())
            }
            "ssh" => {
                let (host, path) = rest.split_once('/').with_context(odd)?;
                let host = match host.split_once('@') {
                    Some((user, host)) => {
                        ensure!(good_user(user), odd());
                        host
                    }
                    None => host,
                };
                ensure!(good_host(host) && good_rest(path), odd());
                at(url.into())
            }
            "file" => {
                ensure!(
                    rest.starts_with('/') && !rest.chars().any(char::is_control),
                    odd()
                );
                at(url.into())
            }
            "http" | "git" => bail!(
                "{scheme}:// is not protected against changes on the way; use the https:// address"
            ),
            _ => bail!(odd()),
        }
    }

    pub(crate) fn with(mut self, reference: Option<&str>, sha: Option<&str>) -> Result<GitAt> {
        if let Some(r) = reference {
            ensure!(
                good_reference(r),
                "\"{}\" is not a branch or tag",
                line(r, 100)
            );
            self.reference = Some(r.into());
        }
        if let Some(sha) = sha {
            ensure!(is_sha(sha), "\"{}\" is not a full commit", line(sha, 100));
            self.sha = Some(sha.into());
        }
        Ok(self)
    }

    /// What the last part of the address calls it, for a plugin without a name of its own.
    pub(crate) fn name(&self) -> String {
        let path = if self.sub.is_empty() {
            &self.url
        } else {
            &self.sub
        };
        let last = path.trim_end_matches('/').rsplit(['/', ':']).next();
        let last = last.unwrap_or_default();
        last.strip_suffix(".git").unwrap_or(last).into()
    }
}

impl Source {
    /// Reads what the user typed: `./folder`, `owner/repo`, `owner/repo@v1`, an address with `#branch` or `#commit`, a
    /// page of a folder on GitHub, or `plugin@marketplace`. Relative folders start at `here`.
    pub fn parse(text: &str, here: &Path) -> Result<Source> {
        let text = text.trim();
        ensure!(
            !text.is_empty(),
            "say which plugin: a folder, a git address or plugin@marketplace"
        );
        ensure!(
            text.len() <= 2000
                && !text
                    .chars()
                    .any(|c| c.is_control() || crate::text::hidden(c)),
            "the address has odd characters in it"
        );
        ensure!(
            !text.starts_with('-'),
            "an address does not start with a dash"
        );
        if matches!(text, "." | ".." | "~")
            || ["./", "../", "/", "~/"].iter().any(|s| text.starts_with(s))
        {
            let path = match text.strip_prefix('~') {
                Some(rest) => std::env::home_dir()
                    .context("cannot find your home folder; set HOME")?
                    .join(rest.trim_start_matches('/')),
                None => here.join(text),
            };
            let real = path.canonicalize();
            let real = real.with_context(|| format!("cannot open {}", line(text, 300)))?;
            ensure!(real.is_dir(), "{} is not a folder", line(text, 300));
            return Ok(Source::Folder(real));
        }
        let (address, mark) = match text.split_once('#') {
            Some((address, mark)) => (address, Some(mark)),
            None => (text, None),
        };
        let (reference, sha) = match mark {
            Some(mark) if is_sha(mark) => (None, Some(mark)),
            mark => (mark, None),
        };
        if address.contains("://") {
            if let Some(at) = github_page(address)? {
                return Ok(Source::Git(at));
            }
            return Ok(Source::Git(GitAt::url(address)?.with(reference, sha)?));
        }
        let address = address.strip_prefix("github:").unwrap_or(address);
        if let Some((left, right)) = address.split_once('@') {
            if right.contains(':') {
                return Ok(Source::Git(GitAt::url(address)?.with(reference, sha)?));
            }
            if left.contains('/') {
                ensure!(
                    mark.is_none(),
                    "give the branch or tag once, after @ or after #"
                );
                let (reference, sha) = match is_sha(right) {
                    true => (None, Some(right)),
                    false => (Some(right), None),
                };
                return Ok(Source::Git(GitAt::github(left)?.with(reference, sha)?));
            }
            ensure!(
                mark.is_none() && good_name(left) && good_name(right),
                "\"{}\" is not like plugin@marketplace",
                line(text, 200)
            );
            return Ok(Source::Market {
                plugin: left.into(),
                market: right.into(),
            });
        }
        if address.contains('/') {
            return Ok(Source::Git(GitAt::github(address)?.with(reference, sha)?));
        }
        let hint = match here.join(address).is_dir() {
            true => format!(" For the folder of that name, write ./{address}"),
            false => String::new(),
        };
        bail!(
            "\"{}\" is not a plugin. Write a folder (./name), a repository (owner/name or an https:// address) or \
             plugin@marketplace.{hint}",
            line(text, 200)
        )
    }
}

/// `https://github.com/owner/repo/tree/branch/folder`, as copied from a browser.
fn github_page(address: &str) -> Result<Option<GitAt>> {
    let Some(path) = address.strip_prefix("https://github.com/") else {
        return Ok(None);
    };
    let parts: Vec<&str> = path.trim_end_matches('/').splitn(5, '/').collect();
    let [owner, repo, "tree", reference, rest @ ..] = &parts[..] else {
        return Ok(None);
    };
    let (reference, sha) = match is_sha(reference) {
        true => (None, Some(*reference)),
        false => (Some(*reference), None),
    };
    let mut at = GitAt::github(&format!("{owner}/{repo}"))?.with(reference, sha)?;
    at.sub = inside(rest.first().unwrap_or(&""))?;
    Ok(Some(at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(text: &str) -> GitAt {
        match Source::parse(text, Path::new("/")).unwrap() {
            Source::Git(at) => at,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn usual_addresses() {
        assert_eq!(git("acme/tools").url, "https://github.com/acme/tools.git");
        assert_eq!(git("acme/tools@v1.2").reference.unwrap(), "v1.2");
        assert_eq!(git("https://x.org/a/b.git#main").reference.unwrap(), "main");
        let sha = "a".repeat(40);
        assert_eq!(git(&format!("acme/tools#{sha}")).sha.unwrap(), sha);
        assert_eq!(git("git@github.com:a/b.git").url, "git@github.com:a/b.git");
        assert_eq!(git("ssh://git@host:22/a/b").url, "ssh://git@host:22/a/b");
        let at = git("https://github.com/a/b/tree/main/plugins/x/");
        assert_eq!(
            (at.url.as_str(), at.sub.as_str()),
            ("https://github.com/a/b.git", "plugins/x")
        );
        assert_eq!(
            (at.name(), git("acme/tools").name()),
            ("x".into(), "tools".into())
        );
        let market = Source::parse("lint@acme", Path::new("/")).unwrap();
        assert_eq!(market.to_string(), "lint@acme");
        assert!(matches!(
            Source::parse("/usr", Path::new("/")).unwrap(),
            Source::Folder(_)
        ));
    }

    /// Ways to make git run something or go somewhere else, seen in real attacks.
    #[test]
    fn hostile_addresses() {
        for bad in [
            "--upload-pack=touch /tmp/x",
            "-c/x",
            "ext::sh -c touch% /tmp/x",
            "ext::sh -c x@y:z",
            "https://-oProxyCommand=x/a",
            "ssh://-oProxyCommand=touch/a",
            "ssh://git@-oProxyCommand=x/a",
            "git@-oProxyCommand=x:a/b",
            "-oX@host:a",
            "git@host:-x",
            "git@host::x",
            "https://user:pass@host/a",
            "http://host/a.git",
            "git://host/a.git",
            "fd::3",
            "https://host/a b",
            "https://host/$(x)",
            "https://host/a#--upload-pack=x",
            "https://host/a#a:b",
            "https://host/a#+x",
            "https://host/a#a..b",
            "a/b/c",
            "a/../b",
            "../nowhere/x\u{1b}[2J",
            "file://host/x",
            "",
            "tools",
            "a\u{202e}/b",
            "https://github.com/a/b/tree/main/../../x",
        ] {
            assert!(Source::parse(bad, Path::new("/")).is_err(), "{bad}");
        }
        for bad in ["/etc", "../x", "a/../../x", "a\\b", ".git/x"] {
            assert!(inside(bad).is_err(), "{bad}");
        }
        assert_eq!(inside("./a//b/.").unwrap(), "a/b");
        assert_eq!(inside(".").unwrap(), "");
    }
}
