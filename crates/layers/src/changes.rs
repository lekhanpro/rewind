//! Finds what differs between two views, and describes it.

use crate::{
    fsx::{self, mode, read_link, same},
    index::Index,
    view::{Node, Src, View, is_opaque, lookup, names, stat, too_deep},
};
use anyhow::Result;
use ignore::{
    Match,
    gitignore::{Gitignore, GitignoreBuilder},
};
use rw_core::{Change, ChangeKind};
use similar::{DiffOp, TextDiff};
use std::{
    collections::HashMap,
    fmt::Write,
    io::Read,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
    time::Duration,
};

/// Bigger files are shown like binary ones.
pub const MAX_TEXT: u64 = 8 << 20;

/// A path that was touched. It may still hold the same as before.
pub struct Pair {
    pub rel: PathBuf,
    pub new: Option<Src>,
    pub old: Option<Src>,
}

pub struct Walk<'a> {
    pub pairs: Vec<Pair>,
    /// Folders that are there on one side only, true for those that are new.
    pub folders: Vec<(PathBuf, bool)>,
    /// Folders on both sides whose permissions differ: new, then old.
    pub modes: Vec<(PathBuf, u32, u32)>,
    pub skipped: Vec<(PathBuf, String)>,
    ignores: Ignores<'a>,
}

impl<'a> Walk<'a> {
    /// `touched` are the overlay folders that turn `old` into `new`. Only what they mention is looked at, so the
    /// cost does not depend on the size of the project.
    pub fn run(new: &'a View, old: &View, touched: &[PathBuf]) -> Result<Walk<'a>> {
        let mut walk = Walk {
            pairs: vec![],
            folders: vec![],
            modes: vec![],
            skipped: vec![],
            ignores: Ignores::new(new),
        };
        walk.dir(Path::new(""), &new.roots, &old.roots, touched, false, false)?;
        Ok(walk)
    }

    /// `all` compares every name rather than only touched ones. Needed below a folder that was replaced, because
    /// what vanished with the old one is not mentioned anywhere. Below a folder that is `ignored` only files that
    /// git tracks count.
    fn dir(
        &mut self,
        rel: &Path,
        new: &[PathBuf],
        old: &[PathBuf],
        touched: &[PathBuf],
        all: bool,
        ignored: bool,
    ) -> Result<()> {
        if too_deep(rel) {
            self.skipped.push((rel.into(), "nested too deep".into()));
            return Ok(());
        }
        let mut list = names(touched)?;
        if all {
            list.extend(names(new)?);
            list.extend(names(old)?);
        }
        for name in list {
            let (n, o) = (lookup(new, &name)?, lookup(old, &name)?);
            let rel = rel.join(&name);
            if matches!((&n, &o), (Node::Missing, Node::Missing)) {
                continue;
            }
            if name == ".git" {
                self.skipped
                    .push((rel, "git's own data is never copied".into()));
                continue;
            }
            let is_dir = n.is_dir() || o.is_dir();
            let hidden = ignored || self.ignores.ignored(&rel, is_dir)?;
            if hidden && !self.ignores.tracks(&rel, is_dir) {
                // Once is enough for a whole folder.
                if !ignored {
                    self.skipped.push((rel, "ignored by .gitignore".into()));
                }
                continue;
            }
            // Git goes by its list and not by the rules for a file it tracks.
            let hidden = hidden && is_dir;
            if hidden && !ignored {
                let why = "ignored by .gitignore, except what git tracks".into();
                self.skipped.push((rel.clone(), why));
            }
            if let (Some(a), Some(b)) = (n.dirs().first(), o.dirs().first()) {
                let (a, b) = (folder_mode(a)?, folder_mode(b)?);
                if a != b {
                    self.modes.push((rel.clone(), a, b));
                }
                let (mut below, mut all) = (vec![], all);
                for path in touched.iter().map(|t| t.join(&name)) {
                    match stat(&path)? {
                        Some(m) if m.is_dir() => {
                            all |= is_opaque(&path);
                            below.push(path);
                        }
                        Some(_) => all = true,
                        None => {}
                    }
                }
                self.dir(&rel, n.dirs(), o.dirs(), &below, all, hidden)?;
                continue;
            }
            let odd = [n.leaf_ref(), o.leaf_ref()]
                .into_iter()
                .flatten()
                .any(special);
            if odd {
                self.skipped
                    .push((rel, "a pipe, socket or device, not a file".into()));
                continue;
            }
            if n.is_dir() {
                self.folders.push((rel.clone(), true));
                self.pair(&rel, None, o.leaf());
                self.dir(&rel, n.dirs(), &[], &[], true, hidden)?;
            } else if o.is_dir() {
                self.folders.push((rel.clone(), false));
                self.dir(&rel, &[], o.dirs(), &[], true, hidden)?;
                self.pair(&rel, n.leaf(), None);
            } else {
                self.pair(&rel, n.leaf(), o.leaf());
            }
        }
        Ok(())
    }

    fn pair(&mut self, rel: &Path, new: Option<Src>, old: Option<Src>) {
        if new.is_some() || old.is_some() {
            self.pairs.push(Pair {
                rel: rel.into(),
                new,
                old,
            });
        }
    }
}

/// Without what `make_readable` may have added.
fn folder_mode(dir: &Path) -> Result<u32> {
    Ok(stat(dir)?.map_or(0, |m| m.mode() & 0o777) | 0o500)
}

fn special(src: &Src) -> bool {
    let t = src.meta.file_type();
    t.is_fifo() || t.is_socket() || t.is_char_device() || t.is_block_device()
}

impl Pair {
    pub fn changed(&self) -> bool {
        match (&self.new, &self.old) {
            (Some(n), Some(o)) => !same(n, o),
            _ => true,
        }
    }

