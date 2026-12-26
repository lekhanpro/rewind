//! Fetching with the user's own git, which has their proxies and access to private repositories. A repository is only
//! a store of objects here: it is fetched into an empty one of ours and never checked out. What git could be talked
//! into running (hooks, filters, other transports, helpers named in an address, questions on the terminal) is off.

use crate::disk::Temp;
use crate::source::GitAt;
use crate::text::line;
use crate::tree::MAX_ENTRIES;
use anyhow::{Context, Result, bail, ensure};
use rustix::process::{Pid, Signal, kill_process_group};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

/// For all that one fetch may bring. Plugins are small, but some live in large repositories.
const MAX_FETCH: u64 = 400 << 20;
const FETCH_TIME: Duration = Duration::from_secs(180);
const LOCAL_TIME: Duration = Duration::from_secs(30);
const MAX_ERROR: u64 = 64 << 10;

/// What git gets from our environment. Not the variables that change what it does, such as GIT_DIR.
const ENV: [&str; 23] = [
    "ALL_PROXY",
    "DBUS_SESSION_BUS_ADDRESS",
    "GIT_SSH_COMMAND",
    "GIT_SSL_CAINFO",
    "GIT_SSL_CAPATH",
    "HOME",
    "HTTPS_PROXY",
    "LOGNAME",
    "NO_PROXY",
    "PATH",
    "SSH_AUTH_SOCK",
    "SSL_CERT_DIR",
    "SSL_CERT_FILE",
    "TMPDIR",
    "USER",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "all_proxy",
    "http_proxy",
    "https_proxy",
    "no_proxy",
];

/// One commit in a repository of ours.
#[derive(Clone, Debug)]
pub(crate) struct Repo {
    dir: PathBuf,
    pub commit: String,
    /// Keeps a temporary one until the last user is done.
    _temp: Option<Arc<Temp>>,
}

pub(crate) struct Entry {
    pub mode: String,
    pub id: String,
    pub size: u64,
    /// None when it is not UTF-8.
    pub path: Option<String>,
}

fn command(dir: &Path, local: bool) -> Command {
    let mut git = Command::new("git");
    git.env_clear();
    for name in ENV {
        if let Some(value) = std::env::var_os(name) {
            git.env(name, value);
        }
    }
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        // Asks nothing. An unknown host is an error the user reads, not a question behind the interface.
        git.env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes");
    }
    git.env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    let file = format!(
        "protocol.file.allow={}",
        if local { "always" } else { "never" }
    );
    for setting in [
        "protocol.allow=never",
        "protocol.https.allow=always",
        "protocol.ssh.allow=always",
        &file,
        "core.hooksPath=/dev/null",
        "core.fsmonitor=false",
        "core.askPass=",
        "core.bigFileThreshold=1m",
        "credential.interactive=false",
        "fetch.recurseSubmodules=false",
        "submodule.recurse=false",
        "fetch.bundleURI=",
        "transfer.bundleURI=false",
        "gc.auto=0",
        "maintenance.auto=false",
        "pack.threads=2",
        "http.lowSpeedLimit=500",
        "http.lowSpeedTime=30",
    ] {
        git.args(["-c", setting]);
    }
    git.arg("--git-dir").arg(dir).current_dir(dir);
    git.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    git
}

/// Ends git and everything it started, also when the caller loses interest.
struct Group(Option<Pid>);

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            let _ = kill_process_group(pid, Signal::KILL);
        }
    }
}

async fn read(pipe: impl AsyncRead + Unpin, max: u64) -> std::io::Result<Vec<u8>> {
    let mut out = vec![];
    pipe.take(max).read_to_end(&mut out).await?;
    Ok(out)
}

