//! Which files git tracks, straight from its index file. Running git would run what the project's config says.

use std::{
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

/// Bigger ones are left alone; then the .gitignore rules alone decide.
const MAX: u64 = 256 << 20;

/// Sorted paths. Empty when there is no repository or its index cannot be understood.
#[derive(Default)]
pub struct Index(Vec<Vec<u8>>);

impl Index {
    pub fn load(project: &Path) -> Index {
        let read = || -> Option<Index> {
            let dir = git_dir(project)?;
            let path = dir.join("index");
            if fs::metadata(&path).ok().filter(|m| m.is_file())?.len() > MAX {
                return None;
            }
            let config = |d: &Path| fs::read_to_string(d.join("config")).unwrap_or_default();
            let mut settings = config(&dir);
            if let Ok(common) = fs::read_to_string(dir.join("commondir")) {
                settings += &config(&dir.join(common.trim_end()));
            }
            parse(&fs::read(path).ok()?, hash_len(&settings))
        };
        read().unwrap_or_default()
    }

    pub fn has(&self, rel: &Path) -> bool {
        let path = rel.as_os_str().as_bytes();
        self.0.binary_search_by(|p| p.as_slice().cmp(path)).is_ok()
    }

    pub fn has_below(&self, rel: &Path) -> bool {
        let mut dir = rel.as_os_str().as_bytes().to_vec();
        dir.push(b'/');
        let at = self.0.partition_point(|p| *p < dir);
        self.0.get(at).is_some_and(|p| p.starts_with(&dir))
    }
}

fn git_dir(project: &Path) -> Option<PathBuf> {
    let dot = project.join(".git");
    if dot.symlink_metadata().ok()?.is_file() {
        // A worktree or submodule.
        let text = fs::read(&dot).ok()?;
        let target = text.strip_prefix(b"gitdir: ")?.trim_ascii_end();
        return Some(project.join(OsStr::from_bytes(target)));
    }
    Some(dot)
}

/// The length of an id in a repository with this config.
pub fn hash_len(config: &str) -> usize {
    let settings = config.to_lowercase().replace([' ', '\t'], "");
    match settings.contains("objectformat=sha256") {
        true => 32,
        false => 20,
    }
}

fn parse(data: &[u8], hash: usize) -> Option<Index> {
    let mut out = vec![];
    each(data, hash, &mut |path, _| out.push(path.to_vec()))?;
    // Git sorts them the same way, but a file in a conflict is there up to three times.
    out.sort();
    Some(Index(out))
}

/// Calls `f` with the path of each entry and with what stands before the path. Gives back where the entries end. See
/// gitformat-index(5).
pub fn each(data: &[u8], hash: usize, f: &mut dyn FnMut(&[u8], &[u8])) -> Option<usize> {
    let word = |at: usize| Some(u32::from_be_bytes(data.get(at..at + 4)?.try_into().ok()?));
    let version = word(4)?;
    if data.get(..4)? != b"DIRC" || !(2..=4).contains(&version) {
        return None;
    }
    let (mut at, mut last) = (12, Vec::<u8>::new());
    for _ in 0..word(8)? {
        let start = at;
        at += 40 + hash;
        let flags = u16::from_be_bytes(data.get(at..at + 2)?.try_into().ok()?);
        at += if version >= 3 && flags & 0x4000 != 0 {
            4
        } else {
            2
        };
        let entry = data.get(start..at)?;
        let mut path = vec![];
        if version == 4 {
            let mut byte = *data.get(at)?;
            at += 1;
            let mut cut = (byte & 0x7f) as usize;
            while byte & 0x80 != 0 {
                byte = *data.get(at)?;
                at += 1;
                cut = cut.checked_add(1)?.checked_mul(128)? | (byte & 0x7f) as usize;
            }
            path.extend_from_slice(last.get(..last.len().checked_sub(cut)?)?);
        }
        let name = data.get(at..)?;
        let name = &name[..name.iter().position(|b| *b == 0)?];
        path.extend_from_slice(name);
        at += name.len() + 1;
        if version < 4 {
            at = start + (at - start).next_multiple_of(8);
        }
        if version == 4 {
            last.clone_from(&path);
        }
        f(&path, entry);
    }
    Some(at)
}
