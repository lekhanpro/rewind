//! Small file helpers: fingerprints, copies, and removal that copes with odd modes.

use crate::view::{Node, Src, stat, too_deep};
use anyhow::{Context, Result, ensure};
use rustix::{
    fs::{
        AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Timespec, Timestamps, UTIME_OMIT,
        chmodat, fchmod, mknodat, openat, openat2, readlinkat, renameat, unlinkat, utimensat,
    },
    io::Errno,
    path::Arg,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    ffi::{CStr, OsStr, OsString},
    fs::{self, File, Permissions},
    io::{Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{MetadataExt, PermissionsExt, symlink},
        },
    },
    path::{Path, PathBuf},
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

    /// Whether both are files that differ in their modes at most.
    pub fn same_content(&self, other: &Print) -> bool {
        match (self, other) {
            (Print::File { hash: a, .. }, Print::File { hash: b, .. }) => a == b,
            _ => false,
        }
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
        let target = read_link(&src.path)?;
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

/// Open `path` with no link anywhere on the way. The folders of the layers and the project are given by their real
/// paths, so a link can only be one that a running command put there a moment ago to lead us outside.
pub fn beneath(path: &Path, flags: OFlags) -> rustix::io::Result<OwnedFd> {
    openat2(
        CWD,
        path,
        flags | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}

pub fn read_link(path: &Path) -> Result<PathBuf> {
    let target = readlinkat(beneath(path, OFlags::PATH)?, "", vec![])?;
    Ok(OsString::from_vec(target.into_bytes()).into())
}

pub fn list(path: &Path) -> Result<Vec<OsString>> {
    let context = || format!("cannot list {}", path.display());
    let fd = beneath(path, OFlags::RDONLY | OFlags::DIRECTORY).with_context(context)?;
    let mut out = vec![];
    for entry in Dir::new(fd)? {
        let entry = entry.with_context(context)?;
        if !dots(entry.file_name()) {
            out.push(OsStr::from_bytes(entry.file_name().to_bytes()).to_owned());
        }
    }
    Ok(out)
}

fn dots(name: &CStr) -> bool {
    matches!(name.to_bytes(), b"." | b"..")
}

/// Open a plain file. Never follows a link, and never blocks on a pipe.
pub fn open(path: &Path) -> Result<File> {
    let file: File = beneath(path, OFlags::RDONLY | OFlags::NONBLOCK)
        .with_context(|| format!("cannot open {}", path.display()))?
        .into();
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
        return matches!((read_link(&a.path), read_link(&b.path)), (Ok(x), Ok(y)) if x == y);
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

/// Copy a plain file or a symlink, with its modification time. Build tools go by that. A program that runs may put
/// something else in its place at any moment, so everything comes from one descriptor and no link is followed.
pub fn copy(from: &Path, to: &Path) -> Result<()> {
    let time = match open_leaf(from)? {
        Leaf::Link(target, meta) => {
            symlink(target, to)?;
            meta
        }
        Leaf::File(file) => copy_from(file, to)?,
    };
    let _ = set_time(CWD, to, (time.mtime(), time.mtime_nsec()));
    Ok(())
}

/// The content and the mode of a plain file.
pub fn copy_file(from: &Path, to: &Path) -> Result<()> {
    copy_from(open(from)?, to).map(drop)
}

enum Leaf {
    Link(PathBuf, fs::Metadata),
    File(File),
}

fn open_leaf(path: &Path) -> Result<Leaf> {
    // Says what is there without opening it, which could do something on a device and wait for ever on a pipe.
    let there = File::from(beneath(path, OFlags::PATH)?);
    let meta = there.metadata()?;
    if meta.is_symlink() {
        let target = readlinkat(&there, "", vec![])?;
        return Ok(Leaf::Link(
            OsString::from_vec(target.into_bytes()).into(),
            meta,
        ));
    }
    open(path).map(Leaf::File)
}

fn copy_from(from: File, to: &Path) -> Result<fs::Metadata> {
    let meta = from.metadata()?;
    let mut out = File::create(to)?;
    // No more than there was at the start: somebody could add to it as fast as we read.
    std::io::copy(&mut from.take(meta.len()), &mut out)?;
    out.set_permissions(Permissions::from_mode(meta.mode() & 0o7777))?;
    Ok(meta)
}

/// Set the modification time, in seconds and nanoseconds, of a file or of a link itself.
pub fn set_time(dir: impl AsFd, name: impl Arg, (tv_sec, nsec): (i64, i64)) -> Result<()> {
    let times = Timestamps {
        last_access: Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        },
        last_modification: Timespec {
            tv_sec,
            tv_nsec: nsec as _,
        },
    };
    Ok(utimensat(dir, name, &times, AtFlags::SYMLINK_NOFOLLOW)?)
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

/// How far `remove` goes down before it moves folders up instead.
const DEEP: u32 = 64;

/// Remove a file or a whole folder, even when it holds folders we may not list. The kernel leaves such a one
/// in every overlay work folder. Works at any depth, also where paths are longer than the kernel takes.
pub fn remove(path: &Path) -> Result<()> {
    let Some(meta) = stat(path)? else {
        return Ok(());
    };
    let context = || format!("cannot remove {}", path.display());
    if !meta.is_dir() {
        return fs::remove_file(path).with_context(context);
    }
    if meta.mode() & 0o700 != 0o700 {
        chmod(path, 0o700)?;
    }
    let top = beneath(path, OFlags::RDONLY | OFlags::DIRECTORY).with_context(context)?;
    let mut moved = 0;
    loop {
        let before = moved;
        clear(&top, &top, 0, &mut moved).with_context(context)?;
        if moved == before {
            break;
        }
    }
    fs::remove_dir(path).with_context(context)
}

fn clear(dir: &OwnedFd, top: &OwnedFd, depth: u32, moved: &mut u32) -> rustix::io::Result<()> {
    for entry in Dir::read_from(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        if dots(name) {
            continue;
        }
        let kind = match entry.file_type() {
            FileType::Unknown => {
                let stat = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
                FileType::from_raw_mode(stat.st_mode)
            }
            k => k,
        };
        if kind != FileType::Directory {
            unlinkat(dir, name, AtFlags::empty())?;
            continue;
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        if depth >= DEEP {
            chmodat(dir, name, Mode::RWXU, AtFlags::empty())?;
            loop {
                *moved += 1;
                match renameat(dir, name, top, format!(".deep-{moved}")) {
                    Err(Errno::EXIST | Errno::NOTEMPTY | Errno::NOTDIR) => {}
                    done => break done?,
                }
            }
            continue;
        }
        let sub = match openat(dir, name, flags, Mode::empty()) {
            Err(Errno::ACCESS) => {
                chmodat(dir, name, Mode::RWXU, AtFlags::empty())?;
                openat(dir, name, flags, Mode::empty())?
            }
            other => other?,
        };
        fchmod(&sub, Mode::RWXU)?;
        clear(&sub, top, depth + 1, moved)?;
        unlinkat(dir, name, AtFlags::REMOVEDIR)?;
    }
    Ok(())
}

/// Make sure we can read `path` and all below it, so that a stray `chmod 000` does not make a layer unusable.
pub fn make_readable(path: &Path) -> Result<()> {
    readable(path, Path::new(""))
}

fn readable(root: &Path, rel: &Path) -> Result<()> {
    let path = root.join(rel);
    let meta = path.symlink_metadata()?;
    let need = match (meta.is_dir(), meta.is_file()) {
        (true, _) => 0o500,
        (_, true) => 0o400,
        _ => return Ok(()),
    };
    if meta.mode() & need != need {
        chmod(&path, meta.mode() & 0o7777 | need)?;
    }
    if meta.is_dir() && !too_deep(rel) {
        for entry in fs::read_dir(&path)? {
            readable(root, &rel.join(entry?.file_name()))?;
        }
    }
    Ok(())
}

/// All of it or nothing, also when the power fails.
pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let temp = path.with_extension("tmp");
    let write = |data: &[u8]| -> std::io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(data)?;
        file.sync_data()
    };
    write(&serde_json::to_vec(value)?)
        .with_context(|| format!("cannot write {}", temp.display()))?;
    fs::rename(&temp, path)?;
    Ok(())
}

pub fn load<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let data = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_slice(&data).with_context(|| format!("{} is damaged", path.display()))
}