/// Runs git to its end. `grows` is a folder that may not become too large meanwhile.
async fn run(
    mut git: Command,
    input: Option<Vec<u8>>,
    max: u64,
    time: Duration,
    grows: Option<&Path>,
) -> Result<Vec<u8>> {
    if input.is_some() {
        git.stdin(Stdio::piped());
    }
    let mut child = git.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => anyhow::anyhow!("git is not installed"),
        _ => anyhow::anyhow!("cannot start git: {e}"),
    })?;
    let mut group = Group(child.id().and_then(|id| Pid::from_raw(id as i32)));
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let (out, err) = (out.context("no pipe")?, err.context("no pipe")?);
    let stdin = child.stdin.take();
    let feed = async {
        if let (Some(mut pipe), Some(input)) = (stdin, input) {
            // Git may end before it has read everything; its message says why.
            let _ = pipe.write_all(&input).await;
        }
    };
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if let Some(dir) = grows.map(Path::to_path_buf)
                && tokio::task::spawn_blocking(move || size(&dir))
                    .await
                    .unwrap_or(0)
                    > MAX_FETCH
            {
                return;
            }
        }
    };
    let work = async {
        let (out, err, ()) = tokio::join!(read(out, max + 1), read(err, MAX_ERROR), feed);
        (out, err, child.wait().await)
    };
    let (out, err, status) = tokio::select! {
        r = work => r,
        () = watch => bail!("the repository is larger than {} MB", MAX_FETCH >> 20),
        () = tokio::time::sleep(time) => {
            bail!("git took longer than {} seconds and was stopped", time.as_secs())
        }
    };
    let out = out?;
    ensure!(out.len() as u64 <= max, "git had more to say than expected");
    if status?.success() {
        // It has ended by itself, and its number may belong to someone else by now.
        group.0 = None;
        return Ok(out);
    }
    group.0 = None;
    bail!("{}", why(&String::from_utf8_lossy(&err?)));
}

/// What a person can use of git's last words. Some come from the other side, so they are cleaned.
fn why(err: &str) -> String {
    let lines = || err.lines().map(|l| line(l, 300));
    let main = lines().rfind(|l| l.starts_with("fatal: ") || l.starts_with("error: "));
    let text = main.or_else(|| lines().rfind(|l| !l.is_empty()));
    let text = text.unwrap_or_else(|| "it failed without a reason".into());
    let text = text
        .trim_start_matches("fatal: ")
        .trim_start_matches("error: ");
    let hint = if err.contains("Host key verification failed") {
        ". Connect to that host once with ssh, to confirm its key"
    } else if text.contains("could not read Username")
        || err.contains("Permission denied (publickey")
    {
        ". It does not exist, or it is private and git has no access to it"
    } else {
        ""
    };
    format!("git says: {text}{hint}")
}

fn size(dir: &Path) -> u64 {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let sizes = entries.map(|e| match e.metadata() {
        Ok(m) if m.is_dir() => size(&e.path()),
        Ok(m) => m.len(),
        Err(_) => 0,
    });
    sizes.sum()
}

impl Repo {
    /// Gets one commit without its history, into a folder below `within` that goes away with the last copy.
    pub async fn fetch(at: &GitAt, within: &Path) -> Result<Repo> {
        let temp = Arc::new(Temp::new(within)?);
        let dir = temp.0.clone();
        let local = at.is_local();
        let mut init = command(&dir, local);
        // Without a template, or the user's own hooks and settings would be copied in.
        init.args(["init", "--quiet", "--bare", "--template="]);
        run(init, None, 4096, LOCAL_TIME, None).await?;

        let fetch = |what: &str, whole: bool| {
            let mut git = command(&dir, local);
            git.args([
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
            ]);
            if !whole {
                git.arg("--depth=1");
            }
            // Everything after `--` is an address or a name, never an option.
            git.arg("--")
                .arg(&at.url)
                .arg(format!("+{what}:refs/rewind/got"));
            let dir = dir.clone();
            async move { run(git, None, 1 << 20, FETCH_TIME, Some(&dir)).await }
        };
        let named = at.reference.as_deref().unwrap_or("HEAD");
        let mut commit = String::from("refs/rewind/got");
        match &at.sha {
            None => {
                fetch(named, false).await?;
            }
            Some(sha) => {
                if fetch(sha, false).await.is_err() {
                    // Some servers only hand out branches and tags.
                    fetch(named, true).await?;
                    commit = sha.clone();
                }
            }
        }
        let mut parse = command(&dir, local);
        parse.args(["rev-parse", "--verify", "--quiet", "--end-of-options"]);
        parse.arg(format!("{commit}^{{commit}}"));
        let found = run(parse, None, 4096, LOCAL_TIME, None).await;
        let found = found.map_err(|_| anyhow::anyhow!("the commit is not in the repository"))?;
        let found = String::from_utf8_lossy(&found).trim().to_string();
        ensure!(crate::source::is_sha(&found), "git gave an odd commit");
        if let Some(sha) = &at.sha {
            ensure!(
                *sha == found,
                "the repository gave another commit than asked for"
            );
        }
        Ok(Repo {
            dir,
            commit: found,
            _temp: Some(temp),
        })
    }

