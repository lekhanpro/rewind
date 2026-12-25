//! Keeps the overlay mount short. The kernel takes one page of mount options, so a long history cannot be mounted
//! layer by layer; older layers are folded into one, with hardlinks, and that is kept for next time.

use crate::{
    fsx::{chmod, copy, make_readable, remove, whiteout},
    view::{is_opaque, is_whiteout, set_merged, set_opaque, stat, too_deep},
};
use anyhow::{Context, Result};
use rw_core::LayerId;
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::Path,
};

/// bwrap 0.13 passes short /proc/self/fd paths, which fails between 200 and 400 layers. Older versions pass whole
/// paths, so the bytes are bounded too. Few layers also keep path lookups quick.
const MAX_LAYERS: usize = 48;
const MAX_BYTES: usize = 3400;

pub fn upper(id: LayerId) -> String {
    format!("layers/{id}/upper")
}

/// The folders to mount for `all`, lowest first, everything relative to `data`.
pub fn stack(data: &Path, all: &[String]) -> Result<Vec<String>> {
    let prefix = data.as_os_str().len() + 12;
    let fits = |s: &[String]| {
        s.len() <= MAX_LAYERS && s.iter().map(|p| p.len() + prefix).sum::<usize>() <= MAX_BYTES
    };
    let mut out = all.to_vec();
    for block in [16, 4, 1] {
        if fits(&out) {
            break;
        }
        // Whole blocks, so that the next few steps can use the same merged layer again.
        let count = all.len() / block * block;
        if count == 0 {
            continue;
        }
        out = vec![merged(data, &all[..count])?];
        out.extend_from_slice(&all[count..]);
    }
    Ok(out)
}

fn name(all: &[String]) -> String {
    format!(
        "merged/{}",
        &blake3::hash(all.join("\n").as_bytes()).to_hex()[..24]
    )
}

fn merged(data: &Path, all: &[String]) -> Result<String> {
    let name = name(all);
    let dest = data.join(&name);
    if dest.is_dir() {
        return Ok(name);
    }
    let temp = tempfile::Builder::new()
        .prefix("new-")
        .tempdir_in(data.join("merged"))?;
    let mut from = 0;
    if let Some(n) = (1..all.len())
        .rev()
        .find(|n| data.join(self::name(&all[..*n])).is_dir())
    {
        fold(
            &data.join(self::name(&all[..n])),
            temp.path(),
            Path::new(""),
        )?;
        from = n;
    }
    for one in &all[from..] {
        let source = data.join(one);
        make_readable(&source)
            .and_then(|_| fold(&source, temp.path(), Path::new("")))
            .with_context(|| format!("cannot merge {one}"))?;
    }
    set_merged(temp.path())?;
    chmod(temp.path(), 0o755)?;
    match fs::rename(temp.path(), &dest) {
        Ok(()) => drop(temp.keep()),
        // Another lane built the same one first.
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::DirectoryNotEmpty | ErrorKind::AlreadyExists
            ) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(name)
}

/// Put the overlay folder `src` on top of the overlay folder `dst`. `rel` is where in the project they are.
fn fold(src: &Path, dst: &Path, rel: &Path) -> Result<()> {
    if too_deep(rel) {
        return Ok(());
    }
    for entry in fs::read_dir(src)? {
        let from = entry?.path();
        let Some(file) = from.file_name() else {
            continue;
        };
        let to = dst.join(file);
        let meta = from.symlink_metadata()?;
        let below = stat(&to)?;
        if !meta.is_dir() {
            if below.is_some() {
                remove(&to)?;
            }
            link(&from, &to, is_whiteout(&from, &meta))?;
            continue;
        }
        let merges = below.as_ref().is_some_and(|b| b.is_dir()) && !is_opaque(&from);
        if merges {
            chmod(&to, 0o700)?;
        } else {
            remove(&to)?;
            fs::create_dir(&to)?;
            set_merged(&to)?;
            // Whatever was here, file or whiteout, also hid what lies further down.
            if below.is_some() || is_opaque(&from) {
                set_opaque(&to)?;
            }
        }
        fold(&from, &to, &rel.join(file))?;
        fs::set_permissions(&to, fs::Permissions::from_mode(meta.mode() & 0o7777))?;
    }
    Ok(())
}

fn link(from: &Path, to: &Path, hole: bool) -> Result<()> {
    match fs::hard_link(from, to) {
        // A file system allows only so many links to one file.
        Err(_) if hole => whiteout(to),
        Err(_) => copy(from, to),
        Ok(()) => Ok(()),
    }
}
