//! Files of our own: written in one step, held while they are changed, and folders that nobody edits by accident.

use crate::tree::{File, MAX_FILES, MAX_TOTAL, Tree};
use anyhow::{Context, Result, bail, ensure};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(crate) fn random(bytes: usize) -> Vec<u8> {
    let mut out = vec![0; bytes];
    // The kernel's generator does not fail once the system has started.
    getrandom::fill(&mut out).expect("no random numbers from the system");
    out
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A folder only the user can open.
pub(crate) fn folder(path: &Path) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("cannot create {}", path.display()))
}

/// Held while something of ours is read, changed and written back. Waits for other sessions.
pub(crate) fn lock(path: &Path) -> Result<fs::File> {
    folder(path.parent().context("no folder")?)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)
        .with_context(|| format!("cannot open {}", path.display()))?;
    file.lock()?;
    Ok(file)
}

/// Replaces a file in one move, so that a crash or a second process never sees half of it. Follows a link, as people
/// keep their settings in a folder of dotfiles, and keeps the permissions of a file that is there.
pub(crate) fn replace(path: &Path, data: &[u8]) -> Result<()> {
    let path = path.canonicalize().unwrap_or_else(|_| path.into());
    let failed = || format!("cannot write {}", path.display());
    let dir = path.parent().context("no folder")?;
    folder(dir)?;
    let mode = fs::metadata(&path).map_or(0o600, |m| m.permissions().mode() & 0o777);
    let new = dir.join(format!(".rewind-{}.tmp", hex(&random(6))));
    let write = || -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(data)?;
        file.set_permissions(fs::Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&new, &path)
    };
    write()
        .inspect_err(|_| {
            let _ = fs::remove_file(&new);
        })
        .with_context(failed)
}

/// A regular file of at most `max` bytes. None when it is missing. Never opens a pipe or a device.
pub(crate) fn read(path: &Path, max: u64) -> Result<Option<String>> {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    ensure!(meta.is_file(), "{} is not a file", path.display());
    ensure!(meta.len() <= max, "{} is too large", path.display());
    let mut text = String::new();
    fs::File::open(path)
        .and_then(|f| f.take(max).read_to_string(&mut text))
        .with_context(|| format!("cannot read {}", path.display()))?;
    Ok(Some(text))
}

/// Writes a checked tree into a new folder.
pub(crate) fn write_tree(dir: &Path, tree: &Tree) -> Result<()> {
    folder(dir)?;
    for (path, file) in tree {
        // Checked when the tree was made. Looked at again, because this is where it would hurt.
        ensure!(crate::tree::good_path(path), "a file has a bad path");
        let to = dir.join(path);
        folder(to.parent().unwrap_or(dir))?;
        let mode = if file.exec { 0o500 } else { 0o400 };
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&to)
            .with_context(|| format!("cannot write {}", to.display()))?;
        out.write_all(&file.data)
            .with_context(|| format!("cannot write {}", to.display()))?;
    }
    Ok(())
}

/// Reads such a folder back. Anything that we would not have written is an error.
pub(crate) fn read_tree(dir: &Path) -> Result<Tree> {
    let mut out = Tree::new();
    let mut total = 0;
    let mut todo = vec![(dir.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = todo.pop() {
        let entries =
            fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))?;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                bail!("it holds a file with an odd name");
            };
            let path = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                todo.push((entry.path(), format!("{path}/")));
                continue;
            }
            ensure!(kind.is_file(), "{path} is not a plain file");
            let meta = entry.metadata()?;
            total += meta.len();
            ensure!(
                out.len() < MAX_FILES && total <= MAX_TOTAL,
                "it has grown too large"
            );
            let mut data = vec![];
            fs::File::open(entry.path())?
                .take(MAX_TOTAL)
                .read_to_end(&mut data)?;
            let exec = meta.permissions().mode() & 0o100 != 0;
            out.insert(path, File { data, exec });
        }
    }
    Ok(out)
}

fn folders(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![dir.to_path_buf()];
    let mut i = 0;
    while i < out.len() {
        let below = fs::read_dir(&out[i]).into_iter().flatten().flatten();
        let below = below.filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
        let below: Vec<_> = below.map(|e| e.path()).collect();
        out.extend(below);
        i += 1;
    }
    out
}

/// Nothing can be added any more, so that programs do not leave their caches between files that were agreed to.
pub(crate) fn seal(dir: &Path) {
    for dir in folders(dir).iter().rev() {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o500));
    }
}

/// Removes a folder of ours, sealed or not. Links in it are removed, never followed.
pub(crate) fn remove(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("cannot remove {}", dir.display())),
        Ok(m) => ensure!(m.is_dir(), "{} is not a folder", dir.display()),
    }
    // From the top, as a folder can only be looked into once it is open.
    let mut todo = vec![dir.to_path_buf()];
    while let Some(dir) = todo.pop() {
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        let below = fs::read_dir(&dir).into_iter().flatten().flatten();
        let below = below.filter(|e| e.file_type().is_ok_and(|t| t.is_dir()));
        todo.extend(below.map(|e| e.path()));
    }
    fs::remove_dir_all(dir).with_context(|| format!("cannot remove {}", dir.display()))
}

/// A folder that goes away with this value.
#[derive(Debug)]
pub(crate) struct Temp(pub PathBuf);

impl Temp {
    pub fn new(within: &Path) -> Result<Temp> {
        let path = within.join(hex(&random(12)));
        folder(&path)?;
        Ok(Temp(path))
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = remove(&self.0);
    }
}
