//! The user's repository, from outside: what state it is in, and git to work on it. Nothing here runs a program that
//! the repository names, such as a hook or a filter.

use crate::{
    fsx,
    git::Git,
    index,
    view::{Node, View},
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Mutex, PoisonError},
};

/// Files of git's that are larger are not looked at.
const MAX: u64 = 256 << 20;

/// What a commit builds on. Two equal ones mean that nobody committed, switched or staged anything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    /// The text of HEAD. None when it cannot be read or is of a kind we do not know.
    pub head: Option<String>,
    /// None on a branch without commits.
    pub tip: Option<String>,
    /// Hash of all that is staged, without times and sizes. None when it cannot be told.
    pub index: Option<String>,
}

impl Seen {
    pub fn known(&self) -> bool {
        self.head.is_some() && self.index.is_some()
    }
    /// The branch in full. None when none is checked out.
    pub fn name(&self) -> Option<&str> {
        self.head.as_deref()?.strip_prefix("ref: ")
    }
    pub fn branch(&self) -> Option<&str> {
        let name = self.name()?;
        Some(name.strip_prefix("refs/heads/").unwrap_or(name))
    }
}

/// How the settings of the user are found.
#[derive(Clone, Default)]
pub struct Env {
    pub home: PathBuf,
    pub config: Option<OsString>,
}

#[derive(Clone)]
pub struct Repo {
    /// Holds the objects and branches of all worktrees.
    pub common: PathBuf,
    /// Holds HEAD and the index. Mostly the same as `common`.
    pub own: PathBuf,
    /// `own` within `common`.
    at: PathBuf,
    /// The top folder of its files.
    pub root: PathBuf,
    /// The project within `root`.
    pub part: PathBuf,
    /// It lies in the project itself.
    pub inside: bool,
    env: Env,
}

/// The states of index files that were read before, by path, inode, size and time.
pub type Indexes = Mutex<HashMap<(PathBuf, u64, u64, i64, i64), Option<String>>>;

impl Repo {
    /// `git` is where it was found when it is not in the project.
    pub fn of(project: &Path, git: Option<&Git>, env: &Env) -> Option<Repo> {
        let repo = match git {
            Some(git) => {
                let at = git.index.parent()?.to_path_buf();
                let part = git.part.clone().unwrap_or_default();
                Repo {
                    common: git.dir.clone(),
                    own: git.dir.join(&at),
                    at,
                    root: project.ancestors().nth(part.components().count())?.into(),
                    part,
                    inside: false,
                    env: env.clone(),
                }
            }
            None => {
                let dir = project.join(".git");
                dir.symlink_metadata().ok().filter(|m| m.is_dir())?;
                Repo {
                    common: dir.clone(),
                    own: dir,
                    at: PathBuf::new(),
                    root: project.into(),
                    part: PathBuf::new(),
                    inside: true,
                    env: env.clone(),
                }
            }
        };
        let whole = repo.common.join("objects").is_dir() && repo.own.join("HEAD").is_file();
        whole.then_some(repo)
    }

    /// Where something of git's lies in the layers: below the project, or in a folder of its own.
    pub fn place(&self, rel: impl AsRef<Path>) -> PathBuf {
        match self.inside {
            true => Path::new(".git").join(rel),
            false => rel.as_ref().into(),
        }
    }

    /// The same for what each worktree has for itself.
    pub fn own_place(&self, name: &str) -> PathBuf {
        self.place(self.at.join(name))
    }

    /// The repository as it is on the disk.
    pub fn real(&self) -> View {
        let root = match self.inside {
            true => &self.root,
            false => &self.common,
        };
        View {
            roots: vec![root.clone()],
            project: root.clone(),
        }
    }

    /// What HEAD, its branch and the index are in `view`.
    pub fn state(&self, view: &View, indexes: &Indexes) -> Seen {
        let head = read(view, &self.own_place("HEAD"));
        let head = head.and_then(|h| Some(String::from_utf8(h).ok()?.trim_end().to_string()));
        let tip = match head.as_deref().map(|h| h.strip_prefix("ref: ")) {
            Some(Some(name)) if plain(name) => self.value(view, name),
            Some(None) if head.as_deref().is_some_and(is_id) => head.clone(),
            _ => return Seen::default(),
        };
        Seen {
            head,
            tip,
            index: self.staged(view, indexes),
        }
    }

    /// The commit of a branch.
    pub fn value(&self, view: &View, name: &str) -> Option<String> {
        let text = |rel: &str| String::from_utf8(read(view, &self.place(rel))?).ok();
        if let Some(id) = text(name) {
            return Some(id.trim_end().to_string()).filter(|id| is_id(id));
        }
        text("packed-refs")?.lines().find_map(|l| {
            let (id, found) = l.split_once(' ')?;
            (found == name && is_id(id)).then(|| id.to_string())
        })
    }

