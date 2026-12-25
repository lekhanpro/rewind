//! Small file helpers: fingerprints, copies, and removal that copes with odd modes.

use crate::view::{Node, Src, stat};
use anyhow::{Context, Result, ensure};
use rustix::fs::{CWD, FileType, Mode, OFlags, mknodat};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions, Permissions},
    io::Read,
    os::unix::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink},
    },
    path::Path,
};

/// What a path held at some moment. Two equal ones mean nothing changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Print {
    Missing,
    Dir,
    File {
        hash: String,
        mode: u32,
    },
    Link(String),
    /// Unreadable, a device, or changed under our hands. Never counts as equal to what is there now.
    Unknown,
}

impl Print {
    pub fn matches(&self, other: &Print) -> bool {
        *self != Print::Unknown && self == other
    }
}

pub fn mode(src: &Src) -> u32 {
    src.meta.mode() & 0o777
}

pub fn print(node: &Node) -> Print {
    match node {
        Node::Missing => Print::Missing,
        Node::Dir(_) => Print::Dir,
        Node::Leaf(src) => print_leaf(src).unwrap_or(Print::Unknown),
    }
}

fn print_leaf(src: &Src) -> Result<Print> {
    if src.meta.is_symlink() {
        let target = src.path.read_link()?;
        return Ok(Print::Link(hash(target.as_os_str().as_bytes())));
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(open(&src.path)?)?;
    Ok(Print::File {
        hash: hasher.finalize().to_hex().to_string(),
        mode: mode(src),
    })
}

pub fn hash(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

/// Open a plain file. Never follows a link, and never blocks on a pipe.
pub fn open(path: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "{} is not a plain file",
        path.display()
    );
    Ok(file)
}

/// Same type, mode and content.
pub fn same(a: &Src, b: &Src) -> bool {
    if (a.meta.dev(), a.meta.ino()) == (b.meta.dev(), b.meta.ino()) {
        return true;
    }
    if a.meta.is_symlink() && b.meta.is_symlink() {
        return matches!((a.path.read_link(), b.path.read_link()), (Ok(x), Ok(y)) if x == y);
    }
    a.meta.is_file()
        && b.meta.is_file()
        && a.meta.len() == b.meta.len()
        && mode(a) == mode(b)
        && same_bytes(&a.path, &b.path).unwrap_or(false)
}

fn same_bytes(a: &Path, b: &Path) -> Result<bool> {
    let (mut a, mut b) = (open(a)?, open(b)?);
    let (mut x, mut y) = (Vec::new(), Vec::new());
    loop {
        x.clear();
        y.clear();
        (&mut a).take(1 << 16).read_to_end(&mut x)?;
        (&mut b).take(1 << 16).read_to_end(&mut y)?;
        if x != y {
            return Ok(false);
        }
        if x.is_empty() {
            return Ok(true);
        }
    }
}

/// Copy a plain file or a symlink.
pub fn copy(from: &Path, to: &Path) -> Result<()> {
    if from.symlink_metadata()?.is_symlink() {
        symlink(from.read_link()?, to)?;
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

pub fn whiteout(path: &Path) -> Result<()> {
    Ok(mknodat(
        CWD,
        path,
        FileType::CharacterDevice,
        Mode::empty(),
        0,
    )?)
}

pub fn chmod(path: &Path, mode: u32) -> Result<()> {
    fs::set_permissions(path, Permissions::from_mode(mode))
        .with_context(|| format!("cannot change the mode of {}", path.display()))
}

/// Remove a file or a whole folder, even when it holds folders we may not list. The kernel leaves such a one
/// in every overlay work folder.
pub fn remove(path: &Path) -> Result<()> {
    let Some(meta) = stat(path)? else {
        return Ok(());
    };
    if !meta.is_dir() {
        return fs::remove_file(path).with_context(|| format!("cannot remove {}", path.display()));
    }
    if meta.mode() & 0o700 != 0o700 {
        chmod(path, 0o700)?;
    }
    for entry in fs::read_dir(path)? {
        remove(&entry?.path())?;
    }
    fs::remove_dir(path).with_context(|| format!("cannot remove {}", path.display()))
}

/// Make sure we can read `path` and all below it, so that a stray `chmod 000` does not make a layer unusable.
pub fn make_readable(path: &Path) -> Result<()> {
    let meta = path.symlink_metadata()?;
    let need = match (meta.is_dir(), meta.is_file()) {
        (true, _) => 0o500,
        (_, true) => 0o400,
        _ => return Ok(()),
    };
    if meta.mode() & need != need {
        chmod(path, meta.mode() & 0o7777 | need)?;
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            make_readable(&entry?.path())?;
        }
    }
    Ok(())
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let temp = path.with_extension("tmp");
    fs::write(&temp, serde_json::to_vec(value)?)
        .with_context(|| format!("cannot write {}", temp.display()))?;
    fs::rename(&temp, path)?;
    Ok(())
}

pub fn load<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_slice(&data).with_context(|| format!("{} is damaged", path.display()))
}