    /// One that was kept.
    pub fn at(dir: &Path, commit: &str) -> Result<Repo> {
        ensure!(
            dir.is_dir() && crate::source::is_sha(commit),
            "its files are gone; add it again"
        );
        Ok(Repo {
            dir: dir.into(),
            commit: commit.into(),
            _temp: None,
        })
    }

    /// Moves a temporary one into `folder`, and returns its name there.
    pub fn keep(&self, folder: &Path) -> Result<String> {
        crate::disk::folder(folder)?;
        let name = format!("repo-{}", crate::disk::hex(&crate::disk::random(8)));
        std::fs::rename(&self.dir, folder.join(&name)).context("cannot keep the repository")?;
        Ok(name)
    }

    pub async fn list(&self) -> Result<Vec<Entry>> {
        let mut git = command(&self.dir, false);
        git.args(["ls-tree", "-r", "-z", "-l", "--full-tree", &self.commit]);
        let out = run(git, None, 64 << 20, LOCAL_TIME, None).await?;
        let mut entries = vec![];
        for entry in out.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            ensure!(
                entries.len() < MAX_ENTRIES,
                "the repository holds more than {MAX_ENTRIES} files"
            );
            let tab = entry.iter().position(|b| *b == b'\t');
            let (head, path) = entry.split_at(tab.context("git gave an odd list")?);
            let head = String::from_utf8_lossy(head);
            let mut words = head.split_whitespace();
            let mode = words.next().unwrap_or_default().to_string();
            let id = words.nth(1).unwrap_or_default().to_string();
            entries.push(Entry {
                mode,
                id,
                size: words.next().and_then(|s| s.parse().ok()).unwrap_or(0),
                path: String::from_utf8(path[1..].to_vec()).ok(),
            });
        }
        Ok(entries)
    }

    /// The content of blobs, in the order asked for. Their sizes are known from the list, and the caller has checked them.
    pub async fn read(&self, wanted: &[(String, u64)]) -> Result<Vec<Vec<u8>>> {
        if wanted.is_empty() {
            return Ok(vec![]);
        }
        let mut git = command(&self.dir, false);
        git.args(["cat-file", "--batch"]);
        let input: String = wanted.iter().map(|(id, _)| format!("{id}\n")).collect();
        let max = wanted.iter().map(|(_, size)| size + 200).sum();
        let out = run(git, Some(input.into_bytes()), max, LOCAL_TIME, None).await?;
        let odd = "git gave something else than asked for";
        let mut rest = &out[..];
        let mut blobs = vec![];
        for (id, size) in wanted {
            let end = rest.iter().position(|b| *b == b'\n').context(odd)?;
            let head = String::from_utf8_lossy(&rest[..end]);
            ensure!(head == format!("{id} blob {size}"), odd);
            let size = *size as usize;
            rest = &rest[end + 1..];
            ensure!(rest.len() > size, odd);
            blobs.push(rest[..size].to_vec());
            rest = &rest[size + 1..];
        }
        Ok(blobs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_plain_and_clean() {
        let e = why("remote: \x1b[31mhi\x1b[0m\nfatal: repository 'https://x/' not found\n");
        assert_eq!(e, "git says: repository 'https://x/' not found");
        assert!(why("remote: \x1b]0;evil\x07").contains("]0;evil"));
        assert!(!why("remote: \x1b]0;evil\x07").contains('\x1b'));
        let e = why(
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled",
        );
        assert!(e.contains("private"));
    }
}