    fn staged(&self, view: &View, indexes: &Indexes) -> Option<String> {
        let src = match view.node(&self.own_place("index")).ok()? {
            Node::Missing => return Some("none".into()),
            node => node.leaf()?,
        };
        let m = &src.meta;
        let key = (
            src.path.clone(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
        );
        let mut known = indexes.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(hash) = known.get(&key) {
            return hash.clone();
        }
        let data = read(view, &self.own_place("index"))?;
        let hash = self.staged_in(&data);
        if known.len() > 1000 {
            known.clear();
        }
        known.insert(key, hash.clone());
        hash
    }

    /// What is staged in this index file.
    pub fn staged_in(&self, data: &[u8]) -> Option<String> {
        let mut hasher = blake3::Hasher::new();
        let mut odd = false;
        let config = fs::read_to_string(self.common.join("config")).unwrap_or_default();
        let len = index::hash_len(&config);
        let end = index::each(data, len, &mut |path, entry| {
            // Mode, id, and the flags without the length of the name.
            let flags = u16::from_be_bytes([entry[40 + len], entry[41 + len]]);
            let more = entry.get(42 + len..44 + len);
            let coming = more.is_some_and(|m| m[0] & 0x20 != 0);
            odd |= flags & 0x3000 != 0;
            hasher.update(&(path.len() as u64).to_le_bytes());
            hasher.update(path);
            hasher.update(&entry[24..28]);
            hasher.update(&entry[40..40 + len]);
            hasher.update(&[u8::from(coming)]);
        })?;
        // One that is only a part of another file, and one in the middle of a merge.
        let split = data.get(end..end + 4) == Some(b"link");
        (!odd && !split).then(|| hasher.finalize().to_hex().to_string())
    }

    /// A merge or the like that is not finished.
    pub fn busy(&self) -> Option<&'static str> {
        [
            ("MERGE_HEAD", "a merge"),
            ("CHERRY_PICK_HEAD", "a cherry-pick"),
            ("REVERT_HEAD", "a revert"),
            ("rebase-merge", "a rebase"),
            ("rebase-apply", "a rebase"),
        ]
        .into_iter()
        .find(|(name, _)| self.own.join(name).symlink_metadata().is_ok())
        .map(|b| b.1)
    }

    /// Git on the user's repository. `objects` is a folder with more of them, that also gets new ones.
    pub fn git(&self, objects: Option<&Path>) -> Command {
        let mut git = Command::new("git");
        git.env_clear()
            .envs(std::env::var_os("PATH").map(|p| ("PATH", p)))
            .envs(self.env.config.iter().map(|c| ("XDG_CONFIG_HOME", c)))
            .env("HOME", &self.env.home)
            .env("LC_ALL", "C")
            .env("GIT_DIR", &self.own)
            .env("GIT_WORK_TREE", &self.root)
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .envs(objects.map(|o| ("GIT_OBJECT_DIRECTORY", o)))
            .args(["--no-pager", "-c", "core.hooksPath=/dev/null"])
            .args(["-c", "core.fsmonitor=false", "-c", "gc.auto=0"])
            .args(["-c", "maintenance.auto=false"])
            .args(["-c", "core.alternateRefsCommand=true"])
            .current_dir(&self.root);
        git
    }
}

/// The output of `git`, which gets `input`. An error is what it says itself.
pub fn run(git: &mut Command, input: impl Into<Vec<u8>>) -> Result<Vec<u8>> {
    let input: Vec<u8> = input.into();
    let mut child = git
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot start git")?;
    let stdin = child.stdin.take();
    // From another thread, as it may write a lot before it has read all.
    let feed = std::thread::spawn(move || {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(&input);
        }
    });
    let out = child.wait_with_output()?;
    let _ = feed.join();
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        let line = text.lines().find(|l| !l.trim().is_empty());
        bail!("git says: {}", line.unwrap_or("nothing, but it failed"));
    }
    Ok(out.stdout)
}

/// The same for text.
pub fn say(git: &mut Command, input: impl Into<Vec<u8>>) -> Result<String> {
    let out = run(git, input)?;
    Ok(String::from_utf8_lossy(&out).trim_end().to_string())
}

pub fn read(view: &View, rel: &Path) -> Option<Vec<u8>> {
    let src = view.node(rel).ok()?.leaf()?;
    let mut data = vec![];
    if src.meta.len() > MAX {
        return None;
    }
    let file = fsx::open(&src.path).ok()?;
    file.take(MAX).read_to_end(&mut data).ok()?;
    Some(data)
}

pub fn is_id(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A name that git would take for a branch, and that leads nowhere else.
fn plain(name: &str) -> bool {
    let clean = Path::new(name)
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    clean && name.starts_with("refs/heads/") && !name.ends_with(".invalid")
}