    pub fn describe(&self, by_shell: bool) -> Change {
        let (added, removed) = match self.texts() {
            Some((old, new)) => count(&old, &new),
            None => (0, 0),
        };
        Change {
            // Paths go through JSON, which has no way to write other bytes.
            path: self.rel.to_string_lossy().into_owned().into(),
            kind: match (&self.new, &self.old) {
                (Some(_), Some(_)) => ChangeKind::Modified,
                (Some(_), None) => ChangeKind::Added,
                _ => ChangeKind::Deleted,
            },
            added,
            removed,
            by_shell,
        }
    }

    /// Old and new text, or None when either is binary.
    fn texts(&self) -> Option<(String, String)> {
        Some((text(&self.old)?, text(&self.new)?))
    }

    pub fn diff(&self, out: &mut String) {
        let (a, b) = (
            quote("a", &self.rel, self.old.is_some()),
            quote("b", &self.rel, self.new.is_some()),
        );
        let _ = writeln!(
            out,
            "diff --git {} {}",
            quote("a", &self.rel, true),
            quote("b", &self.rel, true)
        );
        let _ = match (&self.old, &self.new) {
            (None, Some(n)) => writeln!(out, "new file mode {}", git_mode(n)),
            (Some(o), None) => writeln!(out, "deleted file mode {}", git_mode(o)),
            (Some(o), Some(n)) if git_mode(o) != git_mode(n) => {
                writeln!(out, "old mode {}\nnew mode {}", git_mode(o), git_mode(n))
            }
            _ => Ok(()),
        };
        match self.texts() {
            None => out.push_str("Binary file changed\n"),
            Some((old, new)) if old != new => {
                let diff = compare(&old, &new);
                let _ = writeln!(out, "--- {a}\n+++ {b}");
                // Written out by hand, because the library takes a carriage return at the end for a whole line, and
                // the next header would continue it.
                for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
                    let _ = writeln!(out, "{}", hunk.header());
                    for change in hunk.iter_changes() {
                        let _ = write!(out, "{}{}", change.tag(), change.value());
                        if !change.value().ends_with('\n') {
                            out.push_str("\n\\ No newline at end of file\n");
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn quote(side: &str, rel: &Path, exists: bool) -> String {
    if !exists {
        return "/dev/null".into();
    }
    let path = format!("{side}/{}", rel.to_string_lossy());
    if path.contains(|c: char| c.is_control() || c == '"') {
        format!("{path:?}")
    } else {
        path
    }
}

fn git_mode(src: &Src) -> String {
    if src.meta.is_symlink() {
        "120000".into()
    } else {
        format!("100{:03o}", mode(src))
    }
}

fn text(src: &Option<Src>) -> Option<String> {
    let Some(src) = src else {
        return Some(String::new());
    };
    if src.meta.is_symlink() {
        return Some(read_link(&src.path).ok()?.to_string_lossy().into_owned());
    }
    let mut data = vec![];
    let file = fsx::open(&src.path).ok()?;
    file.take(MAX_TEXT + 1).read_to_end(&mut data).ok()?;
    if data.len() as u64 > MAX_TEXT || data.iter().take(8000).any(|b| *b == 0) {
        return None;
    }
    Some(match String::from_utf8(data) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    })
}

pub fn compare<'a>(old: &'a str, new: &'a str) -> TextDiff<'a, 'a, str> {
    // Not `diff_lines`, which ends a line at a lone carriage return, too. Git does not.
    let lines = |s: &'a str| s.split_inclusive('\n').collect::<Vec<_>>();
    // On time out the diff is still right, only longer than it could be.
    TextDiff::configure()
        .timeout(Duration::from_secs(1))
        .newline_terminated(true)
        .diff_slices(&lines(old), &lines(new))
}

fn count(old: &str, new: &str) -> (u32, u32) {
    let (mut added, mut removed) = (0, 0);
    for op in compare(old, new).ops() {
        match *op {
            DiffOp::Equal { .. } => {}
            DiffOp::Delete { old_len, .. } => removed += old_len,
            DiffOp::Insert { new_len, .. } => added += new_len,
            DiffOp::Replace {
                old_len, new_len, ..
            } => {
                removed += old_len;
                added += new_len;
            }
        }
    }
    (added as u32, removed as u32)
}

/// The project's .gitignore files as they are in one view.
pub(crate) struct Ignores<'a> {
    view: &'a View,
    exclude: Option<Gitignore>,
    cache: HashMap<PathBuf, Option<Gitignore>>,
    /// Read when the first ignored file turns up.
    index: Option<Index>,
}

impl<'a> Ignores<'a> {
    pub fn new(view: &'a View) -> Self {
        let exclude = rules(view, Path::new(""), ".git/info/exclude").unwrap_or(None);
        Ignores {
            view,
            exclude,
            cache: HashMap::new(),
            index: None,
        }
    }

    /// Whether git tracks `rel`, or something in it. The agent's own index does not count.
    pub fn tracks(&mut self, rel: &Path, is_dir: bool) -> bool {
        let index = self
            .index
            .get_or_insert_with(|| Index::load(&self.view.project));
        index.has(rel) || is_dir && index.has_below(rel)
    }

    /// Whether `rel` itself is matched. The walk never goes below an ignored folder, so its parents are not.
    pub fn ignored(&mut self, rel: &Path, is_dir: bool) -> Result<bool> {
        let full = Path::new("/").join(rel);
        for dir in rel.ancestors().skip(1) {
            if !self.cache.contains_key(dir) {
                let found = rules(self.view, dir, ".gitignore")?;
                self.cache.insert(dir.into(), found);
            }
            if let Some(Some(set)) = self.cache.get(dir) {
                match set.matched(&full, is_dir) {
                    Match::Ignore(_) => return Ok(true),
                    Match::Whitelist(_) => return Ok(false),
                    Match::None => {}
                }
            }
        }
        Ok(self
            .exclude
            .as_ref()
            .is_some_and(|e| e.matched(&full, is_dir).is_ignore()))
    }
}

fn rules(view: &View, dir: &Path, file: &str) -> Result<Option<Gitignore>> {
    let found = view.node(&dir.join(file))?.leaf();
    let Some(src) = found.filter(|s| s.meta.is_file()) else {
        return Ok(None);
    };
    let Some(text) = text(&Some(src)) else {
        return Ok(None);
    };
    let mut set = GitignoreBuilder::new(Path::new("/").join(dir));
    for line in text.lines() {
        // Git skips a line it cannot parse, too.
        let _ = set.add_line(None, line);
    }
    Ok(set.build().ok())
}
