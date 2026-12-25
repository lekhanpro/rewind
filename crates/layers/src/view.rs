//! Reads a stack of overlay layers from outside, by the same rules the kernel uses.

use crate::fsx::{beneath, list, read_link};
use anyhow::{Context, Result, bail, ensure};
use rustix::{fs::OFlags, io::Errno};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs::{File, Metadata},
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Component, Path, PathBuf},
};

const OPAQUE: &str = "user.overlay.opaque";
const WHITEOUT: &str = "user.overlay.whiteout";
const ORIGIN: &str = "user.overlay.origin";

/// Whether to stop here on the way down. Paths this long are of no use to any tool, and the kernel takes none
/// over 4096 bytes. What lies deeper stays in its layer, but is neither listed nor applied.
pub fn too_deep(rel: &Path) -> bool {
    rel.as_os_str().len() > 3000 || rel.components().count() > 200
}

pub struct Src {
    pub path: PathBuf,
    pub meta: Metadata,
}

pub enum Node {
    Missing,
    /// Anything that is not a folder, symlinks included.
    Leaf(Src),
    /// The folders that are merged here, highest first.
    Dir(Vec<PathBuf>),
}

impl Node {
    pub fn is_dir(&self) -> bool {
        matches!(self, Node::Dir(_))
    }
    pub fn leaf(self) -> Option<Src> {
        match self {
            Node::Leaf(s) => Some(s),
            _ => None,
        }
    }
    pub fn leaf_ref(&self) -> Option<&Src> {
        match self {
            Node::Leaf(s) => Some(s),
            _ => None,
        }
    }
    pub fn dirs(&self) -> &[PathBuf] {
        match self {
            Node::Dir(d) => d,
            _ => &[],
        }
    }
}

/// Lstat that gives None for a missing file.
pub fn stat(path: &Path) -> Result<Option<Metadata>> {
    let context = || format!("cannot look at {}", path.display());
    match beneath(path, OFlags::PATH) {
        Ok(fd) => Ok(Some(File::from(fd).metadata().with_context(context)?)),
        Err(Errno::NOENT | Errno::NOTDIR) => Ok(None),
        Err(e) => Err(e).with_context(context),
    }
}

pub fn is_whiteout(path: &Path, meta: &Metadata) -> bool {
    (meta.file_type().is_char_device() && meta.rdev() == 0)
        || (meta.is_file() && meta.len() == 0 && matches!(xattr::get(path, WHITEOUT), Ok(Some(_))))
}

pub fn is_opaque(dir: &Path) -> bool {
    matches!(xattr::get(dir, OPAQUE), Ok(Some(v)) if v == b"y")
}

pub fn set_opaque(dir: &Path) -> Result<()> {
    xattr::set(dir, OPAQUE, b"y").with_context(|| format!("cannot mark {}", dir.display()))
}

/// The kernel hides whiteouts only in folders it merged, or that were once part of one. A folder we made ourselves
/// may later stand alone, and then its deleted files would show up as devices.
pub fn set_merged(dir: &Path) -> Result<()> {
    xattr::set(dir, ORIGIN, b"").with_context(|| format!("cannot mark {}", dir.display()))
}

/// Whether the kernel copied this file, not a folder, up from below. It leaves the mark empty when it cannot say
/// more, which is always so without privileges.
pub fn copied_up(path: &Path) -> bool {
    matches!(xattr::get(path, ORIGIN), Ok(Some(_)))
}

pub fn lookup(dirs: &[PathBuf], name: &OsStr) -> Result<Node> {
    let mut merged = vec![];
    for dir in dirs {
        let path = dir.join(name);
        let Some(meta) = stat(&path)? else { continue };
        if meta.is_dir() {
            let last = is_opaque(&path);
            merged.push(path);
            if last {
                break;
            }
        } else if merged.is_empty() && !is_whiteout(&path, &meta) {
            return Ok(Node::Leaf(Src { path, meta }));
        } else {
            break;
        }
    }
    Ok(if merged.is_empty() {
        Node::Missing
    } else {
        Node::Dir(merged)
    })
}

/// Every name in any of the folders. Some may be whiteouts, so look each one up.
pub fn names(dirs: &[PathBuf]) -> Result<BTreeSet<OsString>> {
    let mut out = BTreeSet::new();
    for dir in dirs {
        out.extend(list(dir)?);
    }
    Ok(out)
}

pub struct View {
    /// Highest first; the real project is last.
    pub roots: Vec<PathBuf>,
    pub project: PathBuf,
}

impl View {
    /// The node at `rel`, without following symlinks anywhere.
    pub fn node(&self, rel: &Path) -> Result<Node> {
        let mut at = Node::Dir(self.roots.clone());
        for part in rel.components() {
            at = lookup(at.dirs(), part.as_os_str())?;
        }
        Ok(at)
    }

    /// Follow every symlink inside the view. The result has none left. Parts that do not exist are kept as given.
    pub fn resolve(&self, rel: &Path) -> Result<PathBuf> {
        let parts = |p: &Path| {
            p.components()
                .rev()
                .map(|c| c.as_os_str().to_owned())
                .collect::<Vec<_>>()
        };
        let mut todo = parts(rel);
        let mut done: Vec<OsString> = vec![];
        let mut dirs = vec![self.roots.clone()];
        let mut hops = 0;
        while let Some(part) = todo.pop() {
            if part == "." {
                continue;
            }
            if part == ".." {
                ensure!(
                    done.pop().is_some(),
                    "{} leads outside the project",
                    rel.display()
                );
                dirs.pop();
                continue;
            }
            let node = lookup(dirs.last().map_or(&[], |d| d), &part)?;
            if let Node::Leaf(src) = &node
                && src.meta.is_symlink()
            {
                hops += 1;
                ensure!(hops <= 40, "{} has too many symlinks", rel.display());
                let target = read_link(&src.path)?;
                if target.is_absolute() {
                    let Ok(inside) = target.strip_prefix(&self.project) else {
                        bail!("{} is a link that leaves the project", rel.display());
                    };
                    done.clear();
                    dirs.truncate(1);
                    todo.extend(parts(inside));
                } else {
                    todo.extend(parts(&target));
                }
                continue;
            }
            done.push(part);
            dirs.push(node.dirs().to_vec());
        }
        Ok(done.iter().collect())
    }
}

/// Turn a path from the model into one relative to the project, or refuse it.
pub fn clean(path: &str, project: &Path, given: &Path) -> Result<PathBuf> {
    ensure!(!path.contains('\0'), "the path has a NUL byte");
    let mut rel = Path::new(path);
    if rel.is_absolute() {
        rel = rel
            .strip_prefix(project)
            .or_else(|_| rel.strip_prefix(given))
            .with_context(|| format!("{path} is outside the project"))?;
    }
    let mut out = PathBuf::new();
    for part in rel.components() {
        match part {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => bail!("{path}: '..' is not allowed"),
        }
    }
    Ok(out)
}
