//! The files of a plugin, held in memory from the moment they are fetched until they are installed. What the user is
//! shown is therefore what is written, whatever happens to its source in between.
//!
//! Links are never kept. One that leads to something else in the same repository becomes a copy of it, and one that
//! leads out of it is left out and named. So nothing on disk can lead anywhere.

use crate::git::Repo;
use crate::text::line;
use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{Mode, OFlags, ResolveFlags};
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(crate) const MAX_FILES: usize = 10_000;
pub(crate) const MAX_FILE: u64 = 16 << 20;
pub(crate) const MAX_TOTAL: u64 = 64 << 20;
/// Entries looked at in one repository, of which a plugin may be a small part.
pub(crate) const MAX_ENTRIES: usize = 200_000;
const MAX_LINK: u64 = 4096;
const MAX_NOTES: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct File {
    pub data: Vec<u8>,
    pub exec: bool,
}

/// By path, with `/` between the parts.
pub(crate) type Tree = BTreeMap<String, File>;

/// Changes with every byte of every file, their names and whether they can be run.
pub(crate) fn hash(tree: &Tree) -> String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"rewind plugin 1");
    for (path, file) in tree {
        hash.update(&(path.len() as u64).to_le_bytes());
        hash.update(path.as_bytes());
        hash.update(&[file.exec as u8]);
        hash.update(&(file.data.len() as u64).to_le_bytes());
        hash.update(&file.data);
    }
    hash.finalize().to_hex().to_string()
}

pub(crate) fn text<'a>(tree: &'a Tree, path: &str) -> Option<std::borrow::Cow<'a, str>> {
    tree.get(path).map(|f| String::from_utf8_lossy(&f.data))
}

/// Relative, without `..`, and with nothing that a person or a terminal could misread.
pub(crate) fn good_path(path: &str) -> bool {
    path.len() <= 1024
        && !path.is_empty()
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part.len() <= 255
                && !part.eq_ignore_ascii_case(".git")
                && !part
                    .chars()
                    .any(|c| c.is_control() || c == '\\' || crate::text::hidden(c))
        })
}

#[derive(Clone, Debug)]
pub(crate) enum Node {
    File { id: String, exec: bool, size: u64 },
    Link(String),
    Module,
}

/// Everything in a repository or folder, without its content.
#[derive(Debug)]
pub(crate) struct Index {
    pub nodes: BTreeMap<String, Node>,
    from: From,
    /// Files that could not even be listed.
    odd: usize,
}

#[derive(Debug)]
enum From {
    Folder(PathBuf),
    Repo(Repo),
}

enum Target {
    File(String),
    Folder(String),
}

