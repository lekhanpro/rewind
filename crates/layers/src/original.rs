//! What the project held before the first apply touched it, as one more overlay folder.
//!
//! The real project is the bottom of every stack, so writing to it would change all steps at once. This layer lies
//! directly above it and below every step, and gets the old state of a path just before the path is written.

use crate::{
    fsx::{chmod, copy, remove, whiteout},
    view::{set_merged, stat},
};
use anyhow::{Context, Result};
use std::{
    fs::{self, File, FileTimes},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub struct Original {
    /// An overlay folder. It never has opaque folders.
    pub dir: PathBuf,
    pub project: PathBuf,
    /// A place on the same disk to build a copy, so that a crash cannot leave half a file in `dir`.
    pub temp: PathBuf,
}

impl Original {
    pub fn create(&self) -> Result<()> {
        if !self.dir.is_dir() {
            fs::create_dir(&self.dir)?;
            set_merged(&self.dir)?;
        }
        Ok(())
    }

    /// Whether this layer says what `rel` was, so that the project no longer shows through there.
    pub fn covers(&self, rel: &Path) -> Result<bool> {
        let mut at = self.dir.clone();
        for part in rel.components() {
            at.push(part);
            match stat(&at)? {
                None => return Ok(false),
                Some(m) if m.is_dir() => {}
                Some(_) => return Ok(true),
            }
        }
        Ok(true)
    }

    /// Keep the state of `rel`, unless an earlier one is kept already. Gives back what is new in here, for `drop_new`.
    pub fn keep(&self, rel: &Path) -> Result<Option<PathBuf>> {
        let mut first = None;
        // Below what is a file or a link by now there is nothing, wherever the link may lead.
        let mut inside = true;
        let mut at = PathBuf::new();
        for part in rel.components() {
            let above = self.dir.join(&at);
            at.push(part);
            let mine = self.dir.join(&at);
            let now = match inside {
                true => stat(&self.project.join(&at))?,
                false => None,
            };
            inside = now.as_ref().is_some_and(|m| m.is_dir());
            match stat(&mine)? {
                Some(m) if m.is_dir() => continue,
                Some(_) => return Ok(first),
                None => {}
            }
            let mode = fs::metadata(&above)?.mode() & 0o7777;
            if mode & 0o300 != 0o300 {
                chmod(&above, mode | 0o300)?;
            }
            let made = self.make(&at, &mine, now.as_ref());
            if mode & 0o300 != 0o300 {
                chmod(&above, mode)?;
            }
            made.with_context(|| format!("cannot keep the original of {}", at.display()))?;
            first.get_or_insert_with(|| at.clone());
            if !inside {
                break;
            }
        }
        Ok(first)
    }

    fn make(&self, rel: &Path, mine: &Path, now: Option<&fs::Metadata>) -> Result<()> {
        let Some(now) = now else {
            return whiteout(mine);
        };
        remove(&self.temp)?;
        if now.is_dir() {
            fs::create_dir(&self.temp)?;
            set_merged(&self.temp)?;
            fs::rename(&self.temp, mine)?;
            // Last, because a folder that is closed for writing cannot be moved.
            return chmod(mine, now.mode() & 0o7777);
        } else {
            copy(&self.project.join(rel), &self.temp)?;
            // Build tools go by the time.
            if now.is_file()
                && let (Ok(time), Ok(file)) = (now.modified(), File::open(&self.temp))
            {
                let _ = file.set_times(FileTimes::new().set_modified(time));
            }
        }
        Ok(fs::rename(&self.temp, mine)?)
    }

    /// Forget what `keep` added, when nothing was written after all.
    pub fn drop_new(&self, added: &[PathBuf]) {
        for rel in added.iter().rev() {
            let path = self.dir.join(rel);
            let mode = |p: &Path| fs::metadata(p).map(|m| m.mode() & 0o7777);
            let above = path.parent().unwrap_or(&self.dir);
            let Ok(old) = mode(above) else { continue };
            let _ = chmod(above, old | 0o300);
            let _ = remove(&path);
            let _ = chmod(above, old);
        }
    }
}
