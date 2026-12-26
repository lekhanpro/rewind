//! A walk over the files of the project as one layer sees them, for those who only want to look something up.

use crate::{
    Layers,
    changes::Ignores,
    fsx,
    service::is_cache,
    view::{Node, Src, lookup, names, too_deep},
};
use anyhow::Result;
use rw_core::LayerId;
use std::{
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// One plain file on the walk.
pub struct Found<'a> {
    /// Relative to the project.
    pub path: &'a Path,
    src: &'a Src,
}

impl Found<'_> {
    pub fn size(&self) -> u64 {
        self.src.meta.len()
    }

    /// Stays the same as long as the content does.
    pub fn mark(&self) -> (PathBuf, i64, i64, u64) {
        let m = &self.src.meta;
        (self.src.path.clone(), m.ctime(), m.ctime_nsec(), m.len())
    }

    /// None when it cannot be read any more.
    pub fn read(&self) -> Option<Vec<u8>> {
        let mut data = vec![];
        let file = fsx::open(&self.src.path).ok()?;
        file.take(self.size()).read_to_end(&mut data).ok()?;
        Some(data)
    }
}

/// What others wrote and a project only uses. Many a small project does not say so to git.
const FOREIGN: [&str; 2] = ["node_modules", ".venv"];

struct Walk<'a, F> {
    ignores: Ignores<'a>,
    until: Instant,
    each: F,
}

impl Layers {
    /// Gives every file as seen from `layer` to `each`, but for those that git ignores, in the order of their names. It
    /// ends when `each` says false, or after `time`. False when it has not seen all.
    pub async fn walk(
        &self,
        layer: Option<LayerId>,
        time: Duration,
        each: impl FnMut(&Found) -> bool + Send + 'static,
    ) -> Result<bool> {
        self.steady(move |i| {
            let view = i.view_at(layer)?;
            let mut walk = Walk {
                ignores: Ignores::new(&view),
                until: Instant::now() + time,
                each,
            };
            walk.dir(&view.roots, Path::new(""), false)
        })
        .await
    }
}

impl<F: FnMut(&Found) -> bool> Walk<'_, F> {
    /// Below a folder that is `hidden` only what git tracks counts.
    fn dir(&mut self, dirs: &[PathBuf], rel: &Path, hidden: bool) -> Result<bool> {
        for name in names(dirs)? {
            if Instant::now() > self.until {
                return Ok(false);
            }
            let rel = rel.join(&name);
            let node = lookup(dirs, &name)?;
            let is_dir = node.is_dir();
            let foreign = is_dir && FOREIGN.iter().any(|f| name == *f);
            if matches!(node, Node::Missing)
                || foreign
                || too_deep(&rel)
                || is_cache(&name, node.dirs())
            {
                continue;
            }
            let hidden = hidden || self.ignores.ignored(&rel, is_dir)?;
            if hidden && !self.ignores.tracks(&rel, is_dir) {
                continue;
            }
            let go_on = match &node {
                Node::Dir(dirs) => self.dir(dirs, &rel, hidden)?,
                Node::Leaf(src) if src.meta.is_file() => (self.each)(&Found { path: &rel, src }),
                _ => true,
            };
            if !go_on {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
