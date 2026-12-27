//! Long outputs of commands. Each lies as a file in the temporary folder that commands see, so it goes where its step
//! goes, and is never a change of the project.

use crate::{
    Inner,
    fsx::{self, chmod},
    sandbox::TMP,
    view::{View, stat},
};
use anyhow::{Context, Result, ensure};
use rw_core::LayerId;
use std::{
    collections::HashMap,
    fs,
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    sync::atomic::Ordering,
};

const DIR: &str = "rewind";
/// What those of one session may take together. The oldest go when it is opened the next time.
pub const MOST: u64 = if cfg!(test) { 1 << 20 } else { 256 << 20 };

/// "output-12-3.txt", as the engine names them. The project may have a folder of the same name, with files of its own.
fn is_ours(name: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_prefix("output-")
        .and_then(|n| n.strip_suffix(".txt"))
        .and_then(|n| n.split_once('-'))
        .is_some_and(|(a, b)| number(a) && number(b))
}

impl Inner {
    /// The temporary folder as the commands of a layer see it.
    fn tmp(&self, id: LayerId) -> Result<View> {
        let meta = self.meta(id)?;
        let mut roots = vec![self.dir(id).join("cache").join(TMP).join("upper")];
        let stack = meta.caches.get(TMP).into_iter().flatten().rev();
        roots.extend(stack.map(|s| self.data.join(s)));
        let base = self.sandbox.cache_base(0);
        roots.push(base.clone());
        Ok(View {
            roots,
            project: base,
        })
    }

    /// None when there are too many already.
    pub fn keep_output(&self, id: LayerId, name: &str, data: &[u8]) -> Result<Option<String>> {
        ensure!(
            !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\0']),
            "{name:?} is no name for a file"
        );
        let size = data.len() as u64;
        if self.outputs.load(Ordering::Relaxed) + size > MOST {
            return Ok(None);
        }
        let view = self.tmp(id)?;
        let upper = &view.roots[0];
        if !upper.is_dir() {
            fs::create_dir_all(upper)?;
            chmod(upper, self.sandbox.caches[0].mode)?;
        }
        self.make_dir(&view, upper, Path::new(DIR))?;
        let temp = self.dir(id).join("new");
        fsx::remove(&temp)?;
        fs::write(&temp, data)?;
        fs::rename(&temp, upper.join(DIR).join(name)).context("cannot keep the output")?;
        self.outputs.fetch_add(size, Ordering::Relaxed);
        Ok(Some(format!("/tmp/{DIR}/{name}")))
    }

    /// None when it is not there, or not any more.
    pub fn kept_output(&self, id: LayerId, path: &str) -> Result<Option<Vec<u8>>> {
        let rel = Path::new(path).strip_prefix("/tmp").ok();
        let rel = rel.filter(|r| {
            r.starts_with(DIR) && r.components().all(|c| matches!(c, Component::Normal(_)))
        });
        let rel = rel.with_context(|| format!("{path} is outside /tmp/{DIR}"))?;
        let view = self.tmp(id)?;
        self.load(path, view.node(&view.resolve(rel)?)?)
    }

    /// Counts them, and removes the oldest when they take too much. Only before anything is mounted.
    pub fn clean_outputs(&self) -> Result<()> {
        // Folded layers have further links to the same files.
        let mut found: HashMap<(u64, u64), (i64, u64, Vec<PathBuf>)> = HashMap::new();
        let layers = self.on_disk()?.into_iter();
        let layers = layers.map(|id| self.dir(id).join("cache").join(TMP).join("upper"));
        let merged = fs::read_dir(self.data.join("merged"))?.filter_map(|e| Some(e.ok()?.path()));
        for dir in layers.chain(merged) {
            let Ok(names) = fsx::list(&dir.join(DIR)) else {
                continue;
            };
            for name in names {
                let path = dir.join(DIR).join(&name);
                let ours = is_ours(&name.to_string_lossy());
                if let Some(meta) = stat(&path)?.filter(|m| ours && m.is_file()) {
                    let one = found.entry((meta.dev(), meta.ino())).or_default();
                    (one.0, one.1) = (meta.mtime(), meta.len());
                    one.2.push(path);
                }
            }
        }
        let mut all: Vec<_> = found.into_values().collect();
        all.sort();
        let mut total: u64 = all.iter().map(|f| f.1).sum();
        if total > MOST {
            for (_, size, paths) in all {
                // Not again the next time already.
                if total <= MOST / 2 {
                    break;
                }
                for path in paths {
                    let _ = fsx::remove(&path);
                }
                total -= size;
            }
        }
        self.outputs.store(total, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn only_files_of_the_engine_are_cleaned_up() {
    assert!(is_ours("output-12-3.txt"));
    for theirs in [
        "output-spec.txt",
        "output-1.txt",
        "output--1.txt",
        "output-1-2.md",
        "x-1-2.txt",
    ] {
        assert!(!is_ours(theirs), "{theirs}");
    }
}