impl Index {
    /// Reads files, so call it where blocking is fine.
    pub fn folder(root: &Path) -> Result<Index> {
        let root = root
            .canonicalize()
            .with_context(|| format!("cannot open {}", root.display()))?;
        ensure!(root.is_dir(), "{} is not a folder", root.display());
        let mut index = Index {
            nodes: BTreeMap::new(),
            from: From::Folder(root.clone()),
            odd: 0,
        };
        let mut looked = 0;
        let mut todo = vec![(root, String::new())];
        while let Some((dir, prefix)) = todo.pop() {
            let entries =
                fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))?;
            for entry in entries.flatten() {
                looked += 1;
                ensure!(
                    looked <= MAX_ENTRIES,
                    "the folder holds more than {MAX_ENTRIES} files"
                );
                let name = entry.file_name();
                if name.eq_ignore_ascii_case(".git") {
                    continue;
                }
                let path = format!("{prefix}{}", name.to_string_lossy());
                if name.to_str().is_none() || !good_path(&path) {
                    index.odd += 1;
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let node = if kind.is_dir() {
                    todo.push((entry.path(), format!("{path}/")));
                    continue;
                } else if kind.is_symlink() {
                    let to = fs::read_link(entry.path()).unwrap_or_default();
                    Node::Link(to.to_string_lossy().into_owned())
                } else if let Some(meta) = entry.metadata().ok().filter(|m| m.is_file()) {
                    Node::File {
                        id: String::new(),
                        exec: meta.permissions().mode() & 0o111 != 0,
                        size: meta.len(),
                    }
                } else {
                    // A pipe, socket or device.
                    index.odd += 1;
                    continue;
                };
                index.nodes.insert(path, node);
            }
        }
        Ok(index)
    }

    /// The files of a commit, from the objects of the repository. It is never checked out, so its attributes, filters,
    /// hooks and submodules have no effect.
    pub async fn repo(repo: Repo) -> Result<Index> {
        let (mut nodes, mut links, mut odd) = (BTreeMap::new(), vec![], 0);
        for entry in repo.list().await? {
            if !entry.path.as_deref().is_some_and(good_path) {
                odd += 1;
                continue;
            }
            let path = entry.path.unwrap_or_default();
            let node = match entry.mode.as_str() {
                "100644" | "100664" | "100755" => Node::File {
                    id: entry.id,
                    exec: entry.mode == "100755",
                    size: entry.size,
                },
                "120000" if entry.size <= MAX_LINK => {
                    links.push((path, entry.id, entry.size));
                    continue;
                }
                "160000" => Node::Module,
                _ => {
                    odd += 1;
                    continue;
                }
            };
            nodes.insert(path, node);
        }
        let wanted: Vec<_> = links
            .iter()
            .map(|(_, id, size)| (id.clone(), *size))
            .collect();
        let targets = repo.read(&wanted).await?;
        for ((path, ..), target) in links.into_iter().zip(targets) {
            nodes.insert(
                path,
                Node::Link(String::from_utf8_lossy(&target).into_owned()),
            );
        }
        Ok(Index {
            nodes,
            from: From::Repo(repo),
            odd,
        })
    }

    pub fn has(&self, path: &str) -> bool {
        matches!(self.resolve(path), Some(Target::File(_)))
    }

    /// One small text file.
    pub async fn file(&self, path: &str) -> Result<String> {
        let Some(Target::File(path)) = self.resolve(path) else {
            bail!("there is no file {}", line(path, 200));
        };
        let Some(Node::File { id, size, .. }) = self.nodes.get(&path) else {
            bail!("there is no file {}", line(&path, 200));
        };
        ensure!(*size <= MAX_FILE, "{} is too large", line(&path, 200));
        let data = match &self.from {
            From::Repo(repo) => repo.read(&[(id.clone(), *size)]).await?,
            From::Folder(root) => {
                let root = root.clone();
                tokio::task::spawn_blocking(move || read_all(&root, &[path])).await??
            }
        };
        let data = data.into_iter().next().unwrap_or_default();
        Ok(String::from_utf8_lossy(&data).into_owned())
    }

    /// Where a path leads once all links are followed. None when it leaves the repository, or leads nowhere.
    fn resolve(&self, path: &str) -> Option<Target> {
        let mut todo: VecDeque<String> = path.split('/').map(Into::into).collect();
        let mut at: Vec<String> = vec![];
        let mut hops = 0;
        while let Some(part) = todo.pop_front() {
            match part.as_str() {
                "" | "." => continue,
                ".." => {
                    at.pop()?;
                    continue;
                }
                _ => at.push(part),
            }
            if let Some(Node::Link(to)) = self.nodes.get(&at.join("/")) {
                hops += 1;
                if hops > 40 || to.starts_with('/') || to.is_empty() {
                    return None;
                }
                at.pop();
                for part in to.split('/').rev() {
                    todo.push_front(part.into());
                }
            }
        }
        let path = at.join("/");
        match self.nodes.get(&path) {
            Some(Node::File { .. }) => Some(Target::File(path)),
            Some(_) => None,
            None if path.is_empty() || self.below(&path).next().is_some() => {
                Some(Target::Folder(path))
            }
            None => None,
        }
    }

    /// Everything in a folder, with the paths relative to it.
    fn below(&self, dir: &str) -> impl Iterator<Item = (&str, &String, &Node)> {
        let prefix = match dir {
            "" => String::new(),
            dir => format!("{dir}/"),
        };
        let from = self.nodes.range(prefix.clone()..);
        from.map_while(move |(path, node)| Some((path.strip_prefix(&prefix)?, path, node)))
    }

    /// The content of the files in the folder `sub`, or of all of them for an empty one, and what was left out.
    pub async fn take(&self, sub: &str) -> Result<(Tree, Vec<String>)> {
        let Some(Target::Folder(root)) = self.resolve(sub) else {
            bail!("there is no folder {}", line(sub, 200));
        };
        let (mut chosen, mut notes): (BTreeMap<String, &String>, _) = Default::default();
        let mut left = 0;
        let mut note = |text: String| {
            left += 1;
            if left <= MAX_NOTES {
                let notes: &mut Vec<String> = &mut notes;
                notes.push(text);
            }
        };
        for (rel, path, node) in self.below(&root) {
            let shown = line(rel, 200);
            match node {
                Node::File { .. } => {
                    chosen.insert(rel.into(), path);
                }
                Node::Module => note(format!("{shown} is another repository (a git submodule)")),
                Node::Link(_) => match self.resolve(path) {
                    Some(Target::File(to)) => {
                        // Borrowed from the index, which outlives this.
                        if let Some((to, _)) = self.nodes.get_key_value(&to) {
                            chosen.insert(rel.into(), to);
                        }
                    }
                    Some(Target::Folder(to)) => {
                        for (inner, to, node) in self.below(&to) {
                            if let Node::File { .. } = node {
                                chosen.insert(format!("{rel}/{inner}"), to);
                            }
                            if chosen.len() > MAX_FILES {
                                break;
                            }
                        }
                    }
                    None => note(format!("{shown} is a link that leads out of it or nowhere")),
                },
            }
            ensure!(
                chosen.len() <= MAX_FILES,
                "it holds more than {MAX_FILES} files{}",
                self.crowd(&root)
            );
        }
        if left > MAX_NOTES {
            notes.push(format!("{} more", left - MAX_NOTES));
        }
        if self.odd > 0 {
            notes.push(format!("{} files with odd names or of odd kinds", self.odd));
        }
        let mut wanted = vec![];
        let mut total = 0;
        for (rel, path) in &chosen {
            if let Some(Node::File { id, exec, size }) = self.nodes.get(*path) {
                ensure!(
                    *size <= MAX_FILE,
                    "{} is larger than {} MB",
                    line(rel, 200),
                    MAX_FILE >> 20
                );
                total += size;
                ensure!(
                    total <= MAX_TOTAL,
                    "it is larger than {} MB{}",
                    MAX_TOTAL >> 20,
                    self.crowd(&root)
                );
                wanted.push((rel, *path, id, *exec, *size));
            }
        }
        let data = match &self.from {
            From::Repo(repo) => {
                let ids: Vec<_> = wanted.iter().map(|w| (w.2.clone(), w.4)).collect();
                repo.read(&ids).await?
            }
            From::Folder(root) => {
                let root = root.clone();
                let paths: Vec<String> = wanted.iter().map(|w| w.1.clone()).collect();
                tokio::task::spawn_blocking(move || read_all(&root, &paths)).await??
            }
        };
        let files = wanted.iter().zip(data);
        let tree =
            files.map(|((rel, _, _, exec, _), data)| ((*rel).clone(), File { data, exec: *exec }));
        Ok((tree.collect(), notes))
    }

    /// Which folder is to blame, as with `node_modules`.
    fn crowd(&self, root: &str) -> String {
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for (rel, ..) in self.below(root) {
            if let Some((top, _)) = rel.split_once('/') {
                *count.entry(top).or_default() += 1;
            }
        }
        let most = count.into_iter().max_by_key(|(_, n)| *n);
        most.map_or(String::new(), |(top, n)| {
            format!("; most of them, {n}, are in {}", line(top, 80))
        })
    }
}

/// The kernel makes sure that no link is followed, even one put there a moment ago.
fn read_all(root: &Path, paths: &[String]) -> Result<Vec<Vec<u8>>> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let dir = rustix::fs::open(root, flags, Mode::empty())
        .with_context(|| format!("cannot open {}", root.display()))?;
    let mut total = 0;
    let read = |path: &String| -> Result<Vec<u8>> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
        let safe = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS;
        let failed = || format!("cannot read {}", line(path, 200));
        let file =
            rustix::fs::openat2(&dir, path, flags, Mode::empty(), safe).with_context(failed)?;
        let file = fs::File::from(file);
        ensure!(
            file.metadata()?.is_file(),
            "{} is not a file",
            line(path, 200)
        );
        let mut data = vec![];
        file.take(MAX_FILE + 1)
            .read_to_end(&mut data)
            .with_context(failed)?;
        total += data.len() as u64;
        // It may have grown since it was listed.
        ensure!(
            data.len() as u64 <= MAX_FILE && total <= MAX_TOTAL,
            "the files changed while they were read; try again"
        );
        Ok(data)
    };
    paths.iter().map(read).collect()
}
